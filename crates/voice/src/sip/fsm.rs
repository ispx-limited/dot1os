//! Pure sans-I/O SIP/2.0 client state machine (RFC 3261).
//!
//! Takes `(Event, Instant)` inputs and returns [`Action`] commands plus the
//! next deadline, with zero sockets, threads, or hardware access so every
//! transition can be deterministically unit-tested.

use crate::objects::{ClientStatus, RegisterMode, Transport};
use crate::sip::auth::{Challenge, digest_authorization, make_cnonce, parse_challenge};
use crate::sip::message::{SipMessage, StartLine};
use std::time::{Duration, Instant};

const USER_AGENT: &str = "dot1os-voice/0.4";
const MIN_REFRESH_SECS: u64 = 10;
const MAX_STALE_RETRIES: u32 = 3;

/// Configuration snapshot driving one [`ClientFsm`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientConfig {
    pub enable: bool,
    pub quiescent: bool,
    pub register_mode: RegisterMode,
    pub transport: Transport,
    pub register_uri: String,
    pub request_uri: String,
    pub auth_user: String,
    pub auth_password: String,
    pub contact_ip: String,
    pub contact_port: u16,
    pub contact_uri: String,
    pub expected_realm: String,
    pub registration_period: u32,
    pub register_expires: u32,
    pub retry_interval: u32,
    pub timer_t1_ms: u32,
    pub timer_t2_ms: u32,
    pub timer_t4_ms: u32,
    pub timer_login_rejected: u32,
    pub no_login_retry: bool,
    pub timer_reg_failed: u32,
    pub ping_interval: u32,
}

/// Action emitted by [`ClientFsm`] to the transport layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Send(SipMessage),
}

/// Snapshot of state reported back to the TR-104 manager.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FsmSnapshot {
    pub status: ClientStatus,
    pub unanswered_attempts: u32,
    pub expires_at_unix: Option<u64>,
    pub contact_ip: String,
    pub contact_port: u16,
    pub user_agent: String,
}

#[derive(Debug, Clone)]
struct PendingTx {
    method: String,
    branch: String,
    cseq: u32,
    sent_auth: bool,
    is_deregister: bool,
    retransmit_count: u32,
    msg: SipMessage,
    next_retransmit: Option<Instant>,
    timeout_at: Instant,
}

/// Deterministic SIP registration and keepalive state machine for one client row.
pub struct ClientFsm {
    cfg: ClientConfig,
    status: ClientStatus,
    call_id: String,
    from_tag: String,
    cseq: u32,
    tx_seq: u32,
    nat_ip: Option<String>,
    nat_port: Option<u16>,
    nat_reregistered: bool,
    challenge: Option<Challenge>,
    nc: u32,
    stale_retries: u32,
    unanswered_attempts: u32,
    pending: Option<PendingTx>,
    refresh_at: Option<Instant>,
    retry_at: Option<Instant>,
    ping_at: Option<Instant>,
    expires_at: Option<Instant>,
    expires_at_unix: Option<u64>,
    login_stopped: bool,
}

impl ClientFsm {
    pub fn new(cfg: ClientConfig, call_id_seed: &str, now: Instant) -> Self {
        let fsm = Self {
            cfg,
            status: ClientStatus::Disabled,
            call_id: format!("reg-{call_id_seed}"),
            from_tag: format!("t-{call_id_seed}"),
            cseq: 0,
            tx_seq: 0,
            nat_ip: None,
            nat_port: None,
            nat_reregistered: false,
            challenge: None,
            nc: 0,
            stale_retries: 0,
            unanswered_attempts: 0,
            pending: None,
            refresh_at: None,
            retry_at: None,
            ping_at: None,
            expires_at: None,
            expires_at_unix: None,
            login_stopped: false,
        };
        let _ = now;
        fsm
    }

    pub fn config(&self) -> &ClientConfig {
        &self.cfg
    }

