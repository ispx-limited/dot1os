//! DHCP messages (RFC 2131 and 2132), as far as a gateway needs them.

use crate::server::Way;
use std::collections::BTreeMap;
use std::net::Ipv4Addr;

const COOKIE: [u8; 4] = [99, 130, 83, 99];
const OPTIONS: usize = 240;
/// The largest message that we take, with the headers of IP and UDP (RFC 3442).
const LARGEST: u16 = 1500;
/// More than this many routes are not taken from a provider.
const ROUTES: usize = 16;

pub const DISCOVER: u8 = 1;
pub const OFFER: u8 = 2;
pub const REQUEST: u8 = 3;
pub const DECLINE: u8 = 4;
pub const ACK: u8 = 5;
pub const NAK: u8 = 6;
pub const RELEASE: u8 = 7;

/// A way to some addresses. Without a router they are on the network itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    pub to: Ipv4Addr,
    pub prefix: u8,
    pub router: Option<Ipv4Addr>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub kind: u8,
    pub address: Ipv4Addr,
    pub server: Option<Ipv4Addr>,
    pub mask: Ipv4Addr,
    /// The ways out, the best one first.
    pub routers: Vec<Ipv4Addr>,
    /// What else the provider said how to reach.
    pub routes: Vec<Route>,
    pub dns: Vec<Ipv4Addr>,
    /// Who knows the time (RFC 2132, 8.3).
    pub ntp: Vec<Ipv4Addr>,
    /// `u32::MAX` is for ever.
    pub seconds: u32,
    /// When to ask the same server for more time, and when to ask any, if it said so.
    pub renew: Option<u32>,
    pub rebind: Option<u32>,
}

/// A message to the servers.
#[derive(Debug, Clone)]
pub struct Message<'a> {
    pub kind: u8,
    pub id: u32,
    /// Since the client began to ask.
    pub seconds: u16,
    pub mac: [u8; 6],
    /// The address in use, when there is one.
    pub holding: Option<Ipv4Addr>,
    pub wanted: Option<Ipv4Addr>,
    pub server: Option<Ipv4Addr>,
    /// Options that this gateway sends besides, such as who it is.
    pub more: &'a BTreeMap<u8, Vec<u8>>,
}

/// Whether an option is made here, and cannot be set by anybody.
pub fn is_ours(code: u8) -> bool {
    matches!(code, 0 | 50 | 51 | 52 | 53 | 54 | 55 | 57 | 255)
}

impl Message<'_> {
    pub fn write(&self) -> Vec<u8> {
        let mut out = vec![0; OPTIONS];
        // A request, by Ethernet, with addresses of six bytes.
        out[..3].copy_from_slice(&[1, 1, 6]);
        out[4..8].copy_from_slice(&self.id.to_be_bytes());
        out[8..10].copy_from_slice(&self.seconds.to_be_bytes());
        match self.holding {
            Some(address) => out[12..16].copy_from_slice(&address.octets()),
            // Without an address we can only hear a broadcast.
            None => out[10] = 0x80,
        }
        out[28..34].copy_from_slice(&self.mac);
        out[236..240].copy_from_slice(&COOKIE);
        out.extend([53, 1, self.kind]);
        for (code, address) in [(50, self.wanted), (54, self.server)] {
            if let Some(address) = address {
                out.extend([code, 4]);
                out.extend(address.octets());
            }
        }
        if matches!(self.kind, DISCOVER | REQUEST) {
            // The mask, classless routes, and only then the router (RFC 3442), the DNS servers,
            // who knows the time, how long, and when to ask for more.
            out.extend([55, 8, 1, 121, 3, 6, 42, 51, 58, 59, 57, 2]);
            out.extend(LARGEST.to_be_bytes());
        }
        // Whoever gives something back says who it is, and nothing else (RFC 2131, table 5).
        let said = |code: u8| !is_ours(code) && (code == 61 || matches!(self.kind, DISCOVER | REQUEST));
        for (code, value) in self.more.iter().filter(|(code, _)| said(**code)) {
            // One that is too long is in pieces (RFC 3396).
            for part in value.chunks(255) {
                out.extend([*code, part.len() as u8]);
                out.extend(part);
            }
        }
        out.push(255);
        out.resize(out.len().max(300), 0);
        out
    }
}

