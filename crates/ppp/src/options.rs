//! What two ends agree on: about the link (LCP, RFC 1661) and about IPv4 on it (IPCP, RFC 1332,
//! with the DNS servers of RFC 1877), and about IPv6 (IPV6CP, RFC 5072).

use crate::layer::{Entry, Judged, Options};
use std::net::Ipv4Addr;

const LARGEST: u8 = 1;
const LOGIN: u8 = 3;
const MAGIC: u8 = 5;

pub const PAP: u16 = 0xc023;
pub const CHAP: u16 = 0xc223;
/// CHAP with MD5, which is the one that everybody has.
const MD5: [u8; 3] = [0xc2, 0x23, 5];

/// How the provider wants to know who we are.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Login {
    None,
    Pap,
    Chap,
}

/// Without an option for it, a packet has at most this many bytes (RFC 1661, 6.1).
const USUAL: u16 = 1500;

#[derive(Debug, Clone, PartialEq)]
pub struct Link {
    /// The largest packet that we take, if we may say so, and the most that the way there has room for.
    ask: Option<u16>,
    most: u16,
    /// A number by chance. Whoever hears its own is talking to itself.
    pub magic: Option<u32>,
    /// The largest packet that they take.
    theirs: u16,
    pub login: Login,
}

impl Link {
    pub fn new(most: u16, magic: u32) -> Link {
        Link { ask: Some(most), most, magic: Some(magic.max(1)), theirs: USUAL, login: Login::None }
    }

    /// The largest packet that fits both ways.
    pub fn sends(&self) -> u16 {
        self.theirs.min(self.most)
    }

    pub fn takes(&self) -> u16 {
        self.ask.unwrap_or(USUAL.min(self.most))
    }
}

fn number(value: &[u8]) -> Option<u16> {
    value.try_into().ok().map(u16::from_be_bytes)
}

impl Options for Link {
    const PROTOCOL: u16 = 0xc021;

    fn ours(&self) -> Vec<Entry> {
        let largest = self.ask.map(|largest| (LARGEST, largest.to_be_bytes().to_vec()));
        largest.into_iter().chain(self.magic.map(|magic| (MAGIC, magic.to_be_bytes().to_vec()))).collect()
    }

    fn begin(&mut self) {
        (self.theirs, self.login) = (USUAL, Login::None);
    }

    fn judge(&mut self, kind: u8, value: &[u8]) -> Judged {
        match (kind, value) {
            (LARGEST, value) => match number(value) {
                // Every end has to send this much, whatever the other one takes.
                Some(largest) if largest >= 128 => {
                    self.theirs = largest;
                    Judged::Good
                }
                _ => Judged::Rather(self.most.to_be_bytes().to_vec()),
            },
            (LOGIN, [0xc0, 0x23]) => {
                self.login = Login::Pap;
                Judged::Good
            }
            (LOGIN, value) if *value == MD5 => {
                self.login = Login::Chap;
                Judged::Good
            }
            (LOGIN, _) => Judged::Rather(MD5.to_vec()),
            (MAGIC, value) if value.len() == 4 => match self.magic {
                // It may be our own request that came back.
                Some(magic) if value == magic.to_be_bytes() || value == [0; 4] => {
                    Judged::Rather((!magic).to_be_bytes().to_vec())
                }
                _ => Judged::Good,
            },
            // Smaller heads, other sums and quality reports. PPPoE does without (RFC 2516, 7).
            _ => Judged::No,
        }
    }

    fn rather(&mut self, kind: u8, value: &[u8]) {
        match (kind, number(value)) {
            (LARGEST, Some(largest)) if largest >= 128 => self.ask = Some(largest.min(self.most)),
            (MAGIC, _) => self.magic = value.try_into().ok().map(u32::from_be_bytes),
            _ => {}
        }
    }

    fn without(&mut self, kind: u8) {
        match kind {
            LARGEST => self.ask = None,
            MAGIC => self.magic = None,
            _ => {}
        }
    }
}

const IDENTIFIER: u8 = 1;

/// Each end has a number, which its address on the link is made of. The rest of IPv6 is said over
/// the link, as on any other.
#[derive(Debug, Clone, PartialEq)]
pub struct Internet6 {
    pub ours: u64,
    pub theirs: Option<u64>,
}

