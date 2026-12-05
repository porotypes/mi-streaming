//! Bounded UDP framing and streaming HEVC access-unit parsing for Mi Streaming.
//!
//! All header integers are big endian. PCM payload samples remain little endian.
//! [`Reassembler`] assembles fragments, but intentionally leaves presentation
//! ordering and HEVC dependency recovery to the decoder's bounded jitter queue.

use std::collections::VecDeque;
use std::fmt;
use std::io;

mod nut;
pub use nut::NutAccessUnitParser;

pub const HEADER_SIZE: usize = 40;
pub const PAYLOAD_SIZE: usize = 1160;
pub const DATAGRAM_SIZE: usize = HEADER_SIZE + PAYLOAD_SIZE;
pub const MAX_FRAME_SIZE: usize = 4 * 1024 * 1024;
pub const AUDIO_FRAME_SIZE: usize = 960;
pub const MAX_PENDING_FRAMES: usize = 8;
pub const FRAME_TIMEOUT_US: u64 = 35_000;
pub const FRAME_MAX_AGE_US: u64 = 200_000;
pub const FLAG_KEYFRAME: u16 = 1;
pub const FLAG_PARITY: u16 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    Video = 1,
    Audio = 2,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub kind: Kind,
    pub session_id: u64,
    pub frame_id: u32,
    pub pts_us: u64,
    pub keyframe: bool,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtocolError {
    InvalidHeader,
    InvalidLength,
    InvalidFlags,
    InvalidFragment,
    SessionMismatch,
    ConflictingMetadata,
    InvalidHevc,
    InvalidContainer,
    FrameTooLarge,
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidHeader => "invalid MST1 header, version, kind, or reserved field",
            Self::InvalidLength => "invalid datagram or frame length",
            Self::InvalidFlags => "invalid packet flags",
            Self::InvalidFragment => "invalid fragment index, count, or payload length",
            Self::SessionMismatch => "packet belongs to a different session",
            Self::ConflictingMetadata => "fragments of one frame have conflicting metadata",
            Self::InvalidHevc => "invalid or incomplete Annex B HEVC access unit",
            Self::InvalidContainer => {
                "invalid, truncated or unsupported single-stream HEVC NUT container"
            }
            Self::FrameTooLarge => "HEVC access unit exceeds 4 MiB",
        })
    }
}

impl std::error::Error for ProtocolError {}

#[derive(Debug, Clone, Copy)]
pub struct Packet<'a> {
    pub kind: Kind,
    pub flags: u16,
    pub session_id: u64,
    pub frame_id: u32,
    pub fragment_index: u16,
    pub fragment_count: u16,
    pub pts_us: u64,
    pub frame_size: usize,
    pub payload: &'a [u8],
}

impl Packet<'_> {
    pub fn keyframe(&self) -> bool {
        self.flags & FLAG_KEYFRAME != 0
    }

    pub fn parity(&self) -> bool {
        self.flags & FLAG_PARITY != 0
    }

    pub fn odd_parity(&self) -> bool {
        self.parity() && self.fragment_index.checked_sub(self.fragment_count) == Some(1)
    }
}

/// Validate every field before allocating frame storage or indexing a fragment.
pub fn parse_packet(data: &[u8]) -> Result<Packet<'_>, ProtocolError> {
    if !(HEADER_SIZE..=DATAGRAM_SIZE).contains(&data.len()) {
        return Err(ProtocolError::InvalidLength);
    }
    if &data[..4] != b"MST1" || data[4] != 1 || data[38..40] != [0, 0] {
        return Err(ProtocolError::InvalidHeader);
    }
    let kind = match data[5] {
        1 => Kind::Video,
        2 => Kind::Audio,
        _ => return Err(ProtocolError::InvalidHeader),
    };
    let flags = u16::from_be_bytes(data[6..8].try_into().unwrap());
    if flags & !(FLAG_KEYFRAME | FLAG_PARITY) != 0 || (kind == Kind::Audio && flags != 0) {
        return Err(ProtocolError::InvalidFlags);
    }
    let frame_size = u32::from_be_bytes(data[32..36].try_into().unwrap()) as usize;
    if frame_size == 0 || frame_size > MAX_FRAME_SIZE {
        return Err(ProtocolError::InvalidLength);
    }
    if kind == Kind::Audio && frame_size != AUDIO_FRAME_SIZE {
        return Err(ProtocolError::InvalidLength);
    }
    let fragment_count = u16::from_be_bytes(data[22..24].try_into().unwrap());
    let fragment_index = u16::from_be_bytes(data[20..22].try_into().unwrap());
    let payload_size = u16::from_be_bytes(data[36..38].try_into().unwrap()) as usize;
    if payload_size != data.len() - HEADER_SIZE
        || fragment_count as usize != frame_size.div_ceil(PAYLOAD_SIZE)
    {
        return Err(ProtocolError::InvalidFragment);
    }
    if flags & FLAG_PARITY != 0 {
        let odd = fragment_count >= 2 && fragment_index == fragment_count + 1;
        if (fragment_index != fragment_count && !odd) || payload_size != PAYLOAD_SIZE {
            return Err(ProtocolError::InvalidFragment);
        }
    } else {
        if fragment_index >= fragment_count {
            return Err(ProtocolError::InvalidFragment);
        }
        let remaining = frame_size - fragment_index as usize * PAYLOAD_SIZE;
        if payload_size != remaining.min(PAYLOAD_SIZE) {
            return Err(ProtocolError::InvalidFragment);
        }
    }
    Ok(Packet {
        kind,
        flags,
        session_id: u64::from_be_bytes(data[8..16].try_into().unwrap()),
        frame_id: u32::from_be_bytes(data[16..20].try_into().unwrap()),
        fragment_index,
        fragment_count,
        pts_us: u64::from_be_bytes(data[24..32].try_into().unwrap()),
        frame_size,
        payload: &data[HEADER_SIZE..],
    })
}