    pub fn snapshot(&self) -> FsmSnapshot {
        FsmSnapshot {
            status: self.status,
            unanswered_attempts: self.unanswered_attempts,
            expires_at_unix: self.expires_at_unix,
            contact_ip: self.effective_ip().to_string(),
            contact_port: self.effective_port(),
            user_agent: USER_AGENT.to_string(),
        }
    }

    pub fn status(&self) -> ClientStatus {
        self.status
    }

    /// Starts registration (or marks `Up` directly for `STATIC` mode).
    pub fn start(&mut self, now: Instant) -> Vec<Action> {
        if !self.cfg.enable {
            self.status = ClientStatus::Disabled;
            return Vec::new();
        }
        if self.cfg.quiescent {
            self.status = ClientStatus::Quiescent;
            return Vec::new();
        }
        if self.cfg.register_mode == RegisterMode::STATIC {
            self.status = ClientStatus::Up;
            self.expires_at = None;
            self.expires_at_unix = None;
            self.schedule_ping(now);
            return Vec::new();
        }
        self.send_register(false, false, now)
    }

    /// Sends a clean `Expires: 0` deregistration when shutting down or changing WAN IP.
    pub fn deregister(&mut self, now: Instant) -> Vec<Action> {
        self.refresh_at = None;
        self.retry_at = None;
        self.ping_at = None;
        self.expires_at = None;
        self.expires_at_unix = None;
        if self.cfg.register_mode == RegisterMode::STATIC {
            self.status = ClientStatus::Disabled;
            return Vec::new();
        }
        if self.status != ClientStatus::Up && self.status != ClientStatus::Registering {
            self.pending = None;
            self.status = ClientStatus::Disabled;
            return Vec::new();
        }
        self.status = ClientStatus::Deregistering;
        self.send_register(true, false, now)
    }

    /// Resets call-ID epoch and re-registers immediately after a local WAN IP change.
    pub fn wan_ip_changed(&mut self, new_ip: String, new_call_id_seed: &str, now: Instant) -> Vec<Action> {
        self.cfg.contact_ip = new_ip;
        self.nat_ip = None;
        self.nat_port = None;
        self.nat_reregistered = false;
        self.challenge = None;
        self.nc = 0;
        self.stale_retries = 0;
        self.pending = None;
        self.refresh_at = None;
        self.retry_at = None;
        self.ping_at = None;
        self.login_stopped = false;
        self.call_id = format!("reg-{new_call_id_seed}");
        self.from_tag = format!("t-{new_call_id_seed}");
        self.cseq = 0;
        self.start(now)
    }

    /// Handles a parsed SIP message received from the registrar/proxy.
    pub fn on_message(&mut self, msg: SipMessage, now: Instant, now_unix: u64) -> Vec<Action> {
        match &msg.start {
            StartLine::Request { method, .. } => self.on_request(&msg, method, now),
            StartLine::Response { code, .. } => self.on_response(&msg, *code, now, now_unix),
        }
    }

    /// Drives retransmissions, transaction timeouts, registration refreshes, and keepalives.
    pub fn on_tick(&mut self, now: Instant) -> Vec<Action> {
        let mut actions = Vec::new();

        if let Some(mut tx) = self.pending.take() {
            if now >= tx.timeout_at {
                if tx.is_deregister {
                    self.status = ClientStatus::Disabled;
                    return actions;
                }
                self.unanswered_attempts = self.unanswered_attempts.saturating_add(1);
                self.status = ClientStatus::ErrorNetwork;
                self.expires_at = None;
                self.expires_at_unix = None;
                self.ping_at = None;
                let wait = self.cfg.retry_interval.max(1) as u64;
                self.retry_at = Some(now + Duration::from_secs(wait));
                return actions;
            }
            if let Some(at) = tx.next_retransmit
                && now >= at
                && self.cfg.transport == Transport::UDP
            {
                let t1 = u64::from(self.cfg.timer_t1_ms.max(100));
                let t2 = u64::from(self.cfg.timer_t2_ms.max(self.cfg.timer_t1_ms.max(100)));
                let shift = tx.retransmit_count.min(6);
                let delay = (t1.saturating_mul(1u64 << shift)).min(t2);
                tx.retransmit_count = tx.retransmit_count.saturating_add(1);
                tx.next_retransmit = Some(now + Duration::from_millis(delay));
                actions.push(Action::Send(tx.msg.clone()));
            }
            self.pending = Some(tx);
            return actions;
        }

        if let Some(at) = self.retry_at
            && now >= at
            && !self.login_stopped
            && self.cfg.enable
            && !self.cfg.quiescent
        {
            self.retry_at = None;
            return self.send_register(false, false, now);
        }

        if let Some(at) = self.refresh_at
            && now >= at
            && self.cfg.enable
            && !self.cfg.quiescent
        {
            self.refresh_at = None;
            return self.send_register(false, false, now);
        }

        if let Some(at) = self.ping_at
            && now >= at
            && self.status == ClientStatus::Up
        {
            self.ping_at = None;
            actions.extend(self.send_options(now));
        }

        actions
    }