/// Reads an answer to message `id` of the client that calls itself `client`. Anything else
/// is `None`.
pub fn read(bytes: &[u8], id: u32, mac: [u8; 6], client: Option<&[u8]>) -> Option<Reply> {
    if bytes.first() != Some(&2) || bytes.get(4..8)? != id.to_be_bytes() || bytes.get(28..34)? != mac {
        return None;
    }
    let options = options(bytes)?;
    // It is for somebody else with the same hardware address (RFC 6842).
    if let (Some(said), Some(client)) = (options.get(&61), client)
        && said != client
    {
        return None;
    }
    let one = |code| options.get(&code).map(Vec::as_slice);
    let number = |code| one(code).and_then(|value| <[u8; 4]>::try_from(value).ok()).map(u32::from_be_bytes);
    let list = |code| one(code).into_iter().flat_map(|value| value.chunks(4)).filter_map(address).filter(usable);
    let mut reply = Reply {
        kind: *one(53)?.first()?,
        address: address(bytes.get(16..20)?)?,
        server: one(54).and_then(address).filter(usable),
        mask: Ipv4Addr::from(number(1).unwrap_or(0)),
        routers: list(3).take(4).collect(),
        routes: Vec::new(),
        dns: list(6).take(4).collect(),
        ntp: list(42).take(4).collect(),
        seconds: number(51).unwrap_or(0),
        renew: number(58),
        rebind: number(59),
    };
    if let Some(routes) = one(121).and_then(routes) {
        // With these the router option counts for nothing. The default route is among them.
        let (out, others): (Vec<_>, Vec<_>) = routes.into_iter().partition(|route| route.prefix == 0);
        reply.routers = out.into_iter().filter_map(|route| route.router).take(4).collect();
        reply.routes = others;
    }
    let mask = u32::from(reply.mask);
    let whole = mask.leading_ones() + mask.trailing_zeros() == 32;
    let lease = usable(&reply.address) && whole && mask != 0 && reply.seconds > 0;
    // Every server has to say who it is.
    let complete = match reply.kind {
        NAK => reply.server.is_some(),
        OFFER | ACK => reply.server.is_some() && lease,
        _ => false,
    };
    complete.then_some(reply)
}

fn usable(address: &Ipv4Addr) -> bool {
    !address.is_unspecified() && !address.is_multicast() && !address.is_broadcast() && !address.is_loopback()
}

/// Classless routes (RFC 3442). `None` if any of it makes no sense.
fn routes(mut rest: &[u8]) -> Option<Vec<Route>> {
    let mut routes = Vec::new();
    while let [prefix @ 0..=32, after @ ..] = rest {
        let length = usize::from(prefix.div_ceil(8));
        let mut to = [0; 4];
        to[..length].copy_from_slice(after.get(..length)?);
        let router = address(after.get(length..length + 4)?)?;
        rest = &after[length + 4..];
        let mask = u32::MAX.checked_shl(32 - u32::from(*prefix)).unwrap_or(0);
        let to = Ipv4Addr::from(u32::from_be_bytes(to) & mask);
        let router = Some(router).filter(|router| !router.is_unspecified());
        if router.as_ref().is_none_or(usable) && !to.is_loopback() {
            routes.push(Route { to, prefix: *prefix, router });
        }
    }
    routes.truncate(ROUTES);
    (rest.is_empty() && !routes.is_empty()).then_some(routes)
}

/// What a client says to a server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub kind: u8,
    pub id: u32,
    pub broadcast: bool,
    /// The address it uses now.
    pub holding: Ipv4Addr,
    pub mac: [u8; 6],
    /// Who it is: the name it gave itself, or its MAC address.
    pub client: Vec<u8>,
    /// It gave itself that name, and must be told it again (RFC 6842).
    pub named: bool,
    pub wanted: Option<Ipv4Addr>,
    pub server: Option<Ipv4Addr>,
    /// Option 12 hostname, sanitized to a single DNS label.
    pub hostname: Option<String>,
}

