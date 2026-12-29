//! Who at home has which address and which prefix over DHCPv6 (RFC 9915, 18.3 and 13).
//!
//! Prefixes are for routers at home, which have networks of their own (RFC 9818). All times are in
//! seconds since the gateway started, and nothing here looks at a clock.

use crate::home6::{PREFERRED, Until, VALID};
use crate::packet6::{
    ADVERTISE, CONFIRM, DECLINE, Group, INFORMATION, Lease, Question, REBIND, RELEASE, RENEW, REPLY, REQUEST, SOLICIT,
    Status, network, write_answer,
};
use dot1os_sdk::Gather;
use std::collections::{BTreeMap, BTreeSet};
use std::net::Ipv6Addr;

/// How long an address is left alone that somebody else was found to be using.
const USED: u64 = 3600;
/// Nobody gets more of either kind than this, and there are not more than this many in all, so that one
/// computer cannot take everything.
const EACH: usize = 4;
const ALL: usize = 512;

/// What a network has to give.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Offer {
    /// The /64 of the network, and whether addresses out of it are given.
    pub own: Option<Until>,
    pub addresses: bool,
    /// What the provider gave, if parts of it are given on, and the parts that networks have or that the
    /// provider keeps.
    pub given: Option<Until>,
    pub taken: BTreeSet<Ipv6Addr>,
    pub dns: Vec<Ipv6Addr>,
}

/// Something that somebody has.
#[derive(Debug, Clone, PartialEq)]
pub struct Binding {
    /// The row of the pool, and the numbers of the rows below it.
    pub pool: String,
    pub client_row: u32,
    pub row: u32,
    client: Vec<u8>,
    number: u32,
    pub is_prefix: bool,
    pub address: Ipv6Addr,
    /// Where it asked from, which is the way to its prefix.
    pub from: Ipv6Addr,
    pub until: u64,
}

#[derive(Default)]
pub struct Leases {
    pub all: Vec<Binding>,
    /// Addresses that somebody else was using.
    used: BTreeMap<Ipv6Addr, u64>,
}

impl Offer {
    /// Whether this can be given to somebody. For an address, the first half of its last 64 bits is zero, so
    /// that it is never one that a computer made for itself.
    fn has(&self, address: Ipv6Addr, is_prefix: bool, now: u64) -> bool {
        let good = |until: &&Until| until.valid > now;
        if is_prefix {
            self.given.as_ref().filter(good).is_some_and(|given| {
                network(address, given.length) == given.address
                    && network(address, 64) == address
                    && !self.taken.contains(&address)
            })
        } else {
            let last = u128::from(address) as u64;
            self.addresses
                && self.own.as_ref().filter(good).is_some_and(|own| network(address, 64) == own.address)
                && (0x1_0000..=0xffff_ffff).contains(&last)
        }
    }

    fn until(&self, is_prefix: bool) -> Option<&Until> {
        if is_prefix { self.given.as_ref() } else { self.own.as_ref() }
    }

    /// How long something may still be used (RFC 9096, 3.3 and 3.4).
    fn lease(&self, address: Ipv6Addr, is_prefix: bool, now: u64) -> Lease {
        let left = |of: fn(&Until) -> u64, most: u64| {
            self.until(is_prefix).map_or(0, |until| of(until).saturating_sub(now).min(most)) as u32
        };
        let (preferred, valid) = (left(|until| until.preferred, PREFERRED), left(|until| until.valid, VALID));
        Lease { address, prefix: is_prefix.then_some(64), excluded: None, preferred, valid }
    }
}

/// The lowest number from 1 that nobody has.
fn free(taken: impl Iterator<Item = u32>) -> u32 {
    let taken = taken.gather::<BTreeSet<_>>();
    (1..).find(|number| !taken.contains(number)).unwrap_or(u32::MAX)
}

