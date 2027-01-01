//! An encrypted connection (TLS 1.2 and 1.3) to somebody whom the provider's authority vouches for.
//!
//! The rules are here, once, and nobody who uses this can turn one off (decision 0032):
//!
//! - Only the authorities of the provider count, if it names some. If not, it is a few public ones, which are in
//!   `public.pem`. Those that a machine may have of its own are never looked at.
//! - The certificate has to be for the name that was called (RFC 9525), and good today.
//! - No old version, and only ciphers with forward secrecy that also protect what they carry (RFC 9325).

#[cfg(feature = "testing")]
pub mod testing;

use openssl::error::ErrorStack;
use openssl::pkey::PKey;
use openssl::ssl::{
    HandshakeError, Ssl, SslContext, SslContextBuilder, SslMethod, SslMode, SslOptions, SslStream, SslVerifyMode,
    SslVersion,
};
use openssl::x509::store::X509StoreBuilder;
use openssl::x509::verify::X509CheckFlags;
use openssl::x509::{X509, X509StoreContextRef, X509VerifyResult};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use std::io::{self, Read, Write};
use std::net::{IpAddr, Shutdown, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// How long both have to agree on everything.
const HELLO: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 10 });
/// A file larger than this is no list of authorities of a provider.
const LARGEST_FILE: u64 = 64 * 1024;
/// How long after the start the time has to become known. Then the gateway calls without it, because one that is never
/// managed cannot be mended.
const PATIENCE: Duration = Duration::from_secs(60);
/// `X509_V_ERR_CERT_NOT_YET_VALID`.
const NOT_YET: i32 = 9;

/// Whose word counts for who somebody is.
#[derive(Debug, Clone, PartialEq)]
pub enum Authorities {
    /// Those in this file, and no others.
    File(PathBuf),
    /// The public ones. They vouch for anybody who has a name on the internet, so this is only for a name that
    /// the provider set, and never for one that was heard from the network.
    Public,
}

const PUBLIC: &[u8] = include_bytes!("public.pem");

/// Whom to believe, and who we are.
#[derive(Debug, Clone, PartialEq)]
pub struct Papers {
    pub authorities: Authorities,
    /// A file with our own certificate, those between it and its authority, and its key.
    pub own: Option<PathBuf>,
}

/// Somebody who can call others. It takes some time to make, and is good for any number of calls.
pub struct Caller(SslContext);

impl Caller {
    pub fn new(papers: &Papers) -> io::Result<Caller> {
        context(papers, false).map(Caller)
    }

    /// Creates a TLS client for public OCI registries, allowing `X25519` as a lowest-priority
    /// fallback for hosts (such as `ghcr.io`) that do not yet offer `ML-KEM` or `P-384`.
    pub fn new_public_registry(papers: &Papers) -> io::Result<Caller> {
        context(papers, true).map(Caller)
    }
}

/// One end of a connection. Its clones are the same one, so that a thread can read while another writes.
#[derive(Clone)]
pub struct Link {
    ssl: Arc<Mutex<SslStream<TcpStream>>>,
    /// The same socket, to wait on while nobody has the other.
    socket: Arc<TcpStream>,
    /// How long to wait for something to read, and for room to write.
    pub read_within: Duration,
    pub write_within: Duration,
    without_time: bool,
}

impl Link {
    /// Makes one of a connection to `name`, which is a name or an address, and is checked.
    pub fn open(socket: TcpStream, name: &str, caller: &Caller) -> io::Result<Link> {
        // Asked before, so that a clock that is set in between counts as one that was not.
        let without_time = !dot1os_clock::is_right();
        let mut ssl = Ssl::new(&caller.0)?;
        let checked = ssl.param_mut();
        checked.set_hostflags(X509CheckFlags::NO_PARTIAL_WILDCARDS);
        match name.parse::<IpAddr>() {
            Ok(address) => checked.set_ip(address)?,
            Err(_) => {
                checked.set_host(name)?;
                ssl.set_hostname(name)?;
            }
        }
        let mut link = Link::agree(ssl, socket, |ssl, socket| ssl.connect(socket))?;
        link.without_time = without_time;
        Ok(link)
    }

