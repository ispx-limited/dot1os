//! Who tried to join and could not, worked out from what hostapd says of each step.
//!
//! The words come from hostapd, and the numbers of the reasons from the standard for Wi-Fi.
//! Anybody nearby can cause these lines, so what is remembered has a limit.

use crate::hardware::Refused;
use dot1os_sdk::Mac;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

/// The answer to a wrong password.
const WRONG_PASSWORD: u32 = 15;
const FULL: u32 = 17;
const OTHER: u32 = 1;
/// What was sent was not acknowledged, because of a weak signal or a busy channel.
const NOT_HEARD: u32 = 34;

/// hostapd agrees with a right password at once, and says nothing about a wrong one.
const AT_ONCE: Duration = Duration::from_secs(1);
const FORGET: Duration = Duration::from_secs(30);
const MOST: usize = 64;

#[derive(Default)]
struct Try {
    /// When it showed that it knows the password, while there is no answer to that.
    proving: Option<Instant>,
    joined: bool,
    wrong_password: bool,
    started: Option<Instant>,
}

#[derive(Default)]
pub struct Joins {
    /// By the port of the network, and the address of who tries.
    trying: BTreeMap<(String, Mac), Try>,
    refused: Vec<Refused>,
    moved: BTreeSet<(String, Mac)>,
    joined: Vec<(String, Mac)>,
    left: Vec<(String, Mac, u32)>,
    reasons: BTreeMap<(String, Mac), u32>,
}

impl Joins {
    /// Takes in a line such as `wifi1: STA 02:00:00:00:01:00 WPA: event 1 notification`.
    pub fn heard(&mut self, line: &str, now: Instant) {
        let Some((network, said)) = line.split_once(": ") else { return };
        let mut words = said.splitn(3, ' ');
        let (first, second, rest) =
            (words.next().unwrap_or(""), words.next().unwrap_or(""), words.next().unwrap_or(""));
        let Some(mac) = Mac::parse(second) else { return };
        let who = (network.to_string(), mac);
        match first {
            "AP-STA-CONNECTED" => {
                self.trying.remove(&who);
                self.reasons.remove(&who);
                if self.joined.len() < MOST {
                    self.joined.push(who.clone());
                }
                self.moved.insert(who);
                return;
            }
            "AP-STA-DISCONNECTED" => {
                let reason = self.reasons.remove(&who).unwrap_or(0);
                if self.left.len() < MOST {
                    self.left.push((who.0.clone(), who.1, reason));
                }
                self.moved.insert(who);
                return;
            }
            "AP-REJECTED-MAX-STA" => return self.fail(who, FULL, 0),
            "AP-STA-POSSIBLE-PSK-MISMATCH" => {
                if let Some(attempt) = self.trying.get_mut(&who) {
                    attempt.wrong_password = true;
                }
                return;
            }
            "STA" => {}
            _ => return,
        }
        let has = |words: &str| rest.contains(words);
        let known = self.trying.get(&who);
        if known.is_some_and(|attempt| attempt.proving.is_some()) && !has("MLME-AUTHENTICATE") {
            // It goes on to something else, so there was no agreement.
            return self.fail(who, WRONG_PASSWORD, 0);
        }
        if has("did not acknowledge association response") {
            return self.fail(who, 0, NOT_HEARD);
        }
        if has("reject association") {
            return self.fail(who, OTHER, 0);
        }
        if let Some(reason) = rest
            .split("MLME-DEAUTHENTICATE.indication(")
            .nth(1)
            .or_else(|| rest.split("MLME-DISASSOCIATE.indication(").nth(1))
        {
            let reason = reason.trim_end_matches(')').rsplit(' ').next().and_then(|reason| reason.parse().ok());
            if let Some(code) = reason
                && (self.reasons.contains_key(&who) || self.reasons.len() < MOST)
            {
                self.reasons.insert(who.clone(), code);
            }
            let wrong_password = known.filter(|attempt| attempt.joined).map(|attempt| attempt.wrong_password);
            if let Some(wrong_password) = wrong_password {
                let status = if wrong_password { WRONG_PASSWORD } else { 0 };
                self.fail(who, status, reason.unwrap_or(OTHER));
            }
            return;
        }
        let proves = has("RX confirm, status=0 ");
        if !proves && !has("MLME-AUTHENTICATE") && !has(": associated (aid") {
            return;
        }
        if known.is_none() && self.trying.len() >= MOST {
            return;
        }
        let attempt = self.trying.entry(who).or_default();
        attempt.started.get_or_insert(now);
        attempt.proving = proves.then_some(now);
        attempt.joined |= has(": associated (aid");
    }

    fn fail(&mut self, who: (String, Mac), status: u32, reason: u32) {
        self.trying.remove(&who);
        if self.refused.len() < MOST {
            self.refused.push(Refused { network: who.0, mac: who.1, status, reason });
        }
    }

    /// Who joined or left since the last time.
    pub fn moved(&mut self) -> BTreeSet<(String, Mac)> {
        std::mem::take(&mut self.moved)
    }

    /// Stations that completed association since the last time.
    pub fn joined(&mut self) -> Vec<(String, Mac)> {
        std::mem::take(&mut self.joined)
    }

    /// Stations that disassociated since the last time, with any reported reason code.
    pub fn left(&mut self) -> Vec<(String, Mac, u32)> {
        std::mem::take(&mut self.left)
    }

