//! DHCPv6 messages (RFC 9915), as far as a gateway needs them.

use std::net::Ipv6Addr;

pub const SOLICIT: u8 = 1;
pub const ADVERTISE: u8 = 2;
pub const REQUEST: u8 = 3;
pub const CONFIRM: u8 = 4;
pub const RENEW: u8 = 5;
pub const REBIND: u8 = 6;
pub const REPLY: u8 = 7;
pub const RELEASE: u8 = 8;
pub const DECLINE: u8 = 9;
pub const INFORMATION: u8 = 11;

const CLIENT: u16 = 1;
const SERVER: u16 = 2;
const FOR_ADDRESSES: u16 = 3;
const ADDRESS: u16 = 5;
const WISHES: u16 = 6;
const PREFERENCE: u16 = 7;
const ELAPSED: u16 = 8;
const STATUS: u16 = 13;
const RAPID: u16 = 14;
const DNS: u16 = 23;
const FOR_PREFIXES: u16 = 25;
const PREFIX: u16 = 26;
const REFRESH: u16 = 32;
const TIME: u16 = 56;
const EXCLUDED: u16 = 67;
const LONGEST_SOLICIT: u16 = 82;
const LONGEST_INFORMATION: u16 = 83;

/// What a server says of how it went.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum Status {
    #[default]
    Success,
    /// The server does not know what we have.
    NoBinding,
    /// It is not good on this network.
    NotOnLink,
    /// There is none left, which only a server says here. A client reads it as the next one.
    NoneLeft,
    /// There is none, or something else went wrong.
    Failed,
}

impl Status {
    fn code(self, prefixes: bool) -> u16 {
        match self {
            Status::Success => 0,
            Status::Failed => 1,
            Status::NoneLeft if prefixes => 6,
            Status::NoneLeft => 2,
            Status::NoBinding => 3,
            Status::NotOnLink => 4,
        }
    }
}

/// An address or a prefix, for a time.
#[derive(Debug, Clone, PartialEq)]
pub struct Lease {
    pub address: Ipv6Addr,
    /// `None` is one address. Otherwise it is a prefix of this length.
    pub prefix: Option<u8>,
    /// A part of the prefix that the provider keeps for the line itself (RFC 6603).
    pub excluded: Option<(Ipv6Addr, u8)>,
    /// In seconds. `u32::MAX` is for ever.
    pub preferred: u32,
    pub valid: u32,
}

/// A group of addresses or of prefixes, with its times.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Group {
    pub prefixes: bool,
    pub renew: u32,
    pub rebind: u32,
    pub leases: Vec<Lease>,
    pub status: Status,
}

/// A message to the servers.
pub struct Message<'a> {
    pub kind: u8,
    pub id: u32,
    pub client: &'a [u8],
    pub server: Option<&'a [u8]>,
    /// The number of the groups. There is one for each kind, and both have the number of the client.
    pub number: u32,
    pub groups: &'a [Group],
    /// In hundredths of a second, since the first of these.
    pub elapsed: u16,
    pub rapid: bool,
    pub more: &'a [(u16, Vec<u8>)],
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Answer {
    pub kind: u8,
    pub server: Vec<u8>,
    pub preference: u8,
    pub rapid: bool,
    pub status: Status,
    pub groups: Vec<Group>,
    pub dns: Vec<Ipv6Addr>,
    /// Who knows the time, by address or by name (RFC 5908).
    pub ntp: Vec<String>,
    /// The longest waits of a client that nobody answers, if the server says so.
    pub longest_solicit: Option<u32>,
    pub longest_information: Option<u32>,
    pub refresh: Option<u32>,
}

/// Whether an option is made here, and cannot be set by anybody.
pub fn is_ours(code: u16) -> bool {
    matches!(code, 0..=9 | 11..=14 | 18..=20 | FOR_PREFIXES | PREFIX | LONGEST_SOLICIT | LONGEST_INFORMATION)
}

pub fn option(out: &mut Vec<u8>, code: u16, value: &[u8]) {
    out.extend(code.to_be_bytes());
    out.extend((value.len() as u16).to_be_bytes());
    out.extend(value);
}

impl Group {
    fn write(&self, number: u32) -> Vec<u8> {
        let mut out = number.to_be_bytes().to_vec();
        out.extend(self.renew.to_be_bytes());
        out.extend(self.rebind.to_be_bytes());
        for lease in &self.leases {
            let times = [lease.preferred.to_be_bytes(), lease.valid.to_be_bytes()].concat();
            match lease.prefix {
                None => option(&mut out, ADDRESS, &[&lease.address.octets()[..], &times].concat()),
                Some(length) => option(&mut out, PREFIX, &[&times, &[length][..], &lease.address.octets()].concat()),
            }
        }
        out
    }
}

