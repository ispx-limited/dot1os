//! An MQTT 3.1.1 client with what USP needs: connect, subscribe to one topic,
//! publish, and stay alive. Whether it is over TLS is in the address of the broker. If it is, nothing is said
//! before the broker has shown who it is.

use dot1os_tls::{Caller, Link, Papers};
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::thread;
use std::time::{Duration, Instant};

/// The largest packet accepted. Checked before memory is reserved.
const MAX_PACKET: usize = 256 * 1024;
const KEEP_ALIVE: Duration = Duration::from_secs(20);
const QUEUE: usize = 64;
/// Short, because an address is often known a moment before there is a way out, and such a try costs nothing.
const FIRST_PAUSE: Duration = Duration::from_millis(30);
/// The longest pause for this long after the network changed, while Linux has no way to the broker. Such a try costs
/// nothing and nobody hears it.
const WHILE_OFFLINE: Duration = Duration::from_millis(60);
const SOON: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    /// Its name or address, and its port, from `address`. The name is what its certificate has to be for.
    pub broker: String,
    /// For TLS. Without them the link is in the open.
    pub papers: Option<Papers>,
    pub client: String,
    pub username: String,
    pub password: String,
    /// Where the controllers send us records.
    pub inbox: String,
}

/// A record, and the topic that it goes to.
pub type Letter = (String, Vec<u8>);

pub enum Event {
    /// Connected and subscribed. Payloads sent here are published.
    Up(SyncSender<Letter>),
    Record(Vec<u8>),
    Down,
    /// Some time went by since the change with this number, which has to be proven.
    Time(u64),
    /// Periodic tick for `Device.BulkData.` reporting.
    BulkDataTick,
}

/// The connection to the broker. Its clones are the same one.
enum Line {
    Closed(Link),
    /// Anybody on the way can read it and write to it.
    Open(TcpStream),
}

impl Line {
    fn new(socket: TcpStream, broker: &str, caller: Option<&Caller>) -> io::Result<Line> {
        // The broker answers our pings, so silence for longer than this is a dead link.
        let (read_within, write_within) = (KEEP_ALIVE + Duration::from_secs(10), Duration::from_secs(5));
        let Some(caller) = caller else {
            socket.set_read_timeout(Some(read_within))?;
            socket.set_write_timeout(Some(write_within))?;
            return Ok(Line::Open(socket));
        };
        let mut link = Link::open(socket, name(broker), caller)?;
        (link.read_within, link.write_within) = (read_within, write_within);
        Ok(Line::Closed(link))
    }

    fn try_clone(&self) -> io::Result<Line> {
        Ok(match self {
            Line::Closed(link) => Line::Closed(link.clone()),
            Line::Open(socket) => Line::Open(socket.try_clone()?),
        })
    }

    fn is_outdated(&self) -> bool {
        matches!(self, Line::Closed(link) if link.is_outdated())
    }

    fn hang_up(&self) {
        match self {
            Line::Closed(link) => link.hang_up(),
            Line::Open(socket) => drop(socket.shutdown(Shutdown::Both)),
        }
    }
}

impl Read for Line {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        match self {
            Line::Closed(link) => link.read(into),
            Line::Open(socket) => socket.read(into),
        }
    }
}