/// What a server says back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub kind: u8,
    pub address: Ipv4Addr,
    pub server: Ipv4Addr,
    pub mask: Ipv4Addr,
    pub seconds: u32,
    /// The way to the rest of the world. `None` while there is none.
    pub online: Option<Way>,
}

/// Reads what a client on this network says. Anything else is `None`, and so is
/// what a relay passes on.
pub fn read_request(bytes: &[u8]) -> Option<Request> {
    if bytes.get(..3)? != [1, 1, 6] || bytes.get(24..28)? != [0; 4] {
        return None;
    }
    let mac = bytes.get(28..34)?.try_into().ok()?;
    let mut request = Request {
        kind: 0,
        id: u32::from_be_bytes(bytes.get(4..8)?.try_into().ok()?),
        broadcast: bytes[10] & 0x80 != 0,
        holding: address(bytes.get(12..16)?)?,
        mac,
        client: mac.to_vec(),
        named: false,
        wanted: None,
        server: None,
        hostname: None,
    };
    for (code, value) in options(bytes)? {
        match code {
            12 => request.hostname = clean_hostname(&value),
            53 => request.kind = *value.first()?,
            50 => request.wanted = Some(address(&value)?),
            54 => request.server = Some(address(&value)?),
            61 if !value.is_empty() => (request.client, request.named) = (value, true),
            _ => {}
        }
    }
    Some(request)
}

pub fn write_answer(request: &Request, answer: &Answer) -> Vec<u8> {
    let mut out = vec![0; OPTIONS];
    out[..3].copy_from_slice(&[2, 1, 6]);
    out[4..8].copy_from_slice(&request.id.to_be_bytes());
    out[10] = if request.broadcast { 0x80 } else { 0 };
    out[16..20].copy_from_slice(&answer.address.octets());
    out[28..34].copy_from_slice(&request.mac);
    out[236..240].copy_from_slice(&COOKIE);
    out.extend([53, 1, answer.kind, 54, 4]);
    out.extend(answer.server.octets());
    if answer.kind != NAK {
        out.extend([51, 4]);
        out.extend(answer.seconds.to_be_bytes());
        out.extend([1, 4]);
        out.extend(answer.mask.octets());
        if let Some(way) = &answer.online {
            for (code, addresses) in [(3, &way.routers), (6, &way.dns)] {
                if !addresses.is_empty() {
                    out.extend([code, 4 * addresses.len() as u8]);
                    out.extend(addresses.iter().flat_map(Ipv4Addr::octets));
                }
            }
            if let Some(domain) = &way.domain
                && !domain.is_empty()
                && domain.len() <= 255
            {
                out.extend([15, domain.len() as u8]);
                out.extend(domain.as_bytes());
            }
        }
    }
    if request.named {
        out.extend([61, request.client.len() as u8]);
        out.extend(&request.client);
    }
    out.push(255);
    out.resize(out.len().max(300), 0);
    out
}

/// Sanitizes DHCP option 12 into a single lowercase DNS label (1..=63 bytes).
fn clean_hostname(bytes: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(bytes).ok()?;
    let first = text.trim().split('.').next()?;
    let label = first
        .to_ascii_lowercase()
        .bytes()
        .filter(|b| b.is_ascii_alphanumeric() || *b == b'-')
        .map(char::from)
        .collect::<String>();
    let label = label.trim_matches('-');
    (!label.is_empty() && label.len() <= 63).then(|| label.to_string())
}

fn address(bytes: &[u8]) -> Option<Ipv4Addr> {
    <[u8; 4]>::try_from(bytes).ok().map(Ipv4Addr::from)
}