    /// Those who could not join since the last time.
    pub fn refused(&mut self, now: Instant) -> Vec<Refused> {
        let late = |at: &Instant, limit| now.saturating_duration_since(*at) > limit;
        for ((network, mac), _) in
            self.trying.extract_if(.., |_, attempt| attempt.proving.as_ref().is_some_and(|at| late(at, AT_ONCE)))
        {
            self.refused.push(Refused { network, mac, status: WRONG_PASSWORD, reason: 0 });
        }
        self.trying.retain(|_, attempt| attempt.started.as_ref().is_some_and(|at| !late(at, FORGET)));
        std::mem::take(&mut self.refused)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHO: &str = "02:00:00:00:03:00";

    /// The lines as hostapd wrote them, with `*` for who it was.
    fn after(lines: &str, wait: u64) -> Vec<(u32, u32)> {
        let (mut joins, now) = (Joins::default(), Instant::now());
        for line in lines.lines().map(str::trim).filter(|line| !line.is_empty()) {
            joins.heard(&format!("wifi2: {}", line.replace('*', WHO)), now);
        }
        let refused = joins.refused(now + Duration::from_secs(wait));
        assert!(refused.iter().all(|one| one.network == "wifi2" && Some(one.mac) == Mac::parse(WHO)));
        refused.iter().map(|one| (one.status, one.reason)).collect()
    }

    const PROVES: &str = "STA * IEEE 802.11: start SAE authentication (RX commit, status=126 (SAE_HASH_TO_ELEMENT))
        STA * IEEE 802.11: SAE authentication (RX confirm, status=0 (SUCCESS))\n";
    const JOINS: &str = "STA * MLME: MLME-AUTHENTICATE.indication(*, unknown)
        STA * MLME: MLME-DELETEKEYS.request(*)
        STA * IEEE 802.11: association OK (aid 1)\n";
    const IN: &str = "STA * IEEE 802.11: associated (aid 1)
        STA * WPA: sending 1/4 msg of 4-Way Handshake\n";

    #[test]
    fn a_good_join_is_nothing_to_tell() {
        let good = format!("{PROVES}{JOINS}{IN}AP-STA-CONNECTED * auth_alg=sae\nEAPOL-4WAY-HS-COMPLETED *");
        assert_eq!(after(&good, 60), []);
        let leaves = "AP-STA-DISCONNECTED *\nSTA * MLME: MLME-DEAUTHENTICATE.indication(*, 3)";
        assert_eq!(after(&format!("{good}\n{leaves}"), 60), []);
        let mut joins = Joins::default();
        good.lines().for_each(|line| joins.heard(&format!("wifi2: {}", line.trim().replace('*', WHO)), Instant::now()));
        assert_eq!(joins.moved(), [("wifi2".to_string(), Mac([2, 0, 0, 0, 3, 0]))].into());
        assert_eq!(joins.moved().len(), 0);
        assert_eq!(after("nonsense\nwifi1\n: STA\nSTA x WPA: y\nAP-ENABLED \nSTA", 60), []);
    }

    #[test]
    fn each_failure_has_its_number() {
        let wrong = "STA * WPA: invalid MIC in msg 2/4 of 4-Way Handshake\nAP-STA-POSSIBLE-PSK-MISMATCH *\n";
        let ended = "STA * MLME: MLME-DEAUTHENTICATE.indication(*, 15)\n";
        for (name, lines, wait, expected) in [
            ("a wrong password for WPA3", PROVES.to_string(), 2, vec![(15, 0)]),
            ("that is too early to say", PROVES.to_string(), 0, vec![]),
            ("three tries with it", format!("{PROVES}{PROVES}{PROVES}"), 2, vec![(15, 0); 3]),
            ("a wrong password for WPA2", format!("{JOINS}{IN}{wrong}{wrong}{ended}"), 0, vec![(15, 15)]),
            ("no answer to the keys", format!("{JOINS}{IN}{ended}"), 0, vec![(0, 15)]),
            (
                "a weak signal",
                format!("{PROVES}{JOINS}STA * IEEE 802.11: did not acknowledge association response"),
                0,
                vec![(0, 34)],
            ),
            ("no room", "AP-REJECTED-MAX-STA *".into(), 0, vec![(17, 0)]),
        ] {
            assert_eq!(after(&lines, wait), expected, "{name}");
        }
    }

    #[test]
    fn tracks_joined_and_left_with_reason_codes() {
        let (mut joins, now) = (Joins::default(), Instant::now());
        let mac = Mac::parse(WHO).unwrap();
        joins.heard(&format!("wifi2: AP-STA-CONNECTED {WHO} auth_alg=sae"), now);
        assert_eq!(joins.joined(), vec![("wifi2".to_string(), mac)]);
        assert!(joins.joined().is_empty());

        joins.heard(&format!("wifi2: STA {WHO} MLME: MLME-DISASSOCIATE.indication({WHO}, 8)"), now);
        joins.heard(&format!("wifi2: AP-STA-DISCONNECTED {WHO}"), now);
        assert_eq!(joins.left(), vec![("wifi2".to_string(), mac, 8)]);
        assert!(joins.left().is_empty());

        joins.heard(&format!("wifi2: AP-STA-DISCONNECTED {WHO}"), now);
        assert_eq!(joins.left(), vec![("wifi2".to_string(), mac, 0)]);
    }

    #[test]
    fn strangers_cannot_fill_the_memory() {
        let (mut joins, now) = (Joins::default(), Instant::now());
        for number in 0..5000u32 {
            let [_, _, a, b] = number.to_be_bytes();
            for line in PROVES.lines() {
                joins.heard(
                    &format!("wifi1: {}", line.trim().replace('*', &format!("02:00:00:00:{a:02x}:{b:02x}"))),
                    now,
                );
            }
            joins.heard(&format!("wifi1: AP-REJECTED-MAX-STA 02:00:00:01:{a:02x}:{b:02x}"), now);
        }
        assert!(joins.trying.len() <= MOST && joins.refused.len() <= MOST);
        assert!(joins.joined.len() <= MOST && joins.left.len() <= MOST && joins.reasons.len() <= MOST);
    }
}