    /// Returns the earliest time [`ClientFsm::on_tick`] needs to be called.
    pub fn next_deadline(&self) -> Option<Instant> {
        let mut best: Option<Instant> = None;
        let mut consider = |t: Option<Instant>| {
            if let Some(t) = t {
                best = Some(match best {
                    Some(cur) if cur <= t => cur,
                    _ => t,
                });
            }
        };
        if let Some(tx) = &self.pending {
            consider(tx.next_retransmit);
            consider(Some(tx.timeout_at));
        }
        consider(self.retry_at);
        consider(self.refresh_at);
        consider(self.ping_at);
        best
    }

    fn on_request(&mut self, req: &SipMessage, method: &str, _now: Instant) -> Vec<Action> {
        if !method.eq_ignore_ascii_case("OPTIONS") && !method.eq_ignore_ascii_case("NOTIFY") {
            return Vec::new();
        }
        let mut headers = Vec::new();
        for via in req.headers("Via") {
            headers.push(("Via".into(), via.to_string()));
        }
        if let Some(from) = req.header("From") {
            headers.push(("From".into(), from.to_string()));
        }
        if let Some(to) = req.header("To") {
            let to_val = if to.contains(";tag=") { to.to_string() } else { format!("{to};tag={}", self.from_tag) };
            headers.push(("To".into(), to_val));
        }
        if let Some(cid) = req.header("Call-ID") {
            headers.push(("Call-ID".into(), cid.to_string()));
        }
        if let Some(cseq) = req.header("CSeq") {
            headers.push(("CSeq".into(), cseq.to_string()));
        }
        headers.push(("User-Agent".into(), USER_AGENT.into()));
        headers.push(("Allow".into(), "OPTIONS, NOTIFY".into()));
        vec![Action::Send(SipMessage {
            start: StartLine::Response { code: 200, reason: "OK".into() },
            headers,
            body: Vec::new(),
        })]
    }