impl Message<'_> {
    pub fn write(&self) -> Vec<u8> {
        let [_, id @ ..] = self.id.to_be_bytes();
        let mut out = [&[self.kind][..], &id].concat();
        option(&mut out, CLIENT, self.client);
        if let Some(server) = self.server {
            option(&mut out, SERVER, server);
        }
        option(&mut out, ELAPSED, &self.elapsed.to_be_bytes());
        if self.rapid {
            option(&mut out, RAPID, &[]);
        }
        let wishes: &[u16] = match self.kind {
            RELEASE => &[],
            INFORMATION => &[DNS, TIME, REFRESH, LONGEST_INFORMATION],
            _ => &[DNS, TIME, EXCLUDED, LONGEST_SOLICIT],
        };
        if !wishes.is_empty() {
            option(&mut out, WISHES, &wishes.iter().flat_map(|code| code.to_be_bytes()).collect::<Vec<_>>());
            for (code, value) in self.more.iter().filter(|(code, _)| !is_ours(*code)) {
                option(&mut out, *code, value);
            }
        }
        for group in self.groups {
            option(&mut out, if group.prefixes { FOR_PREFIXES } else { FOR_ADDRESSES }, &group.write(self.number));
        }
        out
    }
}

/// The options in a message or in another option. `None` if one is cut short.
pub fn options(mut rest: &[u8]) -> Option<Vec<(u16, &[u8])>> {
    let mut all = Vec::new();
    while let [a, b, c, d, after @ ..] = rest {
        let value = after.get(..usize::from(u16::from_be_bytes([*c, *d])))?;
        all.push((u16::from_be_bytes([*a, *b]), value));
        rest = &after[value.len()..];
    }
    rest.is_empty().then_some(all)
}

fn number(bytes: &[u8]) -> Option<u32> {
    bytes.try_into().ok().map(u32::from_be_bytes)
}

fn address(bytes: &[u8]) -> Option<Ipv6Addr> {
    <[u8; 16]>::try_from(bytes).ok().map(Ipv6Addr::from)
}

fn status(value: &[u8]) -> Status {
    match value {
        [0, 0, ..] => Status::Success,
        [0, 3, ..] => Status::NoBinding,
        [0, 4, ..] => Status::NotOnLink,
        _ => Status::Failed,
    }
}

/// Whether anybody can be reached by it from elsewhere.
fn is_public(address: Ipv6Addr) -> bool {
    !address.is_unspecified() && !address.is_loopback() && !address.is_multicast() && !address.is_unicast_link_local()
}

/// The bits after the prefix, as zeros.
pub fn network(address: Ipv6Addr, length: u8) -> Ipv6Addr {
    Ipv6Addr::from(u128::from(address) & u128::MAX.checked_shl(128 - u32::from(length)).unwrap_or(0))
}

/// The part that is kept back (RFC 6603, 4.2): how long it is, and the bits after the prefix.
fn excluded(value: &[u8], prefix: Ipv6Addr, length: u8) -> Option<(Ipv6Addr, u8)> {
    let (longer, bits) = value.split_first()?;
    if *longer <= length || *longer > 128 || bits.len() != usize::from((longer - length - 1) / 8 + 1) {
        return None;
    }
    let bits = bits.iter().fold(0u128, |all, byte| all << 8 | u128::from(*byte));
    // They begin at the left of the first byte.
    let unused = 8 * value[1..].len() as u32 - u32::from(longer - length);
    let subnet = (bits >> unused).checked_shl(128 - u32::from(*longer)).unwrap_or(0);
    Some((network(Ipv6Addr::from(u128::from(prefix) | subnet), *longer), *longer))
}

