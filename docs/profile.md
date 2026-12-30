# Ship dot1os with your own defaults

For an internet provider. A profile is one file, `isp.toml`, that says what your gateways start with: who manages them, how they get online, and any other setting. It is the
same for every [model of router](routers.md#describe-a-model) that you use, and it can be in a repository of your own.

```toml
[defaults]                          # Any setting of the reference, by its name in TR-181. As many rows as you want
"DeviceInfo.ProvisioningCode" = "myisp"
"Time.Client.1" = { Servers = ["ntp1.myisp.example", "ntp2.myisp.example", "ntp3.myisp.example"] }

# Brokers. TransportProtocol says whether one is TLS.
"MQTT.Client.1" = { Alias = "main", BrokerAddress = "usp1.myisp.example", BrokerPort = 8883, TransportProtocol = "TLS" }
"MQTT.Client.2" = { Alias = "backup", BrokerAddress = "usp2.myisp.example", BrokerPort = 8883, TransportProtocol = "TLS" }

# Who may manage the gateway, over which brokers, in this order.
"LocalAgent.Controller.1" = { Alias = "acs", EndpointID = "self::acs.myisp.example", AssignedRole = "everything" }
"LocalAgent.Controller.1.MTP.1" = { MQTT.Reference = "main" }
"LocalAgent.Controller.1.MTP.2" = { MQTT.Reference = "backup" }
"LocalAgent.ControllerTrust.Role.1" = { Alias = "everything", Name = "Everything", Enable = true }

# Everybody comes up over PPPoE with the same login, and gets their own from the controller.
"PPP.Interface.1" = { Alias = "login", LowerLayers = "WAN", Username = "new@myisp.example", Password = { env = "PPPOE_PASSWORD" } }
"IP.Interface.internet" = { LowerLayers = "login" }

[defaults."LocalAgent.ControllerTrust.Role.1.Permission.1"]
Enable = true
Order = 1
Targets = "Device."
Param = "rwxn"
Obj = "rwxn"
InstantiatedObj = "rwxn"
CommandEvent = "rwxn"

# [images]                          # Who signs your images, and so may upgrade your gateways (docs/upgrades.md)
# keys = ["ours.pem.pub"]
# provider = "myisp"                # A gateway of yours takes no image of somebody else
# version = "1.2.0"                 # What your controller sees as SoftwareVersion

# [trust]
# authority = "authority.pem"       # Who may vouch for the brokers, and nobody else. Without it a few public authorities may
```

**The first controller hears of every start of the gateway**, with `Boot!`. For another one that should, add a subscription:

```toml
"LocalAgent.Subscription.2" = { Enable = true, ID = "boot", NotifType = "Event", ReferenceList = "Device.Boot!", Recipient = "Device.LocalAgent.Controller.2" }
```

**Without a role a controller may do nothing.** What roles can say is in [the architecture](architecture.md#the-link-to-the-controller).

Make an image of a model with it, or check it first:

```bash
python3 image/model.py linksys-whw03v2 --check isp.toml
PPPOE_PASSWORD=... image/pack.sh --profile isp.toml linksys-whw03v2 <settings folder> <output file>
```

**What counts when several say something**, the last one first: the settings folder of one gateway, the profile, the model, and what dot1os does by itself
([the reference](reference.md#data-model) has that). A row is put together from all of them, field by field.

**Names in the place of numbers.** The number of a socket or a network differs from model to model. `WAN` is the socket with that label, and
`internet` and `home` are the networks that the models here call so in `Alias`. A name can stand for a row that a value points at, and for the number in the name of a row.
If a model has no such name, no image is made, and you are told which names there are.

**Passwords.** `{ env = "NAME" }` takes a value from a variable of whoever makes the image, and `{ file = "name" }` from a file beside the profile. So it need not be in a
repository. It is in the image all the same, and every gateway with that image has it: whoever takes one apart can read it. So let the
login for the broker do no more than a first contact, and have your controller give each gateway a password of its own
([0037](decisions/0037-each-gateway-gets-a-password-of-its-own.md)). If you write a password in the file itself, you are
warned.

**For a router in a container**, with the variables in a file of `NAME=value`:

```bash
docker build -t my-router --target router --build-arg PROFILE=<folder in this repository> --secret id=profile,src=<file> .
```

**On gateways in use**, a new image brings its new defaults where nobody changed anything
([0033](decisions/0033-a-setting-that-nobody-changed-follows-the-image.md)). What a controller set stays, and rows that you took out of the profile go. If a gateway cannot
be managed with the new image, it goes back to the one before, with the defaults of that.

Why it is like this is in [0036](decisions/0036-a-provider-has-one-profile-for-every-model.md).

**What is not in it.** The serial number, because it is another one for each gateway. The gateway reads it from the router, if [the model](routers.md#describe-a-model) says where the factory
wrote it. Then one image is for every gateway of the model. For a model that does not say, it is `DOT1OS_SERIAL` in the settings folder, and the image is for one gateway.
