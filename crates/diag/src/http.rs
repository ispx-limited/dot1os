//! TR-143 HTTP/HTTPS `DownloadDiagnostics()`, `UploadDiagnostics()`, and
//! `VendorLogFile.{i}.Upload()`.

use dot1os_tls::{Authorities, Caller, Link, Papers};
use socket2::{Domain, Protocol, Socket, Type};
use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::Arc;
#[cfg(not(target_has_atomic = "64"))]
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

/// 64-bit counter that uses `AtomicU64` where supported and falls back to `Mutex<u64>`
/// on 32-bit targets without 64-bit atomics (such as 32-bit MIPS).
struct ByteCount {
    #[cfg(target_has_atomic = "64")]
    inner: std::sync::atomic::AtomicU64,
    #[cfg(not(target_has_atomic = "64"))]
    inner: Mutex<u64>,
}

impl ByteCount {
    fn new(v: u64) -> Self {
        #[cfg(target_has_atomic = "64")]
        {
            Self { inner: std::sync::atomic::AtomicU64::new(v) }
        }
        #[cfg(not(target_has_atomic = "64"))]
        {
            Self { inner: Mutex::new(v) }
        }
    }

    fn fetch_add(&self, n: u64, _order: Ordering) {
        #[cfg(target_has_atomic = "64")]
        {
            self.inner.fetch_add(n, _order);
        }
        #[cfg(not(target_has_atomic = "64"))]
        {
            *self.inner.lock().unwrap_or_else(|e| e.into_inner()) += n;
        }
    }

    fn load(&self, _order: Ordering) -> u64 {
        #[cfg(target_has_atomic = "64")]
        {
            self.inner.load(_order)
        }
        #[cfg(not(target_has_atomic = "64"))]
        {
            *self.inner.lock().unwrap_or_else(|e| e.into_inner())
        }
    }
}

const SCRATCH: usize = 65_536;
const MAX_UPLOAD_BYTES: u64 = 512 * 1024 * 1024;
const SAFETY_CAP: Duration = Duration::from_secs(60);

pub struct ParsedUrl {
    pub https: bool,
    pub host: String,
    pub port: u16,
    pub path: String,
}

pub fn parse_url(raw: &str) -> Result<ParsedUrl, String> {
    let (https, rest) = if let Some(r) = raw.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = raw.strip_prefix("http://") {
        (false, r)
    } else {
        return Err("URL must use http:// or https://".into());
    };
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    let default_port = if https { 443 } else { 80 };
    let (host, port) = if let Some(inner) = authority.strip_prefix('[') {
        let (addr, after) = inner.split_once(']').ok_or("invalid IPv6 URL host")?;
        let port = match after.strip_prefix(':') {
            Some(p) => p.parse::<u16>().map_err(|_| "invalid port")?,
            None if after.is_empty() => default_port,
            None => return Err("invalid URL authority".into()),
        };
        (addr.to_string(), port)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        (h.to_string(), p.parse::<u16>().map_err(|_| "invalid port")?)
    } else {
        (authority.to_string(), default_port)
    };
    if host.is_empty() {
        return Err("URL host is empty".into());
    }
    Ok(ParsedUrl { https, host, port, path: path.to_string() })
}

fn rfc3339_now() -> String {
    let dur = dot1os_clock::read();
    let (y, m, d, h, min, s) = crate::logs::civil_from_unix(dur.as_secs());
    let micros = dur.subsec_micros();
    format!("{y:04}-{m:02}-{d:02}T{h:02}:{min:02}:{s:02}.{micros:06}Z")
}

