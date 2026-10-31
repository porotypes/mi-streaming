//! The stable NUT v3 subset used by our local FFmpeg pipe: one HEVC video
//! stream, no B frames, no side data. Packet lengths delimit access units, so
//! delivery never waits for the following frame's AUD (16.7 ms at 60 Hz).
//! This is intentionally not a general-purpose NUT demuxer. Unsupported input
//! fails closed; the network still carries the existing Annex-B MST1 payloads.
//! Format reference: https://ffmpeg.org/nut.html and its linked specification.

use crate::{AccessUnit, HevcAccessUnitParser, MAX_FRAME_SIZE, ProtocolError};

const ID: &[u8] = b"nut/multimedia container\0";
const MAIN: &[u8] = b"NM\x7a\x56\x1f\x5f\x04\xad";
const STREAM: &[u8] = b"NS\x11\x40\x5b\xf2\xf9\xdb";
const SYNC: &[u8] = b"NK\xe4\xad\xee\xca\x45\x69";
const INFO: &[u8] = b"NI\xab\x68\xb5\x96\xba\x78";
const INDEX: &[u8] = b"NX\xdd\x67\x2f\x23\xe6\x4e";
const MAX_HEADER: usize = 64 * 1024;
const KEY: u64 = 1;
const PTS: u64 = 8;
const STREAM_ID: u64 = 16;
const SIZE: u64 = 32;
const CHECKSUM: u64 = 64;
const RESERVED: u64 = 128;
const HEADER_IDX: u64 = 1024;
const MATCH_TIME: u64 = 2048;
const CODED: u64 = 4096;
const INVALID: u64 = 8192;
const SUPPORTED_FLAGS: u64 =
    KEY | PTS | STREAM_ID | SIZE | CHECKSUM | RESERVED | HEADER_IDX | MATCH_TIME | CODED;

#[derive(Clone, Copy, Default)]
struct Code {
    flags: u64,
    multiplier: usize,
    size: usize,
    reserved: usize,
    prefix: usize,
}

enum ParseError {
    More,
    Invalid,
    TooLarge,
}
type Parsed<T> = Result<T, ParseError>;

struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}
impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }
    fn take(&mut self, len: usize) -> Parsed<&'a [u8]> {
        let end = self.pos.checked_add(len).ok_or(ParseError::Invalid)?;
        let data = self.bytes.get(self.pos..end).ok_or(ParseError::More)?;
        self.pos = end;
        Ok(data)
    }
    fn v(&mut self) -> Parsed<u64> {
        let mut value = 0u64;
        for _ in 0..10 {
            let byte = self.take(1)?[0];
            value = value
                .checked_mul(128)
                .and_then(|v| v.checked_add((byte & 127) as u64))
                .ok_or(ParseError::Invalid)?;
            if byte < 128 {
                return Ok(value);
            }
        }
        Err(ParseError::Invalid)
    }
    fn bounded(&mut self, max: usize) -> Parsed<usize> {
        let value = self.v()?;
        if value > max as u64 {
            return Err(ParseError::Invalid);
        }
        Ok(value as usize)
    }
}

/// Incrementally extracts complete FFmpeg NUT packets with bounded memory.
pub struct NutAccessUnitParser {
    buffered: Vec<u8>,
    identified: bool,
    main: bool,
    stream: bool,
    codes: [Code; 256],
    prefixes: Vec<Vec<u8>>,
}

impl Default for NutAccessUnitParser {
    fn default() -> Self {
        Self {
            buffered: Vec::new(),
            identified: false,
            main: false,
            stream: false,
            codes: [Code {
                flags: INVALID,
                ..Code::default()
            }; 256],
            prefixes: vec![Vec::new()],
        }
    }
}