impl Leases {
    /// One on each line, for when this process has to start again. Nobody at home notices that, and would
    /// not ask again for a long time.
    pub fn write(&self) -> String {
        let one = |one: &Binding| {
            let client = one.client.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
            let kind = if one.is_prefix { "prefix" } else { "address" };
            let Binding { pool, client_row, row, number, address, from, until, .. } = one;
            format!("{pool} {client_row} {row} {client} {number} {kind} {address} {from} {until}\n")
        };
        self.all.iter().map(one).collect()
    }

    pub fn read(text: &str) -> Leases {
        let one = |line: &str| {
            let parts = line.split(' ').collect::<Vec<_>>();
            let [pool, client_row, row, client, number, kind, address, from, until] = parts[..] else { return None };
            let pair = |pair: &[u8]| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok();
            Some(Binding {
                pool: pool.into(),
                client_row: client_row.parse().ok()?,
                row: row.parse().ok()?,
                client: client.as_bytes().chunks(2).map(pair).collect::<Option<_>>()?,
                number: number.parse().ok()?,
                is_prefix: kind == "prefix",
                address: address.parse().ok()?,
                from: from.parse().ok()?,
                until: until.parse().ok()?,
            })
        };
        Leases { all: text.lines().filter_map(one).collect(), ..Leases::default() }
    }

    /// What is over, or can no longer be had, is gone.
    pub fn tidy(&mut self, offers: &BTreeMap<String, Offer>, now: u64) {
        self.used.retain(|_, until| *until > now);
        self.all.retain(|one| {
            one.until > now && offers.get(&one.pool).is_some_and(|offer| offer.has(one.address, one.is_prefix, now))
        });
    }

    fn is_free(&self, address: Ipv6Addr, client: &[u8], number: u32) -> bool {
        !self.used.contains_key(&address)
            && self.all.iter().all(|one| one.address != address || (&one.client[..], one.number) == (client, number))
    }

    /// What this client gets: what it has, or what it would like, or something that follows from who it is, so
    /// that it is likely the same after the gateway started again.
    fn choose(
        &self,
        pool: &str,
        offer: &Offer,
        client: &[u8],
        number: u32,
        asked: &Group,
        now: u64,
    ) -> Option<Ipv6Addr> {
        let is_prefix = asked.prefixes;
        let same = |one: &&Binding| one.client == client && one.is_prefix == is_prefix;
        let has = self.all.iter().filter(same).find(|one| one.number == number && one.pool == pool);
        if has.is_none() && (self.all.len() >= ALL || self.all.iter().filter(same).count() >= EACH) {
            return None;
        }
        let good = |address: &Ipv6Addr| offer.has(*address, is_prefix, now) && self.is_free(*address, client, number);
        let wished =
            asked.leases.iter().filter(|lease| !is_prefix || lease.prefix == Some(64)).map(|lease| lease.address);
        let first = has.map(|one| one.address).into_iter().chain(wished).find(good);
        let until = offer.until(is_prefix)?;
        first.or_else(|| {
            let name = client
                .iter()
                .chain(&number.to_be_bytes())
                .fold(0x811c_9dc5u32, |hash, byte| (hash ^ u32::from(*byte)).wrapping_mul(0x0100_0193));
            let base = u128::from(until.address);
            if is_prefix {
                // From the end, because the networks at home are at the beginning.
                let count = 1u128 << u32::from(64 - until.length).min(16);
                (1..=count).map(|back| Ipv6Addr::from(base | (count - back) << 64)).find(good)
            } else {
                (0..64).map(|step| Ipv6Addr::from(base | u128::from(name.wrapping_add(step) | 0x1_0000))).find(good)
            }
        })
    }