fn resolve_target(url: &ParsedUrl, protocol: &str) -> Result<SocketAddr, String> {
    let want_v4 = matches!(protocol, "" | "Any" | "IPv4");
    let want_v6 = matches!(protocol, "" | "Any" | "IPv6");
    if let Ok(ip) = url.host.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(_) if want_v4 => Ok(SocketAddr::new(ip, url.port)),
            IpAddr::V6(_) if want_v6 => Ok(SocketAddr::new(ip, url.port)),
            _ => Err(format!("URL address does not match ProtocolVersion={protocol}")),
        };
    }
    (url.host.as_str(), url.port)
        .to_socket_addrs()
        .map_err(|e| e.to_string())?
        .find(|sa| match sa {
            SocketAddr::V4(_) => want_v4,
            SocketAddr::V6(_) => want_v6,
        })
        .ok_or_else(|| "cannot resolve URL host".into())
}

enum Stream {
    Plain(TcpStream),
    Tls(Link),
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Stream::Plain(s) => s.read(buf),
            Stream::Tls(l) => l.read(buf),
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Stream::Plain(s) => s.write(buf),
            Stream::Tls(l) => l.write(buf),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            Stream::Plain(s) => s.flush(),
            Stream::Tls(l) => l.flush(),
        }
    }
}

fn connect_stream(
    url: &ParsedUrl,
    addr: SocketAddr,
    iface: Option<&str>,
    dscp: u32,
    timeout: Duration,
    authorities: &Authorities,
) -> io::Result<Stream> {
    let domain = if addr.is_ipv6() { Domain::IPV6 } else { Domain::IPV4 };
    let sock = Socket::new(domain, Type::STREAM, Some(Protocol::TCP))?;
    if let Some(dev) = iface.filter(|n| !n.is_empty()) {
        sock.bind_device(Some(dev.as_bytes()))?;
    }
    if dscp > 0 {
        let tos = (dscp & 0x3f) << 2;
        if addr.is_ipv6() {
            let _ = sock.set_tclass_v6(tos);
        } else {
            let _ = sock.set_tos_v4(tos);
        }
    }
    sock.connect_timeout(&addr.into(), timeout)?;
    let tcp: TcpStream = sock.into();
    tcp.set_read_timeout(Some(timeout))?;
    tcp.set_write_timeout(Some(timeout))?;
    if url.https {
        let caller = Caller::new(&Papers { authorities: authorities.clone(), own: None })?;
        Ok(Stream::Tls(Link::open(tcp, &url.host, &caller)?))
    } else {
        Ok(Stream::Plain(tcp))
    }
}

fn host_header(url: &ParsedUrl) -> String {
    let default_port = if url.https { 443 } else { 80 };
    let bare = if url.host.contains(':') { format!("[{}]", url.host) } else { url.host.clone() };
    if url.port == default_port { bare } else { format!("{bare}:{}", url.port) }
}

fn read_headers(reader: &mut BufReader<Stream>) -> io::Result<(u16, Option<u64>, bool, u64)> {
    let mut line = String::new();
    let mut header_bytes = 0u64;
    let n = reader.read_line(&mut line)?;
    if n == 0 {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "empty HTTP response"));
    }
    header_bytes += n as u64;
    let status = line.split_whitespace().nth(1).and_then(|s| s.parse::<u16>().ok()).unwrap_or(0);
    let mut content_length = None;
    let mut chunked = false;
    loop {
        line.clear();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            break;
        }
        header_bytes += n as u64;
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                content_length = v.trim().parse::<u64>().ok();
            } else if k.eq_ignore_ascii_case("transfer-encoding") && v.to_ascii_lowercase().contains("chunked") {
                chunked = true;
            }
        }
    }
    Ok((status, content_length, chunked, header_bytes))
}

