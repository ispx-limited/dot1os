//! TR-104 Issue 2.0.2 USP `Device.Services.VoiceService.{i}.` objects and checks.

use dot1os_sdk::{Def, Number, Object, Secret, Text, Time, Values, Wrong, choice, object};

pub const VOICE_SERVICE_TABLE: &str = "Device.Services.VoiceService.";

choice!(
    /// SIP transport protocol.
    Transport { UDP, TCP, TLS }
);

choice!(
    /// Runtime state of a `SIP.Network.{i}.` row.
    NetworkStatus { Up, Resolving, ErrorDns = "Error_DNS", ErrorOther = "Error_Other", Disabled }
);

choice!(
    /// Registration mode for a `SIP.Client.{i}.` row.
    RegisterMode { RFC3261, STATIC }
);

choice!(
    /// Runtime state of a `SIP.Client.{i}.` row.
    ClientStatus {
        Up,
        Initializing,
        Registering,
        Deregistering,
        ErrorMisconfigured = "Error_Misconfigured",
        ErrorNetwork = "Error_Network",
        ErrorRegistration = "Error_Registration",
        Quiescent,
        Disabled,
    }
);

choice!(
    /// Origin of a SIP client or contact row.
    Origin { AutoConfigured, Static }
);

choice!(
    /// Runtime state of a `SIP.Client.{i}.Contact.{i}.` row.
    ContactStatus { Up, Error, Disabled }
);

choice!(
    /// Administrative/operational state of a `CallControl.Line.{i}.` row.
    LineStatus { Up, Error, Testing, Quiescent, Disabled }
);

choice!(
    /// Call state of a `CallControl.Line.{i}.` row.
    CallStatus { Idle, Dialing, Delivered, Connected, Alerting, Disconnected }
);

choice!(
    /// Origin of a `CallControl.Line.{i}.` row.
    LineOrigin { Static, DDIRange }
);

choice!(
    /// Hardware state of a `POTS.FXS.{i}.` port.
    FxsStatus { Up, Error, Testing, Disabled }
);

object! {
    /// Top-level TR-104 voice service instance.
    pub config struct VoiceService in "Device.Services.VoiceService.{i}." by Alias {
        Alias: Text<64> = "",
    }
}

object! {
    /// SIP network configuration (proxy, registrar, transport, timers, QoS DSCP).
    pub config struct SipNetwork in "Device.Services.VoiceService.{i}.SIP.Network.{i}." by Alias {
        Enable: bool = "false",
        QuiescentMode: bool = "false",
        Alias: Text<64> = "",
        ProxyServer: Text<256> = "",
        ProxyServerPort: Number<0, 65535> = "5060",
        ProxyServerTransport: Transport = "UDP",
        RegistrarServer: Text<256> = "",
        RegistrarServerPort: Number<0, 65535> = "5060",
        RegistrarServerTransport: Transport = "UDP",
        ServerDomain: Text<256> = "",
        UserAgentDomain: Text<256> = "",
        UserAgentPort: Number<0, 65535> = "0",
        UserAgentTransport: Transport = "UDP",
        OutboundProxy: Text<256> = "",
        OutboundProxyPort: Number<0, 65535> = "5060",
        RegistrationPeriod: Number<1, 86400> = "3600",
        RegisterExpires: Number<1, 86400> = "3600",
        RegisterRetryInterval: Number<1, 3600> = "60",
        TimerT1: Number<1, 60000> = "500",
        TimerT2: Number<1, 60000> = "4000",
        TimerT4: Number<1, 60000> = "5000",
        TimerLoginRejected: Number<0, 86400> = "300",
        NoLoginRetry: bool = "false",
        TimerRegistrationFailed: Number<0, 86400> = "60",
        DSCPMark: Number<0, 63> = "0",
    }
}

object! {
    /// Runtime state of a SIP network row.
    pub status struct SipNetworkState in "Device.Services.VoiceService.{i}.SIP.Network.{i}." {
        Status: NetworkStatus,
        ChosenDomain: Text<256>,
        ChosenIPAddress: Text<45>,
        ChosenPort: u32,
        UnansweredRegistrationAttempts: u32,
    }
}

object! {
    /// SIP client account configuration.
    pub config struct SipClient in "Device.Services.VoiceService.{i}.SIP.Client.{i}." by Alias {
        Enable: bool = "false",
        QuiescentMode: bool = "false",
        Alias: Text<64> = "",
        RegisterMode: RegisterMode = "RFC3261",
        AuthUserName: Text<128> = "",
        AuthPassword: Secret<256> = "",
        Network: Text<256> = "",
        RegisterURI: Text<389> = "",
        MaxSessions: u32 = "0",
    }
}

object! {
    /// Runtime state of a SIP client row.
    pub status struct SipClientState in "Device.Services.VoiceService.{i}.SIP.Client.{i}." {
        Status: ClientStatus,
        Origin: Origin,
    }
}

object! {
    /// Active registration contact configuration for one SIP client.
    pub config struct SipContact in "Device.Services.VoiceService.{i}.SIP.Client.{i}.Contact.{i}." by Alias {
        Enable: bool = "true",
        Alias: Text<64> = "",
        IPAddress: Text<45> = "",
        Port: Number<0, 65535> = "0",
        ContactURI: Text<389> = "",
        PingInterval: Number<0, 65535> = "0",
    }
}

