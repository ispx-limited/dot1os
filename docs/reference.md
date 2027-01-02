# Reference

Made from the code by `make docs`. Do not edit it. A machine-readable JSON copy lives at [schema.json](schema.json).

## Settings

Taken from the environment when the control plane starts. Each one is passed only to the process
that reads it.

| Name | Read by | Meaning |
|---|---|---|
| `DOT1OS_STATE` | core | Where the configuration is kept: a folder, `flash:<part>`, or `ubi:<part>:<volume>`. `/var/lib/dot1os` if not set. |
| `DOT1OS_LOCAL_USP` | local | `yes` to open the root-only local TR-369 Unix domain socket at boot. Off by default; see docs/hardening.md. |
| `DOT1OS_LOCAL_USP_SOCKET` | local | Path of the local TR-369 Unix domain socket. `/run/dot1os/local.sock` if not set. |
| `DOT1OS_FIRST` | core | A file with the rows and values that a gateway starts with. Those that nobody changed follow it. `/etc/dot1os/first.json` if not set. |
| `DOT1OS_MANAGERS` | core | A folder with files of more managers. `/etc/dot1os/managers` if not set. |
| `DOT1OS_UNDO_SECONDS` | core | How long the controller has to answer after a change that may cut the gateway off, before it is undone. 90 if not set. |
| `DOT1OS_CLOCK` | core | `no` if something else sets the clock of this machine, as in a container. Then dot1os only says whether it is right. |
| `DOT1OS_BUILT` | time, usp | When this system was made, in seconds since 1970. It is never earlier than that, and the clock starts there. |
| `DOT1OS_CONSOLE` | init | `yes` puts a shell on the serial port, in an image that has one. |
| `DOT1OS_SSH` | core | `yes` runs the SSH server, in an image that has one. |
| `DOT1OS_PROOF` | proof | Names on the bus that must all be true before a start counts as good. |
| `DOT1OS_START_COUNT` | proof | The part of the flash where the bootloader counts starts. Set to zero after a good one. |
| `DOT1OS_SLOT_SETTING` | slot, proof | The part of the flash with the bootloader's settings, and the one that says which system it starts. |
| `DOT1OS_SLOTS` | slot, proof | The parts of the flash that hold the two systems, with a comma between them. |
| `DOT1OS_SINGLE_SLOT` | proof | Single-slot UBI upgrade target (`ubi:<mtd>:<kernel-vol>:<rootfs-vol>`). Enables atomic staged upgrades when `Device.DeviceInfo.X_ISPX-CO_AllowSingleSlotUpgrade` is true. |
| `DOT1OS_SYSTEM_STORE` | slot, proof | Where read-only SquashFS system slots live for split images: `ubi:<part>` or `block:<slot1>,<slot2>`. |
| `DOT1OS_PROOF_SECONDS` | init | How long a start has to be proven good before the router restarts when `DOT1OS_PROOF` is set. 300 if not set. |
| `DOT1OS_OUI` | device | The maker's six hexadecimal digits, the first part of the gateway's name. |
| `DOT1OS_SERIAL` | device | The serial number, the second part of the gateway's name. What the factory wrote if not set. |
| `DOT1OS_FACTORY_SERIAL` | init | The part of the flash where the factory wrote about this unit, and what it calls the serial number there. |
| `DOT1OS_MANUFACTURER` | device | The name of the maker. |
| `DOT1OS_MODEL` | device | The model name. `container` if not set. |
| `DOT1OS_CLASS` | device | The product class, in which no two serial numbers are the same. The model name if not set. |
| `DOT1OS_HARDWARE` | device | The hardware version. |
| `DOT1OS_VERSION` | device, proof | The version of the system in this image. That of dot1os if not set. |
| `DOT1OS_PROVIDER` | proof | Whose image this is. A controller can then only bring images of the same provider. |
| `DOT1OS_ALLOW_NO_PROFILE` | pack.sh | Set to `1` to allow packing an image with `DOT1OS_PROVIDER` set and no `--profile` or `settings/first.json`. |
| `DOT1OS_OLDEST` | proof | An image that was made before this, in seconds since 1970, cannot take the place of this one. |
| `DOT1OS_USP_BROKER` | core | Address of the MQTT broker: `mqtts://name:port` for TLS, or `mqtt://name:port`, which is also what `name:port` means. It is the first row of `Device.MQTT.Client.`, unless the image has rows there. |
| `DOT1OS_USP_CONTROLLER` | core | The endpoint ID of the first controller, unless the image has rows for them. |
| `DOT1OS_USP_PASSWORD_FILE` | core | A file with the password for that broker. The user name is the gateway's name. |
| `DOT1OS_USP_AUTHORITY` | usp, proof, apps, diag, voice | For TLS: a file with the certificates of the authorities that may vouch for the broker, and no others. Without it a few public ones may. |
| `DOT1OS_USP_CERTIFICATE` | usp | For TLS: a file with the gateway's own certificate and its key, to show to the broker. None is shown if not set. |
| `DOT1OS_APPS` | apps, broker | Where app images and saved data are kept: a folder, or `ubi:` and a part of the flash. Enables `Device.SoftwareModules.` and the USP Broker when set. |
| `DOT1OS_FLASH_CYCLES` | apps | Rated erase cycles of the apps flash part, used to compute the shared daily flash write budget. Defaults to 100000 on UBI and 10000 on a folder. |
| `DOT1OS_LEDS` | led | Folder of LED sysfs entries, for testing. Defaults to /sys/class/leds. |
| `DOT1OS_BULKDATA_MAX_PROFILES` | usp | Maximum number of `Device.BulkData.Profile.{i}.` instances (`-1` for unbounded). Defaults to `8`. |
| `DOT1OS_BULKDATA_MAX_PARAMS` | usp | Maximum total referenced and wildcard-expanded parameters across all BulkData profiles (`-1` for unbounded). Defaults to `128`. |
| `DOT1OS_BULKDATA_MIN_INTERVAL` | usp | Minimum `ReportingInterval` in seconds for BulkData profiles (`0` for no minimum). Defaults to `10`. |

## Data model

What a controller can see. A parameter that can be changed is configuration, and is saved.