impl Write for Line {
    fn write(&mut self, from: &[u8]) -> io::Result<usize> {
        match self {
            Line::Closed(link) => link.write(from),
            Line::Open(socket) => socket.write(from),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Keeps a connection until the other end of `wake` is gone. A word on it says that the network has changed, so that
/// a new try is worth making at once. The first try is after `wait`.
pub fn run(settings: Settings, wait: Duration, tell: impl Fn(Event) -> bool, wake: Receiver<()>) {
    let mut pause = FIRST_PAUSE;
    let mut woken = Instant::now();
    let mut said = String::new();
    // Made while there is no network yet, because it takes a while on a small processor.
    let make = || settings.papers.as_ref().map(Caller::new).transpose();
    let mut caller = make();
    if !wait.is_zero() && wake.recv_timeout(wait) == Err(RecvTimeoutError::Disconnected) {
        return;
    }
    loop {
        let done = match &caller {
            Ok(caller) => session(&settings, caller.as_ref(), &tell),
            Err(error) => Err(io::Error::new(error.kind(), error.to_string())),
        };
        if caller.is_err() {
            caller = make();
        }
        let is_offline = done.as_ref().is_err_and(|error| error.kind() == io::ErrorKind::NetworkUnreachable);
        match done {
            Ok(()) => {
                pause = FIRST_PAUSE;
                said.clear();
            }
            Err(error) => {
                // Once for each reason, because a serial port is slow and there are many tries at the start.
                let why = error.to_string();
                if why != said {
                    eprintln!("usp: {}: {why}, trying again", settings.broker);
                    said = why;
                }
            }
        }
        if !tell(Event::Down) {
            return;
        }
        // An address is told before the way out is there.
        if is_offline && woken.elapsed() < SOON {
            pause = pause.min(WHILE_OFFLINE);
        }
        pause = match wake.recv_timeout(pause) {
            Ok(()) => {
                woken = Instant::now();
                FIRST_PAUSE
            }
            Err(RecvTimeoutError::Timeout) => (pause * 2).min(Duration::from_secs(30)),
            Err(RecvTimeoutError::Disconnected) => return,
        };
        while wake.try_recv().is_ok() {}
    }
}

/// One connection. `Ok` means it was up and then ended.
fn session(settings: &Settings, caller: Option<&Caller>, tell: &impl Fn(Event) -> bool) -> io::Result<()> {
    let address = settings.broker.to_socket_addrs()?.next().ok_or(io::ErrorKind::NotFound)?;
    let socket = TcpStream::connect_timeout(&address, Duration::from_secs(5))?;
    socket.set_nodelay(true)?;
    let mut stream = Line::new(socket, &settings.broker, caller)?;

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

    let (queue, outbox) = sync_channel::<Letter>(QUEUE);
    let mut writer = stream.try_clone()?;
    thread::spawn(move || {
        let mut id = 0u16;
        loop {
            let packet = match outbox.recv_timeout(KEEP_ALIVE) {
                Ok((topic, payload)) => {
                    id = id.wrapping_add(1).max(1);
                    publish(&topic, id, &payload)
                }
                // The gateway knows the time now, and has to look at the certificate again.
                Err(RecvTimeoutError::Timeout) if writer.is_outdated() => break,
                Err(RecvTimeoutError::Timeout) => vec![0xc0, 0],
                Err(RecvTimeoutError::Disconnected) => break,
            };
            if writer.write_all(&packet).is_err() {
                break;
            }
        }
        writer.hang_up();
    });

    tell(Event::Up(queue));
    while let Ok((kind, body)) = read(&mut stream) {
        if kind & 0xf0 == 0x30
            && let Some(payload) = payload(kind, &body)
        {
            tell(Event::Record(payload.to_vec()));
        }
    }
    stream.hang_up();
    // The thread that writes may sleep for as long as nothing is sent. It ends once it is known that the link is down,
    // and nobody waits for it, because there may be another broker.
    Ok(())
}

/// Whether it is TLS, and the name and port: `mqtts://` is, `mqtt://` is not, and neither is one that does not
/// say. Without a port it is the usual one. Anything else is a mistake, and is not guessed at.
pub fn address(text: &str) -> Option<(bool, String)> {
    let (kind, broker) = text.split_once("://").unwrap_or(("mqtt", text));
    let (is_tls, port) = match kind.to_ascii_lowercase().as_str() {
        "mqtt" => (false, 1883),
        "mqtts" => (true, 8883),
        _ => return None,
    };
    let broker = broker.strip_suffix('/').unwrap_or(broker);
    if broker.is_empty() || broker.contains(['/', '@', ' ']) {
        return None;
    }
    // The colons in brackets are those of an address.
    let has_port = broker.rsplit(']').next().is_some_and(|rest| rest.contains(':'));
    Some((is_tls, if has_port { broker.into() } else { format!("{broker}:{port}") }))
}

/// The name in `name:port` or `[address]:port`.
fn name(broker: &str) -> &str {
    let name = broker.rsplit_once(':').map_or(broker, |(name, _)| name);
    name.strip_prefix('[').and_then(|name| name.strip_suffix(']')).unwrap_or(name)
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

    /// The password is not said to somebody who cannot show that they are the broker.
    #[test]
    fn a_broker_that_is_not_believed_hears_nothing() {
        use dot1os_tls::testing::Authority;
        let (ours, other) = (Authority::new("provider"), Authority::new("somebody"));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let broker = listener.local_addr().unwrap().to_string();
        let server = thread::spawn(move || {
            let (socket, _) = listener.accept().unwrap();
            other
                .paper(&["127.0.0.1"])
                .accept(socket)
                .map(|mut link| link.read(&mut [0; 100]).unwrap_or(0))
                .unwrap_or(0)
        });
        let text = || "secret".to_string();
        let caller = Caller::new(&ours.papers()).unwrap();
        let papers = None;
        let settings = Settings { broker, papers, client: text(), username: text(), password: text(), inbox: text() };
        let error = session(&settings, Some(&caller), &|_| panic!("nothing happened")).unwrap_err().to_string();
        assert!(error.contains("its certificate is not good"), "{error}");
        assert_eq!(server.join().unwrap(), 0);
    }

    #[test]
    fn it_can_be_in_the_open() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let broker = listener.local_addr().unwrap().to_string();
        let server = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            assert_eq!(read(&mut socket).unwrap().0, 0x10);
            socket.write_all(&[0x20, 2, 0, 0]).unwrap();
            assert_eq!(read(&mut socket).unwrap().0, 0x82);
            socket.write_all(&[0x90, 3, 0, 1, 0]).unwrap();
            let sent = read(&mut socket).unwrap();
            payload(sent.0, &sent.1).unwrap().to_vec()
        });
        let text = String::new;
        let settings =
            Settings { broker, papers: None, client: text(), username: text(), password: text(), inbox: text() };
        let up = |event| {
            if let Event::Up(queue) = event {
                queue.send(("there".into(), b"hello".to_vec())).unwrap();
            }
            true
        };
        session(&settings, None, &up).unwrap();
        assert_eq!(server.join().unwrap(), b"hello");
    }