object! {
    /// Runtime state of a SIP client contact row.
    pub status struct SipContactState in "Device.Services.VoiceService.{i}.SIP.Client.{i}.Contact.{i}." {
        Status: ContactStatus,
        Origin: Origin,
        ExpireTime: Time,
        UserAgent: Text<256>,
    }
}

object! {
    /// Voice call control line configuration.
    pub config struct CallLine in "Device.Services.VoiceService.{i}.CallControl.Line.{i}." by Alias {
        Enable: bool = "false",
        QuiescentMode: bool = "false",
        Alias: Text<64> = "",
        DirectoryNumber: Text<64> = "",
        Provider: Text<256> = "",
    }
}

object! {
    /// Runtime state of a voice line row.
    pub status struct CallLineState in "Device.Services.VoiceService.{i}.CallControl.Line.{i}." {
        Status: LineStatus,
        CallStatus: CallStatus,
        Origin: LineOrigin,
    }
}

object! {
    /// RTP statistics for one voice line.
    pub status struct CallLineRtpStats in "Device.Services.VoiceService.{i}.CallControl.Line.{i}.Stats.RTP." {
        PacketsReceived: u32,
        PacketsSent: u32,
        PacketsLost: u32,
        BytesSent: u32,
        BytesReceived: u32,
    }
}

object! {
    /// Hardware-discovered FXS physical port.
    pub status struct PotsFxs in "Device.Services.VoiceService.{i}.POTS.FXS.{i}." by Alias {
        Alias: Text<64>,
        Name: Text<64>,
        Enable: bool,
        Status: FxsStatus,
        Active: bool,
    }
}

object! {
    pub view struct IpInterface in "Device.IP.Interface.{i}." {
        Alias: Text<64>,
        Status: Text<32>,
    }
}

object! {
    pub view struct Ipv4Address in "Device.IP.Interface.{i}.IPv4Address.{i}." {
        IPAddress: Text<45>,
        Status: Text<32>,
    }
}

object! {
    pub view struct Ipv6Address in "Device.IP.Interface.{i}.IPv6Address.{i}." {
        IPAddress: Text<45>,
        Status: Text<32>,
    }
}

pub fn defs() -> Vec<Def> {
    [
        VoiceService::defs(),
        SipNetwork::defs(),
        SipNetworkState::defs(),
        SipClient::defs(),
        SipClientState::defs(),
        SipContact::defs(),
        SipContactState::defs(),
        CallLine::defs(),
        CallLineState::defs(),
        CallLineRtpStats::defs(),
        PotsFxs::defs(),
    ]
    .concat()
}

/// Normalizes a TR-181/TR-104 row reference to end with `.`.
pub fn norm_row(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        String::new()
    } else if trimmed.ends_with('.') {
        trimmed.to_string()
    } else {
        format!("{trimmed}.")
    }
}

/// Extracts the `Device.Services.VoiceService.{i}.` prefix from a child row path.
pub fn service_of(row: &str) -> Option<&str> {
    let rest = row.strip_prefix(VOICE_SERVICE_TABLE)?;
    let dot = rest.find('.')?;
    Some(&row[..VOICE_SERVICE_TABLE.len() + dot + 1])
}

/// Extracts the `Device.Services.VoiceService.{i}.SIP.Client.{i}.` prefix from a contact row.
pub fn client_of_contact(row: &str) -> Option<&str> {
    let marker = ".SIP.Client.";
    let at = row.find(marker)?;
    let rest = &row[at + marker.len()..];
    let dot = rest.find('.')?;
    Some(&row[..at + marker.len() + dot + 1])
}

fn has_bad_chars(s: &str) -> bool {
    s.bytes().any(|b| b <= 0x20 || b == 0x7f)
}

/// Validates TR-104 cross-row references and SIP addressing before committing.
pub fn check(values: &Values) -> Option<Wrong> {
    let networks = SipNetwork::all(values);
    let clients = SipClient::all(values);
    let lines = CallLine::all(values);

    for (row, net) in &networks {
        for (field, val) in [
            ("OutboundProxy", &*net.OutboundProxy),
            ("RegistrarServer", &*net.RegistrarServer),
            ("ProxyServer", &*net.ProxyServer),
            ("ServerDomain", &*net.ServerDomain),
            ("UserAgentDomain", &*net.UserAgentDomain),
        ] {
            if !val.is_empty() && has_bad_chars(val) {
                return Some((format!("{row}{field}"), "must not contain whitespace or control characters".into()));
            }
        }
    }

    for (row, client) in &clients {
        let net_ref = norm_row(&client.Network);
        if !net_ref.is_empty() && !networks.iter().any(|(n, _)| *n == net_ref) {
            return Some((format!("{row}Network"), "must reference an existing SIP.Network row".into()));
        }
        let uri = client.RegisterURI.trim();
        if !uri.is_empty() {
            if has_bad_chars(uri) {
                return Some((format!("{row}RegisterURI"), "must not contain whitespace or control characters".into()));
            }
            if !uri.starts_with("sip:") && !uri.starts_with("sips:") {
                return Some((format!("{row}RegisterURI"), "must start with sip: or sips:".into()));
            }
        }
        if client.Enable && client.RegisterMode == RegisterMode::RFC3261 && uri.is_empty() {
            return Some((format!("{row}RegisterURI"), "required when Enable is true".into()));
        }
    }

    for (row, line) in &lines {
        let prov = norm_row(&line.Provider);
        if !prov.is_empty() && !clients.iter().any(|(c, _)| *c == prov) {
            return Some((format!("{row}Provider"), "must reference an existing SIP.Client row".into()));
        }
    }

    None
}
