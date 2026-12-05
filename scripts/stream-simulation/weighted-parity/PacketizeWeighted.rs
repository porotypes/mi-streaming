// Lab only: production MST1 framing + an isolated second parity equation.
use std::{
    env, fs, hint::black_box,
    io::{self, BufWriter, Write},
    time::Instant,
};
use stream_protocol::{
    BurstFec, DATAGRAM_SIZE, FLAG_PARITY, Frame, HEADER_SIZE, HevcAccessUnitParser, Kind,
    PAYLOAD_SIZE, write_packets_with_burst_fec,
};

const LANES: usize = PAYLOAD_SIZE / 8;
const LOW: u64 = 0x0001_0001_0001_0001;
const MASK: u64 = 0x7fff_7fff_7fff_7fff;
fn accumulate(q: &mut [u64; LANES], fragment: &[u8]) {
    let mut words = fragment.chunks_exact(8);
    let n = words.len();
    for (value, bytes) in q.iter_mut().zip(&mut words) {
        *value = ((*value & MASK) << 1)
            ^ (((*value >> 15) & LOW) * 0x100b)
            ^ u64::from_be_bytes(bytes.try_into().unwrap());
    }
    let tail = words.remainder();
    for value in &mut q[n..] {
        *value = ((*value & MASK) << 1) ^ (((*value >> 15) & LOW) * 0x100b);
    }
    if !tail.is_empty() {
        let mut word = [0; 8];
        word[..tail.len()].copy_from_slice(tail);
        q[n] ^= u64::from_be_bytes(word);
    }
}

fn send(
    frame: &Frame,
    weighted: bool,
    mut output: impl FnMut(&[u8]) -> io::Result<()>,
) -> io::Result<()> {
    if !weighted || !frame.keyframe || frame.data.len() <= PAYLOAD_SIZE {
        return write_packets_with_burst_fec(frame, true, BurstFec::Keyframes, output);
    }
    let mut q = [0; LANES];
    write_packets_with_burst_fec(frame, true, BurstFec::Off, |datagram| {
        output(datagram)?;
        if u16::from_be_bytes(datagram[6..8].try_into().unwrap()) & FLAG_PARITY == 0 {
            accumulate(&mut q, &datagram[HEADER_SIZE..]);
        } else {
            let mut extra = [0; DATAGRAM_SIZE];
            extra[..HEADER_SIZE].copy_from_slice(&datagram[..HEADER_SIZE]);
            let count = u16::from_be_bytes(extra[22..24].try_into().unwrap());
            extra[20..22].copy_from_slice(&(count + 2).to_be_bytes());
            for (bytes, word) in extra[HEADER_SIZE..].chunks_exact_mut(8).zip(q) {
                bytes.copy_from_slice(&word.to_be_bytes());
            }
            output(&extra)?;
        }
        Ok(())
    })
}

fn synthetic(size: usize) -> Frame {
    Frame {
        kind: Kind::Video, session_id: 0xaabbccddeeff0011, frame_id: 0, pts_us: 0, keyframe: true,
        data: (0..size).map(|i| ((i * 31) ^ (i / 13)) as u8).collect(),
    }
}

fn timed(size: usize) -> io::Result<()> {
    let frame = synthetic(size);
    let mut results = [Vec::with_capacity(400), Vec::with_capacity(400)];
    for run in 0..500 {
        for mode in [run % 2, 1 - run % 2] {
            let start = Instant::now();
            send(&frame, mode == 1, |d| {
                black_box(d);
                Ok(())
            })?;
            if run >= 100 {
                results[mode].push(start.elapsed().as_nanos());
            }
        }
    }
    for (mode, ns) in results.iter_mut().enumerate() {
        ns.sort_unstable();
        println!("{size},{mode},{},{},{}", ns[199], ns[379], ns[395]);
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = env::args().collect();
    if args.len() == 2 && args[1] == "bench" {
        for size in [24_001, 485_145, 4_194_304] {
            timed(size)?;
        }
        return Ok(());
    }
    let raw = args.get(1).is_some_and(|v| v == "synthetic");
    let weighted = match args.get(if raw { 3 } else { 2 }).map(String::as_str) {
        Some("weighted") => true,
        Some("odd") => false,
        _ => return Err("usage: packetize-weighted INPUT.hevc {odd|weighted} | bench".into()),
    };
    let mut out = BufWriter::new(io::stdout().lock());
    let mut dump = |frame: &Frame| send(frame, weighted, |packet| {
        out.write_all(&(packet.len() as u16).to_be_bytes())?;
        out.write_all(packet)
    });
    if raw {
        let size = args[2].parse::<usize>()?;
        if !(2 * PAYLOAD_SIZE..=stream_protocol::MAX_FRAME_SIZE).contains(&size) {
            return Err("synthetic size out of range".into());
        }
        dump(&synthetic(size))?;
        out.flush()?;
        return Ok(());
    }
    let input = args.get(1).ok_or("missing HEVC input")?;
    let mut parser = HevcAccessUnitParser::new();
    let mut units = parser.push(&fs::read(input)?)?;
    units.extend(parser.finish()?);
    for (i, au) in units.into_iter().enumerate() {
        let frame = Frame {
            kind: Kind::Video, session_id: 0xaabbccddeeff0011, frame_id: i as u32,
            pts_us: i as u64 * 1_000_000 / 60, keyframe: au.keyframe, data: au.data,
        };
        dump(&frame)?;
    }
    out.flush()?;
    Ok(())
}