/// The number of a group, and what is in it.
fn group(prefixes: bool, value: &[u8]) -> Option<(u32, Group)> {
    let name = number(value.get(..4)?)?;
    let (renew, rebind) = (number(value.get(4..8)?)?, number(value.get(8..12)?)?);
    // Such a group makes no sense, and is as if it were not there (RFC 9915, 21.4 and 21.22).
    if renew > 0 && rebind > 0 && renew > rebind {
        return None;
    }
    let mut group = Group { prefixes, renew, rebind, ..Group::default() };
    for (code, value) in options(&value[12..])? {
        let lease = match code {
            STATUS => {
                group.status = status(value);
                None
            }
            ADDRESS if !prefixes => (|| {
                let (preferred, valid) = (number(value.get(16..20)?)?, number(value.get(20..24)?)?);
                Some(Lease { address: address(&value[..16])?, prefix: None, excluded: None, preferred, valid })
            })(),
            PREFIX if prefixes => (|| {
                let (preferred, valid) = (number(value.get(..4)?)?, number(value.get(4..8)?)?);
                let length = value.get(8).copied().filter(|length| (1..=64).contains(length))?;
                let address = network(address(value.get(9..25)?)?, length);
                let inside = options(&value[25..])?;
                let kept = inside.iter().find(|(code, _)| *code == EXCLUDED);
                let excluded = kept.and_then(|(_, value)| excluded(value, address, length));
                Some(Lease { address, prefix: Some(length), excluded, preferred, valid })
            })(),
            _ => None,
        };
        group.leases.extend(lease.filter(|lease| lease.preferred <= lease.valid && is_public(lease.address)));
    }
    Some((name, group))
}

/// The servers in one option (RFC 5908, 4): an address, or a name. A group that is spoken to all at once is left out.
fn options_in_time(value: &[u8]) -> Vec<String> {
    let one = |(code, value): (u16, &[u8])| match code {
        1 => address(value).filter(|one| !one.is_multicast() && !one.is_unspecified()).map(|one| one.to_string()),
        3 => host(value),
        _ => None,
    };
    options(value).into_iter().flatten().filter_map(one).collect()
}

/// A name as DNS has it on the wire: parts with their length before them, and an empty one at the end. Only
/// letters, digits and hyphens are taken, because it is handed on as text.
fn host(mut rest: &[u8]) -> Option<String> {
    let mut name = String::new();
    loop {
        let (length, after) = rest.split_first()?;
        if *length == 0 {
            return (after.is_empty() && !name.is_empty() && name.len() <= 253).then_some(name);
        }
        let part = after.get(..usize::from(*length)).filter(|part| part.len() <= 63)?;
        if !part.iter().all(|byte| byte.is_ascii_alphanumeric() || *byte == b'-') {
            return None;
        }
        name += if name.is_empty() { "" } else { "." };
        name.extend(part.iter().map(|byte| char::from(*byte)));
        rest = &after[part.len()..];
    }
}

/// Reads an answer to message `id` of this client. Anything else is `None`.
pub fn read(bytes: &[u8], id: u32, client: &[u8], number_of_groups: u32) -> Option<Answer> {
    let [kind @ (ADVERTISE | REPLY), a, b, c, rest @ ..] = bytes else { return None };
    if [0, *a, *b, *c] != (id & 0xff_ffff).to_be_bytes() {
        return None;
    }
    let options = options(rest)?;
    let one = |wanted| options.iter().find(|(code, _)| *code == wanted).map(|(_, value)| *value);
    // Without these two it is not for us, or from nobody (RFC 9915, 16.3 and 16.10).
    let server = one(SERVER).filter(|server| (3..=130).contains(&server.len()))?;
    if one(CLIENT)? != client {
        return None;
    }
    let seconds = |code, range: std::ops::RangeInclusive<u32>| {
        one(code).and_then(number).filter(|seconds| range.contains(seconds))
    };
    let mut answer = Answer {
        kind: *kind,
        server: server.to_vec(),
        preference: one(PREFERENCE).and_then(|value| value.first().copied()).unwrap_or(0),
        rapid: one(RAPID).is_some(),
        status: one(STATUS).map(status).unwrap_or_default(),
        groups: Vec::new(),
        dns: Vec::new(),
        ntp: Vec::new(),
        longest_solicit: seconds(LONGEST_SOLICIT, 60..=86400),
        longest_information: seconds(LONGEST_INFORMATION, 60..=86400),
        refresh: one(REFRESH).and_then(number),
    };
    for (code, value) in &options {
        match *code {
            FOR_ADDRESSES | FOR_PREFIXES => {
                let ours = group(*code == FOR_PREFIXES, value).filter(|(name, _)| *name == number_of_groups);
                answer.groups.extend(ours.map(|(_, group)| group));
            }
            DNS => answer.dns.extend(value.chunks(16).filter_map(address).filter(|dns| !dns.is_multicast())),
            TIME => answer.ntp.extend(options_in_time(value)),
            _ => {}
        }
    }
    answer.dns.truncate(4);
    answer.ntp.truncate(4);
    Some(answer)
}

