//! What the network manager answers for, as TR-181 has it.

use dot1os_net::Stats;
use dot1os_sdk::{Def, Link, List, Number, Object, Place, Text, choice, object, tables};
use std::net::Ipv4Addr;

pub const PORTS: &str = "Device.Ethernet.Interface.";
pub const PPP: &str = "Device.PPP.Interface.";
pub const BRIDGES: &str = "Device.Bridging.Bridge.";

pub type Id = Number<1, 4094>;

choice!(Status { Down, Up, Error, Disabled, NotPresent });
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
    "Device.PPP.Interface."
);
tables!(
    /// What can be in a bridge. A name of a radio is a port, for as long as the radio is on the air.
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
        Status: Status,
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
        Status: Status,
        Name: Text<16>,
    }
}
object! {
    pub status struct State in "Device.Bridging.Bridge.{i}." | "Device.IP.Interface.{i}.IPv4Address.{i}." {
        Status: Status,
    }
}
object! {
    /// A socket or a radio's name, as a port of Linux. Empty while it is not there.
    pub view struct Device in "Device.Ethernet.Interface.{i}." { Name: Text<16> }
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

/// The parameters this manager answers for.
pub fn defs() -> Vec<Def> {
    let mut defs = [Socket::defs(), SocketState::defs(), Termination::defs(), Bridge::defs(), Port::defs()].concat();
    defs.extend(
        [Vlan::defs(), VlanPort::defs(), Network::defs(), Address::defs(), Named::defs(), State::defs()].concat(),
    );
    defs.extend(Stats::defs().into_iter().filter(|def| def.path.starts_with(PORTS)));
    defs
}