    fn on_response(&mut self, resp: &SipMessage, code: u16, now: Instant, now_unix: u64) -> Vec<Action> {
        let Some(tx) = self.pending.as_ref() else { return Vec::new() };
        let Some((cseq, method)) = resp.cseq() else { return Vec::new() };
        if cseq != tx.cseq || !method.eq_ignore_ascii_case(&tx.method) {
            return Vec::new();
        }
        if let Some(branch) = resp.top_via_branch()
            && branch != tx.branch
        {
            return Vec::new();
        }
        if code < 200 {
            return Vec::new();
        }

        let tx = self.pending.take().unwrap();
        if tx.method == "OPTIONS" {
            if (200..300).contains(&code) {
                self.schedule_ping(now);
                return Vec::new();
            }
            if code == 401 || code == 407 {
                // Keepalive accepted by registrar challenge means dialog is alive.
                self.schedule_ping(now);
                return Vec::new();
            }
            self.status = ClientStatus::Registering;
            return self.send_register(false, false, now);
        }

        // REGISTER response handling.
        if tx.is_deregister {
            if (code == 401 || code == 407)
                && !tx.sent_auth
                && let Some(ch) = extract_challenge(resp, code)
            {
                self.challenge = Some(ch);
                return self.send_register(true, true, now);
            }
            self.status = ClientStatus::Disabled;
            self.expires_at = None;
            self.expires_at_unix = None;
            return Vec::new();
        }

        match code {
            200..=299 => {
                self.stale_retries = 0;
                self.login_stopped = false;
                self.retry_at = None;

                let (received, rport) = resp.top_via_nat();
                let mut nat_changed = false;
                if let Some(ip) = received
                    && ip != self.effective_ip()
                {
                    self.nat_ip = Some(ip);
                    nat_changed = true;
                }
                if let Some(port) = rport
                    && port != self.effective_port()
                {
                    self.nat_port = Some(port);
                    nat_changed = true;
                }
                if nat_changed && !self.nat_reregistered {
                    self.nat_reregistered = true;
                    return self.send_register(false, self.challenge.is_some(), now);
                }

                let granted = resp.expires().unwrap_or(self.cfg.register_expires).max(MIN_REFRESH_SECS as u32) as u64;
                let default_refresh = ((granted * 4) / 5).max(MIN_REFRESH_SECS);
                let refresh = if self.cfg.registration_period > 0 {
                    default_refresh.min(u64::from(self.cfg.registration_period)).max(MIN_REFRESH_SECS)
                } else {
                    default_refresh
                };
                self.status = ClientStatus::Up;
                self.expires_at = Some(now + Duration::from_secs(granted));
                self.expires_at_unix = Some(now_unix.saturating_add(granted));
                self.refresh_at = Some(now + Duration::from_secs(refresh));
                self.schedule_ping(now);
                Vec::new()
            }
            401 | 407 => {
                let Some(ch) = extract_challenge(resp, code) else {
                    self.mark_auth_failed(now);
                    return Vec::new();
                };
                if !self.cfg.expected_realm.is_empty() && ch.realm != self.cfg.expected_realm {
                    self.mark_auth_failed(now);
                    return Vec::new();
                }
                if ch.stale && self.stale_retries < MAX_STALE_RETRIES {
                    self.stale_retries += 1;
                    self.challenge = Some(ch);
                    return self.send_register(false, true, now);
                }
                if !tx.sent_auth && (!self.cfg.auth_user.is_empty() || !self.cfg.auth_password.is_empty()) {
                    self.challenge = Some(ch);
                    return self.send_register(false, true, now);
                }
                self.mark_auth_failed(now);
                Vec::new()
            }
            423 => {
                if let Some(min_exp) = resp.header_u32("Min-Expires")
                    && min_exp > self.cfg.register_expires
                {
                    self.cfg.register_expires = min_exp.min(86400);
                    return self.send_register(false, self.challenge.is_some(), now);
                }
                self.mark_reg_failed(now, None);
                Vec::new()
            }
            503 => {
                let retry = resp.header_u32("Retry-After");
                self.mark_reg_failed(now, retry);
                Vec::new()
            }
            _ => {
                self.mark_reg_failed(now, None);
                Vec::new()
            }
        }
    }

    fn mark_auth_failed(&mut self, now: Instant) {
        self.status = ClientStatus::ErrorRegistration;
        self.expires_at = None;
        self.expires_at_unix = None;
        self.ping_at = None;
        self.refresh_at = None;
        if self.cfg.no_login_retry || self.cfg.timer_login_rejected == 0 {
            self.login_stopped = true;
            self.retry_at = None;
        } else {
            self.retry_at = Some(now + Duration::from_secs(u64::from(self.cfg.timer_login_rejected)));
        }
    }

    fn mark_reg_failed(&mut self, now: Instant, retry_after: Option<u32>) {
        self.status = ClientStatus::ErrorRegistration;
        self.expires_at = None;
        self.expires_at_unix = None;
        self.ping_at = None;
        self.refresh_at = None;
        let delay = retry_after.unwrap_or_else(|| self.cfg.timer_reg_failed.max(self.cfg.retry_interval).max(1));
        self.retry_at = Some(now + Duration::from_secs(u64::from(delay)));
    }