    fn keep(&mut self, pool: &str, client: &[u8], number: u32, lease: &Lease, from: Ipv6Addr, now: u64) {
        let is_prefix = lease.prefix.is_some();
        let same = |one: &Binding| one.pool == pool && one.client == client;
        let old = self.all.iter().position(|one| same(one) && one.number == number && one.is_prefix == is_prefix);
        let of_client = self.all.iter().find(|one| same(one)).map(|one| one.client_row);
        let client_row =
            of_client.unwrap_or_else(|| free(self.all.iter().filter(|one| one.pool == pool).map(|one| one.client_row)));
        let rows = self.all.iter().filter(|one| same(one) && one.is_prefix == is_prefix).map(|one| one.row);
        let row = old.map_or_else(|| free(rows), |old| self.all[old].row);
        let binding = Binding {
            pool: pool.into(),
            client_row,
            row,
            client: client.into(),
            number,
            is_prefix,
            address: lease.address,
            from,
            until: now + u64::from(lease.valid),
        };
        match old {
            Some(old) => self.all[old] = binding,
            None => self.all.push(binding),
        }
    }

    /// Answers somebody at home, or says nothing.
    pub fn answer(
        &mut self,
        pool: &str,
        offer: &Offer,
        server: &[u8],
        question: &Question,
        from: Ipv6Addr,
        now: u64,
    ) -> Option<Vec<u8>> {
        let to_us = question.server.as_deref().map(|named| named == server);
        // Who has to name a server, and who must not (RFC 9915, 16).
        let in_order = match question.kind {
            SOLICIT | CONFIRM | REBIND => to_us.is_none(),
            REQUEST | RENEW | RELEASE | DECLINE => to_us == Some(true),
            INFORMATION => to_us != Some(false) && question.groups.is_empty(),
            _ => false,
        };
        if !in_order || question.client.is_empty() && question.kind != INFORMATION {
            return None;
        }
        // The way to a prefix has to be an address on the link.
        let on_link = from.is_unicast_link_local();
        let client = &question.client[..];
        let mut groups = Vec::new();
        let mut kind = REPLY;
        let mut status = None;
        match question.kind {
            INFORMATION => {}
            CONFIRM => {
                let own = offer.own.as_ref().filter(|own| own.valid > now)?;
                let mut asked = question.groups.iter().flat_map(|(_, group)| &group.leases).peekable();
                asked.peek()?;
                let all = asked.all(|lease| lease.prefix.is_none() && network(lease.address, 64) == own.address);
                status = Some(if all { Status::Success } else { Status::NotOnLink });
            }
            RELEASE | DECLINE => {
                for (number, group) in &question.groups {
                    let mut found = false;
                    for lease in &group.leases {
                        let is_it = |one: &Binding| {
                            one.client == client
                                && (one.number, one.address, one.is_prefix) == (*number, lease.address, group.prefixes)
                        };
                        let there = self.all.iter().any(is_it);
                        self.all.retain(|one| !is_it(one));
                        if there && question.kind == DECLINE {
                            self.used.insert(lease.address, now + USED);
                        }
                        found |= there;
                    }
                    if !found {
                        groups.push((
                            *number,
                            Group { prefixes: group.prefixes, status: Status::NoBinding, ..Group::default() },
                        ));
                    }
                }
                status = Some(Status::Success);
            }
            _ => {
                let commits = question.kind != SOLICIT || question.rapid;
                kind = if commits { REPLY } else { ADVERTISE };
                for (number, asked) in &question.groups {
                    let prefixes = asked.prefixes;
                    let wrong = |lease: &&Lease| {
                        !prefixes && offer.own.as_ref().is_none_or(|own| network(lease.address, 64) != own.address)
                    };
                    if question.kind == REQUEST && asked.leases.iter().any(|lease| wrong(&lease)) {
                        groups.push((*number, Group { prefixes, status: Status::NotOnLink, ..Group::default() }));
                        continue;
                    }
                    let chosen = self.choose(pool, offer, client, *number, asked, now).filter(|_| on_link);
                    let mut group = Group { prefixes, ..Group::default() };
                    if let Some(address) = chosen {
                        let lease = offer.lease(address, prefixes, now);
                        if commits {
                            self.keep(pool, client, *number, &lease, from, now);
                        }
                        group.leases.push(lease);
                    } else {
                        group.status = Status::NoneLeft;
                    }
                    if matches!(question.kind, RENEW | REBIND) {
                        // What it had and cannot have any more, such as of a prefix that the provider took back. It
                        // hears so together with the new one (RFC 9096, 3.5).
                        let gone = asked.leases.iter().filter(|lease| Some(lease.address) != chosen);
                        group.leases.extend(gone.map(|lease| Lease { preferred: 0, valid: 0, ..lease.clone() }));
                    }
                    groups.push((*number, group));
                }
                // The same for all, so that everything is asked for again together.
                let good = groups.iter().flat_map(|(_, group)| &group.leases).filter(|lease| lease.valid > 0);
                let shortest = good.map(|lease| if lease.preferred > 0 { lease.preferred } else { lease.valid }).min();
                for (_, group) in &mut groups {
                    (group.renew, group.rebind) = shortest.map_or((0, 0), |least| (least / 2, least / 5 * 4));
                }
            }
        }
        let dns = if question.dns { &offer.dns[..] } else { &[] };
        let rapid = question.kind == SOLICIT && question.rapid;
        Some(write_answer(kind, question.id, client, server, &groups, dns, status, rapid))
    }
}