impl NutAccessUnitParser {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, input: &[u8]) -> Result<Vec<AccessUnit>, ProtocolError> {
        let mut output = Vec::new();
        for chunk in input.chunks(MAX_HEADER) {
            self.buffered.extend_from_slice(chunk);
            loop {
                match self.next() {
                    Ok((consumed, frame)) => {
                        self.buffered.drain(..consumed);
                        if let Some(frame) = frame {
                            output.push(frame);
                        }
                    }
                    Err(ParseError::More) => break,
                    Err(ParseError::Invalid) => return Err(ProtocolError::InvalidContainer),
                    Err(ParseError::TooLarge) => return Err(ProtocolError::FrameTooLarge),
                }
            }
            if self.buffered.len() > MAX_FRAME_SIZE + MAX_HEADER {
                return Err(ProtocolError::FrameTooLarge);
            }
        }
        Ok(output)
    }

    /// A packet is already delivered by push as soon as its last byte arrives.
    /// EOF only verifies that no partial packet/header remains.
    pub fn finish(&mut self) -> Result<Vec<AccessUnit>, ProtocolError> {
        if !self.stream || !self.buffered.is_empty() {
            return Err(ProtocolError::InvalidContainer);
        }
        Ok(Vec::new())
    }

    fn next(&mut self) -> Parsed<(usize, Option<AccessUnit>)> {
        if !self.identified {
            if self.buffered.len() < ID.len() {
                return Err(ParseError::More);
            }
            if !self.buffered.starts_with(ID) {
                return Err(ParseError::Invalid);
            }
            self.identified = true;
            return Ok((ID.len(), None));
        }
        let mut c = Cursor::new(&self.buffered);
        let first = c.take(1)?[0];
        if first == b'N' {
            c.take(7)?;
            let code = &self.buffered[..8];
            if ![MAIN, STREAM, SYNC, INFO, INDEX].contains(&code) {
                return Err(ParseError::Invalid);
            }
            let size = c.bounded(MAX_HEADER)?;
            if size < 4 {
                return Err(ParseError::Invalid);
            }
            if size > 4096 {
                c.take(4)?;
                if crc(&self.buffered[..c.pos]) != 0 {
                    return Err(ParseError::Invalid);
                }
            }
            let body = c.take(size)?;
            if crc(body) != 0 {
                return Err(ParseError::Invalid);
            }
            let consumed = c.pos;
            let payload = &body[..size - 4];
            if code == MAIN {
                let (codes, prefixes) = parse_main(payload).map_err(complete)?;
                self.codes = codes;
                self.prefixes = prefixes;
                self.main = true;
            } else if code == STREAM {
                if !self.main {
                    return Err(ParseError::Invalid);
                }
                parse_stream(payload).map_err(complete)?;
                self.stream = true;
            } else if !self.stream {
                return Err(ParseError::Invalid);
            }
            return Ok((consumed, None));
        }
        if !self.stream {
            return Err(ParseError::Invalid);
        }
        let code = self.codes[first as usize];
        let mut flags = code.flags;
        if flags & INVALID != 0 {
            return Err(ParseError::Invalid);
        }
        if flags & CODED != 0 {
            flags ^= c.v()?;
        }
        if flags & !SUPPORTED_FLAGS != 0 {
            return Err(ParseError::Invalid);
        }
        if flags & STREAM_ID != 0 && c.v()? != 0 {
            return Err(ParseError::Invalid);
        }
        if flags & PTS != 0 {
            c.v()?;
        }
        let mut size = code.size;
        if flags & SIZE != 0 {
            let msb = c.v()?;
            if msb > MAX_FRAME_SIZE as u64 {
                return Err(ParseError::TooLarge);
            }
            size = (msb as usize)
                .checked_mul(code.multiplier)
                .and_then(|v| v.checked_add(size))
                .ok_or(ParseError::TooLarge)?;
        }
        if size > MAX_FRAME_SIZE {
            return Err(ParseError::TooLarge);
        }
        if flags & MATCH_TIME != 0 {
            c.v()?;
        }
        let mut prefix = code.prefix;
        if flags & HEADER_IDX != 0 {
            prefix = c.bounded(127)?;
        }
        if prefix >= self.prefixes.len() {
            return Err(ParseError::Invalid);
        }
        if size > 4096 {
            prefix = 0;
        }
        let reserved = if flags & RESERVED != 0 {
            c.bounded(64)?
        } else {
            code.reserved
        };
        for _ in 0..reserved {
            c.v()?;
        }
        if flags & CHECKSUM != 0 {
            c.take(4)?;
            if crc(&self.buffered[..c.pos]) != 0 {
                return Err(ParseError::Invalid);
            }
        }
        let prefix = &self.prefixes[prefix];
        let wire_size = size.checked_sub(prefix.len()).ok_or(ParseError::Invalid)?;
        let bytes = c.take(wire_size)?;
        let consumed = c.pos;
        // The outer packet proves the AU boundary; finish is safe here, unlike
        // calling it on an arbitrary stdout read or an idle timeout.
        let mut hevc = HevcAccessUnitParser::new();
        let mut frames = hevc.push(prefix).map_err(|_| ParseError::Invalid)?;
        frames.extend(hevc.push(bytes).map_err(|_| ParseError::Invalid)?);
        frames.extend(hevc.finish().map_err(|_| ParseError::Invalid)?);
        if frames.len() != 1 || frames[0].keyframe != (flags & KEY != 0) {
            return Err(ParseError::Invalid);
        }
        Ok((consumed, frames.pop()))
    }
}

