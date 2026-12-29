//! Gets a file over HTTP or HTTPS and writes it to the standard output. It is a process of its own without any rights,
//! because it reads what strangers send. Whoever started it believes nothing of it before the signature is checked.

use dot1os_tls::{Authorities, Caller, Link, Papers};
use openssl::base64::encode_block;
use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::time::Duration;

pub const URL: &str = "FETCH_URL";
pub const LOGIN: &str = "FETCH_LOGIN";
pub const AUTHORITY: &str = "DOT1OS_USP_AUTHORITY";
/// A server that is silent for this long is not there any more.
const PATIENCE: Duration = Duration::from_secs(20);
const LARGEST_HEAD: usize = 16 * 1024;
const MOST_MOVES: usize = 5;

#[derive(Debug, Clone, PartialEq)]
struct Address {
    is_tls: bool,
    host: String,
    port: u16,
    path: String,
}

fn wrong(why: impl Into<String>) -> io::Error {
    io::Error::other(why.into())
}

fn address(url: &str) -> Option<Address> {
    if !url.bytes().all(|byte| byte.is_ascii_graphic()) {
        return None;
    }
    let (kind, rest) = url.split_once("://")?;
    let is_tls = match kind.to_ascii_lowercase().as_str() {
        "https" => true,
        "http" => false,
        _ => return None,
    };
    let rest = rest.split('#').next()?;
    let at = rest.find(['/', '?']).unwrap_or(rest.len());
    let (place, path) = rest.split_at(at);
    // The colons in brackets are those of an address.
    let (host, port) = match place.rsplit_once(':') {
        Some((host, port)) if !port.contains(']') => (host, port.parse().ok()?),
        _ => (place, if is_tls { 443 } else { 80 }),
    };
    if host.is_empty() || host.contains('@') {
        return None;
    }
    let path = if path.starts_with('/') { path.into() } else { format!("/{path}") };
    Some(Address { is_tls, host: host.into(), port, path })
}

/// What a server says before the file.
#[derive(Debug, PartialEq)]
struct Head {
    status: u16,
    length: Option<u64>,
    moved_to: Option<String>,
}

fn head(text: &str) -> Option<Head> {
    let mut lines = text.lines();
    let mut first = lines.next()?.split(' ');
    let status = first.next().filter(|kind| kind.starts_with("HTTP/1.")).and_then(|_| first.next()?.parse().ok())?;
    let (mut length, mut moved_to) = (None, None);
    for (name, value) in lines.filter_map(|line| line.split_once(':')) {
        match name.to_ascii_lowercase().as_str() {
            "content-length" => length = Some(value.trim().parse().ok()?),
            "location" => moved_to = Some(value.trim().to_string()),
            // It is not allowed towards somebody who speaks HTTP/1.0.
            "transfer-encoding" => return None,
            _ => {}
        }
    }
    Some(Head { status, length, moved_to })
}

trait Wire: Read + Write {}
impl<T: Read + Write> Wire for T {}

fn call(to: &Address, authorities: &Authorities) -> io::Result<Box<dyn Wire>> {
    let name = to.host.trim_matches(['[', ']']);
    let mut last = wrong(format!("nobody knows {name}"));
    for address in (name, to.port).to_socket_addrs()? {
        let socket = match TcpStream::connect_timeout(&address, Duration::from_secs(10)) {
            Ok(socket) => socket,
            Err(error) => {
                last = error;
                continue;
            }
        };
        if !to.is_tls {
            socket.set_read_timeout(Some(PATIENCE))?;
            socket.set_write_timeout(Some(PATIENCE))?;
            return Ok(Box::new(socket));
        }
        let caller = Caller::new(&Papers { authorities: authorities.clone(), own: None })?;
        let mut link = Link::open(socket, name, &caller)?;
        link.read_within = PATIENCE;
        return Ok(Box::new(link));
    }
    Err(last)
}

fn get(url: &str, login: &str, authorities: &Authorities, out: &mut dyn Write) -> io::Result<()> {
    let mut to = address(url).ok_or_else(|| wrong("this is no address of a file"))?;
    let first = to.clone();
    for _ in 0..=MOST_MOVES {
        let mut wire = call(&to, authorities)?;
        let Address { host, port, path, .. } = &to;
        // Only the one that it is for hears the password.
        let is_first = (to.is_tls, host, port) == (first.is_tls, &first.host, &first.port);
        let login = if login.is_empty() || !is_first {
            String::new()
        } else {
            format!("Authorization: Basic {}\r\n", encode_block(login.as_bytes()))
        };
        // With this version the file is sent as it is, and the connection ends after it.
        let ask = format!(
            "GET {path} HTTP/1.0\r\nHost: {host}:{port}\r\nUser-Agent: dot1os\r\nConnection: close\r\n{login}\r\n"
        );
        wire.write_all(ask.as_bytes())?;
        let (mut said, mut piece) = (Vec::new(), [0; 16 * 1024]);
        let end = loop {
            if let Some(at) = said.windows(4).position(|part| part == b"\r\n\r\n") {
                break at;
            }
            let count = wire.read(&mut piece)?;
            if count == 0 || said.len() > LARGEST_HEAD {
                return Err(wrong("the server does not speak HTTP"));
            }
            said.extend_from_slice(&piece[..count]);
        };
        let head = std::str::from_utf8(&said[..end]).ok().and_then(head);
        let head = head.ok_or_else(|| wrong("the server does not speak HTTP"))?;
        if let (301 | 302 | 303 | 307 | 308, Some(there)) = (head.status, &head.moved_to) {
            let next = if there.starts_with('/') {
                Some(Address { path: there.clone(), ..to.clone() })
            } else {
                address(there)
            };
            to = next
                .filter(|next| next.is_tls || !to.is_tls)
                .ok_or_else(|| wrong("the server points to a bad place"))?;
            continue;
        }
        if head.status != 200 {
            return Err(wrong(format!("the server says {}", head.status)));
        }
        let mut left = head.length;
        let mut have = &said[end + 4..];
        let mut count;
        loop {
            let most = left.map_or(have.len(), |left| have.len().min(left.try_into().unwrap_or(usize::MAX)));
            out.write_all(&have[..most])?;
            left = left.map(|left| left - most as u64);
            if left == Some(0) {
                return out.flush();
            }
            count = wire.read(&mut piece)?;
            if count == 0 {
                return if left.is_none() { out.flush() } else { Err(wrong("the file is cut short")) };
            }
            have = &piece[..count];
        }
    }
    Err(wrong("the server points from one place to another"))
}

