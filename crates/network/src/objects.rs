//! What the network manager answers for, as TR-181 has it.

use dot1os_net::Stats;
use dot1os_sdk::{Def, Hex, Link, List, Number, Object, Place, Text, Time, choice, object, tables};
use std::net::{Ipv4Addr, Ipv6Addr};

pub const PORTS: &str = "Device.Ethernet.Interface.";
pub const PPP: &str = "Device.PPP.Interface.";
pub const APPS: &str = "Device.SoftwareModules.ExecutionUnit.";
pub const BRIDGES: &str = "Device.Bridging.Bridge.";

pub type Id = Number<1, 4094>;

choice!(InterfaceStatus { Down, Up, Error, NotPresent });
choice!(AdminStatus { Disabled, Enabled, Error });
tables!(
    /// Where a VLAN can be.
    Ports = "Device.Ethernet.Interface.",
    "Device.Bridging.Bridge.{i}.Port."
);
tables!(
    /// What a network can stand on.
    Below = "Device.Ethernet.Interface.",
    "Device.Ethernet.VLANTermination.",
    "Device.Bridging.Bridge.{i}.Port.",
    "Device.PPP.Interface.",
    "Device.SoftwareModules.ExecutionUnit."
);
tables!(
    /// What can be in a bridge. A Wi-Fi SSID (AP or upstream backhaul STA) is a port while up.
    Members = "Device.Ethernet.Interface.",
    "Device.WiFi.SSID."
);
tables!(Vlans = "Device.Bridging.Bridge.{i}.VLAN.");
tables!(BridgePorts = "Device.Bridging.Bridge.{i}.Port.");

object! {
    pub config struct Socket in "Device.Ethernet.Interface.{i}." by Alias { Alias: Place = "" }
}
object! {
    pub status struct SocketState in "Device.Ethernet.Interface.{i}." by Name {
        Name: Text<16>,
        Status: InterfaceStatus,
        MACAddress: Text<17>,
    }
}
object! {
    pub config struct Termination in "Device.Ethernet.VLANTermination.{i}." by Alias {
        Enable: bool = "true",
        Alias: Text<64> = "",
        LowerLayers: Link<Ports> = "",
        VLANID: Id = "1",
    }
}
object! {
    pub config struct Bridge in "Device.Bridging.Bridge.{i}." by Alias {
        Enable: bool = "true",
        Alias: Text<64> = "",
    }
}
object! {
    pub config struct Port in "Device.Bridging.Bridge.{i}.Port.{i}." by Alias {
        Enable: bool = "true",
        Alias: Text<64> = "",
        /// The gateway's own end of the bridge.
        ManagementPort: bool = "false",
        LowerLayers: Link<Members> = "",
        PVID: Id = "1",
    }
}
object! {
    pub config struct Vlan in "Device.Bridging.Bridge.{i}.VLAN.{i}." by Alias, VLANID {
        Enable: bool = "true",
        Alias: Text<64> = "",
        Name: Text<64> = "",
        VLANID: Id = "1",
    }
}
object! {
    /// That a port is in a VLAN.
    pub config struct VlanPort in "Device.Bridging.Bridge.{i}.VLANPort.{i}." by Alias, VLAN, Port {
        Enable: bool = "true",
        Alias: Text<64> = "",
        VLAN: Link<Vlans> = "",
        Port: Link<BridgePorts> = "",
        Untagged: bool = "false",
    }
}
object! {
    pub config struct Network in "Device.IP.Interface.{i}." by Alias {
        Enable: bool = "true",
        Alias: Text<64> = "",
        LowerLayers: Link<Below> = "",
    }
}
object! {
    pub config struct Address in "Device.IP.Interface.{i}.IPv4Address.{i}." by Alias, IPAddress, SubnetMask {
        Enable: bool = "true",
        Alias: Text<64> = "",
        IPAddress: Option<Ipv4Addr> = "",
        SubnetMask: Option<Ipv4Addr> = "",
    }
}
object! {
    /// A row that has a port of Linux.
    pub status struct Named in "Device.Ethernet.VLANTermination.{i}." | "Device.Bridging.Bridge.{i}.Port.{i}."
        | "Device.IP.Interface.{i}." by Name {
        Status: InterfaceStatus,
        Name: Text<16>,
    }
}
object! {
    pub status struct State in "Device.Bridging.Bridge.{i}." | "Device.IP.Interface.{i}.IPv4Address.{i}." {
        Status: AdminStatus,
    }
}
object! {
    /// A socket or a radio's name, as a port of Linux. Empty while it is not there.
    pub view struct Device in "Device.Ethernet.Interface.{i}." { Name: Text<16> }
}
object! {
    /// Host-side veth name published by `apps` on the internal `apps.` bus prefix.
    pub view struct AppNet in "apps.ExecutionUnit.{i}." {
        Name as "Interface": Text<16>,
    }
}
object! {
    /// What a provider gave.
    pub view struct Lease in "Device.DHCPv4.Client.{i}." {
        Enable: bool,
        Interface: Link<dot1os_sdk::common::Networks>,
        IPAddress: Option<Ipv4Addr>,
        SubnetMask: Option<Ipv4Addr>,
        IPRouters: List<Ipv4Addr, 4>,
        DNSServers: List<Ipv4Addr, 4>,
    }
}
object! {
    pub view struct Dhcp4Option in "Device.DHCPv4.Client.{i}.ReqOption.{i}." {
        Enable: bool,
        Tag: Number<1, 254>,
        Value: Hex<255>,
    }
}

