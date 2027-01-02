//! TR-104 Issue 2 VoiceService manager and minimal sans-I/O SIP client.
//!
//! Separated into three layers (decision 0049):
//! 1. TR-104 manager (`objects`, this module) owning validation, secrets, and bus state.
//! 2. Pure sans-I/O SIP/2.0 core (`sip`) for parsing, digest auth, and timers.
//! 3. Pluggable media/FXS backend (`backend`), defaulting to signaling-only `NullBackend`.

#![forbid(unsafe_code)]

pub mod backend;
pub mod objects;
pub mod sip;
mod transport;

use backend::{FxsPortStatus, NullBackend, VoiceBackend};
use dot1os_sdk::{Bus, Next, Object, Picture, Time, Values};
use objects::{
    CallLine, CallLineRtpStats, CallLineState, CallStatus, ClientStatus, ContactStatus, FxsStatus, IpInterface,
    Ipv4Address, Ipv6Address, LineOrigin, LineStatus, NetworkStatus, Origin, PotsFxs, SipClient, SipClientState,
    SipContact, SipContactState, SipNetwork, SipNetworkState, Transport, VoiceService, client_of_contact, norm_row,
    service_of,
};
use sip::fsm::ClientConfig;
use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;
use transport::{Worker, WorkerSpec, WorkerUpdate};

pub use objects::defs;

const WATCHED: &[&str] = &["Device.Services.VoiceService.", "Device.IP.Interface.", "Device.Routing."];
const IDLE_WAIT: Duration = Duration::from_secs(30);

pub fn run() -> io::Result<()> {
    let authority_file = std::env::var_os("DOT1OS_USP_AUTHORITY").filter(|v| !v.is_empty()).map(PathBuf::from);
    let backend = NullBackend;
    let mut bus = Bus::<()>::open(defs(), WATCHED, || {})?;
    let teller = bus.teller();
    let (tx, rx) = mpsc::channel::<WorkerUpdate>();

    let mut workers: BTreeMap<String, Worker> = BTreeMap::new();
    let mut state: BTreeMap<String, WorkerUpdate> = BTreeMap::new();
    let mut last_wan_ip = wan_ip(&bus.values);

    loop {
        while let Ok(upd) = rx.try_recv() {
            state.insert(upd.client_row.clone(), upd);
        }

        let current_wan_ip = wan_ip(&bus.values);
        let wan_changed = current_wan_ip != last_wan_ip && !current_wan_ip.is_empty();
        if wan_changed {
            last_wan_ip = current_wan_ip.clone();
        }

        let specs = desired_specs(&bus.values, &current_wan_ip, authority_file.as_ref());
        let obsolete = workers.keys().filter(|k| !specs.contains_key(*k)).cloned().collect::<Vec<_>>();
        for key in obsolete {
            if let Some(worker) = workers.remove(&key) {
                worker.stop();
            }
            state.remove(&key);
        }

        for (row, spec) in specs {
            if let Some(worker) = workers.get_mut(&row) {
                if worker.spec != spec {
                    worker.update(spec);
                } else if wan_changed {
                    worker.wan_ip(current_wan_ip.clone());
                }
            } else {
                let tell = teller.clone();
                let worker = Worker::spawn(spec, tx.clone(), move || {
                    tell(());
                });
                workers.insert(row, worker);
            }
        }

        let picture = build_picture(&bus.values, &state, &backend);
        bus.show(picture)?;

        match bus.next(IDLE_WAIT)? {
            Next::Check(id, wanted) => bus.answer(id, objects::check(&wanted))?,
            Next::Run(id, ..) => bus.ran(id, Err("not supported".into()))?,
            Next::Changed | Next::Quiet | Next::Log { .. } | Next::Event { .. } | Next::Own(()) => {}
        }
    }
}

fn wan_ip(values: &Values) -> String {
    let wan_rows = IpInterface::all(values)
        .into_iter()
        .filter(|(_, iface)| &*iface.Alias == "internet" && &*iface.Status == "Up")
        .map(|(row, _)| row)
        .collect::<Vec<_>>();
    for (row, addr) in Ipv4Address::all(values) {
        if &*addr.Status == "Enabled"
            && !addr.IPAddress.is_empty()
            && wan_rows.iter().any(|w| row.starts_with(w.as_str()))
        {
            return addr.IPAddress.to_string();
        }
    }
    for (row, addr) in Ipv6Address::all(values) {
        if &*addr.Status == "Enabled"
            && !addr.IPAddress.is_empty()
            && wan_rows.iter().any(|w| row.starts_with(w.as_str()))
        {
            return addr.IPAddress.to_string();
        }
    }
    String::new()
}

