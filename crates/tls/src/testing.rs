//! An authority for tests, and somebody whom it vouches for. Its keys are made anew each time.

use crate::{Authorities, Link, Papers, rules};
use openssl::asn1::Asn1Time;
use openssl::bn::BigNum;
use openssl::ec::{EcGroup, EcKey};
use openssl::hash::MessageDigest;
use openssl::nid::Nid;
use openssl::pkey::{PKey, Private};
use openssl::ssl::{Ssl, SslMethod, SslVerifyMode, SslVersion};
use openssl::x509::extension::{BasicConstraints, SubjectAlternativeName};
use openssl::x509::store::X509StoreBuilder;
use openssl::x509::{X509, X509Name, X509NameRef};
use std::io;
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::JoinHandle;
use std::time::{SystemTime, UNIX_EPOCH};

pub const DAY: i64 = 86400;

fn key() -> PKey<Private> {
    let group = EcGroup::from_curve_name(Nid::X9_62_PRIME256V1).unwrap();
    PKey::from_ec_key(EcKey::generate(&group).unwrap()).unwrap()
}

/// A file in the folder for such things, which nobody else has.
fn file(bytes: &[u8]) -> PathBuf {
    static NUMBER: AtomicU32 = AtomicU32::new(0);
    let name = format!("dot1os-tls-{}-{}.pem", std::process::id(), NUMBER.fetch_add(1, Ordering::Relaxed));
    let path = std::env::temp_dir().join(name);
    std::fs::write(&path, bytes).unwrap();
    path
}

fn sign(
    names: &[&str],
    own: &PKey<Private>,
    by: (&X509NameRef, &PKey<Private>),
    is_authority: bool,
    times: (i64, i64),
) -> X509 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64;
    let mut name = X509Name::builder().unwrap();
    name.append_entry_by_text("CN", names[0]).unwrap();
    let mut paper = X509::builder().unwrap();
    paper.set_version(2).unwrap();
    let number = BigNum::from_slice(&own.public_key_to_der().unwrap()[60..76]).unwrap();
    paper.set_serial_number(&number.to_asn1_integer().unwrap()).unwrap();
    paper.set_subject_name(&name.build()).unwrap();
    paper.set_issuer_name(by.0).unwrap();
    paper.set_pubkey(own).unwrap();
    paper.set_not_before(&Asn1Time::from_unix(now + times.0).unwrap()).unwrap();
    paper.set_not_after(&Asn1Time::from_unix(now + times.1).unwrap()).unwrap();
    let mut basic = BasicConstraints::new();
    if is_authority {
        basic.ca();
    }
    paper.append_extension(basic.critical().build().unwrap()).unwrap();
    let mut others = SubjectAlternativeName::new();
    for name in names {
        if name.parse::<IpAddr>().is_ok() {
            others.ip(name)
        } else {
            others.dns(name)
        };
    }
    let others = others.build(&paper.x509v3_context(None, None)).unwrap();
    paper.append_extension(others).unwrap();
    paper.sign(by.1, MessageDigest::sha256()).unwrap();
    paper.build()
}

/// Somebody who vouches for others.
pub struct Authority {
    key: PKey<Private>,
    paper: X509,
}

impl Authority {
    pub fn new(name: &str) -> Authority {
        let key = key();
        let mut own = X509Name::builder().unwrap();
        own.append_entry_by_text("CN", name).unwrap();
        let paper = sign(&[name], &key, (&own.build(), &key), true, (-3000 * DAY, 3000 * DAY));
        Authority { key, paper }
    }

    /// The file that a gateway has.
    pub fn pem(&self) -> Vec<u8> {
        self.paper.to_pem().unwrap()
    }

    pub fn papers(&self) -> Papers {
        Papers { authorities: Authorities::File(file(&self.pem())), own: None }
    }

    /// For somebody with these names or addresses, good since yesterday.
    pub fn paper(&self, names: &[&str]) -> Paper {
        self.lasting(names, -DAY, 30 * DAY)
    }

    /// Good from and until so many seconds from now.
    pub fn lasting(&self, names: &[&str], from: i64, until: i64) -> Paper {
        let key = key();
        let paper = sign(names, &key, (self.paper.subject_name(), &self.key), false, (from, until));
        Paper { key, chain: vec![paper], only: None, wants: None }
    }
}

/// What a server shows, and how it behaves.
#[derive(Clone)]
pub struct Paper {
    key: PKey<Private>,
    chain: Vec<X509>,
    only: Option<SslVersion>,
    wants: Option<X509>,
}

impl Paper {
    /// Nobody vouches for it but itself.
    pub fn of_its_own(names: &[&str]) -> Paper {
        let key = key();
        let mut own = X509Name::builder().unwrap();
        own.append_entry_by_text("CN", names[0]).unwrap();
        let paper = sign(names, &key, (&own.build(), &key), false, (-DAY, DAY));
        Paper { key, chain: vec![paper], only: None, wants: None }
    }

    /// Another one that this one signed, though it may not.
    pub fn vouches_for(self, names: &[&str]) -> Paper {
        let key = key();
        let paper = sign(names, &key, (self.chain[0].subject_name(), &self.key), false, (-DAY, DAY));
        Paper { key, chain: [vec![paper], self.chain].concat(), ..self }
    }

    pub fn only(self, version: SslVersion) -> Paper {
        Paper { only: Some(version), ..self }
    }

    /// Whoever calls has to show one of this authority.
    pub fn wants_to_see(self, authority: &Authority) -> Paper {
        Paper { wants: Some(authority.paper.clone()), ..self }
    }

    /// The file of a gateway that has this one: the certificate and the key.
    pub fn file(&self) -> PathBuf {
        let papers = self.chain.iter().map(|paper| paper.to_pem().unwrap());
        file(&papers.chain([self.key.private_key_to_pem_pkcs8().unwrap()]).collect::<Vec<_>>().concat())
    }

    /// The server's end of a connection.
    pub fn accept(&self, socket: TcpStream) -> io::Result<Link> {
        let mut context = rules(SslMethod::tls_server())?;
        context.set_certificate(&self.chain[0])?;
        for between in &self.chain[1..] {
            context.add_extra_chain_cert(between.clone())?;
        }
        context.set_private_key(&self.key)?;
        if self.only.is_some() {
            context.set_min_proto_version(self.only)?;
            context.set_max_proto_version(self.only)?;
            context.set_cipher_list("DEFAULT@SECLEVEL=0")?;
        }
        if let Some(authority) = &self.wants {
            let mut store = X509StoreBuilder::new()?;
            store.add_cert(authority.clone())?;
            context.set_cert_store(store.build());
            context.set_verify(SslVerifyMode::PEER | SslVerifyMode::FAIL_IF_NO_PEER_CERT);
        }
        Link::agree(Ssl::new(&context.build())?, socket, |ssl, socket| ssl.accept(socket))
    }
}

/// Somebody who takes one call.
pub fn listen(paper: Paper, talk: impl FnOnce(Link) + Send + 'static) -> (SocketAddr, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        if let Ok(link) = listener.accept().and_then(|(socket, _)| paper.accept(socket)) {
            talk(link);
        }
    });
    (address, server)
}
