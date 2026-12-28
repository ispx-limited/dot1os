//! An MQTT 3.1.1 client with what USP needs: connect, subscribe to one topic,
//! publish, and stay alive.
//!
//! There is no TLS yet, so it is for a lab and not for a real network.

use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::thread;
use std::time::Duration;

/// The largest packet accepted. Checked before memory is reserved.
const MAX_PACKET: usize = 256 * 1024;
const KEEP_ALIVE: Duration = Duration::from_secs(20);
const QUEUE: usize = 64;
const FIRST_PAUSE: Duration = Duration::from_millis(100);

pub struct Settings {
    pub broker: String,
    pub client: String,
    pub username: String,
    pub password: String,
    /// Where the controller sends us records.
    pub inbox: String,
    /// Where we send ours.
    pub outbox: String,
}

pub enum Event {
    /// Connected and subscribed. Payloads sent here are published.
    Up(SyncSender<Vec<u8>>),
    Record(Vec<u8>),
    Down,
}

/// Keeps a connection for as long as the process runs. A word on `wake` says that
/// the network has changed, so that a new try is worth making at once.
pub fn run<T: From<Event>>(settings: Settings, events: SyncSender<T>, wake: Receiver<()>) {
    let mut pause = FIRST_PAUSE;
    loop {
        match session(&settings, &events) {
            Ok(()) => pause = FIRST_PAUSE,
            Err(error) => {
                eprintln!("usp: {}: {error}, trying again in {pause:?}", settings.broker);
            }
        }
        if events.send(Event::Down.into()).is_err() {
            return;
        }
        pause = match wake.recv_timeout(pause) {
            Ok(()) => FIRST_PAUSE,
            Err(_) => (pause * 2).min(Duration::from_secs(30)),
        };
        while wake.try_recv().is_ok() {}
    }
}

/// One connection. `Ok` means it was up and then ended.
fn session<T: From<Event>>(settings: &Settings, events: &SyncSender<T>) -> io::Result<()> {
    let address = settings.broker.to_socket_addrs()?.next().ok_or(io::ErrorKind::NotFound)?;
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(5))?;
    stream.set_nodelay(true)?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    // The broker answers our pings, so silence for longer than this is a dead link.
    stream.set_read_timeout(Some(KEEP_ALIVE + Duration::from_secs(10)))?;

    stream.write_all(&connect(settings))?;
    match read(&mut stream)? {
        (0x20, body) if body.get(1) == Some(&0) => {}
        (0x20, body) => return Err(refused(format!("the broker refused us, code {:?}", body.get(1)))),
        _ => return Err(refused("the broker did not answer the connect".into())),
    }
    stream.write_all(&subscribe(&settings.inbox))?;
    match read(&mut stream)? {
        (0x90, body) if body.get(2).is_some_and(|code| *code <= 2) => {}
        _ => return Err(refused(format!("the broker refused the topic {}", settings.inbox))),
    }

    let (queue, outbox) = sync_channel::<Vec<u8>>(QUEUE);
    let mut writer = stream.try_clone()?;
    let topic = settings.outbox.clone();
    let writing = thread::spawn(move || {
        let mut id = 0u16;
        loop {
            let packet = match outbox.recv_timeout(KEEP_ALIVE) {
                Ok(payload) => {
                    id = id.wrapping_add(1).max(1);
                    publish(&topic, id, &payload)
                }
                Err(RecvTimeoutError::Timeout) => vec![0xc0, 0],
                Err(RecvTimeoutError::Disconnected) => break,
            };
            if writer.write_all(&packet).is_err() {
                break;
            }
        }
        let _ = writer.shutdown(Shutdown::Both);
    });

    let _ = events.send(Event::Up(queue).into());
    while let Ok((kind, body)) = read(&mut stream) {
        if kind & 0xf0 == 0x30
            && let Some(payload) = payload(kind, &body)
        {
            let _ = events.send(Event::Record(payload.to_vec()).into());
        }
    }
    let _ = stream.shutdown(Shutdown::Both);
    let _ = events.send(Event::Down.into());
    let _ = writing.join();
    Ok(())
}

fn refused(why: String) -> io::Error {
    io::Error::new(io::ErrorKind::ConnectionRefused, why)
}

fn text(out: &mut Vec<u8>, value: &str) {
    let value = &value.as_bytes()[..value.len().min(u16::MAX.into())];
    out.extend_from_slice(&(value.len() as u16).to_be_bytes());
    out.extend_from_slice(value);
}

