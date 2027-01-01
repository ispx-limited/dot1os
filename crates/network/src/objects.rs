//! What the network manager answers for, as TR-181 has it.

use dot1os_net::Stats;
use dot1os_sdk::{Def, Link, List, Number, Object, Place, Text, Time, choice, object, tables};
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
    /// What can be in a bridge. A name of a radio or backhaul STA is a port, for as long as it is up.
    Members = "Device.Ethernet.Interface.",
    "Device.WiFi.SSID.",
    "Device.WiFi.EndPoint."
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
    /// Host-side veth name exposed by an app execution unit.
    pub view struct AppNet in "Device.SoftwareModules.ExecutionUnit.{i}.NetworkConfig." {
        Name as "X_ISPX-CO_Interface": Text<16>,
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
        Routes as "X_ISPX-CO_Routes": List<Text<34>, 16>,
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
        LargestSent as "X_ISPX-CO_LargestSent": Option<u32>,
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
    /// What a provider gave over DHCPv6. Each is an address and its length, when it is no longer
    /// preferred, when it ends, and perhaps a part that is kept back.
    pub view struct Lease6 in "Device.DHCPv6.Client.{i}." {
        Enable: bool,
        Interface: Link<dot1os_sdk::common::Networks>,
        Leases as "X_ISPX-CO_Leases": List<Text<160>, 8>,
        DNSServers as "X_ISPX-CO_DNSServers": List<Ipv6Addr, 4>,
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
    /// A backhaul STA endpoint's Linux netdev name.
    pub view struct EndPointDev in "Device.WiFi.EndPoint.{i}." { Name as "X_ISPX-CO_Name": Text<16> }
}
object! {
    /// What the provider gave, on its network, and the parts of it, on the networks at home.
    pub status struct Prefix6 in "Device.IP.Interface.{i}.IPv6Prefix.{i}." by Prefix {
        Prefix: Text<43>,
        PrefixStatus: PrefixState,
        Origin: Source,
        /// A part of it that the provider keeps for the line.
        Excluded as "X_ISPX-CO_Excluded": Text<43>,
        /// Monotonic uptime seconds retained for boot-before-NTP RA countdowns.
        PreferredUntil as "X_ISPX-CO_PreferredUntil": Option<u64>,
        ValidUntil as "X_ISPX-CO_ValidUntil": Option<u64>,
        PreferredLifetime: Time,
        ValidLifetime: Time,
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
    /// The router of a provider that says it is one. Without it nobody is reached over IPv6.
    pub status struct Router6 in "Device.IP.Interface.{i}." {
        Router as "X_ISPX-CO_IPv6Router": Option<Ipv6Addr>,
    }
}

/// The parameters this manager answers for.
pub fn defs() -> Vec<Def> {
    let mut defs = [Socket::defs(), SocketState::defs(), Termination::defs(), Bridge::defs(), Port::defs()].concat();
    defs.extend(
        [Vlan::defs(), VlanPort::defs(), Network::defs(), Address::defs(), Named::defs(), State::defs()].concat(),
    );
    defs.extend([Address6::defs(), Prefix6::defs(), Router6::defs()].concat());
    defs.extend(Stats::defs().into_iter().filter(|def| def.path.starts_with(PORTS)));
    defs
}
