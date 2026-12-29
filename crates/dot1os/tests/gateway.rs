//! The whole control plane as it ships, managed by a stand-in controller.

mod controller;

use controller::{Controller, dig, text};
use dot1os_management::usp::pb::{Value, fields, get};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

/// How long a controller has to answer after a change of how it is reached, in seconds.
const UNDO: u64 = 5;

struct Gateway(Child);

impl Drop for Gateway {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(broker: &TcpListener, state: &Path) -> Gateway {
    start_with(broker, state, Path::new("/nowhere"))
}

/// `managers` is a folder with files of more managers.
fn start_with(broker: &TcpListener, state: &Path, managers: &Path) -> Gateway {
    start_as("mqtts://", broker, state, managers)
}

/// `kind` is what the address of the broker begins with.
fn start_as(kind: &str, broker: &TcpListener, state: &Path, managers: &Path) -> Gateway {
    std::fs::create_dir_all(state).unwrap();
    let authority = state.join("authority.pem");
    std::fs::write(&authority, controller::authority().pem()).unwrap();
    Gateway(command(kind, broker, state, managers, &authority).spawn().unwrap())
}

/// One whose system was made at this time.
fn start_made(broker: &TcpListener, state: &Path, made: &str) -> Gateway {
    std::fs::create_dir_all(state).unwrap();
    let authority = state.join("authority.pem");
    std::fs::write(&authority, controller::authority().pem()).unwrap();
    let mut command = command("mqtts://", broker, state, Path::new("/nowhere"), &authority);
    Gateway(command.env("DOT1OS_BUILT", made).spawn().unwrap())
}

fn command(kind: &str, broker: &TcpListener, state: &Path, managers: &Path, authority: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_dot1os"));
    command
        .arg("core")
        .env("DOT1OS_STATE", state)
        .env("DOT1OS_MANAGERS", managers)
        .env("DOT1OS_FIRST", state.join("first.json"))
        .env("DOT1OS_OUI", "02D105")
        .env("DOT1OS_SERIAL", "T1")
        .env("DOT1OS_USP_BROKER", format!("{kind}{}", broker.local_addr().unwrap()))
        .env("DOT1OS_USP_CONTROLLER", "self::test")
        .env("DOT1OS_UNDO_SECONDS", UNDO.to_string())
        .env("DOT1OS_USP_AUTHORITY", authority);
    command
}

fn state(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("dot1os-gateway-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    path
}

/// The process running a manager of this gateway.
fn manager(gateway: &Gateway, name: &str) -> Option<u32> {
    let parent = format!("PPid:\t{}\n", gateway.0.id());
    std::fs::read_dir("/proc").unwrap().filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok()).find(|pid| {
        let read = |file| std::fs::read_to_string(format!("/proc/{pid}/{file}")).unwrap_or_default();
        read("status").contains(&parent) && read("cmdline").ends_with(&format!("\0{name}\0"))
    })
}

fn kill(gateway: &Gateway, name: &str) {
    let pid = manager(gateway, name).expect("it is running").to_string();
    assert!(Command::new("kill").args(["-9", &pid]).status().unwrap().success());
}

const NAME: &str = "Device.DeviceInfo.FriendlyName";

#[test]
fn a_controller_sees_a_new_gateway_within_two_seconds() {
    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let started = Instant::now();
    let _gateway = start(&broker, &state("new"));
    let mut controller = Controller::accept(&broker, "os::02D105-T1");
    assert_eq!(text(&controller.message(), &[1, 8, 8, 3]), "T1", "it says who it is");
    assert_eq!(text(&controller.message(), &[1, 8, 3, 2]), "Boot!", "and that it started");
    assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
}

/// The first byte is that of MQTT in the one, and that of TLS in the other.
#[test]
fn the_address_of_the_broker_says_whether_it_is_tls() {
    for (number, (kind, first)) in [("mqtts://", 0x16), ("mqtt://", 0x10), ("", 0x10)].into_iter().enumerate() {
        let broker = TcpListener::bind("127.0.0.1:0").unwrap();
        let _gateway = start_as(kind, &broker, &state(&format!("kind-{number}")), Path::new("/nowhere"));
        let mut byte = [0];
        std::io::Read::read_exact(&mut broker.accept().unwrap().0, &mut byte).unwrap();
        assert_eq!(byte[0], first, "{kind:?}");
    }
}

#[test]
fn a_change_outlives_a_crash_and_a_restart() {
    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let state = state("change");
    let gateway = start(&broker, &state);
    let mut controller = Controller::accept(&broker, "os::02D105-T1");
    controller.message();
    controller.message();
    controller.set("FriendlyName", "Lounge");
    assert_eq!(controller.read(NAME), "Lounge");
    let refused = controller.set("UpTime", "1");
    let refused = dig(&refused, &[3]);
    assert_eq!(get(&fields(&refused).unwrap(), 1), Some(Value::Fixed32(7013)));

    // One manager dies. The other one does not notice, and the link survives.
    let usp = manager(&gateway, "usp");
    kill(&gateway, "device");
    assert_eq!(controller.read("Device.DeviceInfo.SerialNumber"), "T1", "its last state is kept");
    assert_eq!(manager(&gateway, "usp"), usp);

    // The one that talks to us dies, and calls again.
    let killed = Instant::now();
    kill(&gateway, "usp");
    let mut controller = Controller::accept(&broker, "os::02D105-T1");
    assert!(killed.elapsed() < Duration::from_secs(1), "{:?}", killed.elapsed());
    assert_eq!(text(&controller.message(), &[1, 8, 8, 3]), "T1");
    // The next thing it says is the answer. A Boot! here would be a lie.
    assert_eq!(controller.read(NAME), "Lounge");

    drop(gateway);
    let _gateway = start(&broker, &state);
    let mut controller = Controller::accept(&broker, "os::02D105-T1");
    controller.message();
    controller.message();
    assert_eq!(controller.read(NAME), "Lounge");
}

/// Two controllers at once: one over TLS with a second broker, and one over a broker without TLS.
#[test]
fn two_controllers_manage_one_gateway() {
    let brokers = [(); 3].map(|()| TcpListener::bind("127.0.0.1:0").unwrap());
    let [main, second, partner] = &brokers;
    let state = state("two");
    std::fs::create_dir_all(&state).unwrap();
    let row = |table: &str, number: u32, values: &str| {
        format!(r#"{{"table": "Device.{table}.", "number": {number}, "values": {{{values}}}}}"#)
    };
    let client = |number: u32, broker: &TcpListener, kind: &str| {
        let port = broker.local_addr().unwrap().port();
        let values = format!(r#""BrokerAddress": "127.0.0.1", "BrokerPort": "{port}", "TransportProtocol": "{kind}""#);
        row("MQTT.Client", number, &values)
    };
    let role = |role: u32, number: u32, targets: &str, may: &str| {
        let rights =
            ["Param", "Obj", "InstantiatedObj", "CommandEvent"].map(|name| format!(r#""{name}": "{may}""#)).join(", ");
        let values = format!(r#""Enable": "true", "Order": "{number}", "Targets": "{targets}", {rights}"#);
        row(&format!("LocalAgent.ControllerTrust.Role.{role}.Permission"), number, &values)
    };
    let controller = |number: u32, name: &str| {
        let role = format!("Device.LocalAgent.ControllerTrust.Role.{number}");
        row("LocalAgent.Controller", number, &format!(r#""EndpointID": "{name}", "AssignedRole": "{role}""#))
    };
    let mtp = |controller: u32, number: u32, client: u32| {
        let values = format!(r#""MQTT.Reference": "Device.MQTT.Client.{client}""#);
        row(&format!("LocalAgent.Controller.{controller}.MTP"), number, &values)
    };
    let rows = [
        client(1, main, "TLS"),
        client(2, second, "TLS"),
        client(3, partner, "TCP/IP"),
        row("LocalAgent.ControllerTrust.Role", 1, r#""Name": "Provider", "Enable": "true""#),
        row("LocalAgent.ControllerTrust.Role", 2, r#""Name": "Partner", "Enable": "true""#),
        role(1, 1, "Device.", "rwxn"),
        role(2, 1, "Device.DeviceInfo.,Device.MQTT.Client.*.Status", "r--n"),
        role(2, 2, "Device.LocalAgent.Subscription.", "rw--"),
        controller(1, "self::test"),
        controller(2, "self::partner"),
        mtp(1, 1, 1),
        mtp(1, 2, 2),
        mtp(2, 1, 3),
    ];
    std::fs::write(state.join("first.json"), format!("[{}]", rows.join(","))).unwrap();
    // The settings are for one, and the rows take their place.
    let unused = TcpListener::bind("127.0.0.1:0").unwrap();
    let _gateway = start(&unused, &state);
    let mut one = Controller::accept(main, "os::02D105-T1");
    let mut two = Controller::accept_open(partner, "os::02D105-T1", "self::partner");
    assert_eq!(text(&one.message(), &[1, 8, 8, 3]), "T1");
    assert_eq!(text(&one.message(), &[1, 8, 3, 2]), "Boot!");
    assert_eq!(text(&two.message(), &[1, 8, 8, 3]), "T1");

    // Each hears what it asked for, and the other does not.
    let row = [("ID", "names"), ("NotifType", "ValueChange"), ("ReferenceList", NAME), ("Enable", "true")];
    let row = row.map(|(name, value)| (name, value.to_string())).to_vec();
    two.add(&[("LocalAgent.Subscription.".to_string(), row)]);
    one.set("FriendlyName", "Lounge");
    let told = two.message();
    assert_eq!((text(&told, &[1, 8, 1]), text(&told, &[1, 8, 4, 2])), ("names".into(), "Lounge".into()));
    assert_eq!((one.read(NAME), two.read(NAME)), ("Lounge".into(), "Lounge".into()));
    let status =
        |controller: &mut Controller| [1, 2, 3].map(|row| controller.read(&format!("Device.MQTT.Client.{row}.Status")));
    assert_eq!(status(&mut two), ["Connected", "Disabled", "Connected"]);
    // The partner may not change it, and does not know that there are others.
    let refused = dig(&two.set("FriendlyName", "Mine"), &[3]);
    assert_eq!(get(&fields(&refused).unwrap(), 1), Some(Value::Fixed32(7006)));
    assert_eq!(one.read(NAME), "Lounge");
    let others = two.ask(1, |w| {
        w.str(1, "Device.LocalAgent.Controller.");
    });
    assert!(!String::from_utf8_lossy(&others).contains("self::test"));

    // The first broker is gone, for good. The partner notices nothing.
    drop(one);
    let [main, second, _partner] = brokers;
    drop(main);
    let gone = Instant::now();
    let mut one = Controller::accept(&second, "os::02D105-T1");
    assert!(gone.elapsed() < Duration::from_secs(5), "it took {:?} to go to the second one", gone.elapsed());
    assert_eq!(text(&one.message(), &[1, 8, 8, 3]), "T1");
    assert_eq!(one.read(NAME), "Lounge");
    assert_eq!(status(&mut two), ["Disabled", "Connected", "Connected"]);
    assert!(unused.set_nonblocking(true).is_ok() && unused.accept().is_err(), "nobody calls there");
}

/// One controller, which is reached over these brokers with this password.
fn with_a_login(state: &Path, brokers: &[&TcpListener], shared: &str) -> Gateway {
    let client = |(index, broker): (usize, &&TcpListener)| {
        let (number, port) = (index + 1, broker.local_addr().unwrap().port());
        format!(
            r#"{{"table": "Device.MQTT.Client.", "number": {number}, "values": {{"BrokerAddress": "127.0.0.1",
            "BrokerPort": "{port}", "TransportProtocol": "TLS", "Password": "{shared}"}}}},
            {{"table": "Device.LocalAgent.Controller.1.MTP.", "number": {number}, "values":
            {{"MQTT.Reference": "Device.MQTT.Client.{number}"}}}}"#
        )
    };
    let clients: Vec<String> = brokers.iter().enumerate().map(client).collect();
    let rows = format!(
        r#"[{{"table": "Device.LocalAgent.ControllerTrust.Role.", "number": 1, "values": {{"Name": "All", "Enable": "true"}}}},
        {{"table": "Device.LocalAgent.ControllerTrust.Role.1.Permission.", "number": 1, "values": {{"Enable": "true",
        "Order": "1", "Targets": "Device.", "Param": "rwxn", "Obj": "rwxn", "InstantiatedObj": "rwxn", "CommandEvent": "rwxn"}}}},
        {{"table": "Device.LocalAgent.Controller.", "number": 1, "values": {{"EndpointID": "self::test",
        "AssignedRole": "Device.LocalAgent.ControllerTrust.Role.1"}}}}, {}]"#,
        clients.join(",")
    );
    std::fs::create_dir_all(state).unwrap();
    std::fs::write(state.join("first.json"), rows).unwrap();
    start(brokers[0], state)
}

/// All come with one login, and the controller gives each its own (decision 0037).
#[test]
fn a_password_that_does_not_work_is_undone() {
    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let _gateway = with_a_login(&state("password"), &[&broker], "shared");
    let mut controller = Controller::accept(&broker, "os::02D105-T1");
    assert_eq!(controller.5, "shared");

    // It hears that it was done, and the gateway comes back with it. The controller answers there, so it stays.
    let done = controller.set_in("Device.MQTT.Client.1.", "Password", "its own");
    assert!(!dig(&done, &[2, 4, 1, 2, 2]).is_empty(), "it is done: {done:?}");
    assert!(!String::from_utf8_lossy(&done).contains("its own"), "the password is told to nobody");
    let mut controller = Controller::accept(&broker, "os::02D105-T1");
    assert_eq!(controller.5, "its own");
    assert_eq!(controller.read("Device.MQTT.Client.1.Password"), "");

    // A change counts as good after three seconds. One that comes before that is undone together with it.
    std::thread::sleep(Duration::from_secs(4));

    // The broker does not take the next one, and the gateway goes back to the one that worked.
    controller.set_in("Device.MQTT.Client.1.", "Password", "a mistake");
    drop(controller);
    let (mut controller, others) = Controller::accept_with(&broker, "os::02D105-T1", "its own");
    assert!(!others.is_empty() && others.iter().all(|other| other == "a mistake"), "{others:?}");
    assert_eq!(controller.read(NAME), "");
}

/// The shared login of the next image is for a broker where nobody changed it.
#[test]
fn each_broker_has_a_password_of_its_own_and_a_new_image_keeps_it() {
    let brokers = [(); 2].map(|()| TcpListener::bind("127.0.0.1:0").unwrap());
    let [main, second] = &brokers;
    let state = state("passwords");
    let gateway = with_a_login(&state, &[main, second], "shared");
    let mut controller = Controller::accept(main, "os::02D105-T1");
    controller.set_in("Device.MQTT.Client.1.", "Password", "its own");
    let controller = Controller::accept(main, "os::02D105-T1");
    assert_eq!(controller.5, "its own");
    // It stays when the time to answer is over. Until it counts as good, it is not kept over a restart.
    std::thread::sleep(Duration::from_secs(UNDO + 1));
    drop(gateway);
    drop(controller);
    let _gateway = with_a_login(&state, &[main, second], "shared later");
    let controller = Controller::accept(main, "os::02D105-T1");
    assert_eq!(controller.5, "its own");
    let [main, second] = brokers;
    drop((controller, main));
    assert_eq!(Controller::accept(&second, "os::02D105-T1").5, "shared later");
}

/// USP recommends this to a controller that wants to know whether an upgrade came through (TR-369, firmware management).
#[test]
fn a_controller_hears_that_the_system_is_another_one() {
    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let state = state("updated");
    let boot = |made: &str| {
        let gateway = start_made(&broker, &state, made);
        let mut controller = Controller::accept(&broker, "os::02D105-T1");
        controller.message();
        let said = String::from_utf8_lossy(&controller.message()).into_owned();
        // An answer shows that it is there, and then it is saved what it heard of. That is a commit, and it is on its way
        // to the disk for a while. A fixed wait was too short on a machine that is busy, so this looks until it is there.
        controller.read(NAME);
        let saved = format!(r#""usp.System":"{made}""#);
        let since = Instant::now();
        while !std::fs::read_to_string(state.join("config.json")).is_ok_and(|kept| kept.contains(&saved)) {
            assert!(since.elapsed() < Duration::from_secs(30), "the system that the controller heard of is not saved");
            std::thread::sleep(Duration::from_millis(20));
        }
        drop((gateway, controller));
        let (_, after) = said.split_once("FirmwareUpdated").expect("it says so");
        (after.contains("true"), after.contains("false"))
    };
    let (yes, no) = ((true, false), (false, true));
    assert_eq!(boot("100"), no, "the first start of all");
    assert_eq!(boot("100"), no);
    assert_eq!(boot("200"), yes);
    assert_eq!(boot("200"), no, "it is said once");
    assert_eq!(boot("100"), yes, "back on the one from before");
}

/// The same gateway with the next image, which has other defaults.
#[test]
fn what_nobody_changed_follows_the_next_image() {
    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let state = state("defaults");
    std::fs::create_dir_all(&state).unwrap();
    let image = |code: &str, name: &str| {
        let single = format!(
            r#"{{"table": "Device.DeviceInfo.", "values": {{"ProvisioningCode": "{code}", "FriendlyName": "{name}"}}}}"#
        );
        std::fs::write(state.join("first.json"), format!("[{single}]")).unwrap();
        let gateway = start(&broker, &state);
        let mut controller = Controller::accept(&broker, "os::02D105-T1");
        controller.message();
        controller.message();
        (gateway, controller)
    };
    let code = "Device.DeviceInfo.ProvisioningCode";
    let (gateway, mut controller) = image("isp-1", "Router");
    assert_eq!((controller.read(code), controller.read(NAME)), ("isp-1".into(), "Router".into()));
    controller.set("FriendlyName", "Lounge");
    drop(gateway);
    let (_gateway, mut controller) = image("isp-2", "Box");
    assert_eq!((controller.read(code), controller.read(NAME)), ("isp-2".into(), "Lounge".into()));
}

/// A maker adds a manager, in another language, with nothing changed in ours. Beside it
/// are files that are wrong, and none of them stops the gateway.
#[test]
fn a_maker_brings_its_own_manager() {
    let maker = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/maker");
    let folder = state("maker-files");
    std::fs::create_dir_all(&folder).unwrap();
    let file = std::fs::read_to_string(maker.join("lights.json")).unwrap();
    std::fs::write(folder.join("lights.json"), file.replace('@', maker.to_str().unwrap())).unwrap();
    std::fs::write(folder.join("broken.json"), "{").unwrap();
    let greedy = r#"{"name": "greedy", "program": "/bin/true", "user": 201, "owns": ["Device."]}"#;
    std::fs::write(folder.join("greedy.json"), greedy).unwrap();
    std::fs::write(folder.join("missing.json"), r#"{"name": "missing", "program": "/no/such", "user": 202}"#).unwrap();

    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let state = state("maker");
    let gateway = start_with(&broker, &state, &folder);
    let mut controller = Controller::accept(&broker, "os::02D105-T1");
    controller.message();
    controller.message();
    let (colour, shows) = ("Device.DeviceInfo.X_02D105_Colour", "Device.DeviceInfo.X_02D105_Shows");
    let soon = Instant::now();
    while controller
        .ask(1, |w| {
            w.str(1, colour);
        })
        .windows(5)
        .all(|part| part != b"white")
    {
        assert!(soon.elapsed() < Duration::from_secs(5), "the maker's manager did not start");
        std::thread::sleep(Duration::from_millis(20));
    }
    controller.set("X_02D105_Colour", "green");
    assert_eq!((controller.read(colour), controller.read(shows)), ("green".into(), "green".into()));

    let refused = |answer: &[u8]| {
        let error = dig(answer, &[3]);
        let code = if let Some(Value::Fixed32(code)) = get(&fields(&error).unwrap(), 1) { code } else { 0 };
        (code, text(&error, &[2]))
    };
    let answer = controller.set("X_02D105_Colour", "purple");
    assert_eq!(refused(&answer).0, 7012);
    assert!(refused(&answer).1.contains("there is no purple light"), "{:?}", refused(&answer).1);
    let answer = controller.set("X_02D105_Colour", "slow");
    assert_eq!(refused(&answer).0, 7003, "it did not answer");
    assert_eq!(controller.read(colour), "green");
    controller.set("FriendlyName", "Lounge");
    assert_eq!(controller.read(NAME), "Lounge", "ours go on as before");

    // A controller subscribes to a table and an event that only the maker knows of.
    for (id, kind, about) in [
        ("came", "ObjectCreation", "Device.X_02D105_Lamps.Lamp."),
        ("went", "ObjectDeletion", "Device.X_02D105_Lamps.Lamp.*."),
        ("broke", "Event", "Device.X_02D105_Lamps.Broke!"),
        ("other", "ObjectCreation", "Device.LocalAgent.Controller."),
    ] {
        let row = [("ID", id), ("NotifType", kind), ("ReferenceList", about), ("Enable", "true")];
        let row = row.map(|(name, value)| (name, value.to_string())).to_vec();
        let answer = controller.add(&[("LocalAgent.Subscription.".to_string(), row)]);
        assert!(dig(&answer, &[3]).is_empty(), "{id}: {}", String::from_utf8_lossy(&answer));
    }
    // The subscription, and what it is about: field 3 is an event, 5 a new row and 6 one that is gone.
    let mut told = |colour: &str, count: usize| {
        controller.set("X_02D105_Colour", colour);
        let mut told = Vec::new();
        for _ in 0..count {
            let message = controller.message();
            let id = text(&message, &[1, 8, 1]);
            let row = [5, 6].map(|field| text(&message, &[1, 8, field, 1])).concat();
            told.push((id, row, String::from_utf8_lossy(&message).contains("disco")));
        }
        told
    };
    let lamp = "Device.X_02D105_Lamps.Lamp.4.".to_string();
    assert_eq!(told("party", 1), [("came".into(), lamp.clone(), true)]);
    assert_eq!(told("night", 2), [("broke".into(), String::new(), true), ("went".into(), lamp, false)]);
    controller.set("X_02D105_Colour", "green");

    // It has a command, which is answered at once, and again when it is done.
    let row =
        [("ID", "blinked"), ("NotifType", "OperationComplete"), ("ReferenceList", "Device.X_02D105_Lamps.Blink()")];
    let row = row.into_iter().chain([("Enable", "true")]).map(|(name, value)| (name, value.to_string())).collect();
    controller.add(&[("LocalAgent.Subscription.".to_string(), row)]);
    let blink = |controller: &mut Controller, times: &str| {
        controller.ask(7, |w| {
            w.str(1, "Device.X_02D105_Lamps.Blink()").str(2, times).bool(3, true).entry(4, "Times", times);
        })
    };
    let request = |answer: &[u8]| text(answer, &[2, 7, 1, 2]);
    assert_eq!(request(&blink(&mut controller, "3")), "Device.LocalAgent.Request.1");
    let done = controller.message();
    assert_eq!((text(&done, &[1, 8, 1]), text(&done, &[1, 8, 7, 3])), ("blinked".into(), "3".into()));
    assert!(String::from_utf8_lossy(&done).contains("Lamp.4.Times"), "what it gave");
    blink(&mut controller, "many");
    assert_eq!(text(&controller.message(), &[1, 8, 7, 5, 2]), "many is not a number");
    // While it runs there is a row for it. If what does it dies, that is told, and the row is gone.
    assert_eq!(request(&blink(&mut controller, "forever")), "Device.LocalAgent.Request.3");
    assert_eq!(controller.read("Device.LocalAgent.Request.3.Status"), "Active");
    kill(&gateway, "lights");
    assert!(text(&controller.message(), &[1, 8, 7, 5, 2]).contains("stopped before it was done"));
    assert_eq!(controller.read("Device.LocalAgent.Request.3.Status"), "");

    // It is held to the same as ours: killed, it comes back, and its setting was saved.
    kill(&gateway, "lights");
    drop(gateway);
    let _gateway = start_with(&broker, &state, &folder);
    let mut controller = Controller::accept(&broker, "os::02D105-T1");
    controller.message();
    controller.message();
    let soon = Instant::now();
    while controller
        .ask(1, |w| {
            w.str(1, shows);
        })
        .windows(5)
        .all(|part| part != b"green")
    {
        assert!(soon.elapsed() < Duration::from_secs(5), "its setting was not kept");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn apps_install_update_persist_and_uninstall() {
    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let state = state("apps");
    let apps_dir = state.join("apps");
    std::fs::create_dir_all(&apps_dir).unwrap();
    let one_v1 = b"portal-v1";
    let one_v2 = b"portal-v2";
    let two_v1 = b"probe-v1";
    let two_v2 = b"probe-v2";
    let d1 = dot1os_apps::sha256_hex(one_v1);
    let d1_v2 = dot1os_apps::sha256_hex(one_v2);
    let d2 = dot1os_apps::sha256_hex(two_v1);
    let d2_v2 = dot1os_apps::sha256_hex(two_v2);
    let tampered_digest = "b".repeat(64);
    std::fs::write(apps_dir.join(&d1), one_v1).unwrap();
    std::fs::write(apps_dir.join(&d1_v2), one_v2).unwrap();
    std::fs::write(apps_dir.join(&d2), two_v1).unwrap();
    std::fs::write(apps_dir.join(&d2_v2), two_v2).unwrap();
    std::fs::write(apps_dir.join(&tampered_digest), b"corrupted").unwrap();

    let authority = state.join("authority.pem");
    std::fs::write(&authority, controller::authority().pem()).unwrap();
    let spawn = || {
        Gateway(
            command("mqtts://", &broker, &state, Path::new("/nowhere"), &authority)
                .env("DOT1OS_APPS", &apps_dir)
                .spawn()
                .unwrap(),
        )
    };
    let gateway = spawn();
    let mut controller = Controller::accept(&broker, "os::02D105-T1");
    controller.message();
    controller.message();

    let soon = Instant::now();
    while controller.read("Device.SoftwareModules.ExecEnv.1.Status") != "Up" {
        assert!(soon.elapsed() < Duration::from_secs(5), "apps manager did not publish ExecEnv.1");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(controller.read("Device.SoftwareModules.ExecEnv.1.X_ISPX-CO_Allowed"), "");

    for (id, kind, about) in [
        ("du-done", "OperationComplete", "Device.SoftwareModules.InstallDU()"),
        ("du-upd", "OperationComplete", "Device.SoftwareModules.DeploymentUnit.*.Update()"),
        ("du-del", "OperationComplete", "Device.SoftwareModules.DeploymentUnit.*.Uninstall()"),
        ("du-state", "Event", "Device.SoftwareModules.DUStateChange!"),
    ] {
        let row = [("ID", id), ("NotifType", kind), ("ReferenceList", about), ("Enable", "true")]
            .map(|(k, v)| (k, v.to_string()))
            .to_vec();
        let ans = controller.add(&[("LocalAgent.Subscription.".to_string(), row)]);
        assert!(dig(&ans, &[3]).is_empty(), "{id}: {}", String::from_utf8_lossy(&ans));
    }

    let operate = |controller: &mut Controller, cmd: &str, key: &str, args: &[(&str, &str)]| {
        controller.ask(7, |w| {
            w.str(1, cmd).str(2, key).bool(3, true);
            for (k, v) in args {
                w.entry(4, k, v);
            }
        })
    };
    let expect_pair = |controller: &mut Controller, want_op: &str| -> (Vec<u8>, Vec<u8>) {
        let mut op_msg = None;
        let mut state_msg = None;
        for _ in 0..8 {
            let msg = controller.message();
            match text(&msg, &[1, 8, 1]).as_str() {
                id if id == want_op => op_msg = Some(msg),
                "du-state" => state_msg = Some(msg),
                _ => {}
            }
            if let (Some(op), Some(st)) = (&op_msg, &state_msg) {
                return (op.clone(), st.clone());
            }
        }
        panic!("did not receive both {want_op} and du-state notifications");
    };

    // Refusals: tag only, missing digest, tampered digest, missing role, disallowed Privileged.
    let wrong_digest = "0".repeat(64);
    let bad_url = format!("portal@sha256:{wrong_digest}");
    let tampered_url = format!("portal@sha256:{tampered_digest}");
    let url1_bare = format!("portal@sha256:{d1}");
    for (label, args, needle) in [
        ("tag", vec![("URL", "portal:1.0")], "tags alone"),
        ("digest", vec![("URL", bad_url.as_str())], "not found"),
        ("tampered", vec![("URL", tampered_url.as_str())], "digest mismatch"),
        ("role", vec![("URL", url1_bare.as_str()), ("RequiredRoles", "no-such-role")], "no-such-role"),
        ("priv", vec![("URL", url1_bare.as_str()), ("Privileged", "true")], "X_ISPX-CO_Allowed"),
    ] {
        let _ = operate(&mut controller, "Device.SoftwareModules.InstallDU()", label, &args);
        let (done, state_evt) = expect_pair(&mut controller, "du-done");
        let why = text(&done, &[1, 8, 7, 5, 2]);
        assert!(why.contains(needle), "{label}: expected {needle:?} in {why:?}");
        let evt = String::from_utf8_lossy(&state_evt);
        assert!(evt.contains("Failed") && evt.contains("Install"), "{label}: unexpected event {evt}");
    }

    // Install two apps.
    let url1 = format!("file://portal:1.0@sha256:{d1}");
    let url2 = format!("file://probe:1.0@sha256:{d2}");
    let _ = operate(
        &mut controller,
        "Device.SoftwareModules.InstallDU()",
        "inst1",
        &[("URL", &url1), ("RequiredRoles", "cpe-settings")],
    );
    let (done, state_evt) = expect_pair(&mut controller, "du-done");
    assert!(text(&done, &[1, 8, 7, 5, 2]).is_empty(), "install 1 failed: {}", text(&done, &[1, 8, 7, 5, 2]));
    let evt = String::from_utf8_lossy(&state_evt);
    assert!(evt.contains("Installed") && evt.contains("Install"), "install 1 event: {evt}");
    assert_eq!(controller.read("Device.SoftwareModules.DeploymentUnit.1.Status"), "Installed");
    assert_eq!(controller.read("Device.SoftwareModules.ExecutionUnit.1.Status"), "Idle");
    assert_eq!(controller.read("Device.SoftwareModules.DeploymentUnit.1.Version"), "1.0");

    let _ = operate(&mut controller, "Device.SoftwareModules.InstallDU()", "inst2", &[("URL", &url2)]);
    let (done, state_evt) = expect_pair(&mut controller, "du-done");
    assert!(text(&done, &[1, 8, 7, 5, 2]).is_empty(), "install 2 failed");
    let evt = String::from_utf8_lossy(&state_evt);
    assert!(evt.contains("Installed") && evt.contains("Install"), "install 2 event: {evt}");
    assert_eq!(controller.read("Device.SoftwareModules.DeploymentUnitNumberOfEntries"), "2");

    // Restart: both rows persist.
    drop(controller);
    drop(gateway);
    let _gateway = spawn();
    let mut controller = Controller::accept(&broker, "os::02D105-T1");
    controller.message();
    controller.message();
    let soon = Instant::now();
    while controller.read("Device.SoftwareModules.DeploymentUnit.2.Status") != "Installed" {
        assert!(soon.elapsed() < Duration::from_secs(5), "apps did not restore after restart");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(controller.read("Device.SoftwareModules.DeploymentUnit.1.Status"), "Installed");
    assert_eq!(controller.read("Device.SoftwareModules.DeploymentUnit.2.Status"), "Installed");

    // Re-subscribe after restart so we verify events on update, uninstall and duplicate-name install.
    for (id, kind, about) in [
        ("du-done", "OperationComplete", "Device.SoftwareModules.InstallDU()"),
        ("du-upd", "OperationComplete", "Device.SoftwareModules.DeploymentUnit.*.Update()"),
        ("du-del", "OperationComplete", "Device.SoftwareModules.DeploymentUnit.*.Uninstall()"),
        ("du-state", "Event", "Device.SoftwareModules.DUStateChange!"),
    ] {
        let row = [("ID", id), ("NotifType", kind), ("ReferenceList", about), ("Enable", "true")]
            .map(|(k, v)| (k, v.to_string()))
            .to_vec();
        let ans = controller.add(&[("LocalAgent.Subscription.".to_string(), row)]);
        let _ = ans;
    }

    // Update app 1.
    let url1_v2 = format!("file://portal:2.0@sha256:{d1_v2}");
    let _ = operate(&mut controller, "Device.SoftwareModules.DeploymentUnit.1.Update()", "upd1", &[("URL", &url1_v2)]);
    let (done, state_evt) = expect_pair(&mut controller, "du-upd");
    assert!(text(&done, &[1, 8, 7, 5, 2]).is_empty(), "update 1 failed: {}", text(&done, &[1, 8, 7, 5, 2]));
    let evt = String::from_utf8_lossy(&state_evt);
    assert!(evt.contains("Installed") && evt.contains("Update"), "update 1 event: {evt}");
    assert_eq!(controller.read("Device.SoftwareModules.DeploymentUnit.1.Version"), "2.0");

    // Uninstall app 1; app 2 stays intact.
    let _ = operate(&mut controller, "Device.SoftwareModules.DeploymentUnit.1.Uninstall()", "del1", &[]);
    let (done, state_evt) = expect_pair(&mut controller, "du-del");
    assert!(text(&done, &[1, 8, 7, 5, 2]).is_empty(), "uninstall 1 failed");
    let evt = String::from_utf8_lossy(&state_evt);
    assert!(evt.contains("Uninstalled") && evt.contains("Uninstall"), "uninstall 1 event: {evt}");
    assert_eq!(controller.read("Device.SoftwareModules.DeploymentUnit.1.Status"), "");
    assert_eq!(controller.read("Device.SoftwareModules.ExecutionUnit.1.Status"), "");
    assert_eq!(controller.read("Device.SoftwareModules.DeploymentUnit.2.Status"), "Installed");
    assert_eq!(controller.read("Device.SoftwareModules.DeploymentUnitNumberOfEntries"), "1");

    // Install another app with the same short name ("probe") while app 2 exists.
    // Row 1 was deleted, so core assigns row 3 and apps gives it a unique alias.
    let url2_v2 = format!("file://probe:2.0@sha256:{d2_v2}");
    let _ = operate(&mut controller, "Device.SoftwareModules.InstallDU()", "inst3", &[("URL", &url2_v2)]);
    let (done, state_evt) = expect_pair(&mut controller, "du-done");
    assert!(text(&done, &[1, 8, 7, 5, 2]).is_empty(), "install 3 failed: {}", text(&done, &[1, 8, 7, 5, 2]));
    let evt = String::from_utf8_lossy(&state_evt);
    assert!(evt.contains("Installed") && evt.contains("Install"), "install 3 event: {evt}");
    assert_eq!(controller.read("Device.SoftwareModules.DeploymentUnit.1.Status"), "");
    assert_eq!(controller.read("Device.SoftwareModules.DeploymentUnit.2.Status"), "Installed");
    assert_eq!(controller.read("Device.SoftwareModules.DeploymentUnit.3.Status"), "Installed");
    assert!(controller.read("Device.SoftwareModules.DeploymentUnit.3.Alias").starts_with("probe-"));
    assert_eq!(controller.read("Device.SoftwareModules.DeploymentUnitNumberOfEntries"), "2");
}
