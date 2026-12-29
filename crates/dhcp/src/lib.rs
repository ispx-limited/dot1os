//! The DHCP manager, in two processes: clients towards the providers and servers for the
//! networks at home. What they learn goes on the bus, and the network manager puts it to use.
//! So these two, which read what strangers send, need no rights at all.

mod client;
mod client6;
mod clients;
mod home6;
mod packet;
mod packet6;
pub mod server;

pub use clients::{defs, run};
use socket2::{Domain, Protocol, Socket, Type};
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6, UdpSocket};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

/// A packet, on the port of this row.
type Heard = (String, Vec<u8>);

/// A socket that hears and speaks on this port only. Without that, a server for the home
/// would answer the provider's network, and a computer in the home could answer our client.
/// It wakes up now and then, so that whoever reads it can see whether it should stop.
fn socket(port: &str, number: u16) -> io::Result<UdpSocket> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, None)?;
    socket.bind_device(Some(port.as_bytes()))?;
    socket.set_broadcast(true)?;
    socket.set_read_timeout(Some(Duration::from_secs(2)))?;
    socket.bind(&SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, number).into())?;
    Ok(socket.into())
}

/// The same for IPv6. `group` is one of multicast that it is in, for a server.
fn socket6(port: &str, number: u16, group: Option<Ipv6Addr>) -> io::Result<UdpSocket> {
    let socket = Socket::new(Domain::IPV6, Type::DGRAM, None)?;
    socket.set_only_v6(true)?;
    socket.bind_device(Some(port.as_bytes()))?;
    socket.set_read_timeout(Some(Duration::from_secs(2)))?;
    socket.bind(&SocketAddrV6::new(Ipv6Addr::UNSPECIFIED, number, 0, 0).into())?;
    if let Some(group) = group {
        let index = std::fs::read_to_string(format!("/sys/class/net/{port}/ifindex"))?;
        socket.join_multicast_v6(&group, index.trim().parse().map_err(|_| io::ErrorKind::InvalidData)?)?;
    }
    Ok(socket.into())
}

/// One for the messages of ICMPv6, with which a router says what there is. Whoever is further away than the
/// link cannot send or hear them, and that is what the 255 is for (RFC 4861, 6.1).
fn router_socket(port: &str) -> io::Result<UdpSocket> {
    let socket = Socket::new(Domain::IPV6, Type::RAW, Some(Protocol::ICMPV6))?;
    socket.bind_device(Some(port.as_bytes()))?;
    socket.set_read_timeout(Some(Duration::from_secs(2)))?;
    socket.set_multicast_hops_v6(255)?;
    socket.set_unicast_hops_v6(255)?;
    socket.set_multicast_loop_v6(false)?;
    Ok(socket.into())
}

/// A socket on a port, with a thread that hands on what it hears. It ends with this.
struct Ear {
    port: String,
    socket: UdpSocket,
    /// Gone when the ear is, and the thread sees that.
    _alive: Arc<()>,
}

impl Ear {
    /// `tell` is given each packet, and says whether anybody listens.
    fn open(port: &str, number: u16, tell: impl Fn(Vec<u8>, SocketAddr) -> bool + Send + 'static) -> io::Result<Ear> {
        Ear::on(port, socket(port, number)?, tell)
    }

    fn open6(
        port: &str,
        number: u16,
        group: Option<Ipv6Addr>,
        tell: impl Fn(Vec<u8>, SocketAddr) -> bool + Send + 'static,
    ) -> io::Result<Ear> {
        Ear::on(port, socket6(port, number, group)?, tell)
    }

    fn on(
        port: &str,
        socket: UdpSocket,
        tell: impl Fn(Vec<u8>, SocketAddr) -> bool + Send + 'static,
    ) -> io::Result<Ear> {
        let alive = Arc::new(());
        let (reader, watch) = (socket.try_clone()?, Arc::downgrade(&alive));
        thread::spawn(move || {
            let mut buffer = [0; 1500];
            while watch.strong_count() > 0 {
                match reader.recv_from(&mut buffer) {
                    Ok((length, from)) if tell(buffer[..length].to_vec(), from) => {}
                    Err(error) if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {}
                    // A port that is down for a moment gives an error for each try.
                    Err(_) => thread::sleep(Duration::from_millis(100)),
                    Ok(_) => return,
                }
            }
        });
        Ok(Ear { port: port.into(), socket, _alive: alive })
    }
}

/// Both sides of DHCP, for `make fuzz`. The first bytes are the number and the address that the
/// client waits for, or it would look no further.
#[cfg(fuzzing)]
pub fn fuzz(bytes: &[u8]) {
    let part = |from: usize, to: usize| bytes.get(from..to);
    if let (Some(id), Some(mac)) = (part(4, 8), part(28, 34)) {
        let id = u32::from_be_bytes(id.try_into().unwrap());
        let _ = packet::read(bytes, id, mac.try_into().unwrap(), None);
    }
    // The same for DHCPv6, from a provider and from home, and somebody at home who looks for a router.
    let mine = [0, 3, 0, 1, 2, 0xd1, 5, 0, 0, 1];
    if let Some(id) = part(1, 4) {
        let _ = packet6::read(bytes, u32::from_be_bytes([0, id[0], id[1], id[2]]), &mine, 1);
    }
    let _ = packet6::read_question(bytes, &mine);
    home6::fuzz(bytes);
    if let Some(request) = packet::read_request(bytes) {
        assert_eq!(packet::read_request(&packet::write_request(&request)).map(|same| same.kind), Some(request.kind));
    }
}
