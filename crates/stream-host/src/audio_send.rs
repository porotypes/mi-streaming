//! Optional sender isolation; never changes the blocking video socket.
use std::{
    io,
    net::{SocketAddr, UdpSocket},
    time::{Duration, Instant},
};

// Only one local refusal in any 100 ms is considered isolated. Even an
// alternating success/refusal sequence cannot silently starve the stream.
const ISOLATED_FOR: Duration = Duration::from_millis(100);

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Sent,
    DroppedLocalBusy,
}

#[derive(Default)]
struct BusyBudget {
    previous_drop: Option<Instant>,
}
impl BusyBudget {
    fn submit(
        &mut self,
        now: Instant,
        packet: &[u8],
        send: impl FnOnce(&[u8]) -> io::Result<usize>,
    ) -> io::Result<Outcome> {
        match send(packet) {
            Ok(n) if n == packet.len() => Ok(Outcome::Sent),
            Ok(_) => Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "Partial audio UDP send",
            )),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                if self
                    .previous_drop
                    .is_some_and(|last| now.saturating_duration_since(last) < ISOLATED_FOR)
                {
                    return Err(error);
                }
                self.previous_drop = Some(now);
                Ok(Outcome::DroppedLocalBusy)
            }
            Err(error) => Err(error),
        }
    }
}

pub struct IsolatedAudio {
    socket: UdpSocket,
    budget: BusyBudget,
}
impl IsolatedAudio {
    pub fn open(mut control_local: SocketAddr, destination: SocketAddr) -> io::Result<Self> {
        // The stock TV checks the UDP sender IP against the TCP peer. A new
        // source port is harmless; changing the source IP would reject audio.
        control_local.set_port(0);
        let socket = UdpSocket::bind(control_local)?;
        socket.connect(destination)?;
        socket.set_nonblocking(true)?;
        Ok(Self {
            socket,
            budget: BusyBudget::default(),
        })
    }

    pub fn send(&mut self, packet: &[u8]) -> io::Result<Outcome> {
        self.budget
            .submit(Instant::now(), packet, |bytes| self.socket.send(bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use stream_protocol::{Frame, Kind, write_packets};

    #[cfg(windows)]
    #[test]
    fn winsock_only_accepts_would_block_not_timeout_or_no_buffers() {
        let now = Instant::now();
        let mut budget = BusyBudget::default();
        for raw in [10055, 10060, 10065] {
            // WSAENOBUFS, WSAETIMEDOUT, WSAEHOSTUNREACH
            let error = budget
                .submit(now, b"pcm", |_| Err(io::Error::from_raw_os_error(raw)))
                .unwrap_err();
            assert_eq!(error.raw_os_error(), Some(raw));
        }
        assert_eq!(
            budget
                .submit(now, b"pcm", |_| Err(io::Error::from_raw_os_error(10035)))
                .unwrap(),
            Outcome::DroppedLocalBusy // WSAEWOULDBLOCK
        );
    }

    #[test]
    fn exactly_one_attempt_and_only_local_would_block_can_be_ignored() {
        let now = Instant::now();
        let mut budget = BusyBudget::default();
        let packet = [1, 2, 3];
        for kind in [
            io::ErrorKind::ConnectionReset,
            io::ErrorKind::NetworkUnreachable,
            io::ErrorKind::TimedOut,
            io::ErrorKind::Interrupted,
        ] {
            assert_eq!(
                budget
                    .submit(now, &packet, |_| Err(kind.into()))
                    .unwrap_err()
                    .kind(),
                kind
            );
        }
        assert_eq!(
            budget.submit(now, &packet, |_| Ok(1)).unwrap_err().kind(),
            io::ErrorKind::WriteZero
        );
        let mut attempts = 0;
        let mut busy = |bytes: &[u8]| {
            attempts += 1;
            assert_eq!(bytes, packet);
            Err(io::ErrorKind::WouldBlock.into())
        };
        assert_eq!(
            budget.submit(now, &packet, &mut busy).unwrap(),
            Outcome::DroppedLocalBusy
        );
        assert_eq!(
            budget
                .submit(now + Duration::from_millis(5), &packet, |p| Ok(p.len()))
                .unwrap(),
            Outcome::Sent
        );
        assert_eq!(
            budget
                .submit(now + Duration::from_millis(99), &packet, &mut busy)
                .unwrap_err()
                .kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(
            budget
                .submit(now + ISOLATED_FOR, &packet, &mut busy)
                .unwrap(),
            Outcome::DroppedLocalBusy
        );
        assert_eq!(attempts, 3);
    }

    #[test]
    fn loopback_two_ports_same_ip_preserves_audio_bytes_and_sequence_wrap_hole() {
        let receiver = UdpSocket::bind("127.0.0.1:0").unwrap();
        receiver
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let dest = receiver.local_addr().unwrap();
        let video = UdpSocket::bind("127.0.0.1:0").unwrap();
        let mut audio = IsolatedAudio::open(video.local_addr().unwrap(), dest).unwrap();
        let now = Instant::now();
        let mut expected = Vec::new();
        for (index, id) in [u32::MAX - 1, u32::MAX, 0, 1].into_iter().enumerate() {
            let frame = Frame {
                kind: Kind::Audio,
                session_id: 17,
                frame_id: id,
                pts_us: index as u64 * 5000,
                keyframe: false,
                data: vec![index as u8; crate::audio::PACKET_BYTES],
            };
            write_packets(&frame, false, |packet| {
                if id == u32::MAX {
                    assert_eq!(
                        audio
                            .budget
                            .submit(now, packet, |_| Err(io::ErrorKind::WouldBlock.into()))?,
                        Outcome::DroppedLocalBusy
                    );
                } else {
                    assert_eq!(audio.send(packet)?, Outcome::Sent);
                    expected.push(packet.to_vec());
                }
                Ok(())
            })
            .unwrap();
        }
        let primary_addr = video.local_addr().unwrap();
        let audio_addr = audio.socket.local_addr().unwrap();
        assert_ne!(primary_addr.port(), audio_addr.port());
        assert_eq!(primary_addr.ip(), audio_addr.ip());
        video.send_to(b"unrelated sender", dest).unwrap();
        let mut buffer = [0; 1200];
        let mut heard = Vec::new();
        let mut other = false;
        for _ in 0..4 {
            let (n, source) = receiver.recv_from(&mut buffer).unwrap();
            if source == audio_addr {
                heard.push(buffer[..n].to_vec());
            } else {
                assert_eq!(source, primary_addr);
                assert_eq!(&buffer[..n], b"unrelated sender");
                other = true;
            }
        }
        assert_eq!(heard, expected);
        assert!(other);
        assert_eq!(
            heard
                .iter()
                .map(|p| u32::from_be_bytes(p[16..20].try_into().unwrap()))
                .collect::<Vec<_>>(),
            vec![u32::MAX - 1, 0, 1]
        );
        assert_eq!(
            u64::from_be_bytes(heard[1][24..32].try_into().unwrap()),
            10_000
        );
    }
}