/// What somebody at home asks. Whether it is in order is for whoever answers.
#[derive(Debug, Clone, PartialEq)]
pub struct Question {
    pub kind: u8,
    pub id: [u8; 3],
    pub client: Vec<u8>,
    /// The server that is meant, if it is one.
    pub server: Option<Vec<u8>>,
    /// What it asks for, each with a number of its own.
    pub groups: Vec<(u32, Group)>,
    pub rapid: bool,
    pub dns: bool,
}

pub fn read_question(bytes: &[u8]) -> Option<Question> {
    let [kind @ (SOLICIT | REQUEST..=REBIND | RELEASE..=DECLINE | INFORMATION), a, b, c, rest @ ..] = bytes else {
        return None;
    };
    let options = options(rest)?;
    let one = |wanted| options.iter().find(|(code, _)| *code == wanted).map(|(_, value)| *value);
    let groups = options.iter().filter(|(code, _)| [FOR_ADDRESSES, FOR_PREFIXES].contains(code)).take(8);
    Some(Question {
        kind: *kind,
        id: [*a, *b, *c],
        client: one(CLIENT).filter(|client| (3..=130).contains(&client.len())).unwrap_or_default().to_vec(),
        server: one(SERVER).map(<[u8]>::to_vec),
        groups: groups.filter_map(|(code, value)| group(*code == FOR_PREFIXES, value)).collect(),
        rapid: one(RAPID).is_some(),
        dns: one(WISHES).unwrap_or_default().chunks(2).any(|wish| wish == DNS.to_be_bytes()),
    })
}