/// Somebody at home who says anything, to a network that has everything to give.
#[cfg(fuzzing)]
pub fn fuzz(bytes: &[u8]) {
    let until = |address: &str, length| Until { address: address.parse().unwrap(), length, preferred: 100, valid: 200 };
    let (own, given) = (Some(until("2001:db8:1:2::", 64)), Some(until("2001:db8:1::", 56)));
    let offer = Offer { own, given, addresses: true, ..Offer::default() };
    let mut leases = Leases::default();
    if let Some(question) = crate::packet6::read_question(bytes) {
        for now in [1, 100, 300] {
            let _ = leases.answer("Pool.1.", &offer, &[0, 3, 0, 1], &question, "fe80::1".parse().unwrap(), now);
            assert!(leases.all.len() <= 2 * EACH);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packet6::tests::{US, lease};
    use crate::packet6::{Answer, read};

    const SERVER: [u8; 4] = [0, 3, 0, 9];
    const POOL: &str = "Device.DHCPv6.Server.Pool.1.";
    const PHONE: &str = "fe80::7";

    fn until(text: &str, length: u8) -> Until {
        Until { address: text.parse().unwrap(), length, preferred: 10_000, valid: 20_000 }
    }

    fn offer() -> Offer {
        let part = |number: u16| Ipv6Addr::new(0x2001, 0xdb8, 1, number, 0, 0, 0, 0);
        Offer {
            own: Some(until("2001:db8:1:2::", 64)),
            addresses: true,
            given: Some(until("2001:db8:1::", 56)),
            taken: [part(2), part(3), part(0xff)].into(),
            dns: vec!["2001:db8::53".parse().unwrap()],
        }
    }

    fn asks(kind: u8, groups: &[Group]) -> Question {
        Question {
            kind,
            id: [0, 0, 7],
            client: US.to_vec(),
            server: matches!(kind, REQUEST | RENEW | RELEASE | DECLINE).then(|| SERVER.to_vec()),
            groups: groups.iter().map(|group| (1, group.clone())).collect(),
            rapid: false,
            dns: true,
        }
    }

    fn wants(prefixes: bool, leases: &[&str]) -> Group {
        Group { prefixes, leases: leases.iter().map(|text| lease(text, 0, 0)).collect(), ..Group::default() }
    }

    impl Leases {
        fn says(&mut self, offer: &Offer, question: &Question, now: u64) -> Option<Answer> {
            let from = PHONE.parse().unwrap();
            self.answer(POOL, offer, &SERVER, question, from, now)
                .map(|bytes| read(&bytes, 7, &question.client, 1).unwrap())
        }
    }

    /// Each lease with how long it is preferred and valid.
    fn shown(answer: &Answer) -> Vec<String> {
        let one = |lease: &Lease| {
            let length = lease.prefix.map(|length| format!("/{length}")).unwrap_or_default();
            format!("{}{length} {} {}", lease.address, lease.preferred, lease.valid)
        };
        answer.groups.iter().flat_map(|group| &group.leases).map(one).collect()
    }

    #[test]
    fn a_router_at_home_gets_a_prefix_and_an_address() {
        let (mut leases, offer) = (Leases::default(), offer());
        let both = [wants(false, &[]), wants(true, &["::/56"])];
        let offered = leases.says(&offer, &asks(SOLICIT, &both), 100).unwrap();
        assert_eq!((offered.kind, leases.all.len()), (ADVERTISE, 0), "nothing is kept for who only asks");
        let first = shown(&offered);
        assert!(first[0].starts_with("2001:db8:1:2::") && first[0].ends_with(" 2700 5400"), "{first:?}");
        assert_eq!(first[1], "2001:db8:1:fe::/64 2700 5400", "the last one that nobody has");
        assert_eq!((offered.groups[0].renew, offered.groups[1].rebind), (1350, 2160), "the same for both");
        let given = leases.says(&offer, &asks(REQUEST, &offered.groups), 100).unwrap();
        assert_eq!((given.kind, shown(&given)), (REPLY, first.clone()));
        let rows = leases.all.iter().map(|one| (one.client_row, one.row, one.is_prefix)).collect::<Vec<_>>();
        assert_eq!(rows, [(1, 1, false), (1, 1, true)]);
        // It is all there after this process had to start again.
        assert_eq!(Leases::read(&leases.write()).all, leases.all);
        assert_eq!(Leases::read("x y\n\n").all, []);
        // It asks for more time later, and gets no more than the provider left.
        let more = leases.says(&offer, &asks(RENEW, &given.groups), 18_000).unwrap();
        assert!(shown(&more).iter().all(|lease| lease.ends_with(" 0 2000")), "{:?}", shown(&more));
        assert_eq!(leases.all.len(), 2);
        // Somebody else gets another one, and the first one when it is given back.
        let mut other = asks(REQUEST, &[wants(true, &["2001:db8:1:fe::/64"])]);
        other.client = vec![0, 3, 0, 1, 9];
        assert_eq!(shown(&leases.says(&offer, &other, 100).unwrap()), ["2001:db8:1:fd::/64 2700 5400"]);
        leases.says(&offer, &asks(RELEASE, &given.groups), 100);
        other.client = vec![0, 3, 0, 1, 8];
        assert_eq!(shown(&leases.says(&offer, &other, 100).unwrap()), ["2001:db8:1:fe::/64 2700 5400"]);
    }

    /// RFC 9096, 3.5, and what our own client is told by a provider.
    #[test]
    fn who_asks_for_more_after_the_prefix_changed_hears_both() {
        let mut leases = Leases::default();
        let both = [wants(false, &[]), wants(true, &[])];
        let had = leases.says(&offer(), &asks(REQUEST, &both), 100).unwrap();
        let new = Offer {
            own: Some(until("2001:db8:2:2::", 64)),
            given: Some(until("2001:db8:2::", 56)),
            taken: ["2001:db8:2:2::".parse().unwrap()].into(),
            ..offer()
        };
        leases.tidy(&[(POOL.to_string(), new.clone())].into(), 200);
        assert_eq!(leases.all, []);
        for kind in [RENEW, REBIND] {
            let told = shown(&leases.says(&new, &asks(kind, &had.groups), 200).unwrap());
            assert!(told[0].starts_with("2001:db8:2:2::") && told[1].starts_with("2001:db8:1:2::"), "{told:?}");
            assert!(told[1].ends_with(" 0 0"));
            assert_eq!(told[2..], ["2001:db8:2:ff::/64 2700 5400", "2001:db8:1:fe::/64 0 0"]);
        }
        let wrong = leases.says(&new, &asks(REQUEST, &had.groups[..1]), 200).unwrap();
        assert_eq!((wrong.groups[0].status, shown(&wrong).len()), (Status::NotOnLink, 0));
        let status = |leases: &mut Leases, group: &Group| {
            leases.says(&new, &asks(CONFIRM, std::slice::from_ref(group)), 200).map(|answer| answer.status)
        };
        assert_eq!(status(&mut leases, &had.groups[0]), Some(Status::NotOnLink));
        assert_eq!(status(&mut leases, &wants(false, &["2001:db8:2:2::9"])), Some(Status::Success));
        assert_eq!(status(&mut leases, &wants(false, &[])), None, "nothing to confirm");
    }

    #[test]
    fn a_network_gives_only_what_it_should() {
        let mut leases = Leases::default();
        let both = [wants(false, &[]), wants(true, &[])];
        let none = Offer { addresses: false, given: None, ..offer() };
        let said = leases.says(&none, &asks(SOLICIT, &both), 100).unwrap();
        assert!(said.groups.iter().all(|group| group.status == Status::Failed && group.leases.is_empty()));
        assert_eq!(said.dns.len(), 1);
        // The provider gave one network, and it is used.
        let small = Offer { given: Some(until("2001:db8:1:2::", 64)), ..offer() };
        assert!(shown(&leases.says(&small, &asks(REQUEST, &both[1..]), 100).unwrap()).is_empty());
        // An address that a computer could have made itself, that of the gateway, and one that is used.
        for wish in ["2001:db8:1:2:1::9", "2001:db8:1:2::1"] {
            let got = shown(&leases.says(&offer(), &asks(SOLICIT, &[wants(false, &[wish])]), 100).unwrap());
            assert!(!got[0].starts_with(&format!("{wish} ")), "{got:?}");
        }
        let got = leases.says(&offer(), &asks(REQUEST, &both[..1]), 100).unwrap();
        leases.says(&offer(), &asks(DECLINE, &got.groups), 100);
        let again = leases.says(&offer(), &asks(REQUEST, &both[..1]), 100).unwrap();
        assert_ne!(shown(&got), shown(&again));
        // One computer does not get everything.
        let many = (2..20).map(|number| (number, wants(true, &[]))).collect();
        leases.says(&offer(), &Question { groups: many, ..asks(REQUEST, &[]) }, 100);
        assert_eq!(leases.all.iter().filter(|one| one.is_prefix).count(), EACH);
    }

    /// RFC 9915, 16.
    #[test]
    fn a_question_that_is_out_of_order_has_no_answer() {
        let (mut leases, offer) = (Leases::default(), offer());
        for kind in [SOLICIT, REQUEST, RENEW, REBIND, RELEASE, DECLINE, CONFIRM, INFORMATION, REPLY, 12] {
            let good = asks(kind, &[wants(false, &["2001:db8:1:2::9"])]);
            let other = if good.server.is_some() { None } else { Some(SERVER.to_vec()) };
            for bad in [Question { server: other, ..good.clone() }, Question { client: Vec::new(), ..good.clone() }] {
                assert!(leases.says(&offer, &bad, 100).is_none(), "{kind}");
            }
        }
        let quick = Question { rapid: true, ..asks(SOLICIT, &[wants(true, &[])]) };
        let answer = leases.says(&offer, &quick, 100).unwrap();
        assert_eq!((answer.kind, answer.rapid, leases.all.len()), (REPLY, true, 1));
        // From further away there is no way back to a prefix.
        let far = "2001:db8::9".parse().unwrap();
        let answer = leases.answer(POOL, &offer, &SERVER, &asks(SOLICIT, &[wants(true, &[])]), far, 100).unwrap();
        assert!(shown(&read(&answer, 7, &US, 1).unwrap()).is_empty());
    }
}
