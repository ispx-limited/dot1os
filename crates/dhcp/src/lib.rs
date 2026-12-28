//! The DHCP manager, in two processes: clients towards the providers and servers for the
//! networks at home. What they learn goes on the bus, and the network manager puts it to use.
//! So these two, which read what strangers send, need no rights at all.

mod client;
mod packet;
pub mod server;

pub use client::{defs, run};
use socket2::{Domain, Socket, Type};
use std::io::{self, Read};
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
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

/// A socket on a port, with a thread that hands on what it hears. It ends with this.
struct Ear {
    port: String,
    socket: UdpSocket,
    /// Gone when the ear is, and the thread sees that.
    _alive: Arc<()>,
}

impl Ear {
    /// `tell` is given each packet, and says whether anybody listens.
    fn open(port: &str, number: u16, tell: impl Fn(Vec<u8>) -> bool + Send + 'static) -> io::Result<Ear> {
        let socket = socket(port, number)?;
        let alive = Arc::new(());
        let (reader, watch) = (socket.try_clone()?, Arc::downgrade(&alive));
        thread::spawn(move || {
            let mut buffer = [0; 1500];
            while watch.strong_count() > 0 {
                match reader.recv_from(&mut buffer) {
                    Ok((length, _)) if tell(buffer[..length].to_vec()) => {}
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

fn random() -> io::Result<u32> {
    let mut bytes = [0; 4];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(u32::from_ne_bytes(bytes))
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
    if let Some(request) = packet::read_request(bytes) {
        assert_eq!(packet::read_request(&packet::write_request(&request)).map(|same| same.kind), Some(request.kind));
    }
}