fn packet(kind: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![kind];
    let mut length = body.len();
    loop {
        let more = if length > 127 { 0x80 } else { 0 };
        out.push((length % 128) as u8 | more);
        length /= 128;
        if length == 0 {
            break;
        }
    }
    out.extend_from_slice(body);
    out
}

fn connect(settings: &Settings) -> Vec<u8> {
    let mut body = Vec::new();
    text(&mut body, "MQTT");
    body.push(4);
    let password = !settings.password.is_empty();
    // Clean session, a user name, and a password when there is one.
    body.push(0x02 | 0x80 | if password { 0x40 } else { 0 });
    body.extend_from_slice(&(KEEP_ALIVE.as_secs() as u16 * 2).to_be_bytes());
    text(&mut body, &settings.client);
    text(&mut body, &settings.username);
    if password {
        text(&mut body, &settings.password);
    }
    packet(0x10, &body)
}

fn subscribe(topic: &str) -> Vec<u8> {
    let mut body = vec![0, 1];
    text(&mut body, topic);
    body.push(0);
    packet(0x82, &body)
}

fn publish(topic: &str, id: u16, payload: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(payload.len() + topic.len() + 4);
    text(&mut body, topic);
    body.extend_from_slice(&id.to_be_bytes());
    body.extend_from_slice(payload);
    packet(0x32, &body)
}

fn read(from: &mut impl Read) -> io::Result<(u8, Vec<u8>)> {
    let mut byte = [0];
    from.read_exact(&mut byte)?;
    let kind = byte[0];
    let mut length = 0usize;
    for place in 0..4 {
        from.read_exact(&mut byte)?;
        length |= usize::from(byte[0] & 0x7f) << (7 * place);
        if byte[0] & 0x80 == 0 {
            if length > MAX_PACKET {
                break;
            }
            let mut body = vec![0; length];
            from.read_exact(&mut body)?;
            return Ok((kind, body));
        }
    }
    Err(io::Error::new(io::ErrorKind::InvalidData, "a packet is too large"))
}

/// What a PUBLISH carries, past its topic and packet number.
fn payload(kind: u8, body: &[u8]) -> Option<&[u8]> {
    let topic = usize::from(u16::from_be_bytes([*body.first()?, *body.get(1)?]));
    let number = if kind & 0x06 == 0 { 0 } else { 2 };
    body.get(2 + topic + number..)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_publish_can_be_read_back() {
        for size in [0, 1, 127, 128, 20_000] {
            let sent = publish("usp/x", 9, &vec![7; size]);
            let (kind, body) = read(&mut sent.as_slice()).unwrap();
            assert_eq!(payload(kind, &body).unwrap(), vec![7; size]);
        }
    }

    #[test]
    fn a_large_length_is_refused_before_reading_on() {
        assert!(read(&mut [0x30, 0xff, 0xff, 0xff, 0x7f].as_slice()).is_err());
        assert!(read(&mut [0x30, 0xff, 0xff, 0xff, 0xff, 0x01].as_slice()).is_err());
    }

    #[test]
    fn a_change_in_the_network_ends_the_wait() {
        enum Said {
            Down,
            Other,
        }
        impl From<Event> for Said {
            fn from(event: Event) -> Said {
                if matches!(event, Event::Down) { Said::Down } else { Said::Other }
            }
        }
        // Nobody listens here, so each try fails at once and the waits get longer.
        let broker = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().to_string();
        let text = String::new;
        let settings =
            Settings { broker, client: text(), username: text(), password: text(), inbox: text(), outbox: text() };
        let (events, heard) = sync_channel::<Said>(16);
        let (network, wake) = std::sync::mpsc::channel();
        thread::spawn(move || run(settings, events, wake));
        let tries = |n| (0..n).for_each(|_| assert!(matches!(heard.recv().unwrap(), Said::Down)));
        // After 0.1, 0.2 and 0.4 seconds the next wait is 0.8.
        tries(4);
        let asked = std::time::Instant::now();
        network.send(()).unwrap();
        tries(1);
        assert!(asked.elapsed() < Duration::from_millis(400), "{:?}", asked.elapsed());
    }

    #[test]
    fn any_bytes_are_safe_to_read() {
        crate::usp::noise(100_000, |bytes| {
            if let Ok((kind, body)) = read(&mut &*bytes) {
                let _ = payload(kind, &body);
            }
        });
    }
}
