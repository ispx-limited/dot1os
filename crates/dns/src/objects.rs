//! TR-181 `Device.DNS.` objects owned by the DNS relay, and bus views it reads.

use dot1os_sdk::common::{Enabled, Networks};
use dot1os_sdk::{Def, Link, List, Object, Text, choice, object};

choice!(
    /// Where an upstream DNS server came from.
    ServerType { Static, DHCPv4, DHCPv6, IPCP }
);

object! {
    /// DNS relay switch.
    pub config struct Relay in "Device.DNS.Relay." {
        Enable: bool = "true",
    }
}

object! {
    pub status struct RelayState in "Device.DNS.Relay." {
        Status: Enabled,
        TimeoutCount as "X_ISPX-CO_TimeoutCount": u32,
        RebindBlockedCount as "X_ISPX-CO_RebindBlockedCount": u32,
    }
}

object! {
    pub status struct RelayStats in "Device.DNS.Relay.Stats." {
        TotalQueries: u64,
        CacheHits: u64,
        CacheMisses: u64,
        AnswerRCodeSERVFAIL: u64,
        UnwantedQueries: u64,
    }
}

object! {
    /// A configured upstream DNS forwarder.
    pub config struct Forwarding in "Device.DNS.Relay.Forwarding.{i}." by Alias {
        Enable: bool = "true",
        Alias: Text<64> = "",
        DNSServer: Text<64> = "",
        Interface: Link<Networks> = "",
    }
}

object! {
    pub status struct ForwardingState in "Device.DNS.Relay.Forwarding.{i}." {
        Status: Enabled,
        Type: ServerType,
    }
}

object! {
    /// DNS client switch.
    pub config struct Client in "Device.DNS.Client." {
        Enable: bool = "true",
    }
}

object! {
    pub status struct ClientState in "Device.DNS.Client." {
        Status: Enabled,
    }
}

object! {
    /// Active upstream DNS server (static or learned) and its live reachability.
    pub status struct ClientServer in "Device.DNS.Client.Server.{i}." by DNSServer {
        Enable: bool,
        Status: Enabled,
        DNSServer: Text<64>,
        Type: ServerType,
        TimeoutCount as "X_ISPX-CO_TimeoutCount": u32,
        FailureCount as "X_ISPX-CO_FailureCount": u32,
        LastError as "X_ISPX-CO_LastError": Text<64>,
    }
}

object! {
    /// Drops private and home IP addresses returned by upstream DNS unless exempted.
    pub config struct RebindProtection in "Device.DNS.RebindProtection." {
        Enable: bool = "true",
        IPExceptions: List<Text<256>, 32> = "",
        DomainExceptions: List<Text<256>, 32> = "",
    }
}

/// Every TR-181 parameter owned by the DNS relay.
pub fn defs() -> Vec<Def> {
    let mut defs = [
        Relay::defs(),
        RelayState::defs(),
        RelayStats::defs(),
        Forwarding::defs(),
        ForwardingState::defs(),
        Client::defs(),
        ClientState::defs(),
        ClientServer::defs(),
        RebindProtection::defs(),
    ]
    .concat();
    defs.extend(dot1os_sdk::fault_defs("Device.DNS.Relay.X_ISPX-CO_Fault.{i}.", "Device.DNS.Relay.X_ISPX-CO_Fault!"));
    defs
}