fn desired_specs(values: &Values, default_ip: &str, authority_file: Option<&PathBuf>) -> BTreeMap<String, WorkerSpec> {
    let networks = SipNetwork::all(values);
    let contacts = SipContact::all(values);
    let mut out = BTreeMap::new();

    for (row, client) in SipClient::all(values) {
        if !client.Enable {
            continue;
        }
        let net_ref = norm_row(&client.Network);
        let Some((net_row, net)) = networks.iter().find(|(r, _)| *r == net_ref) else { continue };
        if !net.Enable {
            continue;
        }
        let (target_host, target_port, transport) = pick_target(net);
        if target_host.is_empty() || client.RegisterURI.trim().is_empty() {
            continue;
        }
        let domain = if !net.ServerDomain.is_empty() {
            net.ServerDomain.to_string()
        } else {
            uri_host(client.RegisterURI.trim()).unwrap_or(&target_host).to_string()
        };
        let scheme = if transport == Transport::TLS { "sips" } else { "sip" };
        let request_uri = format!("{scheme}:{}", format_uri_host(&domain));

        let contact =
            contacts.iter().find(|(cr, c)| c.Enable && client_of_contact(cr) == Some(row.as_str())).map(|(_, c)| c);
        let contact_ip = contact
            .filter(|c| !c.IPAddress.is_empty())
            .map(|c| c.IPAddress.to_string())
            .unwrap_or_else(|| default_ip.to_string());
        let contact_port = contact
            .filter(|c| c.Port.0 > 0)
            .map(|c| c.Port.0 as u16)
            .unwrap_or_else(|| net.UserAgentPort.0.max(0) as u16);
        let ping_interval = contact.map_or(0, |c| c.PingInterval.0.max(0) as u32);

        let cfg = ClientConfig {
            enable: client.Enable,
            quiescent: client.QuiescentMode || net.QuiescentMode,
            register_mode: client.RegisterMode,
            transport,
            register_uri: client.RegisterURI.trim().to_string(),
            request_uri,
            auth_user: client.AuthUserName.to_string(),
            auth_password: client.AuthPassword.0.clone(),
            contact_ip,
            contact_port,
            register_expires: net.RegisterExpires.0.max(1) as u32,
            retry_interval: net.RegisterRetryInterval.0.max(1) as u32,
            timer_t1_ms: net.TimerT1.0.max(100) as u32,
            timer_t2_ms: net.TimerT2.0.max(100) as u32,
            timer_t4_ms: net.TimerT4.0.max(100) as u32,
            timer_login_rejected: net.TimerLoginRejected.0.max(0) as u32,
            no_login_retry: net.NoLoginRetry,
            timer_reg_failed: net.TimerRegistrationFailed.0.max(1) as u32,
            ping_interval,
        };

        out.insert(
            row.clone(),
            WorkerSpec {
                client_row: row,
                network_row: net_row.clone(),
                target_host,
                target_port,
                dscp: net.DSCPMark.0.clamp(0, 63) as u8,
                cfg,
                authority_file: authority_file.cloned(),
            },
        );
    }

    out
}

fn pick_target(net: &SipNetwork) -> (String, u16, Transport) {
    if !net.OutboundProxy.is_empty() {
        let port = if net.OutboundProxyPort.0 > 0 { net.OutboundProxyPort.0 as u16 } else { 5060 };
        return (net.OutboundProxy.to_string(), port, net.ProxyServerTransport);
    }
    if !net.RegistrarServer.is_empty() {
        let port = if net.RegistrarServerPort.0 > 0 { net.RegistrarServerPort.0 as u16 } else { 5060 };
        return (net.RegistrarServer.to_string(), port, net.RegistrarServerTransport);
    }
    if !net.ProxyServer.is_empty() {
        let port = if net.ProxyServerPort.0 > 0 { net.ProxyServerPort.0 as u16 } else { 5060 };
        return (net.ProxyServer.to_string(), port, net.ProxyServerTransport);
    }
    (net.ServerDomain.to_string(), 5060, net.UserAgentTransport)
}