impl Internet6 {
    /// From the hardware address of the port below, so that it stays the same (RFC 5072, 4.1).
    pub fn new(mac: [u8; 6]) -> Internet6 {
        let [a, b, c, d, e, f] = mac;
        Internet6 { ours: u64::from_be_bytes([a ^ 2, b, c, 0xff, 0xfe, d, e, f]), theirs: None }
    }
}

impl Options for Internet6 {
    const PROTOCOL: u16 = 0x8057;

    fn ours(&self) -> Vec<Entry> {
        vec![(IDENTIFIER, self.ours.to_be_bytes().to_vec())]
    }

    fn begin(&mut self) {
        self.theirs = None;
    }

    fn judge(&mut self, kind: u8, value: &[u8]) -> Judged {
        match (kind, value.try_into().ok().map(u64::from_be_bytes)) {
            // It has none, or the same as ours. This one is certainly another.
            (IDENTIFIER, Some(theirs)) if theirs == 0 || theirs == self.ours => {
                Judged::Rather((self.ours ^ 1).to_be_bytes().to_vec())
            }
            (IDENTIFIER, Some(theirs)) => {
                self.theirs = Some(theirs);
                Judged::Good
            }
            _ => Judged::No,
        }
    }

    fn rather(&mut self, kind: u8, value: &[u8]) {
        let better = value.try_into().ok().map(u64::from_be_bytes).filter(|better| *better != 0);
        if let (IDENTIFIER, Some(better)) = (kind, better) {
            self.ours = better;
        }
    }

    fn without(&mut self, _: u8) {}
}

const ADDRESS: u8 = 3;
const DNS: [u8; 2] = [129, 131];

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Internet {
    /// Ours, and nothing until the provider names one.
    pub address: Option<Ipv4Addr>,
    refused: bool,
    dns: [Server; 2],
    pub peer: Option<Ipv4Addr>,
}

/// A DNS server that we ask for.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
enum Server {
    #[default]
    Unknown,
    Is(Ipv4Addr),
    /// The provider does not say.
    None,
}

impl Internet {
    /// Whether there is an address to use.
    pub fn is_good(&self) -> bool {
        self.address.is_some() && !self.refused
    }

    pub fn dns(&self) -> Vec<Ipv4Addr> {
        let known = |server: &Server| if let Server::Is(address) = server { Some(*address) } else { None };
        let mut all = self.dns.iter().filter_map(known).collect::<Vec<_>>();
        all.dedup();
        all
    }
}

fn address(value: &[u8]) -> Option<Ipv4Addr> {
    let address = Ipv4Addr::from(<[u8; 4]>::try_from(value).ok()?);
    let usable =
        !address.is_unspecified() && !address.is_broadcast() && !address.is_multicast() && !address.is_loopback();
    usable.then_some(address)
}

impl Options for Internet {
    const PROTOCOL: u16 = 0x8021;

    fn ours(&self) -> Vec<Entry> {
        let bytes = |address: Option<Ipv4Addr>| address.unwrap_or(Ipv4Addr::UNSPECIFIED).octets().to_vec();
        let mut all = Vec::new();
        if !self.refused {
            all.push((ADDRESS, bytes(self.address)));
        }
        for (kind, server) in DNS.into_iter().zip(&self.dns) {
            match server {
                Server::Unknown => all.push((kind, bytes(None))),
                Server::Is(address) => all.push((kind, bytes(Some(*address)))),
                Server::None => {}
            }
        }
        all
    }

    fn begin(&mut self) {
        self.peer = None;
    }

    fn judge(&mut self, kind: u8, value: &[u8]) -> Judged {
        match (kind, address(value)) {
            (ADDRESS, Some(address)) => {
                self.peer = Some(address);
                Judged::Good
            }
            // Compressed heads, and somebody who wants an address from us.
            _ => Judged::No,
        }
    }

    fn rather(&mut self, kind: u8, value: &[u8]) {
        if kind == ADDRESS {
            self.address = address(value).or(self.address);
        } else if let Some(at) = DNS.iter().position(|dns| *dns == kind) {
            self.dns[at] = address(value).map_or(Server::None, Server::Is);
        }
    }

    fn without(&mut self, kind: u8) {
        if kind == ADDRESS {
            self.refused = true;
        } else if let Some(at) = DNS.iter().position(|dns| *dns == kind) {
            self.dns[at] = Server::None;
        }
    }
}