object! {
    /// A connection to a provider over PPP.
    pub view struct Ppp in "Device.PPP.Interface.{i}." {
        Enable: bool,
        LowerLayers: Link<Ports>,
        /// What it can be on, before it has a port of its own.
        MaxMRUSize: Option<u32>,
        Name: Text<16>,
        Status: Text<16>,
    }
}
object! {
    /// Peer-advertised MRU published by `ppp` on the internal `ppp.` bus prefix.
    pub view struct PppPeerMru in "ppp.Interface.{i}." {
        LargestSent: Option<u32>,
    }
}
object! {
    /// What the provider gave over it.
    pub view struct PppAddress in "Device.PPP.Interface.{i}.IPCP." {
        LocalIPAddress: Option<Ipv4Addr>,
        RemoteIPAddress: Option<Ipv4Addr>,
        DNSServers: List<Ipv4Addr, 4>,
    }
}

object! {
    /// The number of our end, which the address on the link is made of.
    pub view struct PppAddress6 in "Device.PPP.Interface.{i}.IPv6CP." { LocalInterfaceIdentifier: Option<Ipv6Addr> }
}
object! {
    /// What a provider gave over DHCPv6.
    pub view struct Lease6 in "Device.DHCPv6.Client.{i}." {
        Enable: bool,
        Interface: Link<dot1os_sdk::common::Networks>,
    }
}
object! {
    pub view struct Dhcp6Leases in "dhcp.Client6.{i}." {
        Leases: List<Text<160>, 8>,
    }
}
object! {
    pub view struct Dhcp6Option in "Device.DHCPv6.Client.{i}.ReceivedOption.{i}." {
        Tag: Number<0, 65535>,
        Value: Hex<255>,
    }
}
object! {
    /// A network whose computers are told of IPv6. These get a part of the provider's prefix.
    pub view struct Announced in "Device.RouterAdvertisement.InterfaceSetting.{i}." {
        Enable: bool,
        Interface: Link<dot1os_sdk::common::Networks>,
    }
}
choice!(Origin6 { AutoConfigured, DHCPv6, WellKnown, Static });
choice!(AddressState { Preferred, Deprecated, Tentative, Duplicate });
object! {
    /// An IPv6 address that a port has, wherever it is from.
    pub status struct Address6 in "Device.IP.Interface.{i}.IPv6Address.{i}." by IPAddress {
        IPAddress: Option<Ipv6Addr>,
        IPAddressStatus: AddressState,
        Origin: Origin6,
    }
}
choice!(Source { PrefixDelegation, Child });
choice!(PrefixState { Preferred, Deprecated });
object! {
    /// What the provider gave, on its network, and the parts of it, on the networks at home.
    pub status struct Prefix6 in "Device.IP.Interface.{i}.IPv6Prefix.{i}." by Prefix {
        Prefix: Text<43>,
        PrefixStatus: PrefixState,
        Origin: Source,
        PreferredLifetime: Time,
        ValidLifetime: Time,
    }
}
object! {
    /// Internal monotonic uptime ticks and RFC 6603 excluded prefix passed to `dhcp-server`.
    pub status struct PrefixTiming in "network.Interface.{i}.IPv6Prefix.{i}." by Prefix {
        Prefix: Text<43>,
        Excluded: Text<43>,
        PreferredUntil: Option<u64>,
        ValidUntil: Option<u64>,
    }
}
object! {
    /// Where a router at home asked for its prefix. The row above says on which network.
    pub view struct Holder in "Device.DHCPv6.Server.Pool.{i}.Client.{i}." { SourceAddress: Option<Ipv6Addr> }
}
object! {
    /// A prefix that a router at home got.
    pub view struct Delegated in "Device.DHCPv6.Server.Pool.{i}.Client.{i}.IPv6Prefix.{i}." { Prefix: Text<43> }
}
object! {
    pub view struct Pool6 in "Device.DHCPv6.Server.Pool.{i}." {
        Enable: bool,
        Interface: Link<dot1os_sdk::common::Networks>,
    }
}
object! {
    /// Standard TR-181 routing table container.
    pub status struct Router in "Device.Routing.Router.{i}." by Alias {
        Enable: bool,
        Status: AdminStatus,
        Alias: Text<64>,
    }
}
object! {
    pub status struct Forward4 in "Device.Routing.Router.{i}.IPv4Forwarding.{i}." by DestIPAddress, DestSubnetMask, GatewayIPAddress {
        Enable: bool,
        Status: AdminStatus,
        StaticRoute: bool,
        DestIPAddress: Option<Ipv4Addr>,
        DestSubnetMask: Option<Ipv4Addr>,
        GatewayIPAddress: Option<Ipv4Addr>,
        Interface: Text<64>,
        Origin: Text<16>,
        ForwardingMetric: Number<-1, 4_194_304>,
    }
}
object! {
    pub status struct Forward6 in "Device.Routing.Router.{i}.IPv6Forwarding.{i}." by DestIPPrefix, NextHop {
        Enable: bool,
        Status: AdminStatus,
        DestIPPrefix: Text<43>,
        NextHop: Option<Ipv6Addr>,
        Interface: Text<64>,
        Origin: Text<16>,
        ForwardingMetric: Number<-1, 4_194_304>,
    }
}
object! {
    /// Interface layer relationships (`TR-181i2` Section 4.3).
    pub status struct InterfaceStack in "Device.InterfaceStack.{i}." by HigherLayer, LowerLayer {
        HigherLayer: Text<256>,
        LowerLayer: Text<256>,
        HigherAlias: Text<64>,
        LowerAlias: Text<64>,
    }
}

/// The parameters this manager answers for.
pub fn defs() -> Vec<Def> {
    let mut defs = [Socket::defs(), SocketState::defs(), Termination::defs(), Bridge::defs(), Port::defs()].concat();
    defs.extend(
        [Vlan::defs(), VlanPort::defs(), Network::defs(), Address::defs(), Named::defs(), State::defs()].concat(),
    );
    defs.extend([Address6::defs(), Prefix6::defs(), PrefixTiming::defs()].concat());
    defs.extend([Router::defs(), Forward4::defs(), Forward6::defs(), InterfaceStack::defs()].concat());
    defs.extend(Stats::defs().into_iter().filter(|def| {
        def.path.starts_with(PORTS) || def.path.starts_with("Device.IP.Interface.") || def.path.starts_with(BRIDGES)
    }));
    defs
}