    fn send_register(&mut self, is_deregister: bool, with_auth: bool, now: Instant) -> Vec<Action> {
        self.cseq = self.cseq.saturating_add(1);
        self.tx_seq = self.tx_seq.saturating_add(1);
        let branch = format!("z9hG4bK-{}-{}", self.from_tag, self.tx_seq);
        let proto = transport_upper(self.cfg.transport);
        let ip = self.effective_ip().to_string();
        let port = self.effective_port();
        let contact_user = extract_user(&self.cfg.register_uri);
        let contact = if !self.cfg.contact_uri.is_empty() {
            format!("<{}>", self.cfg.contact_uri)
        } else {
            let contact_params = match self.cfg.transport {
                Transport::UDP => String::new(),
                Transport::TCP => ";transport=tcp".to_string(),
                Transport::TLS => ";transport=tls".to_string(),
            };
            format!("<sip:{contact_user}@{}:{port}{contact_params}>", format_host(&ip))
        };
        let expires = if is_deregister { 0 } else { self.cfg.register_expires };

        let mut headers = vec![
            ("Via".into(), format!("SIP/2.0/{proto} {}:{port};rport;branch={branch}", format_host(&ip))),
            ("Max-Forwards".into(), "70".into()),
            ("From".into(), format!("<{}>;tag={}", self.cfg.register_uri, self.from_tag)),
            ("To".into(), format!("<{}>", self.cfg.register_uri)),
            ("Call-ID".into(), self.call_id.clone()),
            ("CSeq".into(), format!("{} REGISTER", self.cseq)),
            ("Contact".into(), contact),
            ("Expires".into(), expires.to_string()),
            ("User-Agent".into(), USER_AGENT.into()),
        ];

        let mut sent_auth = false;
        if with_auth && let Some(ch) = self.challenge.clone() {
            self.nc = self.nc.saturating_add(1);
            let cnonce = make_cnonce();
            let user = if self.cfg.auth_user.is_empty() { contact_user } else { &self.cfg.auth_user };
            if let Ok(auth_val) = digest_authorization(
                &ch,
                user,
                &self.cfg.auth_password,
                "REGISTER",
                &self.cfg.request_uri,
                self.nc,
                &cnonce,
            ) {
                headers.push(("Authorization".into(), auth_val));
                sent_auth = true;
            }
        }

        let msg = SipMessage {
            start: StartLine::Request { method: "REGISTER".into(), uri: self.cfg.request_uri.clone() },
            headers,
            body: Vec::new(),
        };
        let t1 = u64::from(self.cfg.timer_t1_ms.max(100));
        let next_retransmit =
            if self.cfg.transport == Transport::UDP { Some(now + Duration::from_millis(t1)) } else { None };
        let timeout_at = now + Duration::from_millis(t1.saturating_mul(64));

        self.pending = Some(PendingTx {
            method: "REGISTER".into(),
            branch,
            cseq: self.cseq,
            sent_auth,
            is_deregister,
            retransmit_count: 0,
            msg: msg.clone(),
            next_retransmit,
            timeout_at,
        });
        if !is_deregister && self.status != ClientStatus::Up {
            self.status = ClientStatus::Registering;
        }
        vec![Action::Send(msg)]
    }

    fn send_options(&mut self, now: Instant) -> Vec<Action> {
        self.cseq = self.cseq.saturating_add(1);
        self.tx_seq = self.tx_seq.saturating_add(1);
        let branch = format!("z9hG4bK-{}-{}", self.from_tag, self.tx_seq);
        let proto = transport_upper(self.cfg.transport);
        let ip = self.effective_ip().to_string();
        let port = self.effective_port();
        let headers = vec![
            ("Via".into(), format!("SIP/2.0/{proto} {}:{port};rport;branch={branch}", format_host(&ip))),
            ("Max-Forwards".into(), "70".into()),
            ("From".into(), format!("<{}>;tag={}", self.cfg.register_uri, self.from_tag)),
            ("To".into(), format!("<{}>", self.cfg.request_uri)),
            ("Call-ID".into(), self.call_id.clone()),
            ("CSeq".into(), format!("{} OPTIONS", self.cseq)),
            ("User-Agent".into(), USER_AGENT.into()),
        ];
        let msg = SipMessage {
            start: StartLine::Request { method: "OPTIONS".into(), uri: self.cfg.request_uri.clone() },
            headers,
            body: Vec::new(),
        };
        let t1 = u64::from(self.cfg.timer_t1_ms.max(100));
        let next_retransmit =
            if self.cfg.transport == Transport::UDP { Some(now + Duration::from_millis(t1)) } else { None };
        let timeout_at = now + Duration::from_millis(t1.saturating_mul(64));
        self.pending = Some(PendingTx {
            method: "OPTIONS".into(),
            branch,
            cseq: self.cseq,
            sent_auth: false,
            is_deregister: false,
            retransmit_count: 0,
            msg: msg.clone(),
            next_retransmit,
            timeout_at,
        });
        vec![Action::Send(msg)]
    }

