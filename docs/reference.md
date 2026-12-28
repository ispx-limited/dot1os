# Reference

Made from the code by `make docs`. Do not edit it.

## Settings

Taken from the environment when the control plane starts. Each one is passed only to the process
that reads it.

| Name | Read by | Meaning |
|---|---|---|
| `DOT1OS_STATE` | core | Where the configuration is kept: a folder, or `flash:` and a part of the flash. `/var/lib/dot1os` if not set. |
| `DOT1OS_MANAGERS` | core | A folder with files of more managers. `/etc/dot1os/managers` if not set. |
| `DOT1OS_WAN` | wan | The port to the provider, such as `eth0`. Without it the network is left alone. |
| `DOT1OS_LAN` | lan | The ports to the home, such as `eth1 eth2`. They become one network. |
| `DOT1OS_LAN_ADDRESS` | lan | The gateway's address in the home and the size of its network, such as `192.168.1.1/24`. |
| `DOT1OS_LAN_POOL` | dhcp-server | The addresses for the home, such as `192.168.1.100-192.168.1.249`. |
| `DOT1OS_LAN_LEASE` | dhcp-server | How many seconds a computer may keep its address. |
| `DOT1OS_CONSOLE` | init | `yes` puts a shell on the serial port, in an image that has one. |
| `DOT1OS_SSH` | core | `yes` runs the SSH server, in an image that has one. |
| `DOT1OS_PROOF` | proof | Names on the bus that must all be true before a start counts as good. |
| `DOT1OS_START_COUNT` | proof | The part of the flash where the bootloader counts starts. Set to zero after a good one. |
| `DOT1OS_SLOT_SETTING` | slot | The part of the flash with the bootloader's settings, and the one that says which system it starts. |
| `DOT1OS_SLOTS` | slot | The parts of the flash that hold the two systems, with a comma between them. |
| `DOT1OS_PROOF_SECONDS` | init | How long a start has to be proven good before the router restarts. 300 if not set. |
| `DOT1OS_OUI` | device | The maker's six hexadecimal digits, the first part of the gateway's name. |
| `DOT1OS_SERIAL` | device | The serial number, the second part of the gateway's name. |
| `DOT1OS_MODEL` | device | The model name. `container` if not set. |
| `DOT1OS_HARDWARE` | device | The hardware version. |
| `DOT1OS_USP_BROKER` | usp | Host and port of the MQTT broker. No connection is made without it. |
| `DOT1OS_USP_CONTROLLER` | usp | The endpoint ID of the one controller that is answered. |
| `DOT1OS_USP_PASSWORD_FILE` | usp | A file with the broker password. The user name is the gateway's name. |

## Data model

What a controller can see. A parameter that can be changed is configuration, and is saved.

| Parameter | Type | Can be changed | At first |
|---|---|---|---|
| `Device.DHCPv4.Client.{i}.DHCPServer` | text, up to 15 | no | - |
| `Device.DHCPv4.Client.{i}.DHCPStatus` | text, up to 16 | no | - |
| `Device.DHCPv4.Client.{i}.DNSServers` | text, up to 64 | no | - |
| `Device.DHCPv4.Client.{i}.IPAddress` | text, up to 15 | no | - |
| `Device.DHCPv4.Client.{i}.IPRouters` | text, up to 15 | no | - |
| `Device.DHCPv4.Client.{i}.SubnetMask` | text, up to 15 | no | - |
| `Device.DHCPv4.Server.Pool.{i}.MaxAddress` | text, up to 15 | no | - |
| `Device.DHCPv4.Server.Pool.{i}.MinAddress` | text, up to 15 | no | - |
| `Device.DHCPv4.Server.Pool.{i}.Status` | text, up to 16 | no | - |
| `Device.DeviceInfo.FriendlyName` | text, up to 32 | yes | - |
| `Device.DeviceInfo.HardwareVersion` | text, up to 64 | no | - |
| `Device.DeviceInfo.Manufacturer` | text, up to 64 | no | - |
| `Device.DeviceInfo.ManufacturerOUI` | text, up to 6 | no | - |
| `Device.DeviceInfo.MemoryStatus.Free` | unsigned number | no | - |
| `Device.DeviceInfo.MemoryStatus.Total` | unsigned number | no | - |
| `Device.DeviceInfo.ModelName` | text, up to 64 | no | - |
| `Device.DeviceInfo.ProductClass` | text, up to 64 | no | - |
| `Device.DeviceInfo.ProvisioningCode` | text, up to 64 | yes | - |
| `Device.DeviceInfo.SerialNumber` | text, up to 64 | no | - |
| `Device.DeviceInfo.SoftwareVersion` | text, up to 64 | no | - |
| `Device.DeviceInfo.UpTime` | unsigned number | no | - |
| `Device.Ethernet.Interface.{i}.MACAddress` | text, up to 17 | no | - |
| `Device.Ethernet.Interface.{i}.Name` | text, up to 16 | no | - |
| `Device.Ethernet.Interface.{i}.Stats.BytesReceived` | large unsigned number | no | - |
| `Device.Ethernet.Interface.{i}.Stats.BytesSent` | large unsigned number | no | - |
| `Device.Ethernet.Interface.{i}.Stats.DiscardPacketsReceived` | large unsigned number | no | - |
| `Device.Ethernet.Interface.{i}.Stats.DiscardPacketsSent` | large unsigned number | no | - |
| `Device.Ethernet.Interface.{i}.Stats.ErrorsReceived` | large unsigned number | no | - |
| `Device.Ethernet.Interface.{i}.Stats.ErrorsSent` | large unsigned number | no | - |
| `Device.Ethernet.Interface.{i}.Stats.PacketsReceived` | large unsigned number | no | - |
| `Device.Ethernet.Interface.{i}.Stats.PacketsSent` | large unsigned number | no | - |
| `Device.Ethernet.Interface.{i}.Status` | text, up to 16 | no | - |
| `Device.Firewall.Enable` | boolean | no | - |
| `Device.IP.Interface.{i}.IPv4Address.{i}.IPAddress` | text, up to 15 | no | - |
| `Device.IP.Interface.{i}.IPv4Address.{i}.SubnetMask` | text, up to 15 | no | - |
| `Device.IP.Interface.{i}.Name` | text, up to 15 | no | - |
| `Device.LocalAgent.Controller.{i}.Enable` | boolean | no | - |
| `Device.LocalAgent.Controller.{i}.EndpointID` | text, up to 64 | no | - |
| `Device.LocalAgent.EndpointID` | text, up to 64 | no | - |
| `Device.LocalAgent.Subscription.{i}.Alias` | text, up to 64 | yes | - |
| `Device.LocalAgent.Subscription.{i}.Enable` | boolean | yes | `false` |
| `Device.LocalAgent.Subscription.{i}.ID` | text, up to 64 | yes | - |
| `Device.LocalAgent.Subscription.{i}.NotifRetry` | boolean | yes | `false` |
| `Device.LocalAgent.Subscription.{i}.NotifType` | text, up to 32 | yes | - |
| `Device.LocalAgent.Subscription.{i}.Persistent` | boolean | yes | `false` |
| `Device.LocalAgent.Subscription.{i}.Recipient` | text, up to 256 | yes | `Device.LocalAgent.Controller.1` |
| `Device.LocalAgent.Subscription.{i}.ReferenceList` | text, up to 16384 | yes | - |
| `Device.LocalAgent.Subscription.{i}.TimeToLive` | unsigned number | yes | `0` |
| `Device.NAT.InterfaceSetting.{i}.Status` | text, up to 16 | no | - |