/// Every option of a message. One that is there several times is one value in pieces (RFC 3396),
/// and some may be in the fields for the names of a server and a file (RFC 2131, 4.1).
fn options(bytes: &[u8]) -> Option<BTreeMap<u8, Vec<u8>>> {
    if bytes.get(236..OPTIONS)? != COOKIE {
        return None;
    }
    let mut all = BTreeMap::new();
    gather(&bytes[OPTIONS..], &mut all)?;
    let also = all.get(&52).and_then(|value| value.first()).copied().unwrap_or(0);
    if also & 1 != 0 {
        gather(&bytes[108..236], &mut all)?;
    }
    if also & 2 != 0 {
        gather(&bytes[44..108], &mut all)?;
    }
    Some(all)
}

/// `None` if one is cut short.
fn gather(mut rest: &[u8], all: &mut BTreeMap<u8, Vec<u8>>) -> Option<()> {
    while let [code, after @ ..] = rest {
        match code {
            0 => rest = after,
            255 => break,
            _ => {
                let (length, after) = after.split_first()?;
                let value = after.get(..usize::from(*length))?;
                rest = &after[value.len()..];
                all.entry(*code).or_default().extend(value);
            }
        }
    }
    Some(())
}

/// Says what `read_request` reads, for tests of the server.
#[cfg(any(test, fuzzing))]
pub fn write_request(request: &Request) -> Vec<u8> {
    let (wanted, server) = request.wanted.zip(request.server).unzip();
    let more = BTreeMap::new();
    let Request { kind, id, mac, .. } = *request;
    Message { kind, id, seconds: 0, mac, holding: None, wanted, server, more: &more }.write()
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub const MAC: [u8; 6] = [2, 0xd1, 5, 0, 0, 1];

    /// An answer as a server sends it.
    pub fn answer(kind: u8, id: u32, last: u8, seconds: u32) -> Vec<u8> {
        let mut out = vec![0; OPTIONS];
        out[0] = 2;
        out[4..8].copy_from_slice(&id.to_be_bytes());
        out[16..20].copy_from_slice(&[192, 0, 2, last]);
        out[28..34].copy_from_slice(&MAC);
        out[236..240].copy_from_slice(&COOKIE);
        out.extend([53, 1, kind, 54, 4, 192, 0, 2, 1, 1, 4, 255, 255, 255, 0, 3, 4, 192, 0, 2, 1]);
        out.extend([6, 8, 192, 0, 2, 2, 192, 0, 2, 3, 51, 4]);
        out.extend(seconds.to_be_bytes());
        out.push(255);
        out
    }

    /// The same with more options at its end.
    pub fn with(mut bytes: Vec<u8>, more: &[u8]) -> Vec<u8> {
        bytes.pop();
        bytes.extend(more);
        bytes.push(255);
        bytes
    }

    fn message(kind: u8, more: &BTreeMap<u8, Vec<u8>>) -> Message<'_> {
        Message { kind, id: 7, seconds: 0, mac: MAC, holding: None, wanted: None, server: None, more }
    }

    const ROUTER: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 1);

    #[test]
    fn an_offer_is_read() {
        let reply = read(&answer(OFFER, 7, 9, 3600), 7, MAC, None).unwrap();
        assert_eq!((reply.kind, reply.address, reply.seconds), (OFFER, Ipv4Addr::new(192, 0, 2, 9), 3600));
        assert_eq!((reply.mask, &reply.routers[..]), (Ipv4Addr::new(255, 255, 255, 0), &[ROUTER][..]));
        assert_eq!(reply.dns, [Ipv4Addr::new(192, 0, 2, 2), Ipv4Addr::new(192, 0, 2, 3)]);
        assert_eq!((reply.renew, reply.rebind), (None, None));
        let more = [58, 4, 0, 0, 1, 0, 59, 4, 0, 0, 2, 0, 42, 8, 192, 0, 2, 7, 255, 255, 255, 255];
        let reply = read(&with(answer(ACK, 7, 9, 3600), &more), 7, MAC, None).unwrap();
        assert_eq!((reply.renew, reply.rebind), (Some(256), Some(512)));
        assert_eq!(reply.ntp, [Ipv4Addr::new(192, 0, 2, 7)], "and nobody can ask everybody");
    }

    #[test]
    fn what_is_not_for_us_or_makes_no_sense_is_dropped() {
        assert_eq!(read(&answer(OFFER, 7, 9, 3600), 8, MAC, None), None, "another conversation");
        assert_eq!(read(&answer(OFFER, 7, 9, 3600), 7, [0; 6], None), None, "another client");
        assert_eq!(read(&answer(OFFER, 7, 9, 0), 7, MAC, None), None, "a lease for no time");
        let mut bad = answer(OFFER, 7, 9, 3600);
        bad[16..20].copy_from_slice(&[255; 4]);
        assert_eq!(read(&bad, 7, MAC, None), None, "an address nobody can have");
        let mut bad = answer(OFFER, 7, 9, 3600);
        bad[OPTIONS + 3] = 200;
        assert_eq!(read(&bad, 7, MAC, None), None, "a server that does not say who it is");
    }

    /// RFC 6842: with another name it is for another client. Older servers say no name.
    #[test]
    fn an_answer_to_another_name_is_dropped() {
        let named = with(answer(OFFER, 7, 9, 3600), &[61, 2, 255, 1]);
        assert!(read(&named, 7, MAC, Some(&[255, 1])).is_some());
        assert!(read(&named, 7, MAC, Some(&[255, 2])).is_none());
        assert!(read(&answer(OFFER, 7, 9, 3600), 7, MAC, Some(&[255, 2])).is_some());
    }

    /// The examples of RFC 3442.
    #[test]
    fn classless_routes_take_the_place_of_the_router() {
        let router = [198, 51, 100, 1];
        let route = |descriptor: &[u8]| [descriptor, &router].concat();
        let option = |parts: &[Vec<u8>]| {
            let value = parts.concat();
            [&[121, value.len() as u8], &value[..]].concat()
        };
        let read = |more: &[u8]| read(&with(answer(ACK, 7, 9, 60), more), 7, MAC, None).unwrap();
        let reply = read(&option(&[
            route(&[8, 10]),
            route(&[24, 10, 27, 129]),
            route(&[25, 10, 229, 0, 255]),
            route(&[32, 10, 198, 122, 47]),
            route(&[0]),
            vec![16, 10, 17, 0, 0, 0, 0],
        ]));
        let shown = reply.routes.iter().map(|route| format!("{}/{}", route.to, route.prefix)).collect::<Vec<_>>();
        assert_eq!(shown, ["10.0.0.0/8", "10.27.129.0/24", "10.229.0.128/25", "10.198.122.47/32", "10.17.0.0/16"]);
        assert_eq!(reply.routers, [Ipv4Addr::from(router)], "and not the one of the router option");
        assert_eq!(reply.routes[4].router, None, "on the network itself");
        assert!(read(&option(&[route(&[8, 10])])).routers.is_empty(), "no default route among them is none at all");
        for bad in [&[121, 3, 8, 10, 1][..], &[121, 5, 33, 1, 2, 3, 4]] {
            assert_eq!(read(bad).routers, [ROUTER], "routes that make no sense are as if they were not there");
        }
    }

    /// RFC 3396, and the fields that RFC 2131 lets options spill into.
    #[test]
    fn an_option_in_pieces_is_one() {
        let mut bytes = with(answer(ACK, 7, 9, 60), &[52, 1, 3, 121, 3, 0, 198, 51]);
        bytes[108..113].copy_from_slice(&[121, 1, 100, 255, 9]);
        bytes[44..48].copy_from_slice(&[121, 1, 1, 255]);
        assert_eq!(read(&bytes, 7, MAC, None).unwrap().routers, [Ipv4Addr::new(198, 51, 100, 1)]);
        let long = BTreeMap::from([(60, vec![5; 300]), (53, vec![9])]);
        let sent = options(&message(DISCOVER, &long).write()).unwrap();
        assert_eq!((&sent[&60], &sent[&53][..]), (&vec![5; 300], &[DISCOVER][..]), "and nobody changes what it is");
        assert_eq!(sent[&55].iter().filter(|code| [121, 3].contains(code)).collect::<Vec<_>>(), [&121, &3]);
        assert_eq!(options(&message(RELEASE, &long).write()).unwrap().keys().collect::<Vec<_>>(), [&53]);
    }

    const MASK: Ipv4Addr = Ipv4Addr::new(255, 255, 255, 0);

    #[test]
    fn our_client_and_our_server_understand_each_other() {
        let (nine, one) = (Ipv4Addr::new(192, 0, 2, 9), ROUTER);
        let more = BTreeMap::new();
        let sent = Message { wanted: Some(nine), server: Some(one), ..message(REQUEST, &more) }.write();
        let request = read_request(&sent).unwrap();
        assert_eq!((request.kind, request.wanted, request.server), (REQUEST, Some(nine), Some(one)));
        assert!(request.broadcast && request.client == MAC);
        let answer = Answer { kind: ACK, address: nine, server: one, mask: MASK, seconds: 60, online: None };
        let reply = read(&write_answer(&request, &answer), 7, MAC, None).unwrap();
        assert_eq!((reply.kind, reply.address, reply.server, reply.seconds), (ACK, nine, Some(one), 60));
        assert_eq!((reply.mask, reply.routers.len(), reply.dns.len()), (MASK, 0, 0), "not a router yet");
        let answer = Answer {
            online: Some(Way { routers: vec![one], dns: vec![nine, one], domain: Some("lan".into()) }),
            ..answer
        };
        let reply = read(&write_answer(&request, &answer), 7, MAC, None).unwrap();
        assert_eq!((reply.routers, reply.dns), (vec![one], vec![nine, one]));
    }

    #[test]
    fn a_client_that_names_itself_is_told_its_name() {
        let more = BTreeMap::from([(61, vec![9, 8, 7])]);
        let mut bytes = message(DISCOVER, &more).write();
        let request = read_request(&bytes).unwrap();
        assert_eq!(request.client, [9, 8, 7]);
        let answer = Answer { kind: OFFER, address: MASK, server: MASK, mask: MASK, seconds: 1, online: None };
        assert!(write_answer(&request, &answer).windows(5).any(|part| part == [61, 3, 9, 8, 7]));
        bytes[24] = 10;
        assert_eq!(read_request(&bytes), None, "a relay");
    }

    #[test]
    fn sanitizes_option_12_hostname() {
        assert_eq!(clean_hostname(b"My-Laptop.home.local"), Some("my-laptop".into()));
        assert_eq!(clean_hostname(b"---bad_name!---"), Some("badname".into()));
        assert_eq!(clean_hostname(b"---"), None);
    }

    #[test]
    fn any_bytes_are_safe_to_read() {
        let mut state = 1u32;
        let mut next = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 16) as usize
        };
        for _ in 0..100_000 {
            let mut bytes = answer(ACK, 7, 9, 60);
            for _ in 0..3 {
                let at = OPTIONS + next() % (bytes.len() - OPTIONS);
                bytes[at] = next() as u8;
            }
            bytes.truncate(next() % (bytes.len() + 1));
            let _ = read(&bytes, 7, MAC, None);
            // The same as a client would send it.
            if let Some(kind) = bytes.first_mut() {
                *kind = 1;
            }
            if let Some(ethernet) = bytes.get_mut(1..3) {
                ethernet.copy_from_slice(&[1, 6]);
            }
            if let Some(request) = read_request(&bytes) {
                let answer = Answer {
                    kind: ACK,
                    address: MASK,
                    server: MASK,
                    mask: MASK,
                    seconds: 1,
                    online: Some(Way { routers: vec![MASK; 4], dns: vec![MASK; 4], domain: None }),
                };
                assert!(write_answer(&request, &answer).len() <= 548, "the most a client must take");
            }
        }
    }
}