| Parameter | Type | Can be changed | At first |
|---|---|---|---|
| `Device.Bridging.Bridge.{i}.Alias` | text, up to 64 | yes | - |
| `Device.Bridging.Bridge.{i}.Enable` | boolean | yes | `true` |
| `Device.Bridging.Bridge.{i}.Port.{i}.Alias` | text, up to 64 | yes | - |
| `Device.Bridging.Bridge.{i}.Port.{i}.Enable` | boolean | yes | `true` |
| `Device.Bridging.Bridge.{i}.Port.{i}.LowerLayers` | row of `Device.Ethernet.Interface.` or `Device.WiFi.SSID.` | yes | - |
| `Device.Bridging.Bridge.{i}.Port.{i}.ManagementPort` | boolean | yes | `false` |
| `Device.Bridging.Bridge.{i}.Port.{i}.Name` | text, up to 16 | no | - |
| `Device.Bridging.Bridge.{i}.Port.{i}.PVID` | number, 1 to 4094 | yes | `1` |
| `Device.Bridging.Bridge.{i}.Port.{i}.Stats.BytesReceived` | large unsigned number | no | - |
| `Device.Bridging.Bridge.{i}.Port.{i}.Stats.BytesSent` | large unsigned number | no | - |
| `Device.Bridging.Bridge.{i}.Port.{i}.Stats.DiscardPacketsReceived` | large unsigned number | no | - |
| `Device.Bridging.Bridge.{i}.Port.{i}.Stats.DiscardPacketsSent` | large unsigned number | no | - |
| `Device.Bridging.Bridge.{i}.Port.{i}.Stats.ErrorsReceived` | large unsigned number | no | - |
| `Device.Bridging.Bridge.{i}.Port.{i}.Stats.ErrorsSent` | large unsigned number | no | - |
| `Device.Bridging.Bridge.{i}.Port.{i}.Stats.PacketsReceived` | large unsigned number | no | - |
| `Device.Bridging.Bridge.{i}.Port.{i}.Stats.PacketsSent` | large unsigned number | no | - |
| `Device.Bridging.Bridge.{i}.Port.{i}.Status` | one of `Down`, `Up`, `Error`, `NotPresent` | no | - |
| `Device.Bridging.Bridge.{i}.PortNumberOfEntries` | unsigned number | no | - |
| `Device.Bridging.Bridge.{i}.Status` | one of `Disabled`, `Enabled`, `Error` | no | - |
| `Device.Bridging.Bridge.{i}.VLAN.{i}.Alias` | text, up to 64 | yes | - |
| `Device.Bridging.Bridge.{i}.VLAN.{i}.Enable` | boolean | yes | `true` |
| `Device.Bridging.Bridge.{i}.VLAN.{i}.Name` | text, up to 64 | yes | - |
| `Device.Bridging.Bridge.{i}.VLAN.{i}.VLANID` | number, 1 to 4094 | yes | `1` |
| `Device.Bridging.Bridge.{i}.VLANNumberOfEntries` | unsigned number | no | - |
| `Device.Bridging.Bridge.{i}.VLANPort.{i}.Alias` | text, up to 64 | yes | - |
| `Device.Bridging.Bridge.{i}.VLANPort.{i}.Enable` | boolean | yes | `true` |
| `Device.Bridging.Bridge.{i}.VLANPort.{i}.Port` | row of `Device.Bridging.Bridge.{i}.Port.` | yes | - |
| `Device.Bridging.Bridge.{i}.VLANPort.{i}.Untagged` | boolean | yes | `false` |
| `Device.Bridging.Bridge.{i}.VLANPort.{i}.VLAN` | row of `Device.Bridging.Bridge.{i}.VLAN.` | yes | - |
| `Device.Bridging.Bridge.{i}.VLANPortNumberOfEntries` | unsigned number | no | - |
| `Device.Bridging.BridgeNumberOfEntries` | unsigned number | no | - |
| `Device.BulkData.Enable` | boolean | yes | `true` |
| `Device.BulkData.EncodingTypes` | text, up to 32 | no | - |
| `Device.BulkData.MaxNumberOfParameterReferences` | number, -1 to 4096 | no | - |
| `Device.BulkData.MaxNumberOfProfiles` | number, -1 to 64 | no | - |
| `Device.BulkData.MinReportingInterval` | unsigned number | no | - |
| `Device.BulkData.ParameterWildCardSupported` | boolean | no | - |
| `Device.BulkData.Profile.{i}.Alias` | text, up to 64 | yes | - |
| `Device.BulkData.Profile.{i}.Controller` | text, up to 256 | no | - |
| `Device.BulkData.Profile.{i}.Enable` | boolean | yes | `false` |
| `Device.BulkData.Profile.{i}.EncodingType` | one of `JSON` | yes | `JSON` |
| `Device.BulkData.Profile.{i}.JSONEncoding.ReportFormat` | one of `ObjectHierarchy`, `NameValuePair` | yes | `ObjectHierarchy` |
| `Device.BulkData.Profile.{i}.JSONEncoding.ReportTimestamp` | one of `Unix-Epoch`, `ISO-8601`, `None` | yes | `Unix-Epoch` |
| `Device.BulkData.Profile.{i}.Name` | text, up to 64 | yes | - |
| `Device.BulkData.Profile.{i}.NumberOfRetainedFailedReports` | number, -1 to 100 | yes | `0` |
| `Device.BulkData.Profile.{i}.Parameter.{i}.Exclude` | boolean | yes | `false` |
| `Device.BulkData.Profile.{i}.Parameter.{i}.Name` | text, up to 64 | yes | - |
| `Device.BulkData.Profile.{i}.Parameter.{i}.Reference` | text, up to 256 | yes | - |
| `Device.BulkData.Profile.{i}.ParameterNumberOfEntries` | unsigned number | no | - |
| `Device.BulkData.Profile.{i}.Protocol` | one of `USPEventNotif` | yes | `USPEventNotif` |
| `Device.BulkData.Profile.{i}.Push!` | event with `Data` | no | - |
| `Device.BulkData.Profile.{i}.ReportingInterval` | number, 1 to 86400 | yes | `86400` |
| `Device.BulkData.Profile.{i}.TimeReference` | date and time | yes | `0001-01-01T00:00:00Z` |
| `Device.BulkData.ProfileNumberOfEntries` | unsigned number | no | - |
| `Device.BulkData.Protocols` | text, up to 64 | no | - |
| `Device.BulkData.Status` | one of `Enabled`, `Disabled`, `Error` | no | - |
| `Device.DHCPv4.Client.{i}.Alias` | text, up to 64 | yes | - |
| `Device.DHCPv4.Client.{i}.DHCPServer` | IPv4 address | no | - |
| `Device.DHCPv4.Client.{i}.DHCPStatus` | one of `Init`, `Selecting`, `Requesting`, `Bound`, `Renewing`, `Rebinding` | no | - |
| `Device.DHCPv4.Client.{i}.DNSServers` | list of 4 at most: IPv4 address | no | - |
| `Device.DHCPv4.Client.{i}.Enable` | boolean | yes | `true` |
| `Device.DHCPv4.Client.{i}.IPAddress` | IPv4 address | no | - |
| `Device.DHCPv4.Client.{i}.IPRouters` | list of 4 at most: IPv4 address | no | - |
| `Device.DHCPv4.Client.{i}.Interface` | row of `Device.IP.Interface.` | yes | - |
| `Device.DHCPv4.Client.{i}.ReqOption.{i}.Enable` | boolean | no | - |
| `Device.DHCPv4.Client.{i}.ReqOption.{i}.Tag` | number, 1 to 254 | no | - |
| `Device.DHCPv4.Client.{i}.ReqOption.{i}.Value` | bytes in hexadecimal, up to 255 | no | - |
| `Device.DHCPv4.Client.{i}.ReqOptionNumberOfEntries` | unsigned number | no | - |
| `Device.DHCPv4.Client.{i}.SentOption.{i}.Alias` | text, up to 64 | yes | - |
| `Device.DHCPv4.Client.{i}.SentOption.{i}.Enable` | boolean | yes | `true` |
| `Device.DHCPv4.Client.{i}.SentOption.{i}.Tag` | number, 1 to 254 | yes | `60` |
| `Device.DHCPv4.Client.{i}.SentOption.{i}.Value` | bytes in hexadecimal, up to 255 | yes | - |
| `Device.DHCPv4.Client.{i}.SentOptionNumberOfEntries` | unsigned number | no | - |
| `Device.DHCPv4.Client.{i}.Stats.ACK` | large unsigned number | no | - |
| `Device.DHCPv4.Client.{i}.Stats.DiscardedPackets` | large unsigned number | no | - |
| `Device.DHCPv4.Client.{i}.Stats.Discover` | large unsigned number | no | - |
| `Device.DHCPv4.Client.{i}.Stats.NACK` | large unsigned number | no | - |
| `Device.DHCPv4.Client.{i}.Stats.Offer` | large unsigned number | no | - |
| `Device.DHCPv4.Client.{i}.Stats.Release` | large unsigned number | no | - |
| `Device.DHCPv4.Client.{i}.Stats.Request` | large unsigned number | no | - |
| `Device.DHCPv4.Client.{i}.Stats.TransmitFailure` | large unsigned number | no | - |
| `Device.DHCPv4.Client.{i}.SubnetMask` | IPv4 address | no | - |
| `Device.DHCPv4.Client.{i}.X_ISPX-CO_Fault!` | event with `Sequence`, `FirstTime`, `LastTime`, `Count`, `Severity`, `Code`, `Detail` | no | - |
| `Device.DHCPv4.Client.{i}.X_ISPX-CO_Fault.{i}.Code` | text, up to 64 | no | - |
| `Device.DHCPv4.Client.{i}.X_ISPX-CO_Fault.{i}.Count` | unsigned number | no | - |
| `Device.DHCPv4.Client.{i}.X_ISPX-CO_Fault.{i}.Detail` | text, up to 128 | no | - |
| `Device.DHCPv4.Client.{i}.X_ISPX-CO_Fault.{i}.FirstTime` | date and time | no | - |
| `Device.DHCPv4.Client.{i}.X_ISPX-CO_Fault.{i}.LastTime` | date and time | no | - |
| `Device.DHCPv4.Client.{i}.X_ISPX-CO_Fault.{i}.Sequence` | unsigned number | no | - |
| `Device.DHCPv4.Client.{i}.X_ISPX-CO_Fault.{i}.Severity` | one of `Info`, `Warning`, `Error` | no | - |
| `Device.DHCPv4.Client.{i}.X_ISPX-CO_FaultNumberOfEntries` | unsigned number | no | - |
| `Device.DHCPv4.Client.{i}.X_ISPX-CO_LastError` | text, up to 64 | no | - |
| `Device.DHCPv4.Client.{i}.X_ISPX-CO_TimeoutCount` | unsigned number | no | - |
| `Device.DHCPv4.ClientNumberOfEntries` | unsigned number | no | - |
| `Device.DHCPv4.Server.Pool.{i}.Alias` | text, up to 64 | yes | - |
| `Device.DHCPv4.Server.Pool.{i}.Client.{i}.Chaddr` | MAC address | no | - |
| `Device.DHCPv4.Server.Pool.{i}.Client.{i}.IPv4Address.{i}.IPAddress` | IPv4 address | no | - |
| `Device.DHCPv4.Server.Pool.{i}.Client.{i}.IPv4AddressNumberOfEntries` | unsigned number | no | - |
| `Device.DHCPv4.Server.Pool.{i}.Client.{i}.Option.{i}.Tag` | number, 0 to 255 | no | - |
| `Device.DHCPv4.Server.Pool.{i}.Client.{i}.Option.{i}.Value` | text, up to 256 | no | - |
| `Device.DHCPv4.Server.Pool.{i}.Client.{i}.OptionNumberOfEntries` | unsigned number | no | - |
| `Device.DHCPv4.Server.Pool.{i}.ClientNumberOfEntries` | unsigned number | no | - |
| `Device.DHCPv4.Server.Pool.{i}.DNSServers` | list of 4 at most: IPv4 address | yes | - |
| `Device.DHCPv4.Server.Pool.{i}.DomainName` | text, up to 64 | yes | `lan` |
| `Device.DHCPv4.Server.Pool.{i}.Enable` | boolean | yes | `true` |
| `Device.DHCPv4.Server.Pool.{i}.IPRouters` | list of 4 at most: IPv4 address | yes | - |
| `Device.DHCPv4.Server.Pool.{i}.Interface` | row of `Device.IP.Interface.` | yes | - |
| `Device.DHCPv4.Server.Pool.{i}.LeaseTime` | number, 60 to 31536000 | yes | `86400` |
| `Device.DHCPv4.Server.Pool.{i}.MaxAddress` | IPv4 address | yes | - |
| `Device.DHCPv4.Server.Pool.{i}.MinAddress` | IPv4 address | yes | - |
| `Device.DHCPv4.Server.Pool.{i}.Status` | one of `Disabled`, `Enabled`, `Error` | no | - |
| `Device.DHCPv4.Server.PoolNumberOfEntries` | unsigned number | no | - |
| `Device.DHCPv6.Client.{i}.Alias` | text, up to 64 | yes | - |
| `Device.DHCPv6.Client.{i}.DHCPStatus` | one of `Init`, `Soliciting`, `Requesting`, `Confirming`, `Bound`, `Renewing`, `Rebinding` | no | - |
| `Device.DHCPv6.Client.{i}.DUID` | bytes in hexadecimal, up to 130 | no | - |
| `Device.DHCPv6.Client.{i}.Enable` | boolean | yes | `true` |
| `Device.DHCPv6.Client.{i}.Interface` | row of `Device.IP.Interface.` | yes | - |
| `Device.DHCPv6.Client.{i}.RapidCommit` | boolean | yes | `false` |
| `Device.DHCPv6.Client.{i}.ReceivedOption.{i}.Tag` | number, 0 to 65535 | no | - |
| `Device.DHCPv6.Client.{i}.ReceivedOption.{i}.Value` | bytes in hexadecimal, up to 255 | no | - |
| `Device.DHCPv6.Client.{i}.ReceivedOptionNumberOfEntries` | unsigned number | no | - |
| `Device.DHCPv6.Client.{i}.RequestAddresses` | boolean | yes | `true` |
| `Device.DHCPv6.Client.{i}.RequestPrefixes` | boolean | yes | `true` |
| `Device.DHCPv6.Client.{i}.SentOption.{i}.Alias` | text, up to 64 | yes | - |
| `Device.DHCPv6.Client.{i}.SentOption.{i}.Enable` | boolean | yes | `true` |
| `Device.DHCPv6.Client.{i}.SentOption.{i}.Tag` | number, 0 to 65535 | yes | `16` |
| `Device.DHCPv6.Client.{i}.SentOption.{i}.Value` | bytes in hexadecimal, up to 255 | yes | - |
| `Device.DHCPv6.Client.{i}.SentOptionNumberOfEntries` | unsigned number | no | - |
| `Device.DHCPv6.Client.{i}.Stats.Advertise` | large unsigned number | no | - |
| `Device.DHCPv6.Client.{i}.Stats.Confirm` | large unsigned number | no | - |
| `Device.DHCPv6.Client.{i}.Stats.DiscardedPackets` | large unsigned number | no | - |
| `Device.DHCPv6.Client.{i}.Stats.Rebind` | large unsigned number | no | - |
| `Device.DHCPv6.Client.{i}.Stats.Release` | large unsigned number | no | - |
| `Device.DHCPv6.Client.{i}.Stats.Renew` | large unsigned number | no | - |
| `Device.DHCPv6.Client.{i}.Stats.Reply` | large unsigned number | no | - |
| `Device.DHCPv6.Client.{i}.Stats.Request` | large unsigned number | no | - |
| `Device.DHCPv6.Client.{i}.Stats.Solicit` | large unsigned number | no | - |
| `Device.DHCPv6.Client.{i}.Stats.TransmitFailure` | large unsigned number | no | - |
| `Device.DHCPv6.Client.{i}.X_ISPX-CO_Fault!` | event with `Sequence`, `FirstTime`, `LastTime`, `Count`, `Severity`, `Code`, `Detail` | no | - |
| `Device.DHCPv6.Client.{i}.X_ISPX-CO_Fault.{i}.Code` | text, up to 64 | no | - |
| `Device.DHCPv6.Client.{i}.X_ISPX-CO_Fault.{i}.Count` | unsigned number | no | - |
| `Device.DHCPv6.Client.{i}.X_ISPX-CO_Fault.{i}.Detail` | text, up to 128 | no | - |
| `Device.DHCPv6.Client.{i}.X_ISPX-CO_Fault.{i}.FirstTime` | date and time | no | - |
| `Device.DHCPv6.Client.{i}.X_ISPX-CO_Fault.{i}.LastTime` | date and time | no | - |
| `Device.DHCPv6.Client.{i}.X_ISPX-CO_Fault.{i}.Sequence` | unsigned number | no | - |
| `Device.DHCPv6.Client.{i}.X_ISPX-CO_Fault.{i}.Severity` | one of `Info`, `Warning`, `Error` | no | - |
| `Device.DHCPv6.Client.{i}.X_ISPX-CO_FaultNumberOfEntries` | unsigned number | no | - |
| `Device.DHCPv6.Client.{i}.X_ISPX-CO_LastError` | text, up to 64 | no | - |
| `Device.DHCPv6.Client.{i}.X_ISPX-CO_PrefixChangeCount` | unsigned number | no | - |
| `Device.DHCPv6.Client.{i}.X_ISPX-CO_TimeoutCount` | unsigned number | no | - |
| `Device.DHCPv6.ClientNumberOfEntries` | unsigned number | no | - |
| `Device.DHCPv6.Server.Pool.{i}.Alias` | text, up to 64 | yes | - |
| `Device.DHCPv6.Server.Pool.{i}.Client.{i}.Active` | boolean | no | - |
| `Device.DHCPv6.Server.Pool.{i}.Client.{i}.IPv6Address.{i}.IPAddress` | IPv6 address | no | - |
| `Device.DHCPv6.Server.Pool.{i}.Client.{i}.IPv6AddressNumberOfEntries` | unsigned number | no | - |
| `Device.DHCPv6.Server.Pool.{i}.Client.{i}.IPv6Prefix.{i}.Prefix` | text, up to 43 | no | - |
| `Device.DHCPv6.Server.Pool.{i}.Client.{i}.IPv6PrefixNumberOfEntries` | unsigned number | no | - |
| `Device.DHCPv6.Server.Pool.{i}.Client.{i}.SourceAddress` | IPv6 address | no | - |
| `Device.DHCPv6.Server.Pool.{i}.ClientNumberOfEntries` | unsigned number | no | - |
| `Device.DHCPv6.Server.Pool.{i}.Enable` | boolean | yes | `true` |
| `Device.DHCPv6.Server.Pool.{i}.IANAEnable` | boolean | yes | `false` |
| `Device.DHCPv6.Server.Pool.{i}.IAPDEnable` | boolean | yes | `true` |
| `Device.DHCPv6.Server.Pool.{i}.Interface` | row of `Device.IP.Interface.` | yes | - |
| `Device.DHCPv6.Server.Pool.{i}.Status` | one of `Disabled`, `Enabled`, `Error` | no | - |
| `Device.DHCPv6.Server.PoolNumberOfEntries` | unsigned number | no | - |
| `Device.DNS.Client.Enable` | boolean | yes | `true` |
| `Device.DNS.Client.Server.{i}.DNSServer` | text, up to 64 | no | - |
| `Device.DNS.Client.Server.{i}.Enable` | boolean | no | - |
| `Device.DNS.Client.Server.{i}.Status` | one of `Disabled`, `Enabled`, `Error` | no | - |
| `Device.DNS.Client.Server.{i}.Type` | one of `Static`, `DHCPv4`, `DHCPv6`, `IPCP` | no | - |
| `Device.DNS.Client.Server.{i}.X_ISPX-CO_FailureCount` | unsigned number | no | - |
| `Device.DNS.Client.Server.{i}.X_ISPX-CO_LastError` | text, up to 64 | no | - |
| `Device.DNS.Client.Server.{i}.X_ISPX-CO_TimeoutCount` | unsigned number | no | - |
| `Device.DNS.Client.ServerNumberOfEntries` | unsigned number | no | - |
| `Device.DNS.Client.Status` | one of `Disabled`, `Enabled`, `Error` | no | - |
| `Device.DNS.Diagnostics.NSLookupDiagnostics()` | command that takes `Interface`, `HostName`, `DNSServer`, `Timeout`, `NumberOfRepetitions` and gives `Status`, `SuccessCount`, `Result.{i}.Status`, `Result.{i}.AnswerType`, `Result.{i}.HostNameReturned`, `Result.{i}.IPAddresses`, `Result.{i}.DNSServerIP`, `Result.{i}.ResponseTime` | no | - |
| `Device.DNS.RebindProtection.DomainExceptions` | list of 32 at most: text, up to 256 | yes | - |
| `Device.DNS.RebindProtection.Enable` | boolean | yes | `true` |
| `Device.DNS.RebindProtection.IPExceptions` | list of 32 at most: text, up to 256 | yes | - |
| `Device.DNS.Relay.Enable` | boolean | yes | `true` |
| `Device.DNS.Relay.ForwardNumberOfEntries` | unsigned number | no | - |
| `Device.DNS.Relay.Forwarding.{i}.Alias` | text, up to 64 | yes | - |
| `Device.DNS.Relay.Forwarding.{i}.DNSServer` | text, up to 64 | yes | - |
| `Device.DNS.Relay.Forwarding.{i}.Enable` | boolean | yes | `true` |
| `Device.DNS.Relay.Forwarding.{i}.Interface` | row of `Device.IP.Interface.` | yes | - |
| `Device.DNS.Relay.Forwarding.{i}.Status` | one of `Disabled`, `Enabled`, `Error` | no | - |
| `Device.DNS.Relay.Forwarding.{i}.Type` | one of `Static`, `DHCPv4`, `DHCPv6`, `IPCP` | no | - |
| `Device.DNS.Relay.Stats.AnswerRCodeSERVFAIL` | large unsigned number | no | - |
| `Device.DNS.Relay.Stats.CacheHits` | large unsigned number | no | - |
| `Device.DNS.Relay.Stats.CacheMisses` | large unsigned number | no | - |
| `Device.DNS.Relay.Stats.TotalQueries` | large unsigned number | no | - |
| `Device.DNS.Relay.Stats.UnwantedQueries` | large unsigned number | no | - |
| `Device.DNS.Relay.Status` | one of `Disabled`, `Enabled`, `Error` | no | - |
| `Device.DNS.Relay.X_ISPX-CO_Fault!` | event with `Sequence`, `FirstTime`, `LastTime`, `Count`, `Severity`, `Code`, `Detail` | no | - |
| `Device.DNS.Relay.X_ISPX-CO_Fault.{i}.Code` | text, up to 64 | no | - |
| `Device.DNS.Relay.X_ISPX-CO_Fault.{i}.Count` | unsigned number | no | - |
| `Device.DNS.Relay.X_ISPX-CO_Fault.{i}.Detail` | text, up to 128 | no | - |
| `Device.DNS.Relay.X_ISPX-CO_Fault.{i}.FirstTime` | date and time | no | - |
| `Device.DNS.Relay.X_ISPX-CO_Fault.{i}.LastTime` | date and time | no | - |
| `Device.DNS.Relay.X_ISPX-CO_Fault.{i}.Sequence` | unsigned number | no | - |
| `Device.DNS.Relay.X_ISPX-CO_Fault.{i}.Severity` | one of `Info`, `Warning`, `Error` | no | - |
| `Device.DNS.Relay.X_ISPX-CO_FaultNumberOfEntries` | unsigned number | no | - |
| `Device.DNS.Relay.X_ISPX-CO_RebindBlockedCount` | unsigned number | no | - |
| `Device.DNS.Relay.X_ISPX-CO_TimeoutCount` | unsigned number | no | - |
| `Device.DeviceInfo.ActiveFirmwareImage` | text, up to 64 | no | - |
| `Device.DeviceInfo.BootFirmwareImage` | text, up to 64 | yes | - |
| `Device.DeviceInfo.FirmwareImage.{i}.Activate()` | command that takes `TimeWindow.{i}.Start`, `TimeWindow.{i}.End`, `TimeWindow.{i}.Mode`, `TimeWindow.{i}.UserMessage`, `TimeWindow.{i}.MaxRetries` and gives nothing | no | - |
| `Device.DeviceInfo.FirmwareImage.{i}.Alias` | text, up to 64 | no | - |
| `Device.DeviceInfo.FirmwareImage.{i}.Available` | boolean | no | - |
| `Device.DeviceInfo.FirmwareImage.{i}.BootFailureLog` | text, up to 256 | no | - |
| `Device.DeviceInfo.FirmwareImage.{i}.Download()` | command that takes `URL`, `AutoActivate`, `Username`, `Password`, `FileSize`, `CheckSumAlgorithm`, `CheckSum` and gives nothing | no | - |
| `Device.DeviceInfo.FirmwareImage.{i}.Status` | one of `NoImage`, `Active`, `Downloading`, `Validating`, `Available`, `DownloadFailed`, `ValidationFailed`, `InstallationFailed`, `ActivationFailed` | no | - |
| `Device.DeviceInfo.FirmwareImage.{i}.Version` | text, up to 32 | no | - |
| `Device.DeviceInfo.FirmwareImage.{i}.X_ISPX-CO_Made` | large unsigned number | no | - |
| `Device.DeviceInfo.FirmwareImageNumberOfEntries` | unsigned number | no | - |
| `Device.DeviceInfo.FriendlyName` | text, up to 32 | yes | - |
| `Device.DeviceInfo.HardwareVersion` | text, up to 64 | no | - |
| `Device.DeviceInfo.Manufacturer` | text, up to 64 | no | - |
| `Device.DeviceInfo.ManufacturerOUI` | text, up to 6 | no | - |
| `Device.DeviceInfo.MemoryStatus.Free` | unsigned number | no | - |
| `Device.DeviceInfo.MemoryStatus.Total` | unsigned number | no | - |
| `Device.DeviceInfo.ModelName` | text, up to 64 | no | - |
| `Device.DeviceInfo.ProcessStatus.CPUUsage` | number, 0 to 100 | no | - |
| `Device.DeviceInfo.ProductClass` | text, up to 64 | no | - |
| `Device.DeviceInfo.ProvisioningCode` | text, up to 64 | yes | - |
| `Device.DeviceInfo.SerialNumber` | text, up to 64 | no | - |
| `Device.DeviceInfo.SoftwareVersion` | text, up to 64 | no | - |
| `Device.DeviceInfo.TemperatureStatus.TemperatureSensor.{i}.Enable` | boolean | no | - |
| `Device.DeviceInfo.TemperatureStatus.TemperatureSensor.{i}.LastUpdate` | date and time | no | - |
| `Device.DeviceInfo.TemperatureStatus.TemperatureSensor.{i}.MaxTime` | date and time | no | - |
| `Device.DeviceInfo.TemperatureStatus.TemperatureSensor.{i}.MaxValue` | number, -274 to 1000 | no | - |
| `Device.DeviceInfo.TemperatureStatus.TemperatureSensor.{i}.MinTime` | date and time | no | - |
| `Device.DeviceInfo.TemperatureStatus.TemperatureSensor.{i}.MinValue` | number, -274 to 1000 | no | - |
| `Device.DeviceInfo.TemperatureStatus.TemperatureSensor.{i}.Name` | text, up to 64 | no | - |
| `Device.DeviceInfo.TemperatureStatus.TemperatureSensor.{i}.Status` | one of `Disabled`, `Enabled`, `Error` | no | - |
| `Device.DeviceInfo.TemperatureStatus.TemperatureSensor.{i}.Value` | number, -274 to 1000 | no | - |
| `Device.DeviceInfo.TemperatureStatus.TemperatureSensorNumberOfEntries` | unsigned number | no | - |
| `Device.DeviceInfo.UpTime` | unsigned number | no | - |
| `Device.DeviceInfo.VendorLogFile.{i}.Alias` | text, up to 64 | no | - |
| `Device.DeviceInfo.VendorLogFile.{i}.MaximumSize` | unsigned number | no | - |
| `Device.DeviceInfo.VendorLogFile.{i}.Name` | text, up to 64 | no | - |
| `Device.DeviceInfo.VendorLogFile.{i}.Persistent` | boolean | no | - |
| `Device.DeviceInfo.VendorLogFile.{i}.Upload()` | command that takes `URL`, `Username`, `Password`, `CABundle` and gives nothing | no | - |
| `Device.DeviceInfo.VendorLogFile.{i}.X_ISPX-CO_Content` | text, up to 16384 | no | - |
| `Device.DeviceInfo.VendorLogFileNumberOfEntries` | unsigned number | no | - |
| `Device.DeviceInfo.X_ISPX-CO_AllowSingleSlotUpgrade` | boolean | yes | `false` |
| `Device.DeviceInfo.X_ISPX-CO_ImageKey.{i}.Alias` | text, up to 64 | yes | - |
| `Device.DeviceInfo.X_ISPX-CO_ImageKey.{i}.Enable` | boolean | yes | `true` |
| `Device.DeviceInfo.X_ISPX-CO_ImageKey.{i}.Key` | text, up to 4096 | yes | - |
| `Device.DeviceInfo.X_ISPX-CO_ImageKeyNumberOfEntries` | unsigned number | no | - |
| `Device.Ethernet.Interface.{i}.Alias` | where the hardware is | yes | - |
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
| `Device.Ethernet.Interface.{i}.Status` | one of `Down`, `Up`, `Error`, `NotPresent` | no | - |
| `Device.Ethernet.InterfaceNumberOfEntries` | unsigned number | no | - |
| `Device.Ethernet.VLANTermination.{i}.Alias` | text, up to 64 | yes | - |
| `Device.Ethernet.VLANTermination.{i}.Enable` | boolean | yes | `true` |
| `Device.Ethernet.VLANTermination.{i}.LowerLayers` | row of `Device.Ethernet.Interface.` or `Device.Bridging.Bridge.{i}.Port.` | yes | - |
| `Device.Ethernet.VLANTermination.{i}.Name` | text, up to 16 | no | - |
| `Device.Ethernet.VLANTermination.{i}.Status` | one of `Down`, `Up`, `Error`, `NotPresent` | no | - |
| `Device.Ethernet.VLANTermination.{i}.VLANID` | number, 1 to 4094 | yes | `1` |
| `Device.Ethernet.VLANTerminationNumberOfEntries` | unsigned number | no | - |
| `Device.FactoryReset()` | command that takes nothing and gives nothing | no | - |
| `Device.Firewall.Enable` | boolean | no | - |
| `Device.Firewall.Pinhole.{i}.Alias` | text, up to 64 | yes | - |
| `Device.Firewall.Pinhole.{i}.Description` | text, up to 64 | yes | - |
| `Device.Firewall.Pinhole.{i}.DestIP` | IPv6 address | yes | - |
| `Device.Firewall.Pinhole.{i}.DestMACAddress` | MAC address | yes | - |
| `Device.Firewall.Pinhole.{i}.DestPort` | number, -1 to 65535 | yes | `-1` |
| `Device.Firewall.Pinhole.{i}.DestPortRangeMax` | number, -1 to 65535 | yes | `-1` |
| `Device.Firewall.Pinhole.{i}.Enable` | boolean | yes | `true` |
| `Device.Firewall.Pinhole.{i}.Interface` | row of `Device.IP.Interface.` | yes | - |
| `Device.Firewall.Pinhole.{i}.Protocol` | list of 8 at most: number, -1 to 255 | yes | `-1` |
| `Device.Firewall.Pinhole.{i}.SourcePort` | number, -1 to 65535 | yes | `-1` |
| `Device.Firewall.Pinhole.{i}.SourcePortRangeMax` | number, -1 to 65535 | yes | `-1` |
| `Device.Firewall.Pinhole.{i}.SourcePrefixes` | list of 16 at most: text, up to 43 | yes | - |
| `Device.Firewall.Pinhole.{i}.Status` | one of `Disabled`, `Enabled`, `Inactive`, `Error_Misconfigured`, `Error` | no | - |
| `Device.Firewall.Pinhole.{i}.X_ISPX-CO_Reason` | text, up to 64 | no | - |
| `Device.Firewall.PinholeNumberOfEntries` | unsigned number | no | - |
| `Device.Firewall.Policy.{i}.Alias` | text, up to 64 | yes | - |
| `Device.Firewall.Policy.{i}.DestinationInterface` | row of `Device.IP.Interface.` | yes | - |
| `Device.Firewall.Policy.{i}.Enable` | boolean | yes | `true` |
| `Device.Firewall.Policy.{i}.SourceInterface` | row of `Device.IP.Interface.` | yes | - |
| `Device.Firewall.Policy.{i}.Status` | one of `Disabled`, `Enabled`, `Error` | no | - |
| `Device.Firewall.Policy.{i}.TargetChain` | one of `Drop`, `Accept` | yes | `Drop` |
| `Device.Firewall.PolicyNumberOfEntries` | unsigned number | no | - |
| `Device.Hosts.Host.{i}.Active` | boolean | no | - |
| `Device.Hosts.Host.{i}.ActiveLastChange` | date and time | no | - |
| `Device.Hosts.Host.{i}.AssociatedDevice` | text, up to 256 | no | - |
| `Device.Hosts.Host.{i}.DHCPClient` | text, up to 256 | no | - |
| `Device.Hosts.Host.{i}.HostName` | text, up to 64 | no | - |
| `Device.Hosts.Host.{i}.IPAddress` | text, up to 45 | no | - |
| `Device.Hosts.Host.{i}.InterfaceType` | text, up to 16 | no | - |
| `Device.Hosts.Host.{i}.Layer1Interface` | text, up to 256 | no | - |
| `Device.Hosts.Host.{i}.Layer3Interface` | text, up to 256 | no | - |
| `Device.Hosts.Host.{i}.PhysAddress` | MAC address | no | - |
| `Device.Hosts.HostNumberOfEntries` | unsigned number | no | - |
| `Device.IP.Diagnostics.DownloadDiagnostics()` | command that takes `Interface`, `DownloadURL`, `DSCP`, `ProtocolVersion`, `NumberOfConnections`, `TimeBasedTestDuration` and gives `Status`, `IPAddressUsed`, `ROMTime`, `BOMTime`, `EOMTime`, `TCPOpenRequestTime`, `TCPOpenResponseTime`, `TestBytesReceived`, `TotalBytesReceived`, `TotalBytesSent` | no | - |
| `Device.IP.Diagnostics.DownloadDiagnosticsMaxConnections` | unsigned number | no | - |
| `Device.IP.Diagnostics.DownloadTransports` | text, up to 32 | no | - |
| `Device.IP.Diagnostics.IPLayerCapSupportedMetrics` | text, up to 64 | no | - |
| `Device.IP.Diagnostics.IPLayerCapacity()` | command that takes `Interface`, `Role`, `Host`, `Port`, `ProtocolVersion`, `DSCP`, `UDPPayloadMax`, `TestType`, `IPDVEnable`, `IPRREnable`, `RIPREnable`, `NumberTestSubIntervals`, `TestSubInterval`, `StatusFeedbackInterval`, `StartSendingRate`, `RateAdjAlgorithm`, `LowerThresh`, `UpperThresh`, `SeqErrThresh`, `HighSpeedDelta`, `HSpeedThresh` and gives `Status`, `StatusCode`, `StatusMessage`, `BOMTime`, `EOMTime`, `TmaxUsed`, `TestInterval`, `ActiveFlows`, `MaxIPLayerCapacity`, `TimeOfMax`, `MaxETHCapacityNoFCS`, `MaxETHCapacityWithFCS`, `MaxETHCapacityWithFCSVLAN`, `LossRatioAtMax`, `RTTRangeAtMax`, `PDVRangeAtMax`, `ReorderedRatioAtMax`, `ReplicatedRatioAtMax`, `RTTMinAtMax`, `RTTMaxAtMax`, `IPLayerCapacitySummary`, `LossRatioSummary`, `RTTRangeSummary`, `PDVRangeSummary`, `MinRTTSummary`, `ReorderedRatioSummary`, `ReplicatedRatioSummary`, `IncrementalResult.{i}.IPLayerCapacity`, `IncrementalResult.{i}.TimeOfSubInterval`, `IncrementalResult.{i}.LossRatio`, `IncrementalResult.{i}.RTTRange`, `IncrementalResult.{i}.PDVRange`, `IncrementalResult.{i}.ReorderedRatio`, `IncrementalResult.{i}.ReplicatedRatio` | no | - |
| `Device.IP.Diagnostics.IPLayerCapacitySupported` | boolean | no | - |
| `Device.IP.Diagnostics.IPLayerMaxConnections` | unsigned number | no | - |
| `Device.IP.Diagnostics.IPLayerMaxIncrementalResult` | unsigned number | no | - |
| `Device.IP.Diagnostics.IPPing()` | command that takes `Interface`, `ProtocolVersion`, `Host`, `NumberOfRepetitions`, `Timeout`, `DataBlockSize`, `DSCP` and gives `Status`, `IPAddressUsed`, `SuccessCount`, `FailureCount`, `AverageResponseTime`, `MinimumResponseTime`, `MaximumResponseTime`, `AverageResponseTimeDetailed`, `MinimumResponseTimeDetailed`, `MaximumResponseTimeDetailed` | no | - |
| `Device.IP.Diagnostics.IPv4DownloadDiagnosticsSupported` | boolean | no | - |
| `Device.IP.Diagnostics.IPv4PingSupported` | boolean | no | - |
| `Device.IP.Diagnostics.IPv4TraceRouteSupported` | boolean | no | - |
| `Device.IP.Diagnostics.IPv4UploadDiagnosticsSupported` | boolean | no | - |
| `Device.IP.Diagnostics.IPv6DownloadDiagnosticsSupported` | boolean | no | - |
| `Device.IP.Diagnostics.IPv6PingSupported` | boolean | no | - |
| `Device.IP.Diagnostics.IPv6TraceRouteSupported` | boolean | no | - |
| `Device.IP.Diagnostics.IPv6UploadDiagnosticsSupported` | boolean | no | - |
| `Device.IP.Diagnostics.TraceRoute()` | command that takes `Interface`, `ProtocolVersion`, `Host`, `NumberOfTries`, `Timeout`, `DataBlockSize`, `DSCP`, `MaxHopCount` and gives `Status`, `IPAddressUsed`, `ResponseTime`, `RouteHops.{i}.Host`, `RouteHops.{i}.HostAddress`, `RouteHops.{i}.ErrorCode`, `RouteHops.{i}.RTTimes` | no | - |
| `Device.IP.Diagnostics.UploadDiagnostics()` | command that takes `Interface`, `UploadURL`, `DSCP`, `TestFileLength`, `ProtocolVersion`, `NumberOfConnections`, `TimeBasedTestDuration` and gives `Status`, `IPAddressUsed`, `ROMTime`, `BOMTime`, `EOMTime`, `TCPOpenRequestTime`, `TCPOpenResponseTime`, `TestBytesSent`, `TotalBytesReceived`, `TotalBytesSent` | no | - |
| `Device.IP.Diagnostics.UploadDiagnosticsMaxConnections` | unsigned number | no | - |
| `Device.IP.Diagnostics.UploadTransports` | text, up to 32 | no | - |
| `Device.IP.Interface.{i}.Alias` | text, up to 64 | yes | - |
| `Device.IP.Interface.{i}.Enable` | boolean | yes | `true` |
| `Device.IP.Interface.{i}.IPv4Address.{i}.Alias` | text, up to 64 | yes | - |
| `Device.IP.Interface.{i}.IPv4Address.{i}.Enable` | boolean | yes | `true` |
| `Device.IP.Interface.{i}.IPv4Address.{i}.IPAddress` | IPv4 address | yes | - |
| `Device.IP.Interface.{i}.IPv4Address.{i}.Status` | one of `Disabled`, `Enabled`, `Error` | no | - |
| `Device.IP.Interface.{i}.IPv4Address.{i}.SubnetMask` | IPv4 address | yes | - |
| `Device.IP.Interface.{i}.IPv4AddressNumberOfEntries` | unsigned number | no | - |
| `Device.IP.Interface.{i}.IPv6Address.{i}.IPAddress` | IPv6 address | no | - |
| `Device.IP.Interface.{i}.IPv6Address.{i}.IPAddressStatus` | one of `Preferred`, `Deprecated`, `Tentative`, `Duplicate` | no | - |
| `Device.IP.Interface.{i}.IPv6Address.{i}.Origin` | one of `AutoConfigured`, `DHCPv6`, `WellKnown`, `Static` | no | - |
| `Device.IP.Interface.{i}.IPv6AddressNumberOfEntries` | unsigned number | no | - |
| `Device.IP.Interface.{i}.IPv6Prefix.{i}.Origin` | one of `PrefixDelegation`, `Child` | no | - |
| `Device.IP.Interface.{i}.IPv6Prefix.{i}.PreferredLifetime` | date and time | no | - |
| `Device.IP.Interface.{i}.IPv6Prefix.{i}.Prefix` | text, up to 43 | no | - |
| `Device.IP.Interface.{i}.IPv6Prefix.{i}.PrefixStatus` | one of `Preferred`, `Deprecated` | no | - |
| `Device.IP.Interface.{i}.IPv6Prefix.{i}.ValidLifetime` | date and time | no | - |
| `Device.IP.Interface.{i}.IPv6PrefixNumberOfEntries` | unsigned number | no | - |
| `Device.IP.Interface.{i}.LowerLayers` | row of `Device.Ethernet.Interface.` or `Device.Ethernet.VLANTermination.` or `Device.Bridging.Bridge.{i}.Port.` or `Device.PPP.Interface.` or `Device.SoftwareModules.ExecutionUnit.` | yes | - |
| `Device.IP.Interface.{i}.Name` | text, up to 16 | no | - |
| `Device.IP.Interface.{i}.Stats.BytesReceived` | large unsigned number | no | - |
| `Device.IP.Interface.{i}.Stats.BytesSent` | large unsigned number | no | - |
| `Device.IP.Interface.{i}.Stats.DiscardPacketsReceived` | large unsigned number | no | - |
| `Device.IP.Interface.{i}.Stats.DiscardPacketsSent` | large unsigned number | no | - |
| `Device.IP.Interface.{i}.Stats.ErrorsReceived` | large unsigned number | no | - |
| `Device.IP.Interface.{i}.Stats.ErrorsSent` | large unsigned number | no | - |
| `Device.IP.Interface.{i}.Stats.PacketsReceived` | large unsigned number | no | - |
| `Device.IP.Interface.{i}.Stats.PacketsSent` | large unsigned number | no | - |
| `Device.IP.Interface.{i}.Status` | one of `Down`, `Up`, `Error`, `NotPresent` | no | - |
| `Device.IP.InterfaceNumberOfEntries` | unsigned number | no | - |
| `Device.InterfaceStack.{i}.HigherAlias` | text, up to 64 | no | - |
| `Device.InterfaceStack.{i}.HigherLayer` | text, up to 256 | no | - |
| `Device.InterfaceStack.{i}.LowerAlias` | text, up to 64 | no | - |
| `Device.InterfaceStack.{i}.LowerLayer` | text, up to 256 | no | - |
| `Device.InterfaceStackNumberOfEntries` | unsigned number | no | - |
| `Device.LEDs.BrightnessLimiter` | number, 0 to 100 | yes | `100` |
| `Device.LEDs.LED.{i}.Alias` | where the hardware is | yes | - |
| `Device.LEDs.LED.{i}.BrightnessLimiter` | number, 0 to 100 | yes | `100` |
| `Device.LEDs.LED.{i}.ControllingPeripheral` | text, up to 64 | no | - |
| `Device.LEDs.LED.{i}.CurrentCycleElement.Color` | bytes in hexadecimal, up to 3 | no | - |
| `Device.LEDs.LED.{i}.CurrentCycleElement.CycleElementReference` | text, up to 256 | no | - |
| `Device.LEDs.LED.{i}.CurrentCycleElement.Duration` | unsigned number | no | - |
| `Device.LEDs.LED.{i}.CycleElement.{i}.Alias` | text, up to 64 | yes | - |
| `Device.LEDs.LED.{i}.CycleElement.{i}.Brightness` | number, 0 to 100 | yes | `100` |
| `Device.LEDs.LED.{i}.CycleElement.{i}.Color` | bytes in hexadecimal, up to 3 | yes | `ffffff` |
| `Device.LEDs.LED.{i}.CycleElement.{i}.Duration` | unsigned number | yes | `500` |
| `Device.LEDs.LED.{i}.CycleElement.{i}.Enable` | boolean | yes | `true` |
| `Device.LEDs.LED.{i}.CycleElement.{i}.FadeInterval` | unsigned number | yes | `0` |
| `Device.LEDs.LED.{i}.CycleElement.{i}.Order` | number, 1 to 2147483647 | yes | `1` |
| `Device.LEDs.LED.{i}.CycleElementNumberOfEntries` | unsigned number | no | - |
| `Device.LEDs.LED.{i}.CyclePeriodRepetitions` | number, -1 to 2147483647 | yes | `0` |
| `Device.LEDs.LED.{i}.Enable` | boolean | yes | `true` |
| `Device.LEDs.LED.{i}.Location` | one of `Front`, `Back`, `Left`, `Right`, `Top`, `Bottom` | no | - |
| `Device.LEDs.LED.{i}.MaxBrightness` | unsigned number | no | - |
| `Device.LEDs.LED.{i}.Name` | text, up to 64 | yes | - |
| `Device.LEDs.LED.{i}.Reason` | text, up to 255 | no | - |
| `Device.LEDs.LED.{i}.RelativeXPosition` | unsigned number | no | - |
| `Device.LEDs.LED.{i}.RelativeYPosition` | unsigned number | no | - |
| `Device.LEDs.LED.{i}.Status` | one of `Disabled`, `InUse`, `Controlled`, `Error` | no | - |
| `Device.LEDs.LED.{i}.X_ISPX-CO_Trigger` | text, up to 64 | yes | - |
| `Device.LEDs.LEDNumberOfEntries` | unsigned number | no | - |
| `Device.LocalAgent.Controller.{i}.Alias` | text, up to 64 | yes | - |
| `Device.LocalAgent.Controller.{i}.AssignedRole` | list of 8 at most: row of `Device.LocalAgent.ControllerTrust.Role.` | yes | - |
| `Device.LocalAgent.Controller.{i}.Enable` | boolean | yes | `true` |
| `Device.LocalAgent.Controller.{i}.EndpointID` | text, up to 256 | yes | - |
| `Device.LocalAgent.Controller.{i}.MTP.{i}.Alias` | text, up to 64 | yes | - |
| `Device.LocalAgent.Controller.{i}.MTP.{i}.Enable` | boolean | yes | `true` |
| `Device.LocalAgent.Controller.{i}.MTP.{i}.MQTT.AgentMTPReference` | row of `Device.LocalAgent.MTP.` | yes | - |
| `Device.LocalAgent.Controller.{i}.MTP.{i}.MQTT.Reference` | row of `Device.MQTT.Client.` | yes | - |
| `Device.LocalAgent.Controller.{i}.MTP.{i}.MQTT.Topic` | text, up to 256 | yes | - |
| `Device.LocalAgent.Controller.{i}.MTP.{i}.Protocol` | one of `MQTT`, `UDS` | yes | `MQTT` |
| `Device.LocalAgent.Controller.{i}.MTPNumberOfEntries` | unsigned number | no | - |
| `Device.LocalAgent.ControllerNumberOfEntries` | unsigned number | no | - |
| `Device.LocalAgent.ControllerTrust.Role.{i}.Alias` | text, up to 64 | yes | - |
| `Device.LocalAgent.ControllerTrust.Role.{i}.Enable` | boolean | yes | `false` |
| `Device.LocalAgent.ControllerTrust.Role.{i}.Name` | text, up to 64 | yes | - |
| `Device.LocalAgent.ControllerTrust.Role.{i}.Permission.{i}.Alias` | text, up to 64 | yes | - |
| `Device.LocalAgent.ControllerTrust.Role.{i}.Permission.{i}.CommandEvent` | text, up to 4 | yes | `----` |
| `Device.LocalAgent.ControllerTrust.Role.{i}.Permission.{i}.Enable` | boolean | yes | `false` |
| `Device.LocalAgent.ControllerTrust.Role.{i}.Permission.{i}.InstantiatedObj` | text, up to 4 | yes | `----` |
| `Device.LocalAgent.ControllerTrust.Role.{i}.Permission.{i}.Obj` | text, up to 4 | yes | `----` |
| `Device.LocalAgent.ControllerTrust.Role.{i}.Permission.{i}.Order` | unsigned number | yes | `0` |
| `Device.LocalAgent.ControllerTrust.Role.{i}.Permission.{i}.Param` | text, up to 4 | yes | `----` |
| `Device.LocalAgent.ControllerTrust.Role.{i}.Permission.{i}.Targets` | list of 32 at most: text, up to 256 | yes | - |
| `Device.LocalAgent.ControllerTrust.Role.{i}.PermissionNumberOfEntries` | unsigned number | no | - |
| `Device.LocalAgent.ControllerTrust.Role.{i}.X_ISPX-CO_InspectsHome` | boolean | yes | `false` |
| `Device.LocalAgent.ControllerTrust.Role.{i}.X_ISPX-CO_Layer` | one of `Auto`, `Provider`, `Subscriber` | yes | `Auto` |
| `Device.LocalAgent.ControllerTrust.RoleNumberOfEntries` | unsigned number | no | - |
| `Device.LocalAgent.EndpointID` | text, up to 64 | no | - |
| `Device.LocalAgent.MTP.{i}.Alias` | text, up to 64 | yes | - |
| `Device.LocalAgent.MTP.{i}.Enable` | boolean | yes | `false` |
| `Device.LocalAgent.MTP.{i}.MQTT.Reference` | row of `Device.MQTT.Client.` | yes | - |
| `Device.LocalAgent.MTP.{i}.MQTT.ResponseTopicConfigured` | text, up to 256 | yes | - |
| `Device.LocalAgent.MTP.{i}.Protocol` | one of `MQTT`, `UDS` | yes | `MQTT` |
| `Device.LocalAgent.MTP.{i}.Status` | one of `Up`, `Down`, `Error` | no | - |
| `Device.LocalAgent.MTPNumberOfEntries` | unsigned number | no | - |
| `Device.LocalAgent.Request.{i}.Alias` | text, up to 64 | no | - |
| `Device.LocalAgent.Request.{i}.Command` | text, up to 256 | no | - |
| `Device.LocalAgent.Request.{i}.CommandKey` | text, up to 256 | no | - |
| `Device.LocalAgent.Request.{i}.Originator` | text, up to 256 | no | - |
| `Device.LocalAgent.Request.{i}.Status` | one of `Requested`, `Active`, `Success`, `Error` | no | - |
| `Device.LocalAgent.RequestNumberOfEntries` | unsigned number | no | - |
| `Device.LocalAgent.Subscription.{i}.Alias` | text, up to 64 | yes | - |
| `Device.LocalAgent.Subscription.{i}.Enable` | boolean | yes | `false` |
| `Device.LocalAgent.Subscription.{i}.ID` | text, up to 64 | yes | - |
| `Device.LocalAgent.Subscription.{i}.NotifExpiration` | unsigned number | yes | `0` |
| `Device.LocalAgent.Subscription.{i}.NotifRetry` | boolean | yes | `false` |
| `Device.LocalAgent.Subscription.{i}.NotifType` | text, up to 32 | yes | - |
| `Device.LocalAgent.Subscription.{i}.Persistent` | boolean | yes | `false` |
| `Device.LocalAgent.Subscription.{i}.Recipient` | text, up to 256 | yes | `Device.LocalAgent.Controller.1` |
| `Device.LocalAgent.Subscription.{i}.ReferenceList` | text, up to 16384 | yes | - |
| `Device.LocalAgent.Subscription.{i}.TimeToLive` | unsigned number | yes | `0` |
| `Device.LocalAgent.SubscriptionNumberOfEntries` | unsigned number | no | - |
| `Device.LocalAgent.X_ISPX-CO_ChangeUndone!` | event with `Paths` | no | - |
| `Device.LocalAgent.X_ISPX-CO_LocalCLIEnable` | boolean | yes | `false` |
| `Device.LocalAgent.X_ISPX-CO_ReplayEvents()` | command that takes `Since`, `Until`, `ReferenceList` and gives `BufferStart`, `EventCount`, `Truncated`, `Events` | no | - |
| `Device.LocalAgent.X_ISPX-CO_Validate()` | command that takes `Operations` and gives `Valid`, `Managers`, `ReachabilityTrial`, `Refusals.{i}.Op`, `Refusals.{i}.Path`, `Refusals.{i}.Reason`, `Refusals.{i}.Why` | no | - |
| `Device.MQTT.Client.{i}.Alias` | text, up to 64 | yes | - |
| `Device.MQTT.Client.{i}.BrokerAddress` | text, up to 256 | yes | - |
| `Device.MQTT.Client.{i}.BrokerPort` | number, 1 to 65535 | yes | `1883` |
| `Device.MQTT.Client.{i}.ClientID` | text, up to 256 | yes | - |
| `Device.MQTT.Client.{i}.Enable` | boolean | yes | `true` |
| `Device.MQTT.Client.{i}.Password` | secret text, up to 256, reads as nothing | yes | - |
| `Device.MQTT.Client.{i}.Status` | one of `Disabled`, `Connecting`, `Connected`, `Error_Misconfigured`, `Error_BrokerUnreachable` | no | - |
| `Device.MQTT.Client.{i}.TransportProtocol` | one of `TCP/IP`, `TLS` | yes | `TCP/IP` |
| `Device.MQTT.Client.{i}.Username` | text, up to 256 | yes | - |
| `Device.MQTT.ClientNumberOfEntries` | unsigned number | no | - |
| `Device.NAT.InterfaceSetting.{i}.Alias` | text, up to 64 | yes | - |
| `Device.NAT.InterfaceSetting.{i}.Enable` | boolean | yes | `true` |
| `Device.NAT.InterfaceSetting.{i}.Interface` | row of `Device.IP.Interface.` | yes | - |
| `Device.NAT.InterfaceSetting.{i}.Status` | one of `Disabled`, `Enabled`, `Error` | no | - |
| `Device.NAT.InterfaceSettingNumberOfEntries` | unsigned number | no | - |
| `Device.NAT.PortMapping.{i}.Alias` | text, up to 64 | yes | - |
| `Device.NAT.PortMapping.{i}.AllInterfaces` | boolean | yes | `false` |
| `Device.NAT.PortMapping.{i}.Description` | text, up to 64 | yes | - |
| `Device.NAT.PortMapping.{i}.Enable` | boolean | yes | `true` |
| `Device.NAT.PortMapping.{i}.ExternalPort` | number, 0 to 65535 | yes | `0` |
| `Device.NAT.PortMapping.{i}.ExternalPortEndRange` | number, 0 to 65535 | yes | `0` |
| `Device.NAT.PortMapping.{i}.Interface` | row of `Device.IP.Interface.` | yes | - |
| `Device.NAT.PortMapping.{i}.InternalClient` | IPv4 address | yes | - |
| `Device.NAT.PortMapping.{i}.InternalPort` | number, 0 to 65535 | yes | `0` |
| `Device.NAT.PortMapping.{i}.Protocol` | one of `TCP`, `UDP` | yes | `TCP` |
| `Device.NAT.PortMapping.{i}.RemoteHost` | IPv4 address | yes | - |
| `Device.NAT.PortMapping.{i}.Status` | one of `Disabled`, `Enabled`, `Inactive`, `Error_Misconfigured`, `Error` | no | - |
| `Device.NAT.PortMapping.{i}.X_ISPX-CO_Reason` | text, up to 64 | no | - |
| `Device.NAT.PortMappingNumberOfEntries` | unsigned number | no | - |
| `Device.PPP.Interface.{i}.Alias` | text, up to 64 | yes | - |
| `Device.PPP.Interface.{i}.AuthenticationProtocol` | one of `None`, `PAP`, `CHAP` | no | - |
| `Device.PPP.Interface.{i}.ConnectionStatus` | one of `Unconfigured`, `Connecting`, `Authenticating`, `Connected`, `Disconnecting`, `Disconnected` | no | - |
| `Device.PPP.Interface.{i}.CurrentMRUSize` | unsigned number | no | - |
| `Device.PPP.Interface.{i}.Enable` | boolean | yes | `true` |
| `Device.PPP.Interface.{i}.IPCP.DNSServers` | list of 4 at most: IPv4 address | no | - |
| `Device.PPP.Interface.{i}.IPCP.LocalIPAddress` | IPv4 address | no | - |
| `Device.PPP.Interface.{i}.IPCP.RemoteIPAddress` | IPv4 address | no | - |
| `Device.PPP.Interface.{i}.IPCPEnable` | boolean | yes | `true` |
| `Device.PPP.Interface.{i}.IPv6CP.LocalInterfaceIdentifier` | IPv6 address | no | - |
| `Device.PPP.Interface.{i}.IPv6CP.RemoteInterfaceIdentifier` | IPv6 address | no | - |
| `Device.PPP.Interface.{i}.IPv6CPEnable` | boolean | yes | `true` |
| `Device.PPP.Interface.{i}.LCPEcho` | number, 0 to 3600 | yes | `10` |
| `Device.PPP.Interface.{i}.LCPEchoRetry` | number, 1 to 100 | yes | `3` |
| `Device.PPP.Interface.{i}.LastConnectionError` | one of `ERROR_NONE`, `ERROR_NO_ANSWER`, `ERROR_ISP_TIME_OUT`, `ERROR_NOT_ENABLED_FOR_INTERNET`, `ERROR_AUTHENTICATION_FAILURE`, `ERROR_ISP_DISCONNECT`, `ERROR_IP_CONFIGURATION` | no | - |
| `Device.PPP.Interface.{i}.LowerLayers` | row of `Device.Ethernet.Interface.` or `Device.Ethernet.VLANTermination.` | yes | - |
| `Device.PPP.Interface.{i}.MaxMRUSize` | number, 576 to 9000 | yes | `1500` |
| `Device.PPP.Interface.{i}.Name` | text, up to 16 | no | - |
| `Device.PPP.Interface.{i}.PPPoE.ACName` | text, up to 64 | yes | - |
| `Device.PPP.Interface.{i}.PPPoE.ServiceName` | text, up to 64 | yes | - |
| `Device.PPP.Interface.{i}.PPPoE.SessionID` | unsigned number | no | - |
| `Device.PPP.Interface.{i}.Password` | secret text, up to 255, reads as nothing | yes | - |
| `Device.PPP.Interface.{i}.Stats.BytesReceived` | large unsigned number | no | - |
| `Device.PPP.Interface.{i}.Stats.BytesSent` | large unsigned number | no | - |
| `Device.PPP.Interface.{i}.Stats.DiscardPacketsReceived` | large unsigned number | no | - |
| `Device.PPP.Interface.{i}.Stats.DiscardPacketsSent` | large unsigned number | no | - |
| `Device.PPP.Interface.{i}.Stats.ErrorsReceived` | large unsigned number | no | - |
| `Device.PPP.Interface.{i}.Stats.ErrorsSent` | large unsigned number | no | - |
| `Device.PPP.Interface.{i}.Stats.PacketsReceived` | large unsigned number | no | - |
| `Device.PPP.Interface.{i}.Stats.PacketsSent` | large unsigned number | no | - |
| `Device.PPP.Interface.{i}.Status` | one of `Down`, `Up`, `Dormant`, `LowerLayerDown`, `Error` | no | - |
| `Device.PPP.Interface.{i}.Username` | text, up to 255 | yes | - |
| `Device.PPP.Interface.{i}.X_ISPX-CO_AuthFailureCount` | unsigned number | no | - |
| `Device.PPP.Interface.{i}.X_ISPX-CO_DisconnectCount` | unsigned number | no | - |
| `Device.PPP.Interface.{i}.X_ISPX-CO_Fault!` | event with `Sequence`, `FirstTime`, `LastTime`, `Count`, `Severity`, `Code`, `Detail` | no | - |
| `Device.PPP.Interface.{i}.X_ISPX-CO_Fault.{i}.Code` | text, up to 64 | no | - |
| `Device.PPP.Interface.{i}.X_ISPX-CO_Fault.{i}.Count` | unsigned number | no | - |
| `Device.PPP.Interface.{i}.X_ISPX-CO_Fault.{i}.Detail` | text, up to 128 | no | - |
| `Device.PPP.Interface.{i}.X_ISPX-CO_Fault.{i}.FirstTime` | date and time | no | - |
| `Device.PPP.Interface.{i}.X_ISPX-CO_Fault.{i}.LastTime` | date and time | no | - |
| `Device.PPP.Interface.{i}.X_ISPX-CO_Fault.{i}.Sequence` | unsigned number | no | - |
| `Device.PPP.Interface.{i}.X_ISPX-CO_Fault.{i}.Severity` | one of `Info`, `Warning`, `Error` | no | - |
| `Device.PPP.Interface.{i}.X_ISPX-CO_FaultNumberOfEntries` | unsigned number | no | - |
| `Device.PPP.Interface.{i}.X_ISPX-CO_TimeoutCount` | unsigned number | no | - |
| `Device.PPP.InterfaceNumberOfEntries` | unsigned number | no | - |
| `Device.PacketCaptureDiagnostics()` | command that takes `Interface`, `Format`, `Duration`, `PacketCount`, `ByteCount`, `FileTarget`, `FilterExpression`, `Username`, `Password` and gives `Status`, `PacketCaptureResult.{i}.FileLocation`, `PacketCaptureResult.{i}.StartTime`, `PacketCaptureResult.{i}.EndTime`, `PacketCaptureResult.{i}.Count` | no | - |
| `Device.QoS.Classification.{i}.Alias` | text, up to 64 | yes | - |
| `Device.QoS.Classification.{i}.AllInterfaces` | boolean | yes | `false` |
| `Device.QoS.Classification.{i}.DSCPCheck` | number, -1 to 63 | yes | `-1` |
| `Device.QoS.Classification.{i}.DSCPExclude` | boolean | yes | `false` |
| `Device.QoS.Classification.{i}.DSCPMark` | number, -2 to 63 | yes | `-1` |
| `Device.QoS.Classification.{i}.DestIP` | text, up to 43 | yes | - |
| `Device.QoS.Classification.{i}.DestIPExclude` | boolean | yes | `false` |
| `Device.QoS.Classification.{i}.DestMask` | text, up to 43 | yes | - |
| `Device.QoS.Classification.{i}.DestPort` | number, -1 to 65535 | yes | `-1` |
| `Device.QoS.Classification.{i}.DestPortExclude` | boolean | yes | `false` |
| `Device.QoS.Classification.{i}.DestPortRangeMax` | number, -1 to 65535 | yes | `-1` |
| `Device.QoS.Classification.{i}.Enable` | boolean | yes | `false` |
| `Device.QoS.Classification.{i}.HardwareOffloadEnabled` | boolean | yes | `true` |
| `Device.QoS.Classification.{i}.IPVersion` | number, -1 to 6 | yes | `-1` |
| `Device.QoS.Classification.{i}.Interface` | row of `Device.IP.Interface.` or `Device.Ethernet.Interface.` or `Device.PPP.Interface.` | yes | - |
| `Device.QoS.Classification.{i}.Order` | number, 1 to 65535 | yes | `1` |
| `Device.QoS.Classification.{i}.Protocol` | number, -1 to 255 | yes | `-1` |
| `Device.QoS.Classification.{i}.ProtocolExclude` | boolean | yes | `false` |
| `Device.QoS.Classification.{i}.SourceIP` | text, up to 43 | yes | - |
| `Device.QoS.Classification.{i}.SourceIPExclude` | boolean | yes | `false` |
| `Device.QoS.Classification.{i}.SourceMask` | text, up to 43 | yes | - |
| `Device.QoS.Classification.{i}.SourcePort` | number, -1 to 65535 | yes | `-1` |
| `Device.QoS.Classification.{i}.SourcePortExclude` | boolean | yes | `false` |
| `Device.QoS.Classification.{i}.SourcePortRangeMax` | number, -1 to 65535 | yes | `-1` |
| `Device.QoS.Classification.{i}.Status` | one of `Disabled`, `Enabled`, `Error_Misconfigured`, `Error` | no | - |
| `Device.QoS.Classification.{i}.StopProcessing` | boolean | yes | `true` |
| `Device.QoS.Classification.{i}.TrafficClass` | number, -1 to 255 | yes | `-1` |
| `Device.QoS.ClassificationNumberOfEntries` | unsigned number | no | - |
| `Device.QoS.DefaultDSCPMark` | number, -2 to 63 | yes | `-1` |
| `Device.QoS.DefaultEthernetPriorityMark` | number, -2 to 7 | yes | `-1` |
| `Device.QoS.DefaultTrafficClass` | unsigned number | yes | `0` |
| `Device.QoS.MaxClassificationEntries` | unsigned number | no | - |
| `Device.QoS.MaxQueueEntries` | unsigned number | no | - |
| `Device.QoS.MaxShaperEntries` | unsigned number | no | - |
| `Device.QoS.Queue.{i}.Alias` | text, up to 64 | yes | - |
| `Device.QoS.Queue.{i}.AllInterfaces` | boolean | yes | `false` |
| `Device.QoS.Queue.{i}.AssuredRate` | number, -1 to 100000000000 | yes | `-1` |
| `Device.QoS.Queue.{i}.BufferLength` | unsigned number | no | - |
| `Device.QoS.Queue.{i}.CurrentAssuredRate` | number, -1 to 100000000000 | no | - |
| `Device.QoS.Queue.{i}.CurrentShapingRate` | number, -1 to 100000000000 | no | - |
| `Device.QoS.Queue.{i}.DropAlgorithm` | one of `RED`, `DT`, `WRED`, `BLUE` | yes | `DT` |
| `Device.QoS.Queue.{i}.Enable` | boolean | yes | `false` |
| `Device.QoS.Queue.{i}.HardwareAssisted` | boolean | no | - |
| `Device.QoS.Queue.{i}.Interface` | row of `Device.IP.Interface.` or `Device.Ethernet.Interface.` or `Device.PPP.Interface.` | yes | - |
| `Device.QoS.Queue.{i}.Precedence` | number, 1 to 255 | yes | `1` |
| `Device.QoS.Queue.{i}.SchedulerAlgorithm` | one of `WFQ`, `WRR`, `SP` | yes | `SP` |
| `Device.QoS.Queue.{i}.ShapingBurstSize` | unsigned number | yes | `0` |
| `Device.QoS.Queue.{i}.ShapingRate` | number, -1 to 100000000000 | yes | `-1` |
| `Device.QoS.Queue.{i}.Status` | one of `Disabled`, `Enabled`, `Error_Misconfigured`, `Error` | no | - |
| `Device.QoS.Queue.{i}.TrafficClasses` | list of 16 at most: unsigned number | yes | - |
| `Device.QoS.Queue.{i}.Weight` | unsigned number | yes | `0` |
| `Device.QoS.QueueNumberOfEntries` | unsigned number | no | - |
| `Device.QoS.QueueStats.{i}.Alias` | text, up to 64 | yes | - |
| `Device.QoS.QueueStats.{i}.DroppedBytes` | unsigned number | no | - |
| `Device.QoS.QueueStats.{i}.DroppedPackets` | unsigned number | no | - |
| `Device.QoS.QueueStats.{i}.Enable` | boolean | yes | `false` |
| `Device.QoS.QueueStats.{i}.Interface` | row of `Device.IP.Interface.` or `Device.Ethernet.Interface.` or `Device.PPP.Interface.` | yes | - |
| `Device.QoS.QueueStats.{i}.OutputBytes` | unsigned number | no | - |
| `Device.QoS.QueueStats.{i}.OutputPackets` | unsigned number | no | - |
| `Device.QoS.QueueStats.{i}.Queue` | row of `Device.QoS.Queue.` | yes | - |
| `Device.QoS.QueueStats.{i}.QueueOccupancyPackets` | unsigned number | no | - |
| `Device.QoS.QueueStats.{i}.QueueOccupancyPercentage` | number, 0 to 100 | no | - |
| `Device.QoS.QueueStats.{i}.Status` | one of `Disabled`, `Enabled`, `Error` | no | - |
| `Device.QoS.QueueStatsNumberOfEntries` | unsigned number | no | - |
| `Device.QoS.Shaper.{i}.Alias` | text, up to 64 | yes | - |
| `Device.QoS.Shaper.{i}.Enable` | boolean | yes | `false` |
| `Device.QoS.Shaper.{i}.Interface` | row of `Device.IP.Interface.` or `Device.Ethernet.Interface.` or `Device.PPP.Interface.` | yes | - |
| `Device.QoS.Shaper.{i}.ShapingBurstSize` | unsigned number | yes | `0` |
| `Device.QoS.Shaper.{i}.ShapingRate` | number, -1 to 100000000000 | yes | `-1` |
| `Device.QoS.Shaper.{i}.Status` | one of `Disabled`, `Enabled`, `Error_Misconfigured`, `Error` | no | - |
| `Device.QoS.ShaperNumberOfEntries` | unsigned number | no | - |
| `Device.RouterAdvertisement.InterfaceSetting.{i}.Alias` | text, up to 64 | yes | - |
| `Device.RouterAdvertisement.InterfaceSetting.{i}.Enable` | boolean | yes | `true` |
| `Device.RouterAdvertisement.InterfaceSetting.{i}.Interface` | row of `Device.IP.Interface.` | yes | - |
| `Device.RouterAdvertisement.InterfaceSetting.{i}.MaxRtrAdvInterval` | number, 4 to 1800 | yes | `600` |
| `Device.RouterAdvertisement.InterfaceSetting.{i}.MinRtrAdvInterval` | number, 3 to 1350 | yes | `200` |
| `Device.RouterAdvertisement.InterfaceSetting.{i}.Status` | one of `Disabled`, `Enabled`, `Error` | no | - |
| `Device.RouterAdvertisement.InterfaceSettingNumberOfEntries` | unsigned number | no | - |
| `Device.Routing.Router.{i}.Alias` | text, up to 64 | no | - |
| `Device.Routing.Router.{i}.Enable` | boolean | no | - |
| `Device.Routing.Router.{i}.IPv4Forwarding.{i}.DestIPAddress` | IPv4 address | no | - |
| `Device.Routing.Router.{i}.IPv4Forwarding.{i}.DestSubnetMask` | IPv4 address | no | - |
| `Device.Routing.Router.{i}.IPv4Forwarding.{i}.Enable` | boolean | no | - |
| `Device.Routing.Router.{i}.IPv4Forwarding.{i}.ForwardingMetric` | number, -1 to 4194304 | no | - |
| `Device.Routing.Router.{i}.IPv4Forwarding.{i}.GatewayIPAddress` | IPv4 address | no | - |
| `Device.Routing.Router.{i}.IPv4Forwarding.{i}.Interface` | text, up to 64 | no | - |
| `Device.Routing.Router.{i}.IPv4Forwarding.{i}.Origin` | text, up to 16 | no | - |
| `Device.Routing.Router.{i}.IPv4Forwarding.{i}.StaticRoute` | boolean | no | - |
| `Device.Routing.Router.{i}.IPv4Forwarding.{i}.Status` | one of `Disabled`, `Enabled`, `Error` | no | - |
| `Device.Routing.Router.{i}.IPv4ForwardingNumberOfEntries` | unsigned number | no | - |
| `Device.Routing.Router.{i}.IPv6Forwarding.{i}.DestIPPrefix` | text, up to 43 | no | - |
| `Device.Routing.Router.{i}.IPv6Forwarding.{i}.Enable` | boolean | no | - |
| `Device.Routing.Router.{i}.IPv6Forwarding.{i}.ForwardingMetric` | number, -1 to 4194304 | no | - |
| `Device.Routing.Router.{i}.IPv6Forwarding.{i}.Interface` | text, up to 64 | no | - |
| `Device.Routing.Router.{i}.IPv6Forwarding.{i}.NextHop` | IPv6 address | no | - |
| `Device.Routing.Router.{i}.IPv6Forwarding.{i}.Origin` | text, up to 16 | no | - |
| `Device.Routing.Router.{i}.IPv6Forwarding.{i}.Status` | one of `Disabled`, `Enabled`, `Error` | no | - |
| `Device.Routing.Router.{i}.IPv6ForwardingNumberOfEntries` | unsigned number | no | - |
| `Device.Routing.Router.{i}.Status` | one of `Disabled`, `Enabled`, `Error` | no | - |
| `Device.Routing.RouterNumberOfEntries` | unsigned number | no | - |
| `Device.SSH.Enable` | boolean | yes | `true` |
| `Device.SSH.Server.{i}.Alias` | text, up to 64 | yes | - |
| `Device.SSH.Server.{i}.AllowAllIPv4` | boolean | yes | `false` |
| `Device.SSH.Server.{i}.AllowAllIPv6` | boolean | yes | `false` |
| `Device.SSH.Server.{i}.AllowRootLogin` | boolean | yes | `false` |
| `Device.SSH.Server.{i}.Enable` | boolean | yes | `false` |
| `Device.SSH.Server.{i}.IPv4AllowedSourcePrefix` | list of 16 at most: text, up to 18 | yes | - |
| `Device.SSH.Server.{i}.IPv6AllowedSourcePrefix` | list of 16 at most: text, up to 43 | yes | - |
| `Device.SSH.Server.{i}.Interface` | row of `Device.IP.Interface.` | yes | - |
| `Device.SSH.Server.{i}.Port` | number, 1 to 65535 | yes | `22` |
| `Device.SSH.Server.{i}.Status` | one of `Disabled`, `Enabled`, `Error`, `Error_Misconfigured` | no | - |
| `Device.SSH.ServerNumberOfEntries` | unsigned number | no | - |
| `Device.SSH.Status` | one of `Disabled`, `Enabled`, `Error` | no | - |
| `Device.SelfTestDiagnostics()` | command that takes nothing and gives `Status`, `Results` | no | - |
| `Device.Services.VoiceService.{i}.Alias` | text, up to 64 | yes | - |
| `Device.Services.VoiceService.{i}.CallControl.Line.{i}.Alias` | text, up to 64 | yes | - |
| `Device.Services.VoiceService.{i}.CallControl.Line.{i}.CallStatus` | one of `Idle`, `Dialing`, `Delivered`, `Connected`, `Alerting`, `Disconnected` | no | - |
| `Device.Services.VoiceService.{i}.CallControl.Line.{i}.DirectoryNumber` | text, up to 64 | yes | - |
| `Device.Services.VoiceService.{i}.CallControl.Line.{i}.Enable` | boolean | yes | `false` |
| `Device.Services.VoiceService.{i}.CallControl.Line.{i}.Origin` | one of `Static`, `DDIRange` | no | - |
| `Device.Services.VoiceService.{i}.CallControl.Line.{i}.Provider` | text, up to 256 | yes | - |
| `Device.Services.VoiceService.{i}.CallControl.Line.{i}.QuiescentMode` | boolean | yes | `false` |
| `Device.Services.VoiceService.{i}.CallControl.Line.{i}.Stats.RTP.BytesReceived` | unsigned number | no | - |
| `Device.Services.VoiceService.{i}.CallControl.Line.{i}.Stats.RTP.BytesSent` | unsigned number | no | - |
| `Device.Services.VoiceService.{i}.CallControl.Line.{i}.Stats.RTP.PacketsLost` | unsigned number | no | - |
| `Device.Services.VoiceService.{i}.CallControl.Line.{i}.Stats.RTP.PacketsReceived` | unsigned number | no | - |
| `Device.Services.VoiceService.{i}.CallControl.Line.{i}.Stats.RTP.PacketsSent` | unsigned number | no | - |
| `Device.Services.VoiceService.{i}.CallControl.Line.{i}.Status` | one of `Up`, `Error`, `Testing`, `Quiescent`, `Disabled` | no | - |
| `Device.Services.VoiceService.{i}.CallControl.LineNumberOfEntries` | unsigned number | no | - |
| `Device.Services.VoiceService.{i}.Capabilities.MaxLineCount` | number, -1 to 65535 | no | - |
| `Device.Services.VoiceService.{i}.Capabilities.MaxSessionCount` | number, -1 to 65535 | no | - |
| `Device.Services.VoiceService.{i}.Capabilities.SIP.Client.EventTypes` | list of 8 at most: text, up to 32 | no | - |
| `Device.Services.VoiceService.{i}.Capabilities.SIP.Client.Extensions` | list of 8 at most: text, up to 32 | no | - |
| `Device.Services.VoiceService.{i}.Capabilities.SIP.Client.URISchemes` | list of 4 at most: text, up to 16 | no | - |
| `Device.Services.VoiceService.{i}.POTS.FXS.{i}.Active` | boolean | no | - |
| `Device.Services.VoiceService.{i}.POTS.FXS.{i}.Alias` | where the hardware is | yes | - |
| `Device.Services.VoiceService.{i}.POTS.FXS.{i}.Enable` | boolean | yes | `true` |
| `Device.Services.VoiceService.{i}.POTS.FXS.{i}.Name` | text, up to 64 | no | - |
| `Device.Services.VoiceService.{i}.POTS.FXS.{i}.Status` | one of `Up`, `Error`, `Testing`, `Disabled` | no | - |
| `Device.Services.VoiceService.{i}.POTS.FXSNumberOfEntries` | unsigned number | no | - |
| `Device.Services.VoiceService.{i}.SIP.Client.{i}.Alias` | text, up to 64 | yes | - |
| `Device.Services.VoiceService.{i}.SIP.Client.{i}.AuthPassword` | secret text, up to 256, reads as nothing | yes | - |
| `Device.Services.VoiceService.{i}.SIP.Client.{i}.AuthUserName` | text, up to 128 | yes | - |
| `Device.Services.VoiceService.{i}.SIP.Client.{i}.Contact.{i}.Alias` | text, up to 64 | yes | - |
| `Device.Services.VoiceService.{i}.SIP.Client.{i}.Contact.{i}.ContactURI` | text, up to 389 | yes | - |
| `Device.Services.VoiceService.{i}.SIP.Client.{i}.Contact.{i}.Enable` | boolean | yes | `true` |
| `Device.Services.VoiceService.{i}.SIP.Client.{i}.Contact.{i}.ExpireTime` | date and time | no | - |
| `Device.Services.VoiceService.{i}.SIP.Client.{i}.Contact.{i}.IPAddress` | text, up to 45 | yes | - |
| `Device.Services.VoiceService.{i}.SIP.Client.{i}.Contact.{i}.Origin` | one of `AutoConfigured`, `Static` | no | - |
| `Device.Services.VoiceService.{i}.SIP.Client.{i}.Contact.{i}.PingInterval` | number, 0 to 65535 | yes | `0` |
| `Device.Services.VoiceService.{i}.SIP.Client.{i}.Contact.{i}.Port` | number, 0 to 65535 | yes | `0` |
| `Device.Services.VoiceService.{i}.SIP.Client.{i}.Contact.{i}.Status` | one of `Up`, `Error`, `Disabled` | no | - |
| `Device.Services.VoiceService.{i}.SIP.Client.{i}.Contact.{i}.UserAgent` | text, up to 256 | no | - |
| `Device.Services.VoiceService.{i}.SIP.Client.{i}.ContactNumberOfEntries` | unsigned number | no | - |
| `Device.Services.VoiceService.{i}.SIP.Client.{i}.Enable` | boolean | yes | `false` |
| `Device.Services.VoiceService.{i}.SIP.Client.{i}.MaxSessions` | unsigned number | yes | `0` |
| `Device.Services.VoiceService.{i}.SIP.Client.{i}.Network` | text, up to 256 | yes | - |
| `Device.Services.VoiceService.{i}.SIP.Client.{i}.Origin` | one of `AutoConfigured`, `Static` | no | - |
| `Device.Services.VoiceService.{i}.SIP.Client.{i}.QuiescentMode` | boolean | yes | `false` |
| `Device.Services.VoiceService.{i}.SIP.Client.{i}.RegisterMode` | one of `RFC3261`, `STATIC` | yes | `RFC3261` |
| `Device.Services.VoiceService.{i}.SIP.Client.{i}.RegisterURI` | text, up to 389 | yes | - |
| `Device.Services.VoiceService.{i}.SIP.Client.{i}.Status` | one of `Up`, `Initializing`, `Registering`, `Deregistering`, `Error_Misconfigured`, `Error_Network`, `Error_Registration`, `Quiescent`, `Disabled` | no | - |
| `Device.Services.VoiceService.{i}.SIP.ClientNumberOfEntries` | unsigned number | no | - |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.Alias` | text, up to 64 | yes | - |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.ChosenDomain` | text, up to 256 | no | - |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.ChosenIPAddress` | text, up to 45 | no | - |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.ChosenPort` | unsigned number | no | - |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.DSCPMark` | number, 0 to 63 | yes | `0` |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.Enable` | boolean | yes | `false` |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.FQDNServer.{i}.Alias` | text, up to 64 | yes | - |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.FQDNServer.{i}.Domain` | text, up to 256 | yes | - |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.FQDNServer.{i}.Enable` | boolean | yes | `false` |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.FQDNServer.{i}.IPAddresses` | list of 8 at most: text, up to 45 | no | - |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.FQDNServer.{i}.Origin` | one of `AutoConfigured`, `Static` | no | - |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.FQDNServer.{i}.Port` | number, 0 to 65535 | yes | `0` |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.FQDNServer.{i}.Priority` | number, 0 to 65535 | yes | `0` |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.FQDNServer.{i}.Weight` | number, 0 to 65535 | yes | `0` |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.FQDNServerNumberOfEntries` | unsigned number | no | - |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.NoLoginRetry` | boolean | yes | `false` |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.OutboundProxy` | text, up to 256 | yes | - |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.OutboundProxyPort` | number, 0 to 65535 | yes | `5060` |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.OutboundProxyResolvedAddress` | text, up to 45 | no | - |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.ProxyServer` | text, up to 256 | yes | - |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.ProxyServerPort` | number, 0 to 65535 | yes | `5060` |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.ProxyServerTransport` | one of `UDP`, `TCP`, `TLS` | yes | `UDP` |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.QuiescentMode` | boolean | yes | `false` |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.Realm` | text, up to 256 | yes | - |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.RegisterExpires` | number, 1 to 86400 | yes | `3600` |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.RegisterRetryInterval` | number, 1 to 3600 | yes | `60` |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.RegistrarServer` | text, up to 256 | yes | - |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.RegistrarServerPort` | number, 0 to 65535 | yes | `5060` |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.RegistrarServerTransport` | one of `UDP`, `TCP`, `TLS` | yes | `UDP` |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.RegistrationPeriod` | number, 1 to 86400 | yes | `3600` |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.STUNEnable` | boolean | yes | `false` |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.STUNServer` | text, up to 256 | yes | - |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.ServerDomain` | text, up to 256 | yes | - |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.Status` | one of `Up`, `Resolving`, `Error_DNS`, `Error_Other`, `Disabled` | no | - |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.TimerLoginRejected` | number, 0 to 86400 | yes | `300` |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.TimerRegistrationFailed` | number, 0 to 86400 | yes | `60` |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.TimerT1` | number, 1 to 60000 | yes | `500` |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.TimerT2` | number, 1 to 60000 | yes | `4000` |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.TimerT4` | number, 1 to 60000 | yes | `5000` |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.UnansweredRegistrationAttempts` | unsigned number | no | - |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.UserAgentDomain` | text, up to 256 | yes | - |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.UserAgentPort` | number, 0 to 65535 | yes | `0` |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.UserAgentTransport` | one of `UDP`, `TCP`, `TLS` | yes | `UDP` |
| `Device.Services.VoiceService.{i}.SIP.NetworkNumberOfEntries` | unsigned number | no | - |
| `Device.Services.VoiceServiceNumberOfEntries` | unsigned number | no | - |
| `Device.SoftwareModules.DUStateChange!` | event with `UUID`, `DeploymentUnitRef`, `Version`, `CurrentState`, `Resolved`, `ExecutionUnitRefList`, `StartTime`, `CompleteTime`, `OperationPerformed`, `FaultCode`, `FaultString` | no | - |
| `Device.SoftwareModules.DeploymentUnit.{i}.Alias` | text, up to 64 | yes | - |
| `Device.SoftwareModules.DeploymentUnit.{i}.DUID` | text, up to 64 | no | - |
| `Device.SoftwareModules.DeploymentUnit.{i}.ExecutionEnvRef` | text, up to 128 | yes | - |
| `Device.SoftwareModules.DeploymentUnit.{i}.ExecutionUnitList` | list of 32 at most: text, up to 256 | no | - |
| `Device.SoftwareModules.DeploymentUnit.{i}.Installed` | date and time | no | - |
| `Device.SoftwareModules.DeploymentUnit.{i}.LastUpdate` | date and time | no | - |
| `Device.SoftwareModules.DeploymentUnit.{i}.Name` | text, up to 64 | yes | - |
| `Device.SoftwareModules.DeploymentUnit.{i}.Resolved` | boolean | no | - |
| `Device.SoftwareModules.DeploymentUnit.{i}.Status` | one of `Installing`, `Installed`, `Updating`, `Uninstalling`, `Uninstalled` | no | - |
| `Device.SoftwareModules.DeploymentUnit.{i}.URL` | text, up to 2048 | yes | - |
| `Device.SoftwareModules.DeploymentUnit.{i}.UUID` | text, up to 64 | yes | - |
| `Device.SoftwareModules.DeploymentUnit.{i}.Uninstall()` | command that takes `RetainData` and gives nothing | no | - |
| `Device.SoftwareModules.DeploymentUnit.{i}.Update()` | command that takes `URL`, `Username`, `Password`, `Privileged`, `DisableAutoStart`, `RequiredRoles`, `OptionalRoles`, `RegisterTrustPaths`, `ModuleVersion`, `X_ISPX-CO_Signature`, `RetainData`, `Resources.AllocatedDiskSpace`, `Resources.AllocatedMemory`, `Resources.AllocatedCPUPercent`, `NetworkConfig.ShareParentNetwork`, `NetworkConfig.AccessInterfaces`, `HostObject.{i}.Source`, `HostObject.{i}.Destination`, `HostObject.{i}.Options`, `EnvVariable.{i}.Key`, `EnvVariable.{i}.Value`, `ApplicationData.{i}.Name`, `ApplicationData.{i}.Capacity`, `ApplicationData.{i}.Encrypted`, `ApplicationData.{i}.Retain`, `ApplicationData.{i}.AccessPath` and gives nothing | no | - |
| `Device.SoftwareModules.DeploymentUnit.{i}.Version` | text, up to 32 | yes | - |
| `Device.SoftwareModules.DeploymentUnit.{i}.X_ISPX-CO_Signature` | text, up to 6144 | yes | - |
| `Device.SoftwareModules.DeploymentUnitNumberOfEntries` | unsigned number | no | - |
| `Device.SoftwareModules.ExecEnv.{i}.Alias` | text, up to 64 | yes | - |
| `Device.SoftwareModules.ExecEnv.{i}.AllocatedCPUPercent` | number, -1 to 100 | yes | `50` |
| `Device.SoftwareModules.ExecEnv.{i}.AllocatedDiskSpace` | number, -1 to 4194304 | yes | `8192` |
| `Device.SoftwareModules.ExecEnv.{i}.AllocatedMemory` | number, -1 to 4194304 | yes | `65536` |
| `Device.SoftwareModules.ExecEnv.{i}.ApplicationData.{i}.AccessPath` | text, up to 256 | yes | - |
| `Device.SoftwareModules.ExecEnv.{i}.ApplicationData.{i}.Alias` | text, up to 64 | yes | - |
| `Device.SoftwareModules.ExecEnv.{i}.ApplicationData.{i}.ApplicationUUID` | text, up to 64 | yes | - |
| `Device.SoftwareModules.ExecEnv.{i}.ApplicationData.{i}.Capacity` | number, 1 to 4096 | yes | `1` |
| `Device.SoftwareModules.ExecEnv.{i}.ApplicationData.{i}.Encrypted` | boolean | yes | `false` |
| `Device.SoftwareModules.ExecEnv.{i}.ApplicationData.{i}.Name` | text, up to 64 | yes | - |
| `Device.SoftwareModules.ExecEnv.{i}.ApplicationData.{i}.Retain` | one of `UntilStopped`, `Forever` | yes | `Forever` |
| `Device.SoftwareModules.ExecEnv.{i}.ApplicationData.{i}.Utilization` | unsigned number | no | - |
| `Device.SoftwareModules.ExecEnv.{i}.ApplicationDataNumberOfEntries` | unsigned number | no | - |
| `Device.SoftwareModules.ExecEnv.{i}.AvailableDiskSpace` | number, -1 to 4194304 | no | - |
| `Device.SoftwareModules.ExecEnv.{i}.AvailableRoles` | list of 32 at most: text, up to 256 | no | - |
| `Device.SoftwareModules.ExecEnv.{i}.Enable` | boolean | yes | `true` |
| `Device.SoftwareModules.ExecEnv.{i}.Name` | text, up to 64 | no | - |
| `Device.SoftwareModules.ExecEnv.{i}.Status` | one of `Up`, `Error`, `Disabled`, `Restarting` | no | - |
| `Device.SoftwareModules.ExecEnv.{i}.Type` | text, up to 32 | no | - |
| `Device.SoftwareModules.ExecEnv.{i}.Vendor` | text, up to 64 | no | - |
| `Device.SoftwareModules.ExecEnv.{i}.Version` | text, up to 32 | no | - |
| `Device.SoftwareModules.ExecEnv.{i}.X_ISPX-CO_Allowed` | list of 32 at most: text, up to 256 | yes | - |
| `Device.SoftwareModules.ExecEnv.{i}.X_ISPX-CO_AllowedRegistries` | list of 32 at most: text, up to 256 | yes | - |
| `Device.SoftwareModules.ExecEnv.{i}.X_ISPX-CO_DailyFlashBudgetKiB` | number, 0 to 4194304 | yes | `0` |
| `Device.SoftwareModules.ExecEnv.{i}.X_ISPX-CO_FlashBadBlocks` | unsigned number | no | - |
| `Device.SoftwareModules.ExecEnv.{i}.X_ISPX-CO_FlashDailyBudgetKiB` | unsigned number | no | - |
| `Device.SoftwareModules.ExecEnv.{i}.X_ISPX-CO_FlashEraseCycles` | unsigned number | no | - |
| `Device.SoftwareModules.ExecEnv.{i}.X_ISPX-CO_FlashLifeYears` | number, 1 to 100 | yes | `10` |
| `Device.SoftwareModules.ExecEnv.{i}.X_ISPX-CO_FlashMaxEraseCount` | unsigned number | no | - |
| `Device.SoftwareModules.ExecEnv.{i}.X_ISPX-CO_FlashWearPercent` | unsigned number | no | - |
| `Device.SoftwareModules.ExecEnv.{i}.X_ISPX-CO_FlashWrittenTodayKiB` | unsigned number | no | - |
| `Device.SoftwareModules.ExecEnv.{i}.X_ISPX-CO_MarkedApps` | list of 32 at most: text, up to 256 | no | - |
| `Device.SoftwareModules.ExecEnv.{i}.X_ISPX-CO_NetworkRange` | text, up to 64 | yes | `172.30.0.0/16` |
| `Device.SoftwareModules.ExecEnv.{i}.X_ISPX-CO_RequireSignature` | boolean | yes | `false` |
| `Device.SoftwareModules.ExecEnvNumberOfEntries` | unsigned number | no | - |
| `Device.SoftwareModules.ExecutionUnit.{i}.Alias` | text, up to 64 | yes | - |
| `Device.SoftwareModules.ExecutionUnit.{i}.AllocatedCPUPercent` | number, -1 to 100 | yes | `-1` |
| `Device.SoftwareModules.ExecutionUnit.{i}.AllocatedDiskSpace` | number, -1 to 4194304 | yes | `0` |
| `Device.SoftwareModules.ExecutionUnit.{i}.AllocatedMemory` | number, -1 to 4194304 | yes | `8192` |
| `Device.SoftwareModules.ExecutionUnit.{i}.ApplicationDataList` | list of 32 at most: text, up to 256 | no | - |
| `Device.SoftwareModules.ExecutionUnit.{i}.AutoRestart.Enable` | boolean | yes | `false` |
| `Device.SoftwareModules.ExecutionUnit.{i}.AutoRestart.MaximumRetryCount` | unsigned number | yes | `5` |
| `Device.SoftwareModules.ExecutionUnit.{i}.AutoRestart.ResetPeriod` | unsigned number | yes | `600` |
| `Device.SoftwareModules.ExecutionUnit.{i}.AutoRestart.RetryIntervalMultiplier` | unsigned number | yes | `2000` |
| `Device.SoftwareModules.ExecutionUnit.{i}.AutoRestart.RetryMaximumWaitInterval` | unsigned number | yes | `300` |
| `Device.SoftwareModules.ExecutionUnit.{i}.AutoRestart.RetryMinimumWaitInterval` | unsigned number | yes | `5` |
| `Device.SoftwareModules.ExecutionUnit.{i}.AutoStart` | boolean | yes | `true` |
| `Device.SoftwareModules.ExecutionUnit.{i}.DiskSpaceInUse` | number, -1 to 4194304 | no | - |
| `Device.SoftwareModules.ExecutionUnit.{i}.EUID` | text, up to 64 | yes | - |
| `Device.SoftwareModules.ExecutionUnit.{i}.EnvVariable.{i}.Alias` | text, up to 64 | yes | - |
| `Device.SoftwareModules.ExecutionUnit.{i}.EnvVariable.{i}.Key` | text, up to 128 | yes | - |
| `Device.SoftwareModules.ExecutionUnit.{i}.EnvVariable.{i}.Value` | text, up to 512 | yes | - |
| `Device.SoftwareModules.ExecutionUnit.{i}.EnvVariableNumberOfEntries` | unsigned number | no | - |
| `Device.SoftwareModules.ExecutionUnit.{i}.ExecutionEnvRef` | text, up to 128 | yes | - |
| `Device.SoftwareModules.ExecutionUnit.{i}.ExecutionFaultCode` | one of `NoFault`, `FailureOnStart`, `FailureOnAutoStart`, `FailureOnStop`, `FailureWhileActive`, `DependencyFailure`, `UnStartable` | no | - |
| `Device.SoftwareModules.ExecutionUnit.{i}.ExecutionFaultMessage` | text, up to 256 | no | - |
| `Device.SoftwareModules.ExecutionUnit.{i}.HostObject.{i}.Alias` | text, up to 64 | yes | - |
| `Device.SoftwareModules.ExecutionUnit.{i}.HostObject.{i}.Destination` | text, up to 256 | yes | - |
| `Device.SoftwareModules.ExecutionUnit.{i}.HostObject.{i}.Options` | text, up to 64 | yes | - |
| `Device.SoftwareModules.ExecutionUnit.{i}.HostObject.{i}.Source` | text, up to 256 | yes | - |
| `Device.SoftwareModules.ExecutionUnit.{i}.HostObjectNumberOfEntries` | unsigned number | no | - |
| `Device.SoftwareModules.ExecutionUnit.{i}.MemoryInUse` | number, -1 to 4194304 | no | - |
| `Device.SoftwareModules.ExecutionUnit.{i}.Name` | text, up to 64 | yes | - |
| `Device.SoftwareModules.ExecutionUnit.{i}.NetworkConfig.AccessInterfaceRefList` | list of 32 at most: text, up to 256 | no | - |
| `Device.SoftwareModules.ExecutionUnit.{i}.NetworkConfig.AccessInterfaces` | list of 32 at most: text, up to 256 | yes | - |
| `Device.SoftwareModules.ExecutionUnit.{i}.NetworkConfig.PortMapping.{i}.Alias` | text, up to 64 | yes | - |
| `Device.SoftwareModules.ExecutionUnit.{i}.NetworkConfig.PortMapping.{i}.ExternalPort` | number, 0 to 65535 | yes | `0` |
| `Device.SoftwareModules.ExecutionUnit.{i}.NetworkConfig.PortMapping.{i}.ExternalPortEndRange` | number, 0 to 65535 | yes | `0` |
| `Device.SoftwareModules.ExecutionUnit.{i}.NetworkConfig.PortMapping.{i}.Interface` | text, up to 128 | yes | - |
| `Device.SoftwareModules.ExecutionUnit.{i}.NetworkConfig.PortMapping.{i}.InternalPort` | number, 0 to 65535 | yes | `0` |
| `Device.SoftwareModules.ExecutionUnit.{i}.NetworkConfig.PortMapping.{i}.Protocol` | text, up to 8 | yes | `TCP` |
| `Device.SoftwareModules.ExecutionUnit.{i}.NetworkConfig.PortMappingNumberOfEntries` | unsigned number | no | - |
| `Device.SoftwareModules.ExecutionUnit.{i}.NetworkConfig.PortMappingRefList` | list of 32 at most: text, up to 256 | no | - |
| `Device.SoftwareModules.ExecutionUnit.{i}.NetworkConfig.ShareParentNetwork` | boolean | yes | `false` |
| `Device.SoftwareModules.ExecutionUnit.{i}.OptionalRoles` | list of 32 at most: text, up to 256 | yes | - |
| `Device.SoftwareModules.ExecutionUnit.{i}.Privileged` | boolean | yes | `false` |
| `Device.SoftwareModules.ExecutionUnit.{i}.References` | list of 32 at most: text, up to 256 | no | - |
| `Device.SoftwareModules.ExecutionUnit.{i}.RegisterTrustPaths` | list of 32 at most: text, up to 256 | yes | - |
| `Device.SoftwareModules.ExecutionUnit.{i}.RequiredRoles` | list of 32 at most: text, up to 256 | yes | - |
| `Device.SoftwareModules.ExecutionUnit.{i}.SetRequestedState()` | command that takes `RequestedState` and gives nothing | no | - |
| `Device.SoftwareModules.ExecutionUnit.{i}.Status` | one of `Idle`, `Starting`, `Active`, `Stopping`, `Restarting` | no | - |
| `Device.SoftwareModules.ExecutionUnit.{i}.Version` | text, up to 32 | no | - |
| `Device.SoftwareModules.ExecutionUnit.{i}.X_ISPX-CO_FlashBudgetExceeded` | boolean | no | - |
| `Device.SoftwareModules.ExecutionUnit.{i}.X_ISPX-CO_FlashWrittenTodayKiB` | unsigned number | no | - |
| `Device.SoftwareModules.ExecutionUnit.{i}.X_ISPX-CO_Marked` | boolean | no | - |
| `Device.SoftwareModules.ExecutionUnit.{i}.X_ISPX-CO_MarkedReasons` | list of 32 at most: text, up to 256 | no | - |
| `Device.SoftwareModules.ExecutionUnitNumberOfEntries` | unsigned number | no | - |
| `Device.SoftwareModules.InstallDU()` | command that takes `URL`, `Username`, `Password`, `Privileged`, `DisableAutoStart`, `RequiredRoles`, `OptionalRoles`, `RegisterTrustPaths`, `ModuleVersion`, `X_ISPX-CO_Signature`, `UUID`, `ExecutionEnvRef`, `Resources.AllocatedDiskSpace`, `Resources.AllocatedMemory`, `Resources.AllocatedCPUPercent`, `NetworkConfig.ShareParentNetwork`, `NetworkConfig.AccessInterfaces`, `HostObject.{i}.Source`, `HostObject.{i}.Destination`, `HostObject.{i}.Options`, `EnvVariable.{i}.Key`, `EnvVariable.{i}.Value`, `ApplicationData.{i}.Name`, `ApplicationData.{i}.Capacity`, `ApplicationData.{i}.Encrypted`, `ApplicationData.{i}.Retain`, `ApplicationData.{i}.AccessPath` and gives `UUID`, `Version`, `ExecEnvRef` | no | - |
| `Device.Time.Client.{i}.Alias` | text, up to 64 | yes | - |
| `Device.Time.Client.{i}.Enable` | boolean | yes | `true` |
| `Device.Time.Client.{i}.Interface` | row of `Device.IP.Interface.` | yes | - |
| `Device.Time.Client.{i}.MaxPoll` | number, 4 to 17 | yes | `10` |
| `Device.Time.Client.{i}.MinPoll` | number, 4 to 17 | yes | `6` |
| `Device.Time.Client.{i}.Port` | number, 1 to 65535 | yes | `123` |
| `Device.Time.Client.{i}.ServerInUse` | text, up to 255 | no | - |
| `Device.Time.Client.{i}.Servers` | list of 8 at most: text, up to 255 | yes | - |
| `Device.Time.Client.{i}.Status` | one of `Unsynchronized`, `Synchronized`, `Disabled`, `Error_FailedToSynchronize` | no | - |
| `Device.Time.Client.{i}.X_ISPX-CO_AfterDHCP` | boolean | yes | `false` |
| `Device.Time.ClientNumberOfEntries` | unsigned number | no | - |
| `Device.Time.CurrentLocalTime` | date and time | no | - |
| `Device.Time.Enable` | boolean | yes | `true` |
| `Device.Time.Status` | one of `Unsynchronized`, `Synchronized`, `Disabled`, `Error` | no | - |
| `Device.WiFi.AccessPoint.{i}.Alias` | text, up to 64 | yes | - |
| `Device.WiFi.AccessPoint.{i}.AssociatedDevice.{i}.Active` | boolean | no | - |
| `Device.WiFi.AccessPoint.{i}.AssociatedDevice.{i}.LastDataDownlinkRate` | unsigned number | no | - |
| `Device.WiFi.AccessPoint.{i}.AssociatedDevice.{i}.LastDataUplinkRate` | unsigned number | no | - |
| `Device.WiFi.AccessPoint.{i}.AssociatedDevice.{i}.MACAddress` | MAC address | no | - |
| `Device.WiFi.AccessPoint.{i}.AssociatedDevice.{i}.SignalStrength` | number, -200 to 0 | no | - |
| `Device.WiFi.AccessPoint.{i}.AssociatedDeviceNumberOfEntries` | unsigned number | no | - |
| `Device.WiFi.AccessPoint.{i}.Enable` | boolean | yes | `true` |
| `Device.WiFi.AccessPoint.{i}.IsolationEnable` | boolean | yes | `false` |
| `Device.WiFi.AccessPoint.{i}.MaxAllowedAssociations` | unsigned number | yes | `0` |
| `Device.WiFi.AccessPoint.{i}.SSIDAdvertisementEnabled` | boolean | yes | `true` |
| `Device.WiFi.AccessPoint.{i}.SSIDReference` | row of `Device.WiFi.SSID.` | yes | - |
| `Device.WiFi.AccessPoint.{i}.Security.KeyPassphrase` | secret text, up to 63, reads as nothing | yes | - |
| `Device.WiFi.AccessPoint.{i}.Security.ModeEnabled` | one of `WPA2-Personal`, `WPA3-Personal`, `WPA3-Personal-Transition` | yes | `WPA3-Personal-Transition` |
| `Device.WiFi.AccessPoint.{i}.Security.ModesSupported` | list of 8 at most: one of `WPA2-Personal`, `WPA3-Personal`, `WPA3-Personal-Transition` | no | - |
| `Device.WiFi.AccessPoint.{i}.Security.SAEPassphrase` | secret text, up to 63, reads as nothing | yes | - |
| `Device.WiFi.AccessPoint.{i}.Status` | one of `Disabled`, `Enabled`, `Error_Misconfigured`, `Error` | no | - |
| `Device.WiFi.AccessPoint.{i}.WPS.InitiateWPSPBC()` | command that takes nothing and gives `Status` | no | - |
| `Device.WiFi.AccessPointNumberOfEntries` | unsigned number | no | - |
| `Device.WiFi.DataElements.AssociationEvent.Associated!` | event with `TimeStamp`, `BSSID`, `MACAddress`, `StatusCode`, `OpClass`, `Channel`, `HTCapabilities`, `VHTCapabilities`, `HECapabilities`, `ClientCapabilities` | no | - |
| `Device.WiFi.DataElements.DisassociationEvent.Disassociated!` | event with `BSSID`, `MACAddress`, `ReasonCode`, `TimeStamp`, `BytesSent`, `BytesReceived`, `PacketsSent`, `PacketsReceived`, `ErrorsSent`, `ErrorsReceived`, `RetransCount`, `LastDataDownlinkRate`, `LastDataUplinkRate`, `UtilizationReceive`, `UtilizationTransmit`, `EstMACDataRateDownlink`, `EstMACDataRateUplink`, `SignalStrength`, `LastConnectTime`, `Noise`, `InitiatedBy`, `OpClass`, `Channel` | no | - |
| `Device.WiFi.DataElements.FailedConnectionEvent.FailedConnection!` | event with `BSSID`, `MACAddress`, `StatusCode`, `ReasonCode`, `TimeStamp` | no | - |
| `Device.WiFi.DataElements.Network.AgentOnboard!` | event with `DeviceID`, `BackhaulSta`, `BackhaulMACAddress`, `BackhaulALID` | no | - |
| `Device.WiFi.DataElements.Network.ColocatedAgentID` | MAC address | no | - |
| `Device.WiFi.DataElements.Network.ControllerBTMSteer!` | event with `BSSID`, `STAMAC`, `BTMStatusCode` | no | - |
| `Device.WiFi.DataElements.Network.ControllerID` | text, up to 64 | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.BackhaulALID` | text, up to 17 | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.BackhaulChange!` | event with `MACAddress`, `TargetBSSID`, `ResultCode`, `ReasonCode` | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.BackhaulMACAddress` | text, up to 17 | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.BackhaulMediaType` | text, up to 32 | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.BackhaulPHYRate` | unsigned number | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.ControllerOperationMode` | one of `NotSupported`, `SupportedNotEnabled`, `Running` | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Default8021Q.{i}.DefaultPCP` | number, 0 to 7 | yes | `0` |
| `Device.WiFi.DataElements.Network.Device.{i}.Default8021Q.{i}.Enable` | boolean | yes | `false` |
| `Device.WiFi.DataElements.Network.Device.{i}.Default8021Q.{i}.PrimaryVID` | number, 0 to 4095 | yes | `0` |
| `Device.WiFi.DataElements.Network.Device.{i}.Default8021QNumberOfEntries` | unsigned number | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.ID` | where the hardware is | yes | - |
| `Device.WiFi.DataElements.Network.Device.{i}.InitiateWPSPBC()` | command that takes nothing and gives `Status` | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Manufacturer` | text, up to 64 | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.ManufacturerModel` | text, up to 64 | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.MultiAPDevice.Backhaul.Stats.BytesReceived` | large unsigned number | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.MultiAPDevice.Backhaul.Stats.BytesSent` | large unsigned number | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.MultiAPDevice.Backhaul.Stats.ErrorsReceived` | unsigned number | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.MultiAPDevice.Backhaul.Stats.ErrorsSent` | unsigned number | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.MultiAPDevice.Backhaul.Stats.PacketsReceived` | large unsigned number | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.MultiAPDevice.Backhaul.Stats.PacketsSent` | large unsigned number | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.MultiAPDevice.Backhaul.Stats.SignalStrength` | number, 0 to 255 | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.MultiAPDevice.Backhaul.SteerWiFiBackhaul()` | command that takes `TargetBSS`, `Channel`, `TimeOut` and gives `Status` | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.BSSID` | MAC address | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.BackhaulUse` | boolean | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.FronthaulUse` | boolean | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.SSID` | text, up to 32 | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.BytesReceived` | large unsigned number | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.BytesSent` | large unsigned number | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.ClientSteer()` | command that takes `TargetBSSID`, `RequestMode`, `BTMDisassociationImminent`, `BTMDisassociationTimer`, `TargetBSSOperatingClass`, `TargetBSSChannel` and gives `Status` | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.ErrorsReceived` | unsigned number | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.ErrorsSent` | unsigned number | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.EstMACDataRateDownlink` | unsigned number | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.EstMACDataRateUplink` | unsigned number | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.Hostname` | text, up to 64 | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.IPV4Address` | text, up to 15 | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.IPV6Address` | text, up to 45 | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.LastDataDownlinkRate` | unsigned number | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.LastDataUplinkRate` | unsigned number | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.MACAddress` | MAC address | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.MeasurementReport` | list of 8 at most: text, up to 64 | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.MultiAPSTA.SteeringHistory.{i}.APDestination` | text, up to 17 | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.MultiAPSTA.SteeringHistory.{i}.APOrigin` | text, up to 17 | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.MultiAPSTA.SteeringHistory.{i}.SteeringApproach` | text, up to 16 | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.MultiAPSTA.SteeringHistory.{i}.SteeringDuration` | unsigned number | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.MultiAPSTA.SteeringHistory.{i}.Time` | date and time | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.MultiAPSTA.SteeringHistory.{i}.TriggerEvent` | text, up to 32 | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.MultiAPSTA.SteeringHistory.{i}.X_ISPX-CO_Outcome` | text, up to 16 | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.MultiAPSTA.SteeringHistory.{i}.X_ISPX-CO_SignalAfter` | number, -200 to 0 | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.MultiAPSTA.SteeringHistory.{i}.X_ISPX-CO_SignalBefore` | number, -200 to 0 | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.MultiAPSTA.SteeringHistory.{i}.X_ISPX-CO_UpTime` | unsigned number | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.MultiAPSTA.SteeringHistoryNumberOfEntries` | unsigned number | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.MultiAPSTA.SteeringSummaryStats.BTMAttempts` | large unsigned number | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.MultiAPSTA.SteeringSummaryStats.BTMFailures` | large unsigned number | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.MultiAPSTA.SteeringSummaryStats.BTMQueryResponses` | large unsigned number | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.MultiAPSTA.SteeringSummaryStats.BTMSuccesses` | large unsigned number | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.MultiAPSTA.SteeringSummaryStats.BlacklistAttempts` | large unsigned number | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.MultiAPSTA.SteeringSummaryStats.BlacklistFailures` | large unsigned number | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.MultiAPSTA.SteeringSummaryStats.BlacklistSuccesses` | large unsigned number | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.MultiAPSTA.SteeringSummaryStats.LastSteerTime` | unsigned number | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.MultiAPSTA.SteeringSummaryStats.NoCandidateAPFailures` | large unsigned number | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.PacketsReceived` | large unsigned number | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.PacketsSent` | large unsigned number | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.RetransCount` | unsigned number | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.SignalStrength` | number, 0 to 255 | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.TimeStamp` | date and time | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STANumberOfEntries` | unsigned number | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSSNumberOfEntries` | unsigned number | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.CurrentOperatingClassProfile.{i}.Channel` | number, 0 to 255 | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.CurrentOperatingClassProfile.{i}.Class` | number, 0 to 255 | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.CurrentOperatingClassProfile.{i}.TimeStamp` | date and time | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.CurrentOperatingClassProfile.{i}.TransmitPowerLimit` | number, -127 to 127 | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.CurrentOperatingClassProfile.{i}.TxPower` | number, -127 to 127 | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.CurrentOperatingClassProfileNumberOfEntries` | unsigned number | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.ID` | where the hardware is | yes | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.RCPISteeringThreshold` | number, 0 to 220 | yes | `70` |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.SteeringPolicy` | number, 0 to 2 | yes | `1` |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.UnassociatedSTA.{i}.Channel` | number, 0 to 255 | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.UnassociatedSTA.{i}.MACAddress` | MAC address | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.UnassociatedSTA.{i}.MaxSupportedBandwidth` | number, 0 to 65535 | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.UnassociatedSTA.{i}.OperatingClass` | number, 0 to 255 | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.UnassociatedSTA.{i}.SignalStrength` | number, 0 to 255 | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.UnassociatedSTANumberOfEntries` | unsigned number | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.RadioNumberOfEntries` | unsigned number | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.SSIDtoVIDMapping.{i}.SSID` | text, up to 32 | yes | - |
| `Device.WiFi.DataElements.Network.Device.{i}.SSIDtoVIDMapping.{i}.VID` | number, 0 to 4095 | yes | `0` |
| `Device.WiFi.DataElements.Network.Device.{i}.SSIDtoVIDMappingNumberOfEntries` | unsigned number | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.SerialNumber` | text, up to 64 | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.SoftwareVersion` | text, up to 64 | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.WPS.Enable` | boolean | yes | `true` |
| `Device.WiFi.DataElements.Network.Device.{i}.WPS.Status` | one of `Disabled`, `Error`, `Unconfigured`, `Configured`, `SetupLocked`, `InProgress` | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.X_ISPX-CO_JoinState` | one of `Idle`, `Waiting`, `Joined`, `Rejected`, `Timeout` | no | - |
| `Device.WiFi.DataElements.Network.Device.{i}.X_ISPX-CO_MeshState` | one of `Idle`, `Searching`, `Onboarding`, `Connected`, `Weak`, `Down` | no | - |
| `Device.WiFi.DataElements.Network.DeviceNumberOfEntries` | unsigned number | no | - |
| `Device.WiFi.DataElements.Network.MultiAPSteeringSummaryStats.BTMAttempts` | large unsigned number | no | - |
| `Device.WiFi.DataElements.Network.MultiAPSteeringSummaryStats.BTMFailures` | large unsigned number | no | - |
| `Device.WiFi.DataElements.Network.MultiAPSteeringSummaryStats.BTMSuccesses` | large unsigned number | no | - |
| `Device.WiFi.DataElements.Network.MultiAPSteeringSummaryStats.BlacklistAttempts` | large unsigned number | no | - |
| `Device.WiFi.DataElements.Network.MultiAPSteeringSummaryStats.BlacklistFailures` | large unsigned number | no | - |
| `Device.WiFi.DataElements.Network.MultiAPSteeringSummaryStats.BlacklistSuccesses` | large unsigned number | no | - |
| `Device.WiFi.DataElements.Network.SSID.{i}.AdvertisementEnabled` | boolean | yes | `true` |
| `Device.WiFi.DataElements.Network.SSID.{i}.Alias` | text, up to 64 | yes | - |
| `Device.WiFi.DataElements.Network.SSID.{i}.Band` | list of 8 at most: text, up to 16 | yes | `All` |
| `Device.WiFi.DataElements.Network.SSID.{i}.Enable` | boolean | yes | `true` |
| `Device.WiFi.DataElements.Network.SSID.{i}.HaulType` | list of 8 at most: text, up to 16 | yes | `Fronthaul` |
| `Device.WiFi.DataElements.Network.SSID.{i}.SSID` | text, up to 32 | yes | - |
| `Device.WiFi.DataElements.Network.SSIDNumberOfEntries` | unsigned number | no | - |
| `Device.WiFi.DataElements.Network.STABlock.{i}.BSSID` | list of 32 at most: MAC address | yes | - |
| `Device.WiFi.DataElements.Network.STABlock.{i}.BlockedSTA` | MAC address | yes | `00:00:00:00:00:00` |
| `Device.WiFi.DataElements.Network.STABlockNumberOfEntries` | unsigned number | no | - |
| `Device.WiFi.DataElements.Network.SetSSID()` | command that takes `SSID`, `Enable`, `AddRemoveChange`, `PassPhrase`, `Band`, `AdvertisementEnabled`, `HaulType` and gives `Status` | no | - |
| `Device.WiFi.DataElements.Network.SetTrafficSeparation()` | command that takes `Enable`, `SSIDtoVIDMapping.{i}.SSID`, `SSIDtoVIDMapping.{i}.VID` and gives `Status` | no | - |
| `Device.WiFi.DataElements.Network.X_ISPX-CO_AllowedAgents` | list of 32 at most: MAC address | yes | - |
| `Device.WiFi.DataElements.Network.X_ISPX-CO_ClientSteered!` | event with `MACAddress`, `APOrigin`, `TriggerEvent`, `SteeringApproach`, `APDestination`, `SteeringDuration`, `X_ISPX-CO_Outcome`, `X_ISPX-CO_SignalBefore`, `X_ISPX-CO_SignalAfter` | no | - |
| `Device.WiFi.DataElements.Network.X_ISPX-CO_EthDebounceSec` | number, 1 to 60 | yes | `5` |
| `Device.WiFi.DataElements.Network.X_ISPX-CO_OnboardingFault!` | event with `ID`, `Reason` | no | - |
| `Device.WiFi.DataElements.Network.X_ISPX-CO_Role` | one of `Controller`, `Agent`, `Auto` | yes | `Controller` |
| `Device.WiFi.DataElements.Network.X_ISPX-CO_Steered!` | event with `MACAddress`, `Time`, `APOrigin`, `TriggerEvent`, `SteeringApproach`, `APDestination`, `SteeringDuration`, `X_ISPX-CO_UpTime`, `X_ISPX-CO_Outcome`, `X_ISPX-CO_SignalBefore`, `X_ISPX-CO_SignalAfter` | no | - |
| `Device.WiFi.EndPoint.{i}.Alias` | text, up to 64 | yes | - |
| `Device.WiFi.EndPoint.{i}.ConnectionStatus` | one of `Disabled`, `Idle`, `Connecting`, `Connected`, `Disconnected`, `Error_Misconfigured`, `Error` | no | - |
| `Device.WiFi.EndPoint.{i}.Enable` | boolean | yes | `false` |
| `Device.WiFi.EndPoint.{i}.Profile.{i}.Alias` | text, up to 64 | yes | - |
| `Device.WiFi.EndPoint.{i}.Profile.{i}.Enable` | boolean | yes | `true` |
| `Device.WiFi.EndPoint.{i}.Profile.{i}.SSID` | text, up to 32 | yes | - |
| `Device.WiFi.EndPoint.{i}.Profile.{i}.Security.KeyPassphrase` | secret text, up to 63, reads as nothing | yes | - |
| `Device.WiFi.EndPoint.{i}.Profile.{i}.Security.ModeEnabled` | one of `WPA2-Personal`, `WPA3-Personal`, `WPA3-Personal-Transition` | yes | `WPA3-Personal` |
| `Device.WiFi.EndPoint.{i}.Profile.{i}.Security.SAEPassphrase` | secret text, up to 63, reads as nothing | yes | - |
| `Device.WiFi.EndPoint.{i}.ProfileNumberOfEntries` | unsigned number | no | - |
| `Device.WiFi.EndPoint.{i}.ProfileReference` | text, up to 128 | yes | - |
| `Device.WiFi.EndPoint.{i}.SSIDReference` | row of `Device.WiFi.SSID.` | yes | - |
| `Device.WiFi.EndPoint.{i}.Stats.LastDataDownlinkRate` | unsigned number | no | - |
| `Device.WiFi.EndPoint.{i}.Stats.LastDataUplinkRate` | unsigned number | no | - |
| `Device.WiFi.EndPoint.{i}.Stats.Retransmissions` | unsigned number | no | - |
| `Device.WiFi.EndPoint.{i}.Stats.SignalStrength` | number, -200 to 0 | no | - |
| `Device.WiFi.EndPoint.{i}.Status` | one of `Disabled`, `Enabled`, `Error_Misconfigured`, `Error` | no | - |
| `Device.WiFi.EndPointNumberOfEntries` | unsigned number | no | - |
| `Device.WiFi.NeighboringWiFiDiagnostic()` | command that takes nothing and gives `Status`, `Result.{i}.Radio`, `Result.{i}.SSID`, `Result.{i}.BSSID`, `Result.{i}.Mode`, `Result.{i}.Channel`, `Result.{i}.SignalStrength`, `Result.{i}.SecurityModeEnabled`, `Result.{i}.OperatingFrequencyBand`, `Result.{i}.OperatingStandards`, `Result.{i}.OperatingChannelBandwidth`, `Result.{i}.BeaconPeriod` | no | - |
| `Device.WiFi.Radio.{i}.Alias` | where the hardware is | yes | - |
| `Device.WiFi.Radio.{i}.AutoChannelEnable` | boolean | yes | `true` |
| `Device.WiFi.Radio.{i}.AutoChannelSupported` | boolean | no | - |
| `Device.WiFi.Radio.{i}.Channel` | number, 0 to 255 | yes | `0` |
| `Device.WiFi.Radio.{i}.ChannelsInUse` | list of 128 at most: text, up to 8 | no | - |
| `Device.WiFi.Radio.{i}.CurrentOperatingChannelBandwidth` | text, up to 16 | no | - |
| `Device.WiFi.Radio.{i}.Enable` | boolean | yes | `true` |
| `Device.WiFi.Radio.{i}.MaxSupportedAssociations` | unsigned number | no | - |
| `Device.WiFi.Radio.{i}.MaxSupportedSSIDs` | unsigned number | no | - |
| `Device.WiFi.Radio.{i}.Name` | text, up to 64 | no | - |
| `Device.WiFi.Radio.{i}.OperatingChannelBandwidth` | text, up to 16 | yes | `Auto` |
| `Device.WiFi.Radio.{i}.OperatingFrequencyBand` | text, up to 8 | yes | - |
| `Device.WiFi.Radio.{i}.OperatingStandards` | list of 8 at most: text, up to 4 | yes | - |
| `Device.WiFi.Radio.{i}.PossibleChannels` | list of 128 at most: text, up to 8 | no | - |
| `Device.WiFi.Radio.{i}.RegulatoryDomain` | text, up to 3 | yes | - |
| `Device.WiFi.Radio.{i}.Stats.BytesReceived` | large unsigned number | no | - |
| `Device.WiFi.Radio.{i}.Stats.BytesSent` | large unsigned number | no | - |
| `Device.WiFi.Radio.{i}.Stats.DiscardPacketsReceived` | large unsigned number | no | - |
| `Device.WiFi.Radio.{i}.Stats.DiscardPacketsSent` | large unsigned number | no | - |
| `Device.WiFi.Radio.{i}.Stats.ErrorsReceived` | large unsigned number | no | - |
| `Device.WiFi.Radio.{i}.Stats.ErrorsSent` | large unsigned number | no | - |
| `Device.WiFi.Radio.{i}.Stats.FCSErrorCount` | unsigned number | no | - |
| `Device.WiFi.Radio.{i}.Stats.Noise` | number, -200 to 0 | no | - |
| `Device.WiFi.Radio.{i}.Stats.PLCPErrorCount` | unsigned number | no | - |
| `Device.WiFi.Radio.{i}.Stats.PacketsReceived` | large unsigned number | no | - |
| `Device.WiFi.Radio.{i}.Stats.PacketsSent` | large unsigned number | no | - |
| `Device.WiFi.Radio.{i}.Stats.TotalChannelChangeCount` | unsigned number | no | - |
| `Device.WiFi.Radio.{i}.Status` | one of `Down`, `Up`, `Dormant`, `NotPresent`, `LowerLayerDown`, `Error` | no | - |
| `Device.WiFi.Radio.{i}.SupportedFrequencyBands` | list of 8 at most: text, up to 8 | no | - |
| `Device.WiFi.Radio.{i}.SupportedOperatingChannelBandwidths` | list of 8 at most: text, up to 16 | no | - |
| `Device.WiFi.Radio.{i}.SupportedStandards` | list of 8 at most: text, up to 4 | no | - |
| `Device.WiFi.RadioNumberOfEntries` | unsigned number | no | - |
| `Device.WiFi.SSID.{i}.Alias` | text, up to 64 | yes | - |
| `Device.WiFi.SSID.{i}.BSSID` | MAC address | no | - |
| `Device.WiFi.SSID.{i}.Enable` | boolean | yes | `true` |
| `Device.WiFi.SSID.{i}.LowerLayers` | row of `Device.WiFi.Radio.` | yes | - |
| `Device.WiFi.SSID.{i}.MACAddress` | MAC address | no | - |
| `Device.WiFi.SSID.{i}.Name` | text, up to 16 | no | - |
| `Device.WiFi.SSID.{i}.SSID` | text, up to 32 | yes | - |
| `Device.WiFi.SSID.{i}.Stats.BytesReceived` | large unsigned number | no | - |
| `Device.WiFi.SSID.{i}.Stats.BytesSent` | large unsigned number | no | - |
| `Device.WiFi.SSID.{i}.Stats.DiscardPacketsReceived` | large unsigned number | no | - |
| `Device.WiFi.SSID.{i}.Stats.DiscardPacketsSent` | large unsigned number | no | - |
| `Device.WiFi.SSID.{i}.Stats.ErrorsReceived` | large unsigned number | no | - |
| `Device.WiFi.SSID.{i}.Stats.ErrorsSent` | large unsigned number | no | - |
| `Device.WiFi.SSID.{i}.Stats.PacketsReceived` | large unsigned number | no | - |
| `Device.WiFi.SSID.{i}.Stats.PacketsSent` | large unsigned number | no | - |
| `Device.WiFi.SSID.{i}.Status` | one of `Down`, `Up`, `Dormant`, `NotPresent`, `LowerLayerDown`, `Error` | no | - |
| `Device.WiFi.SSID.{i}.Upstream` | boolean | no | - |
| `Device.WiFi.SSIDNumberOfEntries` | unsigned number | no | - |
| `Device.X_ISPX-CO_ResetSubscriberSettings()` | command that takes nothing and gives nothing | no | - |

## What a row is known by

The number of a row says nothing. These fields tell it from the others, and a controller is told them
of each row.

| Table | Keys |
|---|---|
| `Device.Bridging.Bridge.{i}.` | `Alias` |
| `Device.Bridging.Bridge.{i}.Port.{i}.` | `Alias`, `Name` |
| `Device.Bridging.Bridge.{i}.VLAN.{i}.` | `Alias`, `VLANID` |
| `Device.Bridging.Bridge.{i}.VLANPort.{i}.` | `Alias`, `Port`, `VLAN` |
| `Device.BulkData.Profile.{i}.` | `Alias` |
| `Device.BulkData.Profile.{i}.Parameter.{i}.` | - |
| `Device.DHCPv4.Client.{i}.` | `Alias`, `Interface` |
| `Device.DHCPv4.Client.{i}.ReqOption.{i}.` | `Tag` |
| `Device.DHCPv4.Client.{i}.SentOption.{i}.` | `Alias`, `Tag` |
| `Device.DHCPv4.Client.{i}.X_ISPX-CO_Fault.{i}.` | `Sequence` |
| `Device.DHCPv4.Server.Pool.{i}.` | `Alias` |
| `Device.DHCPv4.Server.Pool.{i}.Client.{i}.` | `Chaddr` |
| `Device.DHCPv4.Server.Pool.{i}.Client.{i}.IPv4Address.{i}.` | `IPAddress` |
| `Device.DHCPv4.Server.Pool.{i}.Client.{i}.Option.{i}.` | `Tag` |
| `Device.DHCPv6.Client.{i}.` | `Alias`, `Interface` |
| `Device.DHCPv6.Client.{i}.ReceivedOption.{i}.` | `Tag` |
| `Device.DHCPv6.Client.{i}.SentOption.{i}.` | `Alias`, `Tag` |
| `Device.DHCPv6.Client.{i}.X_ISPX-CO_Fault.{i}.` | `Sequence` |
| `Device.DHCPv6.Server.Pool.{i}.` | `Alias` |
| `Device.DHCPv6.Server.Pool.{i}.Client.{i}.` | `SourceAddress` |
| `Device.DHCPv6.Server.Pool.{i}.Client.{i}.IPv6Address.{i}.` | `IPAddress` |
| `Device.DHCPv6.Server.Pool.{i}.Client.{i}.IPv6Prefix.{i}.` | `Prefix` |
| `Device.DNS.Client.Server.{i}.` | `DNSServer` |
| `Device.DNS.Relay.Forwarding.{i}.` | `Alias` |
| `Device.DNS.Relay.X_ISPX-CO_Fault.{i}.` | `Sequence` |
| `Device.DeviceInfo.FirmwareImage.{i}.` | `Alias` |
| `Device.DeviceInfo.TemperatureStatus.TemperatureSensor.{i}.` | `Name` |
| `Device.DeviceInfo.VendorLogFile.{i}.` | `Alias` |
| `Device.DeviceInfo.X_ISPX-CO_ImageKey.{i}.` | `Key` |
| `Device.Ethernet.Interface.{i}.` | `Alias`, `Name` |
| `Device.Ethernet.VLANTermination.{i}.` | `Alias`, `Name` |
| `Device.Firewall.Pinhole.{i}.` | `Alias` |
| `Device.Firewall.Policy.{i}.` | `Alias` |
| `Device.Hosts.Host.{i}.` | `PhysAddress` |
| `Device.IP.Interface.{i}.` | `Alias`, `Name` |
| `Device.IP.Interface.{i}.IPv4Address.{i}.` | `Alias`, `IPAddress`, `SubnetMask` |
| `Device.IP.Interface.{i}.IPv6Address.{i}.` | `IPAddress` |
| `Device.IP.Interface.{i}.IPv6Prefix.{i}.` | `Prefix` |
| `Device.InterfaceStack.{i}.` | `HigherLayer`, `LowerLayer` |
| `Device.LEDs.LED.{i}.` | `Alias` |
| `Device.LEDs.LED.{i}.CycleElement.{i}.` | `Alias` |
| `Device.LocalAgent.Controller.{i}.` | `Alias`, `EndpointID` |
| `Device.LocalAgent.Controller.{i}.MTP.{i}.` | `Alias`, `Protocol` |
| `Device.LocalAgent.ControllerTrust.Role.{i}.` | `Alias`, `Name` |
| `Device.LocalAgent.ControllerTrust.Role.{i}.Permission.{i}.` | `Alias`, `Order` |
| `Device.LocalAgent.MTP.{i}.` | `Alias`, `Protocol` |
| `Device.LocalAgent.Request.{i}.` | `Alias` |
| `Device.LocalAgent.Subscription.{i}.` | `Alias`, `ID`, `Recipient` |
| `Device.MQTT.Client.{i}.` | `Alias` |
| `Device.NAT.InterfaceSetting.{i}.` | `Alias`, `Interface` |
| `Device.NAT.PortMapping.{i}.` | `Alias` |
| `Device.PPP.Interface.{i}.` | `Alias`, `Name` |
| `Device.PPP.Interface.{i}.X_ISPX-CO_Fault.{i}.` | `Sequence` |
| `Device.QoS.Classification.{i}.` | `Alias` |
| `Device.QoS.Queue.{i}.` | `Alias` |
| `Device.QoS.QueueStats.{i}.` | `Alias` |
| `Device.QoS.Shaper.{i}.` | `Alias` |
| `Device.RouterAdvertisement.InterfaceSetting.{i}.` | `Alias`, `Interface` |
| `Device.Routing.Router.{i}.` | `Alias` |
| `Device.Routing.Router.{i}.IPv4Forwarding.{i}.` | `DestIPAddress`, `DestSubnetMask`, `GatewayIPAddress` |
| `Device.Routing.Router.{i}.IPv6Forwarding.{i}.` | `DestIPPrefix`, `NextHop` |
| `Device.SSH.Server.{i}.` | `Alias` |
| `Device.Services.VoiceService.{i}.` | `Alias` |
| `Device.Services.VoiceService.{i}.CallControl.Line.{i}.` | `Alias` |
| `Device.Services.VoiceService.{i}.POTS.FXS.{i}.` | `Alias` |
| `Device.Services.VoiceService.{i}.SIP.Client.{i}.` | `Alias` |
| `Device.Services.VoiceService.{i}.SIP.Client.{i}.Contact.{i}.` | `Alias` |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.` | `Alias` |
| `Device.Services.VoiceService.{i}.SIP.Network.{i}.FQDNServer.{i}.` | `Alias` |
| `Device.SoftwareModules.DeploymentUnit.{i}.` | `UUID` |
| `Device.SoftwareModules.ExecEnv.{i}.` | `Alias` |
| `Device.SoftwareModules.ExecEnv.{i}.ApplicationData.{i}.` | `Alias` |
| `Device.SoftwareModules.ExecutionUnit.{i}.` | `EUID` |
| `Device.SoftwareModules.ExecutionUnit.{i}.EnvVariable.{i}.` | `Alias` |
| `Device.SoftwareModules.ExecutionUnit.{i}.HostObject.{i}.` | `Alias` |
| `Device.SoftwareModules.ExecutionUnit.{i}.NetworkConfig.PortMapping.{i}.` | `Alias` |
| `Device.Time.Client.{i}.` | `Alias` |
| `Device.WiFi.AccessPoint.{i}.` | `Alias`, `SSIDReference` |
| `Device.WiFi.AccessPoint.{i}.AssociatedDevice.{i}.` | `MACAddress` |
| `Device.WiFi.DataElements.Network.Device.{i}.` | `ID` |
| `Device.WiFi.DataElements.Network.Device.{i}.Default8021Q.{i}.` | `PrimaryVID` |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.` | `ID` |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.` | `BSSID` |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.` | `MACAddress` |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.BSS.{i}.STA.{i}.MultiAPSTA.SteeringHistory.{i}.` | - |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.CurrentOperatingClassProfile.{i}.` | `Class` |
| `Device.WiFi.DataElements.Network.Device.{i}.Radio.{i}.UnassociatedSTA.{i}.` | `MACAddress` |
| `Device.WiFi.DataElements.Network.Device.{i}.SSIDtoVIDMapping.{i}.` | `SSID` |
| `Device.WiFi.DataElements.Network.SSID.{i}.` | `Alias` |
| `Device.WiFi.DataElements.Network.STABlock.{i}.` | `BlockedSTA` |
| `Device.WiFi.EndPoint.{i}.` | `Alias` |
| `Device.WiFi.EndPoint.{i}.Profile.{i}.` | `Alias` |
| `Device.WiFi.Radio.{i}.` | `Alias`, `Name` |
| `Device.WiFi.SSID.{i}.` | `Alias`, `BSSID`, `Name` |
