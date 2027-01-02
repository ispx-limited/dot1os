//! TR-104 Issue 2.0.2 USP `Device.Services.VoiceService.{i}.` objects and checks.

use dot1os_sdk::{Def, List, Number, Object, Place, Secret, Text, Time, Values, Wrong, choice, object};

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
    /// Origin of a SIP client, contact, or FQDN server row.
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
    /// Overall capabilities reported by a voice service instance.
    pub status struct VoiceCapabilities in "Device.Services.VoiceService.{i}.Capabilities." {
        MaxLineCount: Number<-1, 65535>,
        MaxSessionCount: Number<-1, 65535>,
    }
}

object! {
    /// SIP client capabilities reported by a voice service instance.
    pub status struct SipClientCapabilities in "Device.Services.VoiceService.{i}.Capabilities.SIP.Client." {
        Extensions: List<Text<32>, 8>,
        URISchemes: List<Text<16>, 4>,
        EventTypes: List<Text<32>, 8>,
    }
}

object! {
    /// SIP network configuration (proxy, registrar, transport, timers, realm, STUN, QoS DSCP).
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
        STUNEnable: bool = "false",
        STUNServer: Text<256> = "",
        RegistrationPeriod: Number<1, 86400> = "3600",
        Realm: Text<256> = "",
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
        OutboundProxyResolvedAddress: Text<45>,
        UnansweredRegistrationAttempts: u32,
    }
}

object! {
    /// Configured FQDN/SRV server entry for one SIP network (RFC 2782 failover).
    pub config struct SipFqdnServer in "Device.Services.VoiceService.{i}.SIP.Network.{i}.FQDNServer.{i}." by Alias {
        Enable: bool = "false",
        Alias: Text<64> = "",
        Domain: Text<256> = "",
        Weight: Number<0, 65535> = "0",
        Priority: Number<0, 65535> = "0",
        Port: Number<0, 65535> = "0",
    }
}

object! {
    /// Runtime resolved addresses for an FQDNServer row.
    pub status struct SipFqdnServerState in "Device.Services.VoiceService.{i}.SIP.Network.{i}.FQDNServer.{i}." {
        Origin: Origin,
        IPAddresses: List<Text<45>, 8>,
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
    /// Writable configuration for a hardware-discovered FXS physical port.
    pub config struct PotsFxsConfig in "Device.Services.VoiceService.{i}.POTS.FXS.{i}." by Alias {
        Alias: Place = "",
        Enable: bool = "true",
    }
}

object! {
    /// Runtime state of a hardware-discovered FXS physical port.
    pub status struct PotsFxsState in "Device.Services.VoiceService.{i}.POTS.FXS.{i}." {
        Name: Text<64>,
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

object! {
    pub view struct DnsServer in "Device.DNS.Client.Server.{i}." {
        Enable: bool,
        DNSServer: Text<45>,
        Status: Text<32>,
    }
}

pub fn defs() -> Vec<Def> {
    [
        VoiceService::defs(),
        VoiceCapabilities::defs(),
        SipClientCapabilities::defs(),
        SipNetwork::defs(),
        SipNetworkState::defs(),
        SipFqdnServer::defs(),
        SipFqdnServerState::defs(),
        SipClient::defs(),
        SipClientState::defs(),
        SipContact::defs(),
        SipContactState::defs(),
        CallLine::defs(),
        CallLineState::defs(),
        CallLineRtpStats::defs(),
        PotsFxsConfig::defs(),
        PotsFxsState::defs(),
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

/// Extracts the `Device.Services.VoiceService.{i}.SIP.Network.{i}.` prefix from an FQDNServer row.
pub fn network_of_fqdn(row: &str) -> Option<&str> {
    let marker = ".SIP.Network.";
    let at = row.find(marker)?;
    let rest = &row[at + marker.len()..];
    let dot = rest.find('.')?;
    Some(&row[..at + marker.len() + dot + 1])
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
    let fqdns = SipFqdnServer::all(values);
    let clients = SipClient::all(values);
    let contacts = SipContact::all(values);
    let lines = CallLine::all(values);

    for (row, net) in &networks {
        for (field, val) in [
            ("OutboundProxy", &*net.OutboundProxy),
            ("RegistrarServer", &*net.RegistrarServer),
            ("ProxyServer", &*net.ProxyServer),
            ("ServerDomain", &*net.ServerDomain),
            ("UserAgentDomain", &*net.UserAgentDomain),
            ("STUNServer", &*net.STUNServer),
            ("Realm", &*net.Realm),
        ] {
            if !val.is_empty() && has_bad_chars(val) {
                return Some((format!("{row}{field}"), "must not contain whitespace or control characters".into()));
            }
        }
    }

    for (row, fqdn) in &fqdns {
        if !fqdn.Domain.is_empty() && has_bad_chars(&fqdn.Domain) {
            return Some((format!("{row}Domain"), "must not contain whitespace or control characters".into()));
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

    for (row, contact) in &contacts {
        let uri = contact.ContactURI.trim();
        if !uri.is_empty() {
            if has_bad_chars(uri) {
                return Some((format!("{row}ContactURI"), "must not contain whitespace or control characters".into()));
            }
            if !uri.starts_with("sip:") && !uri.starts_with("sips:") {
                return Some((format!("{row}ContactURI"), "must start with sip: or sips:".into()));
            }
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