fn uri_host(uri: &str) -> Option<&str> {
    let no_scheme = uri.strip_prefix("sips:").or_else(|| uri.strip_prefix("sip:"))?;
    let after_at = no_scheme.split_once('@').map_or(no_scheme, |(_, h)| h);
    let host_part = after_at.split(';').next()?.trim();
    if host_part.is_empty() { None } else { Some(host_part) }
}

fn format_uri_host(host: &str) -> String {
    if host.contains(':') && !host.starts_with('[') { format!("[{host}]") } else { host.to_string() }
}

fn build_picture(values: &Values, state: &BTreeMap<String, WorkerUpdate>, backend: &dyn VoiceBackend) -> Picture {
    let mut picture = Picture::default();
    let services = VoiceService::all(values);
    let networks = SipNetwork::all(values);
    let clients = SipClient::all(values);
    let contacts = SipContact::all(values);
    let lines = CallLine::all(values);

    // Build SIP.Network.{i}. status from associated clients.
    for (row, net) in &networks {
        let mut status = if !net.Enable {
            NetworkStatus::Disabled
        } else {
            let (host, _, _) = pick_target(net);
            if host.is_empty() { NetworkStatus::ErrorOther } else { NetworkStatus::Resolving }
        };
        let mut chosen_domain = String::new();
        let mut chosen_ip = String::new();
        let mut chosen_port = 0u32;
        let mut unanswered = 0u32;

        for upd in state.values().filter(|u| u.network_row == *row) {
            status = upd.network_status;
            chosen_domain = upd.chosen_domain.clone();
            chosen_ip = upd.chosen_ip.clone();
            chosen_port = u32::from(upd.chosen_port);
            unanswered = unanswered.saturating_add(upd.snapshot.unanswered_attempts);
        }

        picture.say(
            row,
            &SipNetworkState {
                Status: status,
                ChosenDomain: chosen_domain.into(),
                ChosenIPAddress: chosen_ip.into(),
                ChosenPort: chosen_port,
                UnansweredRegistrationAttempts: unanswered,
            },
        );
    }

    // Build SIP.Client.{i}. and Contact.{i}. status.
    let mut client_status: BTreeMap<String, ClientStatus> = BTreeMap::new();
    for (row, client) in &clients {
        let st = if !client.Enable {
            ClientStatus::Disabled
        } else if client.QuiescentMode {
            ClientStatus::Quiescent
        } else if let Some(upd) = state.get(row) {
            if upd.network_status == NetworkStatus::ErrorDns || upd.network_status == NetworkStatus::ErrorOther {
                ClientStatus::ErrorNetwork
            } else {
                upd.snapshot.status
            }
        } else if client.Network.is_empty() || client.RegisterURI.is_empty() {
            ClientStatus::ErrorMisconfigured
        } else {
            ClientStatus::Initializing
        };
        client_status.insert(row.clone(), st);
        picture.say(row, &SipClientState { Status: st, Origin: Origin::Static });
    }

    for (row, contact) in &contacts {
        let parent = client_of_contact(row);
        let upd = parent.and_then(|p| state.get(p));
        let st = if !contact.Enable {
            ContactStatus::Disabled
        } else if let Some(u) = upd {
            match u.snapshot.status {
                ClientStatus::Up => ContactStatus::Up,
                ClientStatus::ErrorMisconfigured | ClientStatus::ErrorNetwork | ClientStatus::ErrorRegistration => {
                    ContactStatus::Error
                }
                _ => ContactStatus::Disabled,
            }
        } else {
            ContactStatus::Disabled
        };
        let expire_time = Time(upd.and_then(|u| u.snapshot.expires_at_unix));
        let ua = upd.map(|u| u.snapshot.user_agent.as_str()).unwrap_or("");
        picture.say(
            row,
            &SipContactState { Status: st, Origin: Origin::Static, ExpireTime: expire_time, UserAgent: ua.into() },
        );
    }

    // Build CallControl.Line.{i}. and Stats.RTP. status.
    for (row, line) in &lines {
        let prov = norm_row(&line.Provider);
        let status = if !line.Enable {
            LineStatus::Disabled
        } else if line.QuiescentMode {
            LineStatus::Quiescent
        } else if let Some(cs) = client_status.get(&prov) {
            match cs {
                ClientStatus::Up => LineStatus::Up,
                ClientStatus::ErrorMisconfigured | ClientStatus::ErrorNetwork | ClientStatus::ErrorRegistration => {
                    LineStatus::Error
                }
                ClientStatus::Quiescent => LineStatus::Quiescent,
                _ => LineStatus::Disabled,
            }
        } else {
            LineStatus::Error
        };
        picture.say(row, &CallLineState { Status: status, CallStatus: CallStatus::Idle, Origin: LineOrigin::Static });

        let rtp = backend.rtp_stats(row);
        picture.say(
            &format!("{row}Stats.RTP."),
            &CallLineRtpStats {
                PacketsReceived: rtp.packets_received,
                PacketsSent: rtp.packets_sent,
                PacketsLost: rtp.packets_lost,
                BytesSent: rtp.bytes_sent,
                BytesReceived: rtp.bytes_received,
            },
        );
    }

    // Report physical FXS ports discovered by the backend (0 rows under NullBackend).
    let fxs_ports = backend.fxs_ports();
    if !fxs_ports.is_empty()
        && let Some((svc_row, _)) = services.first()
    {
        for (idx, port) in fxs_ports.into_iter().enumerate() {
            let fxs_row = format!("{svc_row}POTS.FXS.{}.", idx + 1);
            if service_of(&fxs_row).is_some() {
                let st = match port.status {
                    FxsPortStatus::Up => FxsStatus::Up,
                    FxsPortStatus::Error => FxsStatus::Error,
                    FxsPortStatus::Testing => FxsStatus::Testing,
                    FxsPortStatus::Disabled => FxsStatus::Disabled,
                };
                picture.say(
                    &fxs_row,
                    &PotsFxs {
                        Alias: port.alias.into(),
                        Name: port.name.into(),
                        Enable: port.enable,
                        Status: st,
                        Active: port.active,
                    },
                );
            }
        }
    }

    picture
}

