# Reference

Made from the code by `make docs`. Do not edit it.

## Settings

Taken from the environment when the control plane starts. Each one is passed only to the process
that reads it.

| Name | Read by | Meaning |
|---|---|---|
| `DOT1OS_STATE` | core | Where the configuration is kept. `/var/lib/dot1os` if not set. |
| `DOT1OS_OUI` | system | The maker's six hexadecimal digits, the first part of the gateway's name. |
| `DOT1OS_SERIAL` | system | The serial number, the second part of the gateway's name. |
| `DOT1OS_MODEL` | system | The model name. `container` if not set. |
| `DOT1OS_HARDWARE` | system | The hardware version. |
| `DOT1OS_USP_BROKER` | usp | Host and port of the MQTT broker. No connection is made without it. |
| `DOT1OS_USP_CONTROLLER` | usp | The endpoint ID of the one controller that is answered. |
| `DOT1OS_USP_PASSWORD_FILE` | usp | A file with the broker password. The user name is the gateway's name. |

## Data model

What a controller can see. A parameter that can be changed is configuration, and is saved.

| Parameter | Type | Can be changed | At first |
|---|---|---|---|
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