pub fn run() -> io::Result<()> {
    let setting = |name: &str| std::env::var(name).unwrap_or_default();
    let authority = setting(AUTHORITY);
    let authorities =
        if authority.is_empty() { Authorities::Public } else { Authorities::File(PathBuf::from(authority)) };
    get(&setting(URL), &setting(LOGIN), &authorities, &mut io::stdout().lock())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn an_address_has_its_parts() {
        let parts = |url| address(url).map(|to| (to.is_tls, to.host, to.port, to.path));
        let is = |tls, host: &str, port, path: &str| Some((tls, host.to_string(), port, path.to_string()));
        assert_eq!(parts("https://files.example/a/b?c=d#e"), is(true, "files.example", 443, "/a/b?c=d"));
        assert_eq!(parts("HTTP://files.example:8080"), is(false, "files.example", 8080, "/"));
        assert_eq!(parts("http://[2001:db8::1]:81/x"), is(false, "[2001:db8::1]", 81, "/x"));
        assert_eq!(parts("http://[2001:db8::1]/x"), is(false, "[2001:db8::1]", 80, "/x"));
        assert_eq!(parts("http://files.example?x"), is(false, "files.example", 80, "/?x"));
        for bad in [
            "",
            "files.example/a",
            "ftp://a/b",
            "http:///a",
            "http://a b/",
            "http://a:x/",
            "http://me@a/",
            "http://a/\r\nX: y",
        ] {
            assert_eq!(parts(bad), None, "{bad}");
        }
    }

    /// Answers each call with one of these, and returns what it was asked.
    fn server(answers: Vec<String>) -> (u16, thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let answer = move |answer: String| {
            let (mut socket, _) = listener.accept().unwrap();
            let mut asked = Vec::new();
            while !asked.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                socket.read_exact(&mut byte).unwrap();
                asked.push(byte[0]);
            }
            socket.write_all(answer.replace("PORT", &port.to_string()).as_bytes()).unwrap();
            String::from_utf8(asked).unwrap()
        };
        (port, thread::spawn(move || answers.into_iter().map(answer).collect()))
    }

    fn fetched(answers: &[&str]) -> (Result<String, String>, Vec<String>) {
        let (port, asked) = server(answers.iter().map(|text| text.to_string()).collect());
        let mut out = Vec::new();
        let done = get(&format!("http://127.0.0.1:{port}/file"), "me:secret", &Authorities::Public, &mut out);
        let done = done.map(|()| String::from_utf8(out).unwrap()).map_err(|error| error.to_string());
        (done, asked.join().unwrap())
    }

    #[test]
    fn a_file_comes_whole_or_not_at_all() {
        let (file, asked) = fetched(&["HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nimage and more"]);
        assert_eq!(file.as_deref(), Ok("image"));
        assert!(asked[0].starts_with("GET /file HTTP/1.0\r\n") && asked[0].contains("Basic bWU6c2VjcmV0\r\n"));
        assert_eq!(fetched(&["HTTP/1.0 200 OK\r\n\r\nimage"]).0.as_deref(), Ok("image"), "it ends with the connection");
        for (answer, why) in [
            ("HTTP/1.1 200 OK\r\nContent-Length: 50\r\n\r\nimage", "cut short"),
            ("HTTP/1.1 404 Not Found\r\n\r\n", "says 404"),
            ("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nimage", "does not speak"),
            ("HTTP/1.1 200 OK\r\nContent-Length: -1\r\n\r\n", "does not speak"),
            ("nonsense\r\n\r\n", "does not speak"),
            ("HTTP/1.1 302 Found\r\nLocation: file:///etc/shadow\r\n\r\n", "bad place"),
        ] {
            let said = fetched(&[answer]).0.unwrap_err();
            assert!(said.contains(why), "{said}");
        }
    }

    #[test]
    fn a_server_may_point_to_another_place() {
        let (file, asked) =
            fetched(&["HTTP/1.1 302 Found\r\nLocation: /other\r\n\r\n", "HTTP/1.0 200 OK\r\n\r\nimage"]);
        assert_eq!(file.as_deref(), Ok("image"));
        assert!(asked[1].starts_with("GET /other ") && asked[1].contains("Authorization"));
        let other = "HTTP/1.1 302 Found\r\nLocation: http://localhost:PORT/other\r\n\r\n";
        let (file, asked) = fetched(&[other, "HTTP/1.0 200 OK\r\n\r\nimage"]);
        assert_eq!(file.as_deref(), Ok("image"));
        assert!(!asked[1].contains("Authorization"), "another server does not hear the password");
        let round = ["HTTP/1.1 302 Found\r\nLocation: /file\r\n\r\n"; MOST_MOVES + 1];
        assert!(fetched(&round).0.unwrap_err().contains("from one place to another"));
    }
}