fn complete(error: ParseError) -> ParseError {
    match error {
        ParseError::More => ParseError::Invalid,
        other => other,
    }
}

fn parse_main(bytes: &[u8]) -> Parsed<([Code; 256], Vec<Vec<u8>>)> {
    let mut c = Cursor::new(bytes);
    if c.v()? != 3 || c.v()? != 1 {
        return Err(ParseError::Invalid);
    }
    c.bounded(65536)?; // max syncpoint distance
    if c.v()? != 1 || c.v()? == 0 || c.v()? == 0 {
        return Err(ParseError::Invalid);
    }
    let mut codes = [Code {
        flags: INVALID,
        ..Code::default()
    }; 256];
    let (mut multiplier, mut stream, mut prefix) = (1, 0, 0);
    let mut index = 0;
    while index < 256 {
        let flags = c.v()?;
        if flags & !(SUPPORTED_FLAGS | INVALID) != 0 {
            return Err(ParseError::Invalid);
        }
        let fields = c.bounded(64)?;
        if fields > 0 {
            c.v()?;
        } // signed PTS delta: timestamps are not forwarded
        if fields > 1 {
            multiplier = c.bounded(65535)?;
        }
        if fields > 2 {
            stream = c.bounded(0)?;
        }
        let size = if fields > 3 { c.bounded(65535)? } else { 0 };
        let reserved = if fields > 4 { c.bounded(64)? } else { 0 };
        let count = if fields > 5 {
            c.bounded(256)?
        } else {
            multiplier.checked_sub(size).ok_or(ParseError::Invalid)?
        };
        if fields > 6 {
            c.v()?;
        }
        if fields > 7 {
            prefix = c.bounded(127)?;
        }
        for _ in 8..fields {
            c.v()?;
        }
        let remaining = 256 - index - usize::from(index <= b'N' as usize);
        if count == 0
            || count > remaining
            || stream != 0
            || (multiplier == 0 && flags & INVALID == 0)
        {
            return Err(ParseError::Invalid);
        }
        for offset in 0..count {
            if index == b'N' as usize {
                index += 1;
            }
            codes[index] = Code {
                flags,
                multiplier,
                size: size + offset,
                reserved,
                prefix,
            };
            index += 1;
        }
    }
    let mut prefixes = vec![Vec::new()];
    if c.pos < bytes.len() {
        let count = c.bounded(127)?;
        let mut total = 0;
        for _ in 0..count {
            let length = c.bounded(255)?;
            total += length;
            if length == 0 || total > 1024 {
                return Err(ParseError::Invalid);
            }
            prefixes.push(c.take(length)?.to_vec());
        }
    }
    Ok((codes, prefixes))
}

fn parse_stream(bytes: &[u8]) -> Parsed<()> {
    let mut c = Cursor::new(bytes);
    if c.v()? != 0 || c.v()? != 0 || c.v()? != 4 || c.take(4)? != b"HEVC" {
        return Err(ParseError::Invalid);
    }
    if c.v()? != 0 || c.v()? >= 16 {
        return Err(ParseError::Invalid);
    }
    c.v()?; // max pts distance
    if c.v()? != 0 {
        return Err(ParseError::Invalid);
    } // decode delay / B frames
    c.v()?; // stream flags
    let extra = c.bounded(MAX_HEADER)?;
    c.take(extra)?;
    if c.v()? == 0 || c.v()? == 0 {
        return Err(ParseError::Invalid);
    }
    c.v()?;
    c.v()?;
    c.v()?; // SAR and colorspace
    Ok(())
}