/// Fuzz entry point for SIP message and digest challenge parsers.
pub fn fuzz(bytes: &[u8]) {
    let _ = sip::message::frame_len(bytes);
    if let Ok(msg) = sip::message::parse_message(bytes) {
        let _ = msg.cseq();
        let _ = msg.top_via_nat();
        let _ = msg.expires();
        let _ = msg.top_via_branch();
        if let Some(ch) = msg.header("WWW-Authenticate") {
            let _ = sip::auth::parse_challenge(ch);
        }
        if let Some(ch) = msg.header("Proxy-Authenticate") {
            let _ = sip::auth::parse_challenge(ch);
        }
        let _ = msg.encode();
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        let _ = sip::auth::parse_challenge(s);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_validates_cross_row_refs_and_uris() {
        let mut values = Values::new();
        values.insert("Device.Services.VoiceService.1.Alias".into(), "main".into());
        values.insert("Device.Services.VoiceService.1.SIP.Network.1.Alias".into(), "net1".into());
        values.insert("Device.Services.VoiceService.1.SIP.Client.1.Alias".into(), "c1".into());
        values.insert("Device.Services.VoiceService.1.SIP.Client.1.Enable".into(), "true".into());
        values.insert(
            "Device.Services.VoiceService.1.SIP.Client.1.Network".into(),
            "Device.Services.VoiceService.1.SIP.Network.9".into(),
        );
        values.insert("Device.Services.VoiceService.1.SIP.Client.1.RegisterURI".into(), "sip:1001@example.net".into());
        assert!(objects::check(&values).is_some());

        values.insert(
            "Device.Services.VoiceService.1.SIP.Client.1.Network".into(),
            "Device.Services.VoiceService.1.SIP.Network.1".into(),
        );
        assert!(objects::check(&values).is_none());

        values.insert("Device.Services.VoiceService.1.SIP.Client.1.RegisterURI".into(), "http://bad".into());
        assert!(objects::check(&values).is_some());
    }
}
