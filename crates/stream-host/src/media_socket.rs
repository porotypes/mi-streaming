//! The TV accepts media only from the IP used by the authenticated control socket.
use anyhow::{Context, Result, ensure};
use std::net::{SocketAddr, UdpSocket};

pub fn connect(
    control_local: SocketAddr,
    control_peer: SocketAddr,
    port: u16,
) -> Result<UdpSocket> {
    let (local, destination) = endpoints(control_local, control_peer, port)?;
    let udp =
        UdpSocket::bind(local).context("Bind media UDP to the PC's control connection address")?;
    udp.connect(destination)
        .context("Connect media UDP to the TV from the PC's control connection address")?;
    Ok(udp)
}

fn endpoints(
    control_local: SocketAddr,
    control_peer: SocketAddr,
    port: u16,
) -> Result<(SocketAddr, SocketAddr)> {
    // A dual-stack listener may return an IPv4-mapped pair; use an IPv4
    // UDP socket so its behavior does not depend on the OS's IPV6_V6ONLY default.
    fn native(addr: SocketAddr) -> SocketAddr {
        match addr {
            SocketAddr::V6(v6) => v6
                .ip()
                .to_ipv4_mapped()
                .map_or(addr, |ip| SocketAddr::new(ip.into(), v6.port())),
            _ => addr,
        }
    }
    let mut local = native(control_local);
    let mut destination = native(control_peer);
    ensure!(
        !local.ip().is_unspecified()
            && !destination.ip().is_unspecified()
            && local.is_ipv4() == destination.is_ipv4(),
        "Invalid control connection endpoints for media UDP"
    );
    // Only ports change on native IPv6: keep the scope of link-local addresses.
    local.set_port(0);
    destination.set_port(port);
    Ok((local, destination))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        net::{SocketAddrV6, TcpListener, TcpStream},
        time::Duration,
    };

    #[test]
    fn media_endpoints_keep_native_ipv6_scope_and_convert_mapped_ipv4() {
        let local = SocketAddrV6::new("fe80::11".parse().unwrap(), 47990, 0, 7);
        let remote = SocketAddrV6::new("fe80::12".parse().unwrap(), 12300, 0, 7);
        let (a, b) = endpoints(local.into(), remote.into(), 47992).unwrap();
        assert_eq!(a, "[fe80::11%7]:0".parse().unwrap());
        assert_eq!(b, "[fe80::12%7]:47992".parse().unwrap());

        let (a, b) = endpoints(
            "[::ffff:127.0.0.2]:47990".parse().unwrap(),
            "[::ffff:127.0.0.1]:12300".parse().unwrap(),
            47992,
        )
        .unwrap();
        assert_eq!(a, "127.0.0.2:0".parse().unwrap());
        assert_eq!(b, "127.0.0.1:47992".parse().unwrap());
    }

    #[test]
    fn media_never_falls_back_to_a_wildcard_or_other_family() {
        for (source, dest) in [
            ("0.0.0.0:47990", "127.0.0.1:12000"),
            ("[::]:47990", "[::1]:12000"),
            ("127.0.0.1:47990", "[::1]:12000"),
            ("[::1]:47990", "[::ffff:0.0.0.0]:12000"),
        ] {
            let error = connect(source.parse().unwrap(), dest.parse().unwrap(), 47992).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("Invalid control connection endpoints")
            );
        }
    }

    fn assert_media_source(local_target: &str, wildcard: &str, receiver_addr: &str) {
        let listener = TcpListener::bind(wildcard).unwrap();
        let port = listener.local_addr().unwrap().port();
        let tv = TcpStream::connect((local_target, port)).unwrap();
        let (control, peer) = listener.accept().unwrap();
        assert_eq!(tv.peer_addr().unwrap(), control.local_addr().unwrap());

        let receiver = UdpSocket::bind(receiver_addr).unwrap();
        receiver
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let udp = connect(
            control.local_addr().unwrap(),
            peer,
            receiver.local_addr().unwrap().port(),
        )
        .unwrap();
        udp.send(b"media").unwrap();
        let mut bytes = [0; 16];
        let (n, from) = receiver.recv_from(&mut bytes).unwrap();
        assert_eq!(&bytes[..n], b"media");
        assert_eq!(from.ip(), tv.peer_addr().unwrap().ip());
        assert_eq!(udp.local_addr().unwrap(), from);
        assert_eq!(udp.peer_addr().unwrap(), receiver.local_addr().unwrap());
    }

    #[test]
    fn same_ip_listener_still_delivers_media_to_the_advertised_port() {
        assert_media_source("127.0.0.1", "0.0.0.0:0", "127.0.0.1:0");
    }

    #[cfg(target_os = "linux")] // Other platforms may not assign the full 127/8 range.
    #[test]
    fn wildcard_tcp_listener_keeps_its_accepted_secondary_ip_for_media() {
        assert_media_source("127.0.0.2", "0.0.0.0:0", "127.0.0.1:0");
    }
}
