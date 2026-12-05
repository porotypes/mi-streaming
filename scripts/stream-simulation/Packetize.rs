// Uses the production Annex B parser and the host's actual UDP packetizer.
use std::{
    env, fs,
    io::{self, BufWriter, Write},
};
use stream_protocol::{BurstFec, Frame, HevcAccessUnitParser, Kind, write_packets_with_burst_fec};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let input = env::args().nth(1).ok_or("HEVC input required")?;
    let mode = match env::args().nth(2).as_deref() {
        Some("baseline") => BurstFec::Off,
        Some("burst") => BurstFec::Keyframes,
        Some("video") => BurstFec::Video,
        _ => return Err("baseline, burst or video required".into()),
    };
    let mut parser = HevcAccessUnitParser::new();
    let mut frames = parser.push(&fs::read(input)?)?;
    frames.extend(parser.finish()?);
    let mut out = BufWriter::new(io::stdout().lock());
    for (i, au) in frames.into_iter().enumerate() {
        let frame = Frame {
            kind: Kind::Video,
            session_id: 0xaabbccddeeff0011,
            frame_id: i as u32,
            pts_us: i as u64 * 1_000_000 / 60,
            keyframe: au.keyframe,
            data: au.data,
        };
        write_packets_with_burst_fec(&frame, true, mode, |packet| {
            out.write_all(&(packet.len() as u16).to_be_bytes())?;
            out.write_all(packet)
        })?;
    }
    Ok(())
}