    #[test]
    fn the_address_says_whether_it_is_tls() {
        let is = |text, is_tls, broker: &str| assert_eq!(address(text), Some((is_tls, broker.to_string())), "{text}");
        is("mqtts://a.example:8884", true, "a.example:8884");
        is("mqtts://a.example", true, "a.example:8883");
        is("mqtt://a.example/", false, "a.example:1883");
        is("a.example:1884", false, "a.example:1884");
        is("192.0.2.1", false, "192.0.2.1:1883");
        is("MQTTS://[2001:db8::1]", true, "[2001:db8::1]:8883");
        is("mqtt://[2001:db8::1]:1", false, "[2001:db8::1]:1");
        for wrong in
            ["", "mqtts://", "mqqts://a.example", "https://a.example", "mqtts://a.example/path", "mqtts://me@a.example"]
        {
            assert_eq!(address(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn the_name_is_what_comes_before_the_port() {
        for (broker, wanted) in
            [("a.example:8883", "a.example"), ("192.0.2.1:1", "192.0.2.1"), ("[2001:db8::1]:8883", "2001:db8::1")]
        {
            assert_eq!(name(broker), wanted);
        }
    }

    #[test]
    fn a_change_in_the_network_ends_the_wait() {
        // Nobody listens here, so each try fails at once and the waits get longer.
        let broker = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().to_string();
        let papers = Some(dot1os_tls::testing::Authority::new("provider").papers());
        let text = String::new;
        let settings = Settings { broker, papers, client: text(), username: text(), password: text(), inbox: text() };
        let (events, heard) = sync_channel(16);
        let (network, wake) = std::sync::mpsc::channel();
        thread::spawn(move || run(settings, Duration::ZERO, move |event| events.send(event).is_ok(), wake));
        let tries = |n| (0..n).for_each(|_| assert!(matches!(heard.recv().unwrap(), Event::Down)));
        // After 30, 60, 120, 240 and 480 ms the next wait is 960.
        tries(6);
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

#[cfg(fuzzing)]
pub fn fuzz(mut bytes: &[u8]) {
    while let Ok((kind, body)) = read(&mut bytes) {
        let _ = payload(kind, &body);
    }
}