fn drain_body(
    reader: &mut BufReader<Stream>,
    content_length: Option<u64>,
    chunked: bool,
    deadline: Instant,
    stop: &AtomicBool,
    test_bytes: &ByteCount,
    total_rx: &ByteCount,
) -> io::Result<()> {
    let mut buf = [0u8; SCRATCH];
    if chunked {
        let mut size_line = String::new();
        loop {
            if stop.load(Ordering::Relaxed) || Instant::now() >= deadline {
                return Ok(());
            }
            size_line.clear();
            let n = reader.read_line(&mut size_line)?;
            if n == 0 {
                return Ok(());
            }
            total_rx.fetch_add(n as u64, Ordering::Relaxed);
            let hex = size_line.trim().split(';').next().unwrap_or("0");
            let mut rem = u64::from_str_radix(hex, 16).map_err(|_| io::Error::other("bad chunk size"))?;
            if rem == 0 {
                return Ok(());
            }
            while rem > 0 {
                if stop.load(Ordering::Relaxed) || Instant::now() >= deadline {
                    return Ok(());
                }
                let want = (rem as usize).min(buf.len());
                let got = reader.read(&mut buf[..want])?;
                if got == 0 {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "truncated chunk"));
                }
                rem -= got as u64;
                test_bytes.fetch_add(got as u64, Ordering::Relaxed);
                total_rx.fetch_add(got as u64, Ordering::Relaxed);
            }
            let mut crlf = [0u8; 2];
            let _ = reader.read_exact(&mut crlf);
            total_rx.fetch_add(2, Ordering::Relaxed);
        }
    }
    let mut rem = content_length;
    while rem.is_none_or(|r| r > 0) {
        if stop.load(Ordering::Relaxed) || Instant::now() >= deadline {
            return Ok(());
        }
        let want = rem.map_or(buf.len(), |r| (r as usize).min(buf.len()));
        match reader.read(&mut buf[..want]) {
            Ok(0) => break,
            Ok(got) => {
                test_bytes.fetch_add(got as u64, Ordering::Relaxed);
                total_rx.fetch_add(got as u64, Ordering::Relaxed);
                if let Some(r) = rem.as_mut() {
                    *r -= got as u64;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock || e.kind() == io::ErrorKind::TimedOut => break,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

pub struct SpeedRequest {
    pub url: String,
    pub protocol: String,
    pub interface: Option<String>,
    pub dscp: u32,
    pub connections: u32,
    pub duration_secs: u32,
    pub test_file_length: u64,
    pub authorities: Authorities,
}

pub fn run_download(req: &SpeedRequest) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let url = match parse_url(&req.url) {
        Ok(u) => u,
        Err(_) => {
            out.insert("Status".into(), "Error_InitConnectionFailed".into());
            return out;
        }
    };
    let addr = match resolve_target(&url, &req.protocol) {
        Ok(a) => a,
        Err(_) => {
            out.insert("Status".into(), "Error_InitConnectionFailed".into());
            return out;
        }
    };
    let conns = req.connections.clamp(1, 4) as usize;
    let max_dur =
        if req.duration_secs > 0 { Duration::from_secs(u64::from(req.duration_secs.min(60))) } else { SAFETY_CAP };
    let deadline = Instant::now() + max_dur;
    let test_rx = Arc::new(ByteCount::new(0));
    let total_rx = Arc::new(ByteCount::new(0));
    let total_tx = Arc::new(ByteCount::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let tcp_req = rfc3339_now();
    let url = Arc::new(url);
    let iface = req.interface.clone();
    let auth = req.authorities.clone();

    let mut handles = Vec::with_capacity(conns);
    for _ in 0..conns {
        let (url, iface, auth) = (url.clone(), iface.clone(), auth.clone());
        let (test_rx, total_rx, total_tx, stop) = (test_rx.clone(), total_rx.clone(), total_tx.clone(), stop.clone());
        let dscp = req.dscp;
        handles.push(thread::spawn(move || -> Result<(String, String, String), &'static str> {
            let mut stream = connect_stream(&url, addr, iface.as_deref(), dscp, Duration::from_secs(15), &auth)
                .map_err(|_| "Error_InitConnectionFailed")?;
            let tcp_rsp = rfc3339_now();
            let req_text =
                format!("GET {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n", url.path, host_header(&url));
            let rom = rfc3339_now();
            stream.write_all(req_text.as_bytes()).map_err(|_| "Error_TransferFailed")?;
            stream.flush().map_err(|_| "Error_TransferFailed")?;
            total_tx.fetch_add(req_text.len() as u64, Ordering::Relaxed);
            let mut reader = BufReader::new(stream);
            let (status, content_len, chunked, hdr_bytes) =
                read_headers(&mut reader).map_err(|_| "Error_NoResponse")?;
            total_rx.fetch_add(hdr_bytes, Ordering::Relaxed);
            if !(200..300).contains(&status) {
                return Err("Error_TransferFailed");
            }
            let bom = rfc3339_now();
            drain_body(&mut reader, content_len, chunked, deadline, &stop, &test_rx, &total_rx)
                .map_err(|_| "Error_TransferFailed")?;
            Ok((tcp_rsp, rom, bom))
        }));
    }

    let mut status = "Complete";
    let mut tcp_rsp = String::new();
    let mut rom = String::new();
    let mut bom = String::new();
    for h in handles {
        match h.join() {
            Ok(Ok((t, r, b))) => {
                if tcp_rsp.is_empty() {
                    tcp_rsp = t;
                    rom = r;
                    bom = b;
                }
            }
            Ok(Err(code)) => status = code,
            Err(_) => status = "Error_Internal",
        }
    }
    let eom = rfc3339_now();
    out.insert("Status".into(), status.into());
    out.insert("IPAddressUsed".into(), addr.ip().to_string());
    out.insert("TCPOpenRequestTime".into(), tcp_req);
    if !tcp_rsp.is_empty() {
        out.insert("TCPOpenResponseTime".into(), tcp_rsp);
        out.insert("ROMTime".into(), rom);
        out.insert("BOMTime".into(), bom);
    }
    out.insert("EOMTime".into(), eom);
    out.insert("TestBytesReceived".into(), test_rx.load(Ordering::Relaxed).to_string());
    out.insert("TotalBytesReceived".into(), total_rx.load(Ordering::Relaxed).to_string());
    out.insert("TotalBytesSent".into(), total_tx.load(Ordering::Relaxed).to_string());
    out
}

pub fn run_upload(req: &SpeedRequest) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let url = match parse_url(&req.url) {
        Ok(u) => u,
        Err(_) => {
            out.insert("Status".into(), "Error_InitConnectionFailed".into());
            return out;
        }
    };
    let addr = match resolve_target(&url, &req.protocol) {
        Ok(a) => a,
        Err(_) => {
            out.insert("Status".into(), "Error_InitConnectionFailed".into());
            return out;
        }
    };
    let conns = req.connections.clamp(1, 4) as usize;
    let total_len = req.test_file_length.clamp(1, MAX_UPLOAD_BYTES);
    let per_conn = (total_len / conns as u64).max(1);
    let max_dur =
        if req.duration_secs > 0 { Duration::from_secs(u64::from(req.duration_secs.min(60))) } else { SAFETY_CAP };
    let deadline = Instant::now() + max_dur;
    let test_tx = Arc::new(ByteCount::new(0));
    let total_tx = Arc::new(ByteCount::new(0));
    let total_rx = Arc::new(ByteCount::new(0));
    let tcp_req = rfc3339_now();
    let url = Arc::new(url);
    let iface = req.interface.clone();
    let auth = req.authorities.clone();

    let mut handles = Vec::with_capacity(conns);
    for _ in 0..conns {
        let (url, iface, auth) = (url.clone(), iface.clone(), auth.clone());
        let (test_tx, total_tx, total_rx) = (test_tx.clone(), total_tx.clone(), total_rx.clone());
        let dscp = req.dscp;
        handles.push(thread::spawn(move || -> Result<(String, String, String), &'static str> {
            let mut stream = connect_stream(&url, addr, iface.as_deref(), dscp, Duration::from_secs(15), &auth)
                .map_err(|_| "Error_InitConnectionFailed")?;
            let tcp_rsp = rfc3339_now();
            let req_text = format!(
                "PUT {} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                url.path,
                host_header(&url),
                per_conn
            );
            let rom = rfc3339_now();
            stream.write_all(req_text.as_bytes()).map_err(|_| "Error_TransferFailed")?;
            total_tx.fetch_add(req_text.len() as u64, Ordering::Relaxed);
            let bom = rfc3339_now();
            let zeros = [0u8; SCRATCH];
            let mut rem = per_conn;
            while rem > 0 {
                if Instant::now() >= deadline {
                    break;
                }
                let want = (rem as usize).min(zeros.len());
                stream.write_all(&zeros[..want]).map_err(|_| "Error_TransferFailed")?;
                rem -= want as u64;
                test_tx.fetch_add(want as u64, Ordering::Relaxed);
                total_tx.fetch_add(want as u64, Ordering::Relaxed);
            }
            stream.flush().map_err(|_| "Error_TransferFailed")?;
            let mut reader = BufReader::new(stream);
            let (status, _, _, hdr_bytes) = read_headers(&mut reader).map_err(|_| "Error_NoResponse")?;
            total_rx.fetch_add(hdr_bytes, Ordering::Relaxed);
            if !(200..300).contains(&status) {
                return Err("Error_TransferFailed");
            }
            Ok((tcp_rsp, rom, bom))
        }));
    }

    let mut status = "Complete";
    let mut tcp_rsp = String::new();
    let mut rom = String::new();
    let mut bom = String::new();
    for h in handles {
        match h.join() {
            Ok(Ok((t, r, b))) => {
                if tcp_rsp.is_empty() {
                    tcp_rsp = t;
                    rom = r;
                    bom = b;
                }
            }
            Ok(Err(code)) => status = code,
            Err(_) => status = "Error_Internal",
        }
    }
    let eom = rfc3339_now();
    out.insert("Status".into(), status.into());
    out.insert("IPAddressUsed".into(), addr.ip().to_string());
    out.insert("TCPOpenRequestTime".into(), tcp_req);
    if !tcp_rsp.is_empty() {
        out.insert("TCPOpenResponseTime".into(), tcp_rsp);
        out.insert("ROMTime".into(), rom);
        out.insert("BOMTime".into(), bom);
    }
    out.insert("EOMTime".into(), eom);
    out.insert("TestBytesSent".into(), test_tx.load(Ordering::Relaxed).to_string());
    out.insert("TotalBytesReceived".into(), total_rx.load(Ordering::Relaxed).to_string());
    out.insert("TotalBytesSent".into(), total_tx.load(Ordering::Relaxed).to_string());
    out
}

pub fn upload_log(
    raw_url: &str,
    username: &str,
    password: &str,
    ca_bundle: &str,
    default_auth: &Authorities,
    body: &str,
) -> Result<(), String> {
    upload_bytes(raw_url, username, password, ca_bundle, default_auth, "text/plain; charset=utf-8", body.as_bytes())
}

pub fn upload_bytes(
    raw_url: &str,
    username: &str,
    password: &str,
    ca_bundle: &str,
    default_auth: &Authorities,
    content_type: &str,
    body: &[u8],
) -> Result<(), String> {
    let url = parse_url(raw_url)?;
    let addr = resolve_target(&url, "Any")?;
    let mut temp_ca: Option<PathBuf> = None;
    let auth = if !ca_bundle.trim().is_empty() {
        let p = std::env::temp_dir().join(format!("dot1os-diag-ca-{}.pem", std::process::id()));
        std::fs::write(&p, ca_bundle).map_err(|e| e.to_string())?;
        temp_ca = Some(p.clone());
        Authorities::File(p)
    } else {
        default_auth.clone()
    };
    let res = (|| -> Result<(), String> {
        let mut stream =
            connect_stream(&url, addr, None, 0, Duration::from_secs(30), &auth).map_err(|e| e.to_string())?;
        let auth_hdr = if !username.is_empty() || !password.is_empty() {
            let encoded = base64_encode(format!("{username}:{password}").as_bytes());
            format!("Authorization: Basic {encoded}\r\n")
        } else {
            String::new()
        };
        let req = format!(
            "PUT {} HTTP/1.1\r\nHost: {}\r\nContent-Type: {content_type}\r\n{}Content-Length: {}\r\nConnection: close\r\n\r\n",
            url.path,
            host_header(&url),
            auth_hdr,
            body.len()
        );
        stream.write_all(req.as_bytes()).map_err(|e| e.to_string())?;
        stream.write_all(body).map_err(|e| e.to_string())?;
        stream.flush().map_err(|e| e.to_string())?;
        let mut reader = BufReader::new(stream);
        let (status, _, _, _) = read_headers(&mut reader).map_err(|e| e.to_string())?;
        if !(200..300).contains(&status) {
            return Err(format!("upload server returned HTTP {status}"));
        }
        Ok(())
    })();
    if let Some(p) = temp_ca {
        let _ = std::fs::remove_file(p);
    }
    res
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 { u32::from(chunk[1]) } else { 0 };
        let b2 = if chunk.len() > 2 { u32::from(chunk[2]) } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 { TABLE[((triple >> 6) & 0x3f) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[(triple & 0x3f) as usize] as char } else { '=' });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn parse_urls_handles_ipv4_and_ipv6() {
        let u4 = parse_url("http://198.51.100.80:8080/test").unwrap();
        assert!(!u4.https && u4.host == "198.51.100.80" && u4.port == 8080 && u4.path == "/test");
        let u6 = parse_url("https://[2001:db8::1]/up").unwrap();
        assert!(u6.https && u6.host == "2001:db8::1" && u6.port == 443 && u6.path == "/up");
    }

    #[test]
    fn download_content_length_and_chunked_and_upload_work() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = thread::spawn(move || {
            for _ in 0..3 {
                let (mut s, _) = listener.accept().unwrap();
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut line = String::new();
                r.read_line(&mut line).unwrap();
                let mut cl = 0usize;
                loop {
                    let mut h = String::new();
                    r.read_line(&mut h).unwrap();
                    if h.trim().is_empty() {
                        break;
                    }
                    if let Some((k, v)) = h.split_once(':')
                        && k.eq_ignore_ascii_case("content-length")
                    {
                        cl = v.trim().parse().unwrap_or(0);
                    }
                }
                if line.starts_with("GET /fixed ") {
                    let body = vec![b'x'; 2048];
                    let hdr = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
                    s.write_all(hdr.as_bytes()).unwrap();
                    s.write_all(&body).unwrap();
                } else if line.starts_with("GET /chunked ") {
                    s.write_all(
                        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n",
                    )
                    .unwrap();
                } else if line.starts_with("PUT /up ") {
                    let mut body = vec![0u8; cl];
                    r.read_exact(&mut body).unwrap();
                    assert_eq!(body.len(), 4096);
                    s.write_all(b"HTTP/1.1 201 Created\r\nContent-Length: 0\r\n\r\n").unwrap();
                }
            }
        });
        let mk = |path: &str, len: u64| SpeedRequest {
            url: format!("http://127.0.0.1:{port}{path}"),
            protocol: "IPv4".into(),
            interface: None,
            dscp: 0,
            connections: 1,
            duration_secs: 5,
            test_file_length: len,
            authorities: Authorities::Public,
        };
        let d1 = run_download(&mk("/fixed", 0));
        assert_eq!(d1.get("Status").map(String::as_str), Some("Complete"));
        assert_eq!(d1.get("TestBytesReceived").map(String::as_str), Some("2048"));
        let d2 = run_download(&mk("/chunked", 0));
        assert_eq!(d2.get("Status").map(String::as_str), Some("Complete"));
        assert_eq!(d2.get("TestBytesReceived").map(String::as_str), Some("11"));
        let u1 = run_upload(&mk("/up", 4096));
        assert_eq!(u1.get("Status").map(String::as_str), Some("Complete"));
        assert_eq!(u1.get("TestBytesSent").map(String::as_str), Some("4096"));
        srv.join().unwrap();
    }
}