fn validate_frame(frame: &Frame) -> Result<(), ProtocolError> {
    if frame.data.is_empty() || frame.data.len() > MAX_FRAME_SIZE {
        return Err(ProtocolError::InvalidLength);
    }
    if frame.kind == Kind::Audio {
        if frame.keyframe {
            return Err(ProtocolError::InvalidFlags);
        }
        if frame.data.len() != AUDIO_FRAME_SIZE {
            return Err(ProtocolError::InvalidLength);
        }
    }
    Ok(())
}

/// Send fragments without allocating one Vec per datagram. The callback must
/// consume/copy its borrowed datagram before returning. Audio never uses parity.
pub fn write_packets(
    frame: &Frame,
    parity: bool,
    send: impl FnMut(&[u8]) -> io::Result<()>,
) -> io::Result<()> {
    write_packets_with_burst_fec(frame, parity, BurstFec::Off, send)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BurstFec {
    Off,
    Keyframes,
    Video,
}

/// With burst FEC enabled, a protected multi-fragment frame gets one extra
/// parity datagram (odd fragments only). Together with the normal all-fragment
/// parity this repairs two missing fragments of opposite index parity.
pub fn write_packets_with_burst_fec(
    frame: &Frame,
    parity: bool,
    burst_fec: BurstFec,
    mut send: impl FnMut(&[u8]) -> io::Result<()>,
) -> io::Result<()> {
    validate_frame(frame).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let count = frame.data.len().div_ceil(PAYLOAD_SIZE) as u16;
    let mut datagram = [0_u8; DATAGRAM_SIZE];
    datagram[..4].copy_from_slice(b"MST1");
    datagram[4] = 1;
    datagram[5] = frame.kind as u8;
    let flags = if frame.keyframe { FLAG_KEYFRAME } else { 0 };
    datagram[6..8].copy_from_slice(&flags.to_be_bytes());
    datagram[8..16].copy_from_slice(&frame.session_id.to_be_bytes());
    datagram[16..20].copy_from_slice(&frame.frame_id.to_be_bytes());
    datagram[22..24].copy_from_slice(&count.to_be_bytes());
    datagram[24..32].copy_from_slice(&frame.pts_us.to_be_bytes());
    datagram[32..36].copy_from_slice(&(frame.data.len() as u32).to_be_bytes());
    let use_parity = parity && frame.kind == Kind::Video;
    let extra = use_parity
        && count > 1
        && match burst_fec {
            BurstFec::Off => false,
            BurstFec::Keyframes => frame.keyframe,
            BurstFec::Video => true,
        };
    let mut xor = [0_u8; PAYLOAD_SIZE];
    let mut odd = [0_u8; PAYLOAD_SIZE];
    for (index, fragment) in frame.data.chunks(PAYLOAD_SIZE).enumerate() {
        datagram[20..22].copy_from_slice(&(index as u16).to_be_bytes());
        datagram[36..38].copy_from_slice(&(fragment.len() as u16).to_be_bytes());
        datagram[HEADER_SIZE..HEADER_SIZE + fragment.len()].copy_from_slice(fragment);
        if use_parity {
            for (out, byte) in xor.iter_mut().zip(fragment) {
                *out ^= byte;
            }
        }
        if extra && index % 2 != 0 {
            for (out, byte) in odd.iter_mut().zip(fragment) {
                *out ^= byte;
            }
        }
        send(&datagram[..HEADER_SIZE + fragment.len()])?;
    }
    if use_parity {
        datagram[6..8].copy_from_slice(&(flags | FLAG_PARITY).to_be_bytes());
        datagram[20..22].copy_from_slice(&count.to_be_bytes());
        datagram[36..38].copy_from_slice(&(PAYLOAD_SIZE as u16).to_be_bytes());
        datagram[HEADER_SIZE..].copy_from_slice(&xor);
        send(&datagram)?;
        if extra {
            datagram[20..22].copy_from_slice(&(count + 1).to_be_bytes());
            datagram[HEADER_SIZE..].copy_from_slice(&odd);
            send(&datagram)?;
        }
    }
    Ok(())
}

pub fn packetize(frame: &Frame, parity: bool) -> Result<Vec<Vec<u8>>, ProtocolError> {
    validate_frame(frame)?;
    let mut packets = Vec::with_capacity(frame.data.len().div_ceil(PAYLOAD_SIZE) + 1);
    write_packets(frame, parity, |packet| {
        packets.push(packet.to_vec());
        Ok(())
    })
    .expect("validated frame and infallible Vec callback");
    Ok(packets)
}

struct Assembly {
    frame: Frame,
    first_seen_us: u64,
    last_progress_us: u64,
    present: Vec<bool>,
    received: usize,
    parities: [Option<Vec<u8>>; 2],
}

impl Assembly {
    fn recover(&mut self) {
        let missing = self.present.len() - self.received;
        if missing == 0 || missing > 2 {
            return;
        }
        // Odd-only can solve one missing odd fragment, then the regular
        // parity can solve the remaining fragment. Never guess if two odd
        // fragments are missing or no matching parity is available.
        for stripe in [1, 0] {
            if self.parities[stripe].is_none()
                || (stripe == 0 && self.received + 1 != self.present.len())
            {
                continue;
            }
            let mut missing = self
                .present
                .iter()
                .enumerate()
                .filter(|&(i, present)| !present && (stripe == 0 || i % 2 == 1))
                .map(|(i, _)| i);
            let Some(index) = missing.next() else {
                continue;
            };
            if missing.next().is_some() {
                continue;
            }
            let bytes = self.parities[stripe].as_mut().unwrap();
            for (i, fragment) in self.frame.data.chunks(PAYLOAD_SIZE).enumerate() {
                if self.present[i] && (stripe == 0 || i % 2 == 1) {
                    for (out, byte) in bytes.iter_mut().zip(fragment) {
                        *out ^= byte;
                    }
                }
            }
            let start = index * PAYLOAD_SIZE;
            let end = (start + PAYLOAD_SIZE).min(self.frame.data.len());
            self.frame.data[start..end].copy_from_slice(&bytes[..end - start]);
            self.present[index] = true;
            self.received += 1;
        }
    }
}

/// A bounded fragment assembler. Uses at most eight incomplete frames, each at
/// most 4 MiB, expiring after 35 ms without a new fragment or 200 ms total.
/// Recently delivered/discarded frame IDs suppress late duplicate/parity packets.
/// Call `expire` during idle receive timeouts as well.
pub struct Reassembler {
    session_id: u64,
    pending: VecDeque<Assembly>,
    delivered: VecDeque<(Kind, u32)>,
}

impl Reassembler {
    pub fn new(session_id: u64) -> Self {
        Self {
            session_id,
            pending: VecDeque::new(),
            delivered: VecDeque::new(),
        }
    }

    /// Returns the number of incomplete frames discarded by this expiry pass.
    pub fn expire(&mut self, now_us: u64) -> usize {
        let old_len = self.pending.len();
        let mut discarded = Vec::new();
        self.pending.retain(|a| {
            let keep = now_us.saturating_sub(a.last_progress_us) < FRAME_TIMEOUT_US
                && now_us.saturating_sub(a.first_seen_us) < FRAME_MAX_AGE_US;
            if !keep {
                discarded.push((a.frame.kind, a.frame.frame_id));
            }
            keep
        });
        for identity in discarded {
            self.remember(identity);
        }
        old_len - self.pending.len()
    }

    fn remember(&mut self, identity: (Kind, u32)) {
        self.delivered.push_back(identity);
        if self.delivered.len() > 64 {
            self.delivered.pop_front();
        }
    }

    pub fn pending_frames(&self) -> usize {
        self.pending.len()
    }

    pub fn push(&mut self, data: &[u8], now_us: u64) -> Result<Option<Frame>, ProtocolError> {
        let packet = parse_packet(data)?;
        if packet.session_id != self.session_id {
            return Err(ProtocolError::SessionMismatch);
        }
        self.expire(now_us);
        let identity = (packet.kind, packet.frame_id);
        if self.delivered.contains(&identity) {
            return Ok(None);
        }
        let index = match self
            .pending
            .iter()
            .position(|a| a.frame.kind == packet.kind && a.frame.frame_id == packet.frame_id)
        {
            Some(index) => index,
            None => {
                if self.pending.len() >= MAX_PENDING_FRAMES {
                    let discarded = self.pending.pop_front().unwrap();
                    self.remember((discarded.frame.kind, discarded.frame.frame_id));
                }
                self.pending.push_back(Assembly {
                    frame: Frame {
                        kind: packet.kind,
                        session_id: packet.session_id,
                        frame_id: packet.frame_id,
                        pts_us: packet.pts_us,
                        keyframe: packet.keyframe(),
                        data: vec![0; packet.frame_size],
                    },
                    first_seen_us: now_us,
                    last_progress_us: now_us,
                    present: vec![false; packet.fragment_count as usize],
                    received: 0,
                    parities: [None, None],
                });
                self.pending.len() - 1
            }
        };
        let assembly = &mut self.pending[index];
        if assembly.frame.data.len() != packet.frame_size
            || assembly.frame.pts_us != packet.pts_us
            || assembly.frame.keyframe != packet.keyframe()
        {
            return Err(ProtocolError::ConflictingMetadata);
        }
        if packet.parity() {
            let stripe = usize::from(packet.odd_parity());
            if assembly.parities[stripe].is_none() {
                assembly.parities[stripe] = Some(packet.payload.to_vec());
                assembly.last_progress_us = now_us;
            }
        } else {
            let fragment = packet.fragment_index as usize;
            if !assembly.present[fragment] {
                let start = fragment * PAYLOAD_SIZE;
                assembly.frame.data[start..start + packet.payload.len()]
                    .copy_from_slice(packet.payload);
                assembly.present[fragment] = true;
                assembly.received += 1;
                assembly.last_progress_us = now_us;
            }
        }
        assembly.recover();
        if assembly.received == assembly.present.len() {
            let frame = self.pending.remove(index).unwrap().frame;
            self.remember(identity);
            Ok(Some(frame))
        } else {
            Ok(None)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessUnit {
    pub data: Vec<u8>,
    pub keyframe: bool,
}

/// Splits an Annex B stream containing AUD NALs (type 35) at the next AUD.
/// FFmpeg must insert AUDs, e.g. AMF `-aud 1`. Start codes and HEVC headers may
/// cross any `push` boundary. Leading VPS/SPS/PPS/prefix SEI after a VCL NAL
/// also starts the next AU, retaining repeated headers with their keyframe even
/// when FFmpeg's `dump_extra` prepends them before its AUD.
#[derive(Default)]
pub struct HevcAccessUnitParser {
    buffered: Vec<u8>,
    scan: usize,
    has_vcl: bool,
    keyframe: bool,
    has_nal: bool,
}

impl HevcAccessUnitParser {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, input: &[u8]) -> Result<Vec<AccessUnit>, ProtocolError> {
        let mut out = Vec::new();
        // Bound temporary growth even if an external caller supplies huge input.
        for chunk in input.chunks(64 * 1024) {
            self.buffered.extend_from_slice(chunk);
            self.scan_nals(&mut out)?;
            if self.buffered.len() > MAX_FRAME_SIZE + 6 {
                return Err(ProtocolError::FrameTooLarge);
            }
        }
        Ok(out)
    }

    fn scan_nals(&mut self, out: &mut Vec<AccessUnit>) -> Result<(), ProtocolError> {
        loop {
            let Some((position, code_len)) = find_start_code(&self.buffered, self.scan) else {
                self.scan = self.scan.max(self.buffered.len().saturating_sub(3));
                return Ok(());
            };
            let header = position + code_len;
            if self.buffered.len() < header + 2 {
                self.scan = position;
                return Ok(());
            }
            // HEVC forbids the high header bit; nuh_temporal_id_plus1 != 0.
            if self.buffered[header] & 0x80 != 0 || self.buffered[header + 1] & 7 == 0 {
                return Err(ProtocolError::InvalidHevc);
            }
            let nal_type = (self.buffered[header] >> 1) & 0x3f;
            if matches!(nal_type, 32..=35 | 39) && self.has_vcl {
                if position > MAX_FRAME_SIZE {
                    return Err(ProtocolError::FrameTooLarge);
                }
                let remaining = self.buffered.split_off(position);
                let data = std::mem::replace(&mut self.buffered, remaining);
                out.push(AccessUnit {
                    data,
                    keyframe: self.keyframe,
                });
                self.scan = 0;
                self.has_vcl = false;
                self.keyframe = false;
                self.has_nal = false;
                continue;
            }
            self.has_nal = true;
            self.has_vcl |= nal_type <= 31;
            self.keyframe |= (16..=23).contains(&nal_type);
            self.scan = header + 2;
        }
    }

    /// Emit the final AU at clean EOF. Call only after all stdout has been read.
    pub fn finish(&mut self) -> Result<Vec<AccessUnit>, ProtocolError> {
        let mut out = Vec::new();
        self.scan_nals(&mut out)?;
        if self.buffered.is_empty() {
            return Ok(out);
        }
        if !self.has_nal || !self.has_vcl {
            return Err(ProtocolError::InvalidHevc);
        }
        if self.buffered.len() > MAX_FRAME_SIZE {
            return Err(ProtocolError::FrameTooLarge);
        }
        // A terminal start code with no complete two-byte header is truncated.
        if find_start_code(&self.buffered, self.scan).is_some() {
            return Err(ProtocolError::InvalidHevc);
        }
        out.push(AccessUnit {
            data: std::mem::take(&mut self.buffered),
            keyframe: self.keyframe,
        });
        self.scan = 0;
        self.has_vcl = false;
        self.keyframe = false;
        self.has_nal = false;
        Ok(out)
    }
}

fn find_start_code(data: &[u8], from: usize) -> Option<(usize, usize)> {
    let mut i = from;
    while i + 2 < data.len() {
        if data[i] == 0 && data[i + 1] == 0 {
            if data[i + 2] == 1 {
                return Some((i, 3));
            }
            if i + 3 < data.len() && data[i + 2] == 0 && data[i + 3] == 1 {
                return Some((i, 4));
            }
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(size: usize) -> Frame {
        Frame {
            kind: Kind::Video,
            session_id: 0x0123_4567_89ab_cdef,
            frame_id: 0x1020_3040,
            pts_us: 0x0102_0304_0506_0708,
            keyframe: true,
            data: (0..size)
                .map(|i| (i.wrapping_mul(17) % 251) as u8)
                .collect(),
        }
    }

    #[test]
    fn cross_language_header_fixture() {
        let mut source = frame(3);
        source.data = vec![0xaa, 0xbb, 0xcc];
        let packets = packetize(&source, false).unwrap();
        assert_eq!(packets.len(), 1);
        // This vector is also a fixture for the Java implementation.
        assert_eq!(
            packets[0],
            vec![
                0x4d, 0x53, 0x54, 0x31, 0x01, 0x01, 0x00, 0x01, 0x01, 0x23, 0x45, 0x67, 0x89, 0xab,
                0xcd, 0xef, 0x10, 0x20, 0x30, 0x40, 0x00, 0x00, 0x00, 0x01, 0x01, 0x02, 0x03, 0x04,
                0x05, 0x06, 0x07, 0x08, 0x00, 0x00, 0x00, 0x03, 0x00, 0x03, 0x00, 0x00, 0xaa, 0xbb,
                0xcc,
            ]
        );
        let packet = parse_packet(&packets[0]).unwrap();
        assert_eq!(packet.session_id, source.session_id);
        assert_eq!(packet.frame_id, source.frame_id);
        assert_eq!(packet.pts_us, source.pts_us);
        assert_eq!(packet.payload, source.data);
    }

    #[test]
    fn any_one_missing_fragment_is_recovered_even_when_last_is_short() {
        let source = frame(PAYLOAD_SIZE * 3 + 19);
        let packets = packetize(&source, true).unwrap();
        assert_eq!(packets.len(), 5);
        assert!(packets.iter().all(|p| p.len() <= DATAGRAM_SIZE));
        for missing in 0..4 {
            let mut assembler = Reassembler::new(source.session_id);
            let mut output = Vec::new();
            // Reverse order delivers parity first, then arbitrary data fragments.
            for (i, packet) in packets.iter().enumerate().rev() {
                if i != missing {
                    output.extend(assembler.push(packet, 0).unwrap());
                }
            }
            assert_eq!(output, vec![source.clone()], "missing fragment {missing}");
            // Delayed data and parity cannot create a duplicate frame.
            for packet in &packets {
                assert_eq!(assembler.push(packet, 1).unwrap(), None);
            }
            assert_eq!(assembler.pending_frames(), 0);
        }
    }

    #[test]
    fn burst_fec_repairs_opposite_stripes_and_preserves_the_legacy_packets() {
        let original = Frame {
            kind: Kind::Video,
            session_id: 1,
            frame_id: 42,
            pts_us: 24,
            keyframe: true,
            data: (0..PAYLOAD_SIZE * 5 + 7)
                .map(|n| (n * 67 % 251) as u8)
                .collect(),
        };
        let baseline = packetize(&original, true).unwrap();
        let mut packets = Vec::new();
        write_packets_with_burst_fec(&original, true, BurstFec::Keyframes, |p| {
            packets.push(p.to_vec());
            Ok(())
        })
        .unwrap();
        let count = baseline.len() - 1;
        assert_eq!(&packets[..baseline.len()], baseline);
        assert_eq!(packets.len(), baseline.len() + 1);
        assert!(parse_packet(&packets[count + 1]).unwrap().odd_parity());
        let mut invalid = packets[count + 1].clone();
        invalid[21] += 1;
        assert!(parse_packet(&invalid).is_err());
        for (omitted, success) in [
            (vec![0, 1], true),
            (vec![4, 5], true),
            (vec![1, count], true),
            (vec![0, count + 1], true),
            (vec![0, 2], false),
            (vec![0, 1, count], false),
            (vec![0, 1, count + 1], false),
        ] {
            for reversed in [false, true] {
                let mut rx = Reassembler::new(original.session_id);
                let mut actual = None;
                for i in 0..packets.len() {
                    let index = if reversed { packets.len() - 1 - i } else { i };
                    if omitted.contains(&index) {
                        continue;
                    }
                    if let Some(frame) = rx.push(&packets[index], i as u64).unwrap() {
                        assert!(actual.replace(frame).is_none());
                    }
                }
                assert_eq!(
                    actual,
                    success.then(|| original.clone()),
                    "{omitted:?}, reversed {reversed}"
                );
            }
        }

        for data in [vec![5; 7], vec![5; PAYLOAD_SIZE + 7]] {
            let f = Frame {
                keyframe: data.len() == 7,
                data,
                ..original.clone()
            };
            let mut n = 0;
            write_packets_with_burst_fec(&f, true, BurstFec::Keyframes, |_| {
                n += 1;
                Ok(())
            })
            .unwrap();
            assert_eq!(n, packetize(&f, true).unwrap().len());
        }
    }

    #[test]
    fn parity_only_recovers_single_fragment_frame() {
        let source = frame(17);
        let packets = packetize(&source, true).unwrap();
        let mut assembler = Reassembler::new(source.session_id);
        assert_eq!(assembler.push(&packets[1], 0).unwrap(), Some(source));
    }

    #[test]
    fn two_losses_do_not_invent_data() {
        let source = frame(PAYLOAD_SIZE * 3);
        let packets = packetize(&source, true).unwrap();
        let mut assembler = Reassembler::new(source.session_id);
        assert_eq!(assembler.push(&packets[0], 10).unwrap(), None);
        assert_eq!(assembler.push(&packets[3], 11).unwrap(), None);
        assert_eq!(assembler.expire(11 + FRAME_TIMEOUT_US), 1);
        assert_eq!(assembler.pending_frames(), 0);
    }

    #[test]
    fn pending_frames_have_hard_bounds() {
        let mut source = frame(PAYLOAD_SIZE + 1);
        let mut assembler = Reassembler::new(source.session_id);
        for id in 0..40 {
            source.frame_id = id;
            let packets = packetize(&source, false).unwrap();
            assert_eq!(assembler.push(&packets[0], 0).unwrap(), None);
            assert!(assembler.pending_frames() <= MAX_PENDING_FRAMES);
        }
        assert_eq!(assembler.pending_frames(), MAX_PENDING_FRAMES);
        assert_eq!(assembler.expire(FRAME_TIMEOUT_US), MAX_PENDING_FRAMES);
    }

    #[test]
    fn progressing_large_frame_survives_one_hundred_ms_serialization() {
        let source = frame(PAYLOAD_SIZE * 6);
        let packets = packetize(&source, false).unwrap();
        let mut assembler = Reassembler::new(source.session_id);
        for (index, packet) in packets.iter().enumerate() {
            let result = assembler.push(packet, index as u64 * 20_000).unwrap();
            if index + 1 == packets.len() {
                assert_eq!(result, Some(source.clone()));
            } else {
                assert_eq!(result, None);
            }
        }
    }

    #[test]
    fn hard_two_hundred_ms_age_cannot_be_extended_by_new_fragments() {
        let source = frame(PAYLOAD_SIZE * 20);
        let packets = packetize(&source, false).unwrap();
        let mut assembler = Reassembler::new(source.session_id);
        for (index, packet) in packets.iter().take(10).enumerate() {
            assert_eq!(assembler.push(packet, index as u64 * 20_000).unwrap(), None);
        }
        assert_eq!(assembler.expire(FRAME_MAX_AGE_US), 1);
        assert_eq!(assembler.pending_frames(), 0);
        // Remaining late fragments must not recreate a discarded assembly.
        assert_eq!(assembler.push(&packets[10], 200_001).unwrap(), None);
        assert_eq!(assembler.pending_frames(), 0);
    }

    #[test]
    fn duplicates_do_not_extend_idle_expiry_or_recreate_discarded_frame() {
        let source = frame(PAYLOAD_SIZE * 2);
        let packets = packetize(&source, true).unwrap();
        let mut assembler = Reassembler::new(source.session_id);
        assert_eq!(assembler.push(&packets[0], 0).unwrap(), None);
        assert_eq!(assembler.push(&packets[0], 20_000).unwrap(), None);
        assert_eq!(assembler.expire(FRAME_TIMEOUT_US), 1);
        for packet in &packets {
            assert_eq!(assembler.push(packet, 36_000).unwrap(), None);
        }
        assert_eq!(assembler.pending_frames(), 0);

        let mut assembler = Reassembler::new(source.session_id);
        // For three fragments parity alone cannot complete a frame.
        let source = frame(PAYLOAD_SIZE * 3);
        let packets = packetize(&source, true).unwrap();
        assert_eq!(assembler.push(&packets[3], 0).unwrap(), None);
        assert_eq!(assembler.push(&packets[3], 20_000).unwrap(), None);
        assert_eq!(assembler.expire(FRAME_TIMEOUT_US), 1);
    }

    #[test]
    fn duplicate_fragments_do_not_count_twice_and_metadata_must_match() {
        let source = frame(PAYLOAD_SIZE + 1);
        let packets = packetize(&source, false).unwrap();
        let mut assembler = Reassembler::new(source.session_id);
        assert_eq!(assembler.push(&packets[0], 0).unwrap(), None);
        assert_eq!(assembler.push(&packets[0], 1).unwrap(), None);
        let mut bad = packets[1].clone();
        bad[31] ^= 1;
        assert_eq!(
            assembler.push(&bad, 2),
            Err(ProtocolError::ConflictingMetadata)
        );
        assert_eq!(assembler.push(&packets[1], 3).unwrap(), Some(source));
    }

    #[test]
    fn reject_bad_session_before_allocating() {
        let source = frame(10);
        let packets = packetize(&source, false).unwrap();
        let mut assembler = Reassembler::new(source.session_id + 1);
        assert_eq!(
            assembler.push(&packets[0], 0),
            Err(ProtocolError::SessionMismatch)
        );
        assert_eq!(assembler.pending_frames(), 0);
    }

    #[test]
    fn reject_truncation_lengths_indices_flags_and_reserved_fields() {
        let source = frame(PAYLOAD_SIZE + 4);
        let good = packetize(&source, true).unwrap();
        for len in 0..good[0].len() {
            assert!(parse_packet(&good[0][..len]).is_err(), "truncated at {len}");
        }
        for (offset, value) in [
            (0, b'X'),
            (4, 2),
            (5, 3),
            (6, 0x80),
            (20, 0xff),
            (22, 0xff),
            (32, 0xff),
            (36, 0xff),
            (38, 1),
        ] {
            let mut bad = good[0].clone();
            bad[offset] = value;
            assert!(parse_packet(&bad).is_err(), "offset {offset}");
        }
        let mut bad_parity = good[2].clone();
        bad_parity[21] = 0;
        assert!(parse_packet(&bad_parity).is_err());
    }

    #[test]
    fn audio_is_one_pcm_packet_without_parity() {
        let mut source = frame(AUDIO_FRAME_SIZE);
        source.kind = Kind::Audio;
        source.keyframe = false;
        let packets = packetize(&source, true).unwrap();
        assert_eq!(packets.len(), 1);
        assert_eq!(packets[0].len(), 1000);
        let mut assembler = Reassembler::new(source.session_id);
        assert_eq!(
            assembler.push(&packets[0], 0).unwrap(),
            Some(source.clone())
        );
        source.keyframe = true;
        assert_eq!(packetize(&source, false), Err(ProtocolError::InvalidFlags));
        source.keyframe = false;
        source.data.pop();
        assert_eq!(packetize(&source, false), Err(ProtocolError::InvalidLength));
    }

    #[test]
    fn frame_id_wrap_does_not_affect_fragment_identity() {
        let mut source = frame(4);
        let mut assembler = Reassembler::new(source.session_id);
        for id in [u32::MAX, 0, 1] {
            source.frame_id = id;
            let packets = packetize(&source, false).unwrap();
            assert_eq!(
                assembler.push(&packets[0], 0).unwrap(),
                Some(source.clone())
            );
        }
    }

    fn nal(nal_type: u8, four_byte_code: bool, payload: &[u8]) -> Vec<u8> {
        let mut data = if four_byte_code {
            vec![0, 0, 0, 1]
        } else {
            vec![0, 0, 1]
        };
        data.extend_from_slice(&[nal_type << 1, 1]);
        data.extend_from_slice(payload);
        data
    }

    #[test]
    fn annex_b_all_chunk_boundaries_and_irap_detection() {
        let first = [
            nal(35, true, &[0x50]),
            nal(32, true, &[0x12, 0x34]),
            nal(33, false, &[0x22]),
            nal(34, false, &[0x33]),
            nal(19, false, &[0x44, 0x55]),
            nal(40, false, &[0x66]),
        ]
        .concat();
        let second = [nal(35, true, &[0x50]), nal(1, false, &[0x77, 0x88])].concat();
        let bytes = [first.clone(), second.clone()].concat();
        for chunk_size in 1..=bytes.len() {
            let mut parser = HevcAccessUnitParser::new();
            let mut out = Vec::new();
            for chunk in bytes.chunks(chunk_size) {
                out.extend(parser.push(chunk).unwrap());
            }
            out.extend(parser.finish().unwrap());
            assert_eq!(
                out,
                vec![
                    AccessUnit {
                        data: first.clone(),
                        keyframe: true
                    },
                    AccessUnit {
                        data: second.clone(),
                        keyframe: false
                    },
                ],
                "chunk size {chunk_size}"
            );
        }
    }

    #[test]
    fn repeated_headers_before_aud_stay_with_next_keyframe() {
        let first = [nal(35, true, &[0x50]), nal(1, false, &[0x77])].concat();
        let second = [
            nal(32, true, &[0x12]),
            nal(33, true, &[0x22]),
            nal(34, true, &[0x33]),
            nal(35, true, &[0x50]),
            nal(20, false, &[0x44]),
        ]
        .concat();
        let mut parser = HevcAccessUnitParser::new();
        let mut out = parser
            .push(&[first.clone(), second.clone()].concat())
            .unwrap();
        out.extend(parser.finish().unwrap());
        assert_eq!(
            out,
            vec![
                AccessUnit {
                    data: first,
                    keyframe: false
                },
                AccessUnit {
                    data: second,
                    keyframe: true
                },
            ]
        );
    }

    #[test]
    fn reject_unbounded_hevc_input_and_truncated_header() {
        let mut parser = HevcAccessUnitParser::new();
        let mut oversized = nal(19, true, &[1]);
        oversized.resize(MAX_FRAME_SIZE + 7, 0xff);
        assert_eq!(parser.push(&oversized), Err(ProtocolError::FrameTooLarge));

        let mut parser = HevcAccessUnitParser::new();
        assert!(parser.push(&nal(19, true, &[1])).unwrap().is_empty());
        parser.push(&[0, 0, 1, 38]).unwrap();
        assert_eq!(parser.finish(), Err(ProtocolError::InvalidHevc));

        let mut parser = HevcAccessUnitParser::new();
        assert_eq!(
            parser.push(&[0, 0, 1, 38, 0]),
            Err(ProtocolError::InvalidHevc)
        );
        let mut parser = HevcAccessUnitParser::new();
        parser.push(&[4, 5, 6]).unwrap();
        assert_eq!(parser.finish(), Err(ProtocolError::InvalidHevc));
    }

    #[test]
    fn callback_failure_stops_packet_generation() {
        let source = frame(PAYLOAD_SIZE * 3);
        let mut called = 0;
        let result = write_packets(&source, true, |_| {
            called += 1;
            Err(io::Error::other("socket closed"))
        });
        assert!(result.is_err());
        assert_eq!(called, 1);
    }
}