    fn agree(
        ssl: Ssl,
        socket: TcpStream,
        begin: impl FnOnce(Ssl, TcpStream) -> Result<SslStream<TcpStream>, HandshakeError<TcpStream>>,
    ) -> io::Result<Link> {
        socket.set_nonblocking(true)?;
        let waits = Arc::new(socket.try_clone()?);
        let until = Instant::now() + HELLO;
        let mut state = begin(ssl, socket);
        let ssl = loop {
            match state {
                Ok(ssl) => break ssl,
                Err(HandshakeError::SetupFailure(error)) => return Err(error.into()),
                Err(HandshakeError::Failure(failed)) => {
                    let found = failed.ssl().verify_result();
                    return Err(if found == X509VerifyResult::OK {
                        io::Error::new(
                            io::ErrorKind::ConnectionAborted,
                            format!("no encrypted link: {}", failed.error()),
                        )
                    } else {
                        let why = format!("its certificate is not good: {}", found.error_string());
                        io::Error::new(io::ErrorKind::PermissionDenied, why)
                    });
                }
                Err(HandshakeError::WouldBlock(middle)) => {
                    let wants = wants(middle.error()).unwrap_or(PollFlags::IN);
                    wait(&waits, wants, until.saturating_duration_since(Instant::now()))?;
                    state = middle.handshake();
                }
            }
        };
        let (read_within, write_within) = (HELLO, HELLO);
        Ok(Link { ssl: Arc::new(Mutex::new(ssl)), socket: waits, read_within, write_within, without_time: false })
    }

    /// Whether the time was not known when it was made, and is now. The certificate has to be looked at again, so whoever
    /// has this hangs up and calls once more.
    pub fn is_outdated(&self) -> bool {
        self.without_time && dot1os_clock::is_right()
    }

    /// Ends it, for all clones.
    pub fn hang_up(&self) {
        let _ = self.socket.shutdown(Shutdown::Both);
    }

    /// Does it as soon as the socket allows. The lock is not held while it waits.
    fn when_ready(
        &self,
        within: Duration,
        mut act: impl FnMut(&mut SslStream<TcpStream>) -> Result<usize, openssl::ssl::Error>,
    ) -> io::Result<usize> {
        let until = Instant::now() + within;
        loop {
            let done = act(&mut self.ssl.lock().unwrap_or_else(PoisonError::into_inner));
            let error = match done {
                Ok(count) => return Ok(count),
                Err(error) => error,
            };
            if error.code() == openssl::ssl::ErrorCode::ZERO_RETURN {
                return Ok(0);
            }
            let Some(wants) = wants(&error) else { return Err(error.into_io_error().unwrap_or_else(io::Error::other)) };
            wait(&self.socket, wants, until.saturating_duration_since(Instant::now()))?;
        }
    }
}

impl Read for Link {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        if into.is_empty() {
            return Ok(0);
        }
        self.when_ready(self.read_within, |ssl| ssl.ssl_read(into))
    }
}