    fn schedule_ping(&mut self, now: Instant) {
        if self.cfg.ping_interval > 0 {
            self.ping_at = Some(now + Duration::from_secs(u64::from(self.cfg.ping_interval)));
        } else {
            self.ping_at = None;
        }
    }

    fn effective_ip(&self) -> &str {
        self.nat_ip.as_deref().unwrap_or(&self.cfg.contact_ip)
    }

    fn effective_port(&self) -> u16 {
        self.nat_port.unwrap_or(self.cfg.contact_port)
    }
}

fn extract_challenge(resp: &SipMessage, code: u16) -> Option<Challenge> {
    let name = if code == 407 { "Proxy-Authenticate" } else { "WWW-Authenticate" };
    resp.headers(name).into_iter().find_map(parse_challenge)
}

fn extract_user(uri: &str) -> &str {
    let no_scheme = uri.strip_prefix("sips:").or_else(|| uri.strip_prefix("sip:")).unwrap_or(uri);
    no_scheme.split_once('@').map_or("voice", |(u, _)| u)
}

fn format_host(ip: &str) -> String {
    if ip.contains(':') && !ip.starts_with('[') { format!("[{ip}]") } else { ip.to_string() }
}

fn transport_upper(t: Transport) -> &'static str {
    match t {
        Transport::UDP => "UDP",
        Transport::TCP => "TCP",
        Transport::TLS => "TLS",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_cfg(transport: Transport) -> ClientConfig {
        ClientConfig {
            enable: true,
            quiescent: false,
            register_mode: RegisterMode::RFC3261,
            transport,
            register_uri: "sip:1001@203.0.113.5".into(),
            request_uri: "sip:203.0.113.5".into(),
            auth_user: "1001".into(),
            auth_password: "secret".into(),
            contact_ip: "192.0.2.10".into(),
            contact_port: 50600,
            contact_uri: String::new(),
            expected_realm: String::new(),
            registration_period: 0,
            register_expires: 120,
            retry_interval: 30,
            timer_t1_ms: 500,
            timer_t2_ms: 4000,
            timer_t4_ms: 5000,
            timer_login_rejected: 300,
            no_login_retry: false,
            timer_reg_failed: 60,
            ping_interval: 15,
        }
    }

    fn reply_for(req: &SipMessage, code: u16, reason: &str, extra: Vec<(&str, &str)>) -> SipMessage {
        let mut headers = vec![
            ("Via".into(), req.header("Via").unwrap().to_string()),
            ("From".into(), req.header("From").unwrap().to_string()),
            ("To".into(), format!("{};tag=srv1", req.header("To").unwrap())),
            ("Call-ID".into(), req.header("Call-ID").unwrap().to_string()),
            ("CSeq".into(), req.header("CSeq").unwrap().to_string()),
        ];
        for (k, v) in extra {
            headers.push((k.into(), v.into()));
        }
        SipMessage { start: StartLine::Response { code, reason: reason.into() }, headers, body: Vec::new() }
    }

    #[test]
    fn registers_with_digest_keeps_call_id_and_answers_options() {
        let now = Instant::now();
        let mut fsm = ClientFsm::new(test_cfg(Transport::UDP), "seed1", now);
        let acts = fsm.start(now);
        assert_eq!(fsm.status(), ClientStatus::Registering);
        let Action::Send(req1) = &acts[0];
        let call_id = req1.header("Call-ID").unwrap().to_string();

        let ch = reply_for(
            req1,
            401,
            "Unauthorized",
            vec![("WWW-Authenticate", "Digest realm=\"pbx\", nonce=\"abc\", algorithm=MD5, qop=\"auth\"")],
        );
        let acts = fsm.on_message(ch, now, 1_700_000_000);
        let Action::Send(req2) = &acts[0];
        assert_eq!(req2.header("Call-ID").unwrap(), call_id);
        assert!(req2.header("Authorization").unwrap().contains("username=\"1001\""));

        let ok = reply_for(req2, 200, "OK", vec![("Expires", "120")]);
        assert!(fsm.on_message(ok, now, 1_700_000_000).is_empty());
        assert_eq!(fsm.status(), ClientStatus::Up);
        assert_eq!(fsm.snapshot().expires_at_unix, Some(1_700_000_120));

        // Incoming registrar OPTIONS keepalive receives 200 OK.
        let opts = SipMessage {
            start: StartLine::Request { method: "OPTIONS".into(), uri: "sip:1001@192.0.2.10:50600".into() },
            headers: vec![
                ("Via".into(), "SIP/2.0/UDP 203.0.113.5:5060;branch=z9hG4bK-opt".into()),
                ("From".into(), "<sip:pbx@203.0.113.5>;tag=p1".into()),
                ("To".into(), "<sip:1001@192.0.2.10:50600>".into()),
                ("Call-ID".into(), "opt-1".into()),
                ("CSeq".into(), "1 OPTIONS".into()),
            ],
            body: Vec::new(),
        };
        let opt_reply = fsm.on_message(opts, now, 1_700_000_001);
        let Action::Send(r) = &opt_reply[0];
        assert_eq!(r.start, StartLine::Response { code: 200, reason: "OK".into() });
        assert_eq!(r.header("Call-ID"), Some("opt-1"));
    }

    #[test]
    fn backs_off_on_rejected_credentials_and_handles_423_503_and_rport() {
        let now = Instant::now();
        let mut cfg = test_cfg(Transport::UDP);
        cfg.no_login_retry = true;
        let mut fsm = ClientFsm::new(cfg, "seed2", now);
        let Action::Send(req1) = &fsm.start(now)[0];
        let ch = reply_for(
            req1,
            401,
            "Unauthorized",
            vec![("WWW-Authenticate", "Digest realm=\"pbx\", nonce=\"n1\", algorithm=MD5")],
        );
        let Action::Send(req2) = &fsm.on_message(ch, now, 100)[0];
        let bad = reply_for(
            req2,
            401,
            "Unauthorized",
            vec![("WWW-Authenticate", "Digest realm=\"pbx\", nonce=\"n2\", algorithm=MD5")],
        );
        assert!(fsm.on_message(bad, now, 100).is_empty());
        assert_eq!(fsm.status(), ClientStatus::ErrorRegistration);
        assert!(fsm.on_tick(now + Duration::from_secs(600)).is_empty());

        // 423 Min-Expires bumps RegisterExpires and retries immediately.
        let mut fsm2 = ClientFsm::new(test_cfg(Transport::TCP), "seed3", now);
        let Action::Send(r1) = &fsm2.start(now)[0];
        let too_brief = reply_for(r1, 423, "Interval Too Brief", vec![("Min-Expires", "300")]);
        let Action::Send(r2) = &fsm2.on_message(too_brief, now, 100)[0];
        assert_eq!(r2.header("Expires"), Some("300"));

        // NAT received/rport triggers one re-register with learned contact.
        let mut ok_nat = reply_for(r2, 200, "OK", vec![("Expires", "300")]);
        ok_nat.headers[0].1 =
            format!("{};received=198.51.100.9;rport=61234", r2.header("Via").unwrap().replace(";rport", ""));
        let Action::Send(r3) = &fsm2.on_message(ok_nat, now, 100)[0];
        assert!(r3.header("Contact").unwrap().contains("198.51.100.9:61234"));
    }

    #[test]
    fn retransmits_udp_and_counts_unanswered_attempts() {
        let now = Instant::now();
        let mut fsm = ClientFsm::new(test_cfg(Transport::UDP), "seed4", now);
        assert_eq!(fsm.start(now).len(), 1);
        assert_eq!(fsm.on_tick(now + Duration::from_millis(500)).len(), 1);
        assert_eq!(fsm.on_tick(now + Duration::from_millis(1000)).len(), 1);
        assert!(fsm.on_tick(now + Duration::from_millis(32_000)).is_empty());
        assert_eq!(fsm.status(), ClientStatus::ErrorNetwork);
        assert_eq!(fsm.snapshot().unanswered_attempts, 1);
    }

    #[test]
    fn handles_static_mode_and_wan_ip_change_deregister() {
        let now = Instant::now();
        let mut cfg = test_cfg(Transport::UDP);
        cfg.register_mode = RegisterMode::STATIC;
        let mut fsm = ClientFsm::new(cfg, "seed5", now);
        assert!(fsm.start(now).is_empty());
        assert_eq!(fsm.status(), ClientStatus::Up);

        let mut fsm2 = ClientFsm::new(test_cfg(Transport::UDP), "seed6", now);
        let Action::Send(r1) = &fsm2.start(now)[0];
        let old_cid = r1.header("Call-ID").unwrap().to_string();
        let Action::Send(r2) = &fsm2.wan_ip_changed("192.0.2.20".into(), "seed6-ep2", now)[0];
        assert_ne!(r2.header("Call-ID").unwrap(), old_cid);
        assert!(r2.header("Contact").unwrap().contains("192.0.2.20"));
        let Action::Send(dereg) = &fsm2.deregister(now)[0];
        assert_eq!(dereg.header("Expires"), Some("0"));
    }

    #[test]
    fn honors_registration_period_explicit_contact_uri_and_realm_mismatch() {
        let now = Instant::now();
        let mut cfg = test_cfg(Transport::UDP);
        cfg.registration_period = 45;
        cfg.register_expires = 300;
        cfg.contact_uri = "sip:custom@198.51.100.5:5060".into();
        cfg.expected_realm = "carrier.example".into();
        let mut fsm = ClientFsm::new(cfg, "seed7", now);
        let Action::Send(req1) = &fsm.start(now)[0];
        assert_eq!(req1.header("Contact"), Some("<sip:custom@198.51.100.5:5060>"));

        // Unexpected realm fails immediately without leaking credentials.
        let wrong_realm = reply_for(
            req1,
            401,
            "Unauthorized",
            vec![("WWW-Authenticate", "Digest realm=\"rogue.example\", nonce=\"n1\", algorithm=MD5")],
        );
        assert!(fsm.on_message(wrong_realm, now, 100).is_empty());
        assert_eq!(fsm.status(), ClientStatus::ErrorRegistration);

        // Matching realm succeeds and refreshes at RegistrationPeriod (45s < 240s).
        let mut cfg2 = test_cfg(Transport::UDP);
        cfg2.registration_period = 45;
        cfg2.register_expires = 300;
        cfg2.expected_realm = "carrier.example".into();
        cfg2.ping_interval = 0;
        let mut fsm2 = ClientFsm::new(cfg2, "seed8", now);
        let Action::Send(r1) = &fsm2.start(now)[0];
        let ch = reply_for(
            r1,
            401,
            "Unauthorized",
            vec![("WWW-Authenticate", "Digest realm=\"carrier.example\", nonce=\"n2\", algorithm=MD5")],
        );
        let Action::Send(r2) = &fsm2.on_message(ch, now, 100)[0];
        let ok = reply_for(r2, 200, "OK", vec![("Expires", "300")]);
        assert!(fsm2.on_message(ok, now, 100).is_empty());
        assert_eq!(fsm2.status(), ClientStatus::Up);
        assert_eq!(fsm2.next_deadline(), Some(now + Duration::from_secs(45)));
    }
}
