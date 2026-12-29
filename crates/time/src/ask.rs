//! Asks one server. The port that the answer comes to is there for a moment, is another one each
//! time, and hears nobody but that server.

use crate::packet::{self, Answer, SIZE, Sample};
use dot1os_net::{Netlink, number};
use dot1os_sdk::random;
use socket2::{Domain, Socket, Type};
use std::io;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

/// How long one address has, and how many a name can have.
const WAIT: Duration = Duration::from_millis(1500);
const ADDRESSES: usize = 4;

#[derive(Debug, Clone, PartialEq)]
pub struct Source {
    /// A name or an address.
    pub name: String,
    pub number: u16,
    /// The port of the network that it is in, if it is a certain one.
    pub port: Option<String>,
    /// The row that names it. Otherwise a provider does.
    pub row: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Time(Sample),
    LessOften,
    Never,
    Nothing,
}

/// `built` is when this system was made. It cannot be earlier than that, so whoever says so is wrong.
pub fn ask(source: &Source, built: Duration) -> Outcome {
    let addresses = match source.name.parse::<IpAddr>() {
        Ok(address) => vec![SocketAddr::new(address, source.number)],
        Err(_) => (source.name.as_str(), source.number).to_socket_addrs().map(Iterator::collect).unwrap_or_default(),
    };
    // The first that says something. One without a way there is known at once.
    let asked = addresses.into_iter().take(ADDRESSES).map(|address| once(address, source.port.as_deref(), built));
    asked.filter_map(Result::ok).find(|outcome| *outcome != Outcome::Nothing).unwrap_or(Outcome::Nothing)
}

fn once(address: SocketAddr, port: Option<&str>, built: Duration) -> io::Result<Outcome> {
    let socket = Socket::new(Domain::for_address(address), Type::DGRAM, None)?;
    if let Some(port) = port {
        socket.bind_device(Some(port.as_bytes()))?;
    }
    socket.connect(&address.into())?;
    let socket = UdpSocket::from(socket);
    // Linux lends a port without an address the one of another port, and a provider would see one of the home.
    if let Some(port) = port
        && !has(port, socket.local_addr()?.ip())?
    {
        return Err(io::ErrorKind::AddrNotAvailable.into());
    }
    let secret = u64::from(random()?) << 32 | u64::from(random()?);
    let sent = Instant::now();
    socket.send(&packet::question(secret))?;
    // One more than there should be, so that one that is too long is seen to be.
    let mut buffer = [0; SIZE + 1];
    loop {
        let left = WAIT.checked_sub(sent.elapsed()).filter(|left| !left.is_zero()).ok_or(io::ErrorKind::TimedOut)?;
        socket.set_read_timeout(Some(left))?;
        let length = socket.recv(&mut buffer)?;
        let (took, clock) = (sent.elapsed(), dot1os_clock::read());
        match packet::read(&buffer[..length], secret) {
            Some(Answer::LessOften) => return Ok(Outcome::LessOften),
            Some(Answer::Never) => return Ok(Outcome::Never),
            Some(Answer::Time(stamps)) => {
                let sample = stamps.sample(clock, took).filter(|sample| is_after(built, clock, sample.offset));
                return Ok(sample.map_or(Outcome::Nothing, Outcome::Time));
            }
            // It may still come. Somebody else sent this.
            None => {}
        }
    }
}

fn has(port: &str, address: IpAddr) -> io::Result<bool> {
    let port = number(port)?;
    let kernel = Netlink::open()?;
    Ok(match address {
        IpAddr::V4(address) => kernel.addresses()?.iter().any(|(at, one, _)| (*at, *one) == (port, address)),
        IpAddr::V6(address) => kernel.addresses6()?.iter().any(|one| (one.port, one.address) == (port, address)),
    })
}

fn is_after(built: Duration, clock: Duration, offset: i64) -> bool {
    clock.as_nanos() as i128 + i128::from(offset) >= built.as_nanos() as i128
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packet::tests::answer;

    /// A server that says this for each question, one after the other.
    fn server(answers: impl FnOnce([u8; SIZE]) -> Vec<Vec<u8>> + Send + 'static) -> Source {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let number = socket.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let mut question = [0; SIZE];
            let (_, from) = socket.recv_from(&mut question).unwrap();
            for answer in answers(question) {
                socket.send_to(&answer, from).unwrap();
            }
        });
        Source { name: "127.0.0.1".into(), number, port: None, row: None }
    }

    fn right(question: [u8; SIZE], seconds: u64) -> Vec<u8> {
        let mut answer = answer(seconds);
        answer[24..32].copy_from_slice(&question[40..]);
        answer.to_vec()
    }

    #[test]
    fn who_guesses_is_not_heard_and_the_right_answer_still_is() {
        let now = dot1os_clock::read().as_secs();
        let server = server(move |question| {
            let long = [right(question, now), vec![0; 400]].concat();
            vec![Vec::new(), answer(now + 5000).to_vec(), long, right(question, now + 100)]
        });
        let Outcome::Time(sample) = ask(&server, Duration::ZERO) else { panic!("no time") };
        assert!((98..=100).contains(&(sample.offset / 1_000_000_000)), "{sample:?}");
    }

    /// 127.0.0.1 is on `lo` and on no other port.
    #[test]
    fn it_speaks_with_an_address_of_its_own_network() {
        assert!(has("lo", "127.0.0.1".parse().unwrap()).unwrap());
        assert!(!has("lo", "192.0.2.1".parse().unwrap()).unwrap());
        assert!(has("no-such-port", "127.0.0.1".parse().unwrap()).is_err());
    }

    #[test]
    fn it_is_never_earlier_than_when_this_was_built() {
        let now = dot1os_clock::read();
        let old = server(move |question| vec![right(question, now.as_secs() - 1000)]);
        assert_eq!(ask(&old, now), Outcome::Nothing);
        assert_eq!(ask(&Source { name: "not a name".into(), ..old }, now), Outcome::Nothing);
    }
}