// NUT CRC-32, polynomial 0x04c11db7, initial remainder zero, no final XOR.
fn crc(bytes: &[u8]) -> u32 {
    let mut value = 0u32;
    for &byte in bytes {
        value ^= (byte as u32) << 24;
        for _ in 0..8 {
            value = if value & 0x8000_0000 != 0 {
                (value << 1) ^ 0x04c1_1db7
            } else {
                value << 1
            };
        }
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(mut value: u64) -> Vec<u8> {
        let mut bytes = vec![(value & 127) as u8];
        value >>= 7;
        while value != 0 {
            bytes.push((value & 127) as u8 | 128);
            value >>= 7;
        }
        bytes.reverse();
        bytes
    }
    fn values(values: &[u64]) -> Vec<u8> {
        values.iter().flat_map(|&n| v(n)).collect()
    }
    fn packet(code: &[u8], body: &[u8]) -> Vec<u8> {
        let mut output = code.to_vec();
        output.extend(v(body.len() as u64 + 4));
        if body.len() + 4 > 4096 {
            output.extend(crc(&output).to_be_bytes());
        }
        output.extend(body);
        output.extend(crc(body).to_be_bytes());
        output
    }
    fn headers() -> Vec<u8> {
        let mut main = values(&[3, 1, 32767, 1, 1, 61440]);
        // Codes 0 / 1 / 2..255, with reserved 'N' excluded from the last run.
        for (flags, count) in [(INVALID, 1), (CODED, 1), (INVALID, 253)] {
            main.extend(values(&[flags, 6, 0, 1, 0, 0, 0, count]));
        }
        main.extend([1, 3, 0, 0, 1]); // one 3-byte elision prefix
        let mut stream = values(&[0, 0, 4]);
        stream.extend(b"HEVC");
        stream.extend(values(&[0, 14, 61440, 0, 0, 0, 1920, 1080, 1, 1, 0]));
        let mut output = ID.to_vec();
        output.extend(packet(MAIN, &main));
        output.extend(packet(STREAM, &stream));
        output
    }
    fn frame(prefix: bool, checksum: bool) -> (Vec<u8>, AccessUnit) {
        let data = vec![0, 0, 1, 70, 1, 0x10, 0, 0, 1, 38, 1, 0xab, 0xcd];
        let flags = KEY
            | SIZE
            | PTS
            | if prefix { HEADER_IDX } else { 0 }
            | if checksum { CHECKSUM } else { 0 };
        let mut output = vec![1];
        output.extend(values(&[flags, 0, data.len() as u64]));
        if prefix {
            output.push(1);
        }
        if checksum {
            output.extend(crc(&output).to_be_bytes());
        }
        output.extend(&data[if prefix { 3 } else { 0 }..]);
        (
            output,
            AccessUnit {
                data,
                keyframe: true,
            },
        )
    }

    #[test]
    fn emits_on_last_packet_byte_without_waiting_for_next_frame_or_eof() {
        for prefix in [false, true] {
            for checksum in [false, true] {
                let (frame, expected) = frame(prefix, checksum);
                let mut input = headers();
                input.extend(&frame);
                // Every possible stdout boundary, including one-byte reads.
                for split in 0..input.len() {
                    let mut parser = NutAccessUnitParser::new();
                    assert!(parser.push(&input[..split]).unwrap().is_empty());
                    assert_eq!(parser.push(&input[split..]).unwrap(), [expected.clone()]);
                    assert!(parser.finish().unwrap().is_empty());
                }
                let mut parser = NutAccessUnitParser::new();
                for &byte in &input[..input.len() - 1] {
                    assert!(parser.push(&[byte]).unwrap().is_empty());
                }
                assert_eq!(parser.push(&input[input.len() - 1..]).unwrap(), [expected]);
            }
        }
    }

    #[test]
    fn real_ffmpeg_amf_packets_preserve_every_byte_across_arbitrary_reads() {
        // Generated with FFmpeg 9 / hevc_amf from a 256x144 testsrc2 (3 frames).
        // ffprobe packet sizes: 4051, 2864, 4486; first payload ends at byte 4412.
        let bytes = include_bytes!("../tests/data/amf-three-frames.nut");
        for size in [1, 2, 3, 7, 63, 4096, 65536] {
            let mut parser = NutAccessUnitParser::new();
            let mut out = Vec::new();
            for chunk in bytes.chunks(size) {
                out.extend(parser.push(chunk).unwrap());
            }
            assert!(parser.finish().unwrap().is_empty());
            assert_eq!(
                out.iter().map(|a| a.data.len()).collect::<Vec<_>>(),
                [4051, 2864, 4486]
            );
            assert_eq!(
                out.iter().map(|a| a.keyframe).collect::<Vec<_>>(),
                [true, false, false]
            );
            assert_eq!(out[0].data, bytes[361..4412]);
        }
        let mut parser = NutAccessUnitParser::new();
        assert!(parser.push(&bytes[..4411]).unwrap().is_empty());
        assert_eq!(parser.push(&bytes[4411..4412]).unwrap().len(), 1);
    }

    #[test]
    fn repeated_headers_and_large_checked_headers_do_not_delay_frames() {
        let (frame, expected) = frame(false, true);
        let mut bytes = headers();
        bytes.extend(packet(INFO, &vec![0; 5000]));
        bytes.extend(&frame);
        bytes.extend(&headers()[ID.len()..]);
        bytes.extend(frame);
        let mut parser = NutAccessUnitParser::new();
        assert_eq!(parser.push(&bytes).unwrap(), [expected.clone(), expected]);
        assert!(parser.finish().unwrap().is_empty());
    }

    #[test]
    fn rejects_corrupt_headers_and_overflowing_or_oversized_packet_lengths() {
        let mut bytes = headers();
        bytes[ID.len() + 10] ^= 1;
        assert_eq!(
            NutAccessUnitParser::new().push(&bytes),
            Err(ProtocolError::InvalidContainer)
        );
        for suffix in [
            [MAIN, &v(MAX_HEADER as u64 + 1)].concat(),
            [MAIN, &[255; 10]].concat(),
            [b"NOT NUT!".as_slice(), &[0]].concat(),
        ] {
            let mut parser = NutAccessUnitParser::new();
            parser.push(&headers()).unwrap();
            assert_eq!(parser.push(&suffix), Err(ProtocolError::InvalidContainer));
        }
        let mut parser = NutAccessUnitParser::new();
        parser.push(&headers()).unwrap();
        let mut oversized = vec![1];
        oversized.extend(values(&[SIZE, MAX_FRAME_SIZE as u64 + 1]));
        assert_eq!(parser.push(&oversized), Err(ProtocolError::FrameTooLarge));
        let (mut frame, _) = frame(false, true);
        frame[4] ^= 1;
        let mut parser = NutAccessUnitParser::new();
        parser.push(&headers()).unwrap();
        assert_eq!(parser.push(&frame), Err(ProtocolError::InvalidContainer));
    }

    #[test]
    fn eof_rejects_partial_header_payload_and_non_hevc_packets() {
        let (frame, _) = frame(false, true);
        let mut bytes = headers();
        bytes.extend(&frame);
        let start = headers().len();
        for end in 0..bytes.len() {
            if end == start {
                continue;
            } // complete headers and no frames is valid at parser level
            let mut parser = NutAccessUnitParser::new();
            parser.push(&bytes[..end]).unwrap();
            assert!(parser.finish().is_err(), "truncated at {end}");
        }
        let mut invalid = vec![1];
        invalid.extend(values(&[SIZE, 4]));
        invalid.extend([1, 2, 3, 4]);
        let mut parser = NutAccessUnitParser::new();
        parser.push(&headers()).unwrap();
        assert_eq!(parser.push(&invalid), Err(ProtocolError::InvalidContainer));
    }
}