impl Write for Link {
    fn write(&mut self, from: &[u8]) -> io::Result<usize> {
        if from.is_empty() {
            return Ok(0);
        }
        self.when_ready(self.write_within, |ssl| ssl.ssl_write(from))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn wants(error: &openssl::ssl::Error) -> Option<PollFlags> {
    match error.code() {
        openssl::ssl::ErrorCode::WANT_READ => Some(PollFlags::IN),
        openssl::ssl::ErrorCode::WANT_WRITE => Some(PollFlags::OUT),
        _ => None,
    }
}

fn wait(socket: &TcpStream, wants: PollFlags, most: Duration) -> io::Result<()> {
    let most = Timespec { tv_sec: most.as_secs() as _, tv_nsec: most.subsec_nanos() as _ };
    match poll(&mut [PollFd::new(socket, wants)], Some(&most)) {
        Ok(0) => Err(io::ErrorKind::TimedOut.into()),
        Ok(_) | Err(rustix::io::Errno::INTR) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn context(papers: &Papers, allow_x25519: bool) -> io::Result<SslContext> {
    let mut context = rules_with_groups(SslMethod::tls_client(), allow_x25519)?;
    let mut store = X509StoreBuilder::new()?;
    let authorities = match &papers.authorities {
        Authorities::Public => X509::stack_from_pem(PUBLIC)?,
        // A file that is empty is a mistake, and does not mean that the public ones will do.
        Authorities::File(path) => match X509::stack_from_pem(&read(path)?)? {
            found if found.is_empty() => {
                let why = format!("{} has no certificate of an authority in it", path.display());
                return Err(io::Error::new(io::ErrorKind::InvalidData, why));
            }
            found => found,
        },
    };
    for authority in authorities {
        store.add_cert(authority)?;
    }
    // In the place of those that the machine may have.
    context.set_cert_store(store.build());
    context.set_verify_callback(SslVerifyMode::PEER, |good, chain| good || is_excused(chain));
    if let Some(own) = &papers.own {
        let text = read(own)?;
        let mut chain = X509::stack_from_pem(&text)?.into_iter();
        let first = chain.next().ok_or_else(|| io::Error::other("our own certificate is not in its file"))?;
        context.set_certificate(&first)?;
        for between in chain {
            context.add_extra_chain_cert(between)?;
        }
        context.set_private_key(&*PKey::private_key_from_pem(&text)?)?;
        context.check_private_key()?;
    }
    Ok(context.build())
}

/// What holds for both ends.
#[cfg(feature = "testing")]
fn rules(method: SslMethod) -> Result<SslContextBuilder, ErrorStack> {
    rules_with_groups(method, false)
}

fn rules_with_groups(method: SslMethod, allow_x25519: bool) -> Result<SslContextBuilder, ErrorStack> {
    let mut context = SslContextBuilder::new(method)?;
    context.set_min_proto_version(Some(SslVersion::TLS1_2))?;
    context.set_cipher_list("ECDHE+AESGCM")?;
    // Prefer NIST hybrid post-quantum key exchange (OpenSSL 3.5+ on all router and container images),
    // falling back to P-384 when linked against older host OpenSSL (e.g. 3.0 in local unit tests).
    let (pqc_groups, classic_groups) = if allow_x25519 {
        ("SecP384r1MLKEM1024:X25519MLKEM768:P-384:X25519", "P-384:X25519")
    } else {
        ("SecP384r1MLKEM1024:X25519MLKEM768:P-384", "P-384")
    };
    if context.set_groups_list(pqc_groups).is_err() {
        context.set_groups_list(classic_groups)?;
    }
    context.set_ciphersuites("TLS_AES_128_GCM_SHA256:TLS_AES_256_GCM_SHA384")?;
    context.set_options(SslOptions::NO_COMPRESSION | SslOptions::NO_RENEGOTIATION | SslOptions::NO_TICKET);
    // What was not taken yet may be somewhere else at the next try, and memory is given back in between.
    context.set_mode(
        SslMode::ENABLE_PARTIAL_WRITE
            | SslMode::ACCEPT_MOVING_WRITE_BUFFER
            | SslMode::AUTO_RETRY
            | SslMode::RELEASE_BUFFERS,
    );
    Ok(context)
}

/// A gateway that does not know the time has a clock that is behind, so a certificate can look as if it began
/// later. After some patience that alone is no reason to stay away. One that has ended for a clock that is behind has ended.
fn is_excused(chain: &mut X509StoreContextRef) -> bool {
    let excused = excuse(chain.error().as_raw(), dot1os_clock::is_right(), dot1os_clock::running());
    if excused {
        chain.set_error(X509VerifyResult::OK);
    }
    excused
}

fn excuse(wrong: i32, knows_the_time: bool, running: Duration) -> bool {
    wrong == NOT_YET && !knows_the_time && running >= PATIENCE
}

fn read(path: &Path) -> io::Result<Vec<u8>> {
    let named = |error: io::Error| io::Error::new(error.kind(), format!("{}: {error}", path.display()));
    let file = std::fs::File::open(path).map_err(named)?;
    let mut bytes = Vec::new();
    file.take(LARGEST_FILE + 1).read_to_end(&mut bytes).map_err(named)?;
    if bytes.len() as u64 > LARGEST_FILE {
        return Err(named(io::Error::new(io::ErrorKind::InvalidData, "it is too large")));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Authority, DAY, Paper, listen};

    /// What came of calling somebody with this certificate by this name.
    fn call(name: &str, server: Paper, papers: &Papers) -> io::Result<Link> {
        let (address, _server) = listen(server, |mut link| {
            let mut buffer = [0; 5];
            while link.read_exact(&mut buffer).is_ok() && link.write_all(&buffer).is_ok() {}
        });
        Link::open(TcpStream::connect(address)?, name, &Caller::new(papers)?)
    }

    fn why(name: &str, server: Paper, papers: &Papers) -> String {
        call(name, server, papers).err().expect("it is refused").to_string()
    }

    #[test]
    fn both_ends_hear_each_other_and_two_threads_share_one() {
        let ours = Authority::new("provider");
        let mut link = call("broker.example", ours.paper(&["broker.example"]), &ours.papers()).unwrap();
        let mut other = link.clone();
        let writer = std::thread::spawn(move || (0..500).for_each(|_| other.write_all(b"hello").unwrap()));
        let mut heard = [0; 2500];
        link.read_exact(&mut heard).unwrap();
        writer.join().unwrap();
        assert!(heard.chunks(5).all(|part| part == b"hello"));
        link.read_within = Duration::from_millis(50);
        assert_eq!(link.read(&mut heard).unwrap_err().kind(), io::ErrorKind::TimedOut);
        link.hang_up();
        assert!(!matches!(link.clone().read(&mut heard), Ok(1..)));
    }

    #[test]
    fn only_who_the_authority_vouches_for_is_believed() {
        let (ours, other) = (Authority::new("provider"), Authority::new("provider"));
        let papers = ours.papers();
        let good = &["broker.example", "127.0.0.1"];
        assert!(call("broker.example", ours.paper(good), &papers).is_ok());
        assert!(call("127.0.0.1", ours.paper(good), &papers).is_ok());
        // One with the same name as ours is not ours.
        assert!(why("broker.example", other.paper(good), &papers).contains("not good"));
        assert!(why("other.example", ours.paper(good), &papers).contains("hostname mismatch"));
        assert!(why("127.0.0.2", ours.paper(good), &papers).contains("IP address mismatch"));
        assert!(why("a.broker.example", ours.paper(&["*.example"]), &papers).contains("hostname mismatch"));
        assert!(why("broker.example", ours.paper(&["b*.example"]), &papers).contains("hostname mismatch"));
        assert!(why("broker.example", ours.lasting(good, -20 * DAY, -10 * DAY), &papers).contains("has expired"));
        assert!(why("broker.example", Paper::of_its_own(good), &papers).contains("self-signed"));
        // One that the authority gave to a server cannot vouch for another.
        assert!(why("broker.example", ours.paper(&["evil.example"]).vouches_for(good), &papers).contains("not good"));
    }

    #[test]
    fn without_a_list_of_authorities_nobody_is_believed() {
        let ours = Authority::new("provider");
        let with = |file: &str| Papers { authorities: Authorities::File(file.into()), own: None };
        assert!(why("broker.example", ours.paper(&["broker.example"]), &with("/no/such")).contains("/no/such"));
        assert!(why("broker.example", ours.paper(&["broker.example"]), &with("/dev/null")).contains("no certificate"));
        assert!(why("broker.example", ours.paper(&["broker.example"]), &with("/dev/zero")).contains("too large"));
    }

    #[test]
    fn the_public_authorities_are_those_that_the_file_names() {
        let ours = Authority::new("provider");
        let public = Papers { authorities: Authorities::Public, own: None };
        assert!(why("broker.example", ours.paper(&["broker.example"]), &public).contains("not good"));
        let text = std::str::from_utf8(PUBLIC).unwrap();
        let named = text.lines().filter_map(|line| line.strip_prefix("# SHA-256 ")).collect::<Vec<_>>();
        let found = X509::stack_from_pem(PUBLIC).unwrap();
        let found = found.iter().map(|one| {
            assert!(one.verify(&one.public_key().unwrap()).unwrap(), "it vouches for itself");
            one.digest(openssl::hash::MessageDigest::sha256())
                .unwrap()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect()
        });
        assert_eq!(found.collect::<Vec<String>>(), named);
        assert_eq!(named.len(), 14);
    }

    /// The clock of a gateway that does not know the time is behind, and never ahead.
    #[test]
    fn only_a_beginning_can_be_excused_and_only_without_the_time() {
        let (soon, late) = (PATIENCE - Duration::from_secs(1), PATIENCE);
        assert!(excuse(NOT_YET, false, late));
        assert!(!excuse(NOT_YET, false, soon), "the time may still come");
        assert!(!excuse(NOT_YET, true, late), "the time is known");
        // Ended, another authority, another name, its own.
        assert!([10, 20, 62, 18, 0].into_iter().all(|wrong| !excuse(wrong, false, late)));
    }

    #[test]
    fn old_versions_are_not_spoken() {
        let ours = Authority::new("provider");
        for version in [SslVersion::TLS1, SslVersion::TLS1_1] {
            let paper = ours.paper(&["broker.example"]).only(version);
            assert!(call("broker.example", paper, &ours.papers()).is_err(), "{version:?}");
        }
        for version in [SslVersion::TLS1_2, SslVersion::TLS1_3] {
            let paper = ours.paper(&["broker.example"]).only(version);
            assert!(call("broker.example", paper, &ours.papers()).is_ok(), "{version:?}");
        }
    }

    #[test]
    fn it_shows_a_certificate_of_its_own_if_it_has_one() {
        let ours = Authority::new("provider");
        let paper = ours.paper(&["broker.example"]).wants_to_see(&ours);
        let own = ours.paper(&["gateway"]).file();
        let talk = |papers: &Papers| -> io::Result<[u8; 5]> {
            let mut link = call("broker.example", paper.clone(), papers)?;
            link.write_all(b"hello")?;
            let mut heard = [0; 5];
            link.read_exact(&mut heard).map(|()| heard)
        };
        assert!(talk(&ours.papers()).is_err(), "it has none");
        assert_eq!(talk(&Papers { own: Some(own), ..ours.papers() }).unwrap(), *b"hello");
    }

    /// Somebody who takes the call and says nothing.
    #[test]
    fn nobody_waits_for_ever() {
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let ours = Authority::new("provider");
        let started = Instant::now();
        let caller = Caller::new(&ours.papers()).unwrap();
        let socket = TcpStream::connect(silent.local_addr().unwrap()).unwrap();
        let link = Link::open(socket, "broker.example", &caller);
        assert_eq!(link.err().unwrap().kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() < HELLO + Duration::from_secs(2));
    }
}