#[allow(clippy::too_many_arguments)]
pub fn write_answer(
    kind: u8,
    id: [u8; 3],
    client: &[u8],
    server: &[u8],
    groups: &[(u32, Group)],
    dns: &[Ipv6Addr],
    status: Option<Status>,
    rapid: bool,
) -> Vec<u8> {
    let mut out = [&[kind][..], &id].concat();
    option(&mut out, SERVER, server);
    if !client.is_empty() {
        option(&mut out, CLIENT, client);
    }
    if rapid {
        option(&mut out, RAPID, &[]);
    }
    if let Some(status) = status {
        option(&mut out, STATUS, &status.code(false).to_be_bytes());
    }
    for (number, group) in groups {
        let mut value = group.write(*number);
        if group.status != Status::Success {
            option(&mut value, STATUS, &group.status.code(group.prefixes).to_be_bytes());
        }
        option(&mut out, if group.prefixes { FOR_PREFIXES } else { FOR_ADDRESSES }, &value);
    }
    if !dns.is_empty() {
        option(&mut out, DNS, &dns.iter().flat_map(Ipv6Addr::octets).collect::<Vec<_>>());
    }
    out
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub const US: [u8; 10] = [0, 3, 0, 1, 2, 0xd1, 5, 0, 0, 1];
    pub const THEM: [u8; 4] = [0, 3, 0, 9];

    /// What a server says back, with these groups and options.
    pub fn answer(kind: u8, id: u32, groups: &[Group], more: &[(u16, &[u8])]) -> Vec<u8> {
        let [_, id @ ..] = id.to_be_bytes();
        let mut out = [&[kind][..], &id].concat();
        option(&mut out, CLIENT, &US);
        option(&mut out, SERVER, &THEM);
        for group in groups {
            let mut value = group.write(1);
            if group.status != Status::Success {
                option(&mut value, STATUS, &group.status.code(group.prefixes).to_be_bytes());
            }
            option(&mut out, if group.prefixes { FOR_PREFIXES } else { FOR_ADDRESSES }, &value);
        }
        for (code, value) in more {
            option(&mut out, *code, value);
        }
        out
    }

    pub fn lease(text: &str, preferred: u32, valid: u32) -> Lease {
        let (address, prefix) = text.split_once('/').map_or((text, None), |(address, length)| (address, Some(length)));
        let prefix = prefix.map(|length| length.parse().unwrap());
        Lease { address: address.parse().unwrap(), prefix, excluded: None, preferred, valid }
    }

    #[test]
    fn a_question_says_who_and_what() {
        let groups = [Group { prefixes: true, leases: vec![lease("::/56", 0, 0)], ..Group::default() }];
        let more = [(16, vec![1, 2]), (1, vec![9])];
        let message = Message {
            kind: SOLICIT,
            id: 0x01020304,
            client: &US,
            server: None,
            number: 7,
            groups: &groups,
            elapsed: 300,
            rapid: false,
            more: &more,
        };
        let bytes = message.write();
        assert_eq!(bytes[..4], [1, 2, 3, 4]);
        let options = options(&bytes[4..]).unwrap();
        let codes = options.iter().map(|(code, _)| *code).collect::<Vec<_>>();
        assert_eq!(codes, [CLIENT, ELAPSED, WISHES, 16, FOR_PREFIXES], "and nobody changes who we are");
        assert_eq!(options[1].1, 300u16.to_be_bytes());
        // RFC 9915, 18.2.1: the longest wait has to be asked for.
        assert!(options[2].1.chunks(2).any(|code| code == LONGEST_SOLICIT.to_be_bytes()));
        assert_eq!((&options[4].1[..4], options[4].1[12 + 4 + 8]), (&[0, 0, 0, 7][..], 56));
    }

    #[test]
    fn an_answer_is_read_and_what_makes_no_sense_is_left() {
        let good = Group {
            prefixes: true,
            renew: 100,
            rebind: 200,
            // The bits after a prefix mean nothing. One that is preferred for longer than it is valid is wrong,
            // and so is one that nobody could use.
            leases: vec![
                lease("2001:db8:1:ff::1/56", 300, 400),
                lease("2001:db8:2::/56", 500, 400),
                lease("fe80::/64", 300, 400),
                lease("2001:db8:3::/65", 300, 400),
            ],
            status: Status::Success,
        };
        let wrong = Group { renew: 300, rebind: 200, leases: vec![lease("2001:db8::1", 1, 2)], ..Group::default() };
        let more: [(u16, &[u8]); 4] = [
            (PREFERENCE, &[9]),
            (LONGEST_SOLICIT, &[0, 0, 0, 120]),
            (LONGEST_INFORMATION, &[0, 0, 0, 5]),
            (STATUS, &[0, 4]),
        ];
        let bytes = answer(ADVERTISE, 7, &[good, wrong], &more);
        let read = read(&bytes, 7, &US, 1).unwrap();
        assert_eq!((read.groups.len(), read.groups[0].leases.len()), (1, 1));
        assert_eq!(read.groups[0].leases[0].address.to_string(), "2001:db8:1::");
        assert_eq!((read.preference, read.status), (9, Status::NotOnLink));
        assert_eq!((read.longest_solicit, read.longest_information), (Some(120), None), "5 s is not allowed");
        for (id, client) in [(8, &US[..]), (7, &THEM[..])] {
            assert_eq!(super::read(&bytes, id, client, 1), None);
        }
        assert!((0..bytes.len()).all(|end| super::read(&bytes[..end], 7, &US, 1) != Some(read.clone())));
    }

    #[test]
    fn who_knows_the_time_is_an_address_or_a_name() {
        let address = [&[0, 1, 0, 16, 0x20, 1, 0xd, 0xb8][..], &[0; 11], &[7]].concat();
        let name = b"\0\x03\0\x0e\x04time\x07example\0";
        assert_eq!(
            (options_in_time(&address), options_in_time(name)),
            (vec!["2001:db8::7".into()], vec!["time.example".into()])
        );
        let bytes = answer(REPLY, 7, &[], &[(TIME, &address), (TIME, name)]);
        assert_eq!(read(&bytes, 7, &US, 1).unwrap().ntp, ["2001:db8::7", "time.example"]);
        for bad in [&b"\x04time"[..], b"\0", b"", b"\x02a,\0", b"\x02a\n\0", b"\x01a\0\x01b\0", b"\xc0\x0c", b"\x09a\0"]
        {
            assert_eq!(host(bad), None, "{bad:?}");
        }
        assert_eq!(host(&[&[63; 64][..], &[63; 64], &[63; 64], &[63; 64], &[0]].concat()), None, "too long");
        let group = [&[0, 1, 0, 16, 0xff, 2][..], &[0; 13], &[1]].concat();
        assert_eq!(options_in_time(&group), [""; 0]);
    }

    /// The example of RFC 6603, 4.3.
    #[test]
    fn a_part_of_a_prefix_can_be_kept_back() {
        let prefix = "2001:db8:dead:bee0::".parse().unwrap();
        let shown = excluded(&[64, 0xf0], prefix, 59).map(|(address, length)| format!("{address}/{length}"));
        assert_eq!(shown.as_deref(), Some("2001:db8:dead:befe::/64"));
        assert_eq!(excluded(&[64, 0x78], prefix, 59).unwrap().0.to_string(), "2001:db8:dead:beef::");
        for bad in [&[59, 0][..], &[64], &[64, 0, 0], &[129, 0, 0, 0, 0, 0, 0, 0, 0, 0]] {
            assert_eq!(excluded(bad, prefix, 59), None);
        }
    }
}
