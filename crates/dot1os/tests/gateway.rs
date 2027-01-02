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
        let status = read("status");
        status.contains(&parent) && !status.contains("State:\tZ") && read("cmdline").ends_with(&format!("\0{name}\0"))
    })
}

fn wait_manager(gateway: &Gateway, name: &str, after: Option<u32>) -> u32 {
    let soon = Instant::now();
    loop {
        if let Some(pid) = manager(gateway, name)
            && Some(pid) != after
        {
            return pid;
        }
        assert!(soon.elapsed() < Duration::from_secs(5), "manager {name} was not running within 5s (after={after:?})");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn kill(gateway: &Gateway, name: &str) -> u32 {
    let pid = wait_manager(gateway, name, None);
    assert!(Command::new("kill").args(["-9", &pid.to_string()]).status().unwrap().success());
    pid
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
    let wait = Instant::now();
    let cpu = loop {
        let val = controller.read("Device.DeviceInfo.ProcessStatus.CPUUsage");
        if !val.is_empty() {
            break val;
        }
        assert!(wait.elapsed() < Duration::from_secs(5), "device did not publish CPUUsage");
        std::thread::sleep(Duration::from_millis(20));
    };
    let cpu_val: u32 = cpu.parse().unwrap_or_else(|_| panic!("expected CPUUsage 0..=100, got {cpu:?}"));
    assert!(cpu_val <= 100, "CPUUsage out of range: {cpu_val}");
    let sensors = controller.read("Device.DeviceInfo.TemperatureStatus.TemperatureSensorNumberOfEntries");
    sensors.parse::<u32>().unwrap_or_else(|_| panic!("expected sensor count, got {sensors:?}"));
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
    let first = kill(&gateway, "lights");
    assert!(text(&controller.message(), &[1, 8, 7, 5, 2]).contains("stopped before it was done"));
    assert_eq!(controller.read("Device.LocalAgent.Request.3.Status"), "");

    // It is held to the same as ours: killed, it comes back, and its setting was saved.
    let restarted = wait_manager(&gateway, "lights", Some(first));
    assert_ne!(restarted, first);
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
    // Place local test fixtures after startup GC so they are available for InstallDU/Update.
    std::fs::write(apps_dir.join(&d1), one_v1).unwrap();
    std::fs::write(apps_dir.join(&d1_v2), one_v2).unwrap();
    std::fs::write(apps_dir.join(&d2), two_v1).unwrap();
    std::fs::write(apps_dir.join(&d2_v2), two_v2).unwrap();
    std::fs::write(apps_dir.join(&tampered_digest), b"corrupted").unwrap();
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

    // Refusals: tag only, missing digest, tampered digest, missing role, disallowed Privileged, disallowed HostObject.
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
        (
            "hostobj",
            vec![("URL", url1_bare.as_str()), ("HostObject.1.Source", "/etc"), ("HostObject.1.Destination", "/host")],
            "HostObject",
        ),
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
    while controller.read("Device.SoftwareModules.ExecEnv.1.Status") != "Up"
        || controller.read("Device.SoftwareModules.DeploymentUnit.2.Status") != "Installed"
    {
        assert!(soon.elapsed() < Duration::from_secs(5), "apps did not restore after restart");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(controller.read("Device.SoftwareModules.DeploymentUnit.1.Status"), "Installed");
    assert_eq!(controller.read("Device.SoftwareModules.DeploymentUnit.2.Status"), "Installed");
    // Startup GC removes unreferenced blobs; place the next local fixtures before Update/InstallDU.
    std::fs::write(apps_dir.join(&d1_v2), one_v2).unwrap();
    std::fs::write(apps_dir.join(&d2_v2), two_v2).unwrap();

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
    std::fs::write(apps_dir.join(&d2_v2), two_v2).unwrap();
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

#[test]
fn apps_fetch_from_registry_reconcile_and_gc() {
    use std::io::{Read, Write};
    use std::sync::{Arc, Mutex};

    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let state = state("apps-reg");
    let apps_dir = state.join("apps");
    std::fs::create_dir_all(&apps_dir).unwrap();
    let authority = state.join("authority.pem");
    std::fs::write(&authority, controller::authority().pem()).unwrap();

    // Build a two-architecture OCI index plus fault fixtures.
    let cfg = br#"{"architecture":"amd64","os":"linux"}"#.to_vec();
    let cfg_d = dot1os_apps::sha256_hex(&cfg);
    let layer = b"portal-oci-layer-bytes".to_vec();
    let layer_d = dot1os_apps::sha256_hex(&layer);
    let m64 = format!(
        r#"{{"schemaVersion":2,"config":{{"digest":"sha256:{cfg_d}"}},"layers":[{{"digest":"sha256:{layer_d}"}}]}}"#
    )
    .into_bytes();
    let m64_d = dot1os_apps::sha256_hex(&m64);
    let marm = format!(
        r#"{{"schemaVersion":2,"config":{{"digest":"sha256:{cfg_d}"}},"layers":[{{"digest":"sha256:{layer_d}"}}]}}"#
    )
    .into_bytes();
    let marm_d = dot1os_apps::sha256_hex(&marm);
    let index = format!(
        r#"{{"schemaVersion":2,"manifests":[{{"digest":"sha256:{m64_d}","platform":{{"os":"linux","architecture":"amd64"}}}},{{"digest":"sha256:{marm_d}","platform":{{"os":"linux","architecture":"arm","variant":"v7"}}}}]}}"#
    )
    .into_bytes();
    let index_d = dot1os_apps::sha256_hex(&index);

    let bad_layer_d = "1".repeat(64);
    let bad_manifest = format!(
        r#"{{"schemaVersion":2,"config":{{"digest":"sha256:{cfg_d}"}},"layers":[{{"digest":"sha256:{bad_layer_d}"}}]}}"#
    )
    .into_bytes();
    let bad_manifest_d = dot1os_apps::sha256_hex(&bad_manifest);

    let cut_layer_d = "2".repeat(64);
    let cut_manifest = format!(
        r#"{{"schemaVersion":2,"config":{{"digest":"sha256:{cfg_d}"}},"layers":[{{"digest":"sha256:{cut_layer_d}"}}]}}"#
    )
    .into_bytes();
    let cut_manifest_d = dot1os_apps::sha256_hex(&cut_manifest);

    let hits = Arc::new(Mutex::new(0u32));
    let hits_bg = Arc::clone(&hits);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let reg_port = listener.local_addr().unwrap().port();
    let paper = controller::authority().paper(&["127.0.0.1"]);

    let index_c = index.clone();
    let m64_c = m64.clone();
    let cfg_c = cfg.clone();
    let layer_c = layer.clone();
    let index_dc = index_d.clone();
    let m64_dc = m64_d.clone();
    let cfg_dc = cfg_d.clone();
    let layer_dc = layer_d.clone();
    let bad_m_c = bad_manifest.clone();
    let bad_m_dc = bad_manifest_d.clone();
    let bad_l_dc = bad_layer_d.clone();
    let cut_m_c = cut_manifest.clone();
    let cut_m_dc = cut_manifest_d.clone();
    let cut_l_dc = cut_layer_d.clone();
    std::thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let paper = paper.clone();
            let hits_c = Arc::clone(&hits_bg);
            let index_c = index_c.clone();
            let m64_c = m64_c.clone();
            let cfg_c = cfg_c.clone();
            let layer_c = layer_c.clone();
            let index_dc = index_dc.clone();
            let m64_dc = m64_dc.clone();
            let cfg_dc = cfg_dc.clone();
            let layer_dc = layer_dc.clone();
            let bad_m_c = bad_m_c.clone();
            let bad_m_dc = bad_m_dc.clone();
            let bad_l_dc = bad_l_dc.clone();
            let cut_m_c = cut_m_c.clone();
            let cut_m_dc = cut_m_dc.clone();
            let cut_l_dc = cut_l_dc.clone();
            std::thread::spawn(move || {
                let Ok(mut link) = paper.accept(conn) else { return };
                let mut buf = [0u8; 4096];
                let Ok(n) = link.read(&mut buf) else { return };
                if n == 0 {
                    return;
                }
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("/");
                let resp = |status: &str, ctype: &str, body: &[u8]| {
                    let mut out = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    )
                    .into_bytes();
                    out.extend_from_slice(body);
                    out
                };
                if path.starts_with("/token") {
                    let _ = link.write_all(&resp("200 OK", "application/json", br#"{"token":"lab-tok"}"#));
                    return;
                }
                if !req.contains("Authorization: Bearer lab-tok") {
                    let challenge = format!(
                        "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Bearer realm=\"https://127.0.0.1:{reg_port}/token\",service=\"reg\",scope=\"repository:demo/portal:pull\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                    let _ = link.write_all(challenge.as_bytes());
                    return;
                }
                *hits_c.lock().unwrap() += 1;
                let out = if path.ends_with(&index_dc) {
                    resp("200 OK", "application/vnd.oci.image.index.v1+json", &index_c)
                } else if path.ends_with(&m64_dc) {
                    resp("200 OK", "application/vnd.oci.image.manifest.v1+json", &m64_c)
                } else if path.ends_with(&cfg_dc) {
                    resp("200 OK", "application/octet-stream", &cfg_c)
                } else if path.ends_with(&layer_dc) {
                    resp("200 OK", "application/octet-stream", &layer_c)
                } else if path.ends_with(&bad_m_dc) {
                    resp("200 OK", "application/vnd.oci.image.manifest.v1+json", &bad_m_c)
                } else if path.ends_with(&bad_l_dc) {
                    resp("200 OK", "application/octet-stream", b"wrong-bytes")
                } else if path.ends_with(&cut_m_dc) {
                    resp("200 OK", "application/vnd.oci.image.manifest.v1+json", &cut_m_c)
                } else if path.ends_with(&cut_l_dc) {
                    b"HTTP/1.1 200 OK\r\nContent-Length: 500\r\nConnection: close\r\n\r\nshort".to_vec()
                } else {
                    resp("404 Not Found", "text/plain", b"not found")
                };
                let _ = link.write_all(&out);
                let _ = link.flush();
            });
        }
    });

    let spawn = || {
        Gateway(
            command("mqtts://", &broker, &state, Path::new("/nowhere"), &authority)
                .env("DOT1OS_APPS", &apps_dir)
                .env("DOT1OS_USP_AUTHORITY", &authority)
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
        assert!(soon.elapsed() < Duration::from_secs(5), "apps manager did not start");
        std::thread::sleep(Duration::from_millis(20));
    }

    for (id, kind, about) in [
        ("du-done", "OperationComplete", "Device.SoftwareModules.InstallDU()"),
        ("du-state", "Event", "Device.SoftwareModules.DUStateChange!"),
    ] {
        let row = [("ID", id), ("NotifType", kind), ("ReferenceList", about), ("Enable", "true")]
            .map(|(k, v)| (k, v.to_string()))
            .to_vec();
        let ans = controller.add(&[("LocalAgent.Subscription.".to_string(), row)]);
        assert!(dig(&ans, &[3]).is_empty(), "{id}: {}", String::from_utf8_lossy(&ans));
    }
    let operate = |controller: &mut Controller, key: &str, url: &str| {
        controller.ask(7, |w| {
            w.str(1, "Device.SoftwareModules.InstallDU()").str(2, key).bool(3, true).entry(4, "URL", url);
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
        panic!("did not receive both {want_op} and du-state");
    };

    // Bad digest layer refused and not kept.
    let bad_url = format!("docker://127.0.0.1:{reg_port}/demo/portal:bad@sha256:{bad_manifest_d}");
    operate(&mut controller, "bad", &bad_url);
    let (done, _) = expect_pair(&mut controller, "du-done");
    assert!(text(&done, &[1, 8, 7, 5, 2]).contains("digest mismatch"));
    assert!(!apps_dir.join(&bad_layer_d).exists());

    // Mid-stream cut-off fails cleanly and gateway stays responsive.
    let cut_url = format!("docker://127.0.0.1:{reg_port}/demo/portal:cut@sha256:{cut_manifest_d}");
    operate(&mut controller, "cut", &cut_url);
    let (done, _) = expect_pair(&mut controller, "du-done");
    let cut_err = text(&done, &[1, 8, 7, 5, 2]);
    assert!(cut_err.contains("cut short") || cut_err.contains("unexpected EOF"), "unexpected cut error: {cut_err:?}");
    assert!(!apps_dir.join(&cut_layer_d).exists());

    // Unreachable registry fails cleanly.
    let dead_port = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let dead_url = format!("docker://127.0.0.1:{dead_port}/demo/portal:dead@sha256:{index_d}");
    operate(&mut controller, "dead", &dead_url);
    let (done, _) = expect_pair(&mut controller, "du-done");
    assert!(!text(&done, &[1, 8, 7, 5, 2]).is_empty());

    // Valid two-arch image installs from registry with bearer token.
    let ok_url = format!("docker://127.0.0.1:{reg_port}/demo/portal:1.0@sha256:{index_d}");
    operate(&mut controller, "ok", &ok_url);
    let (done, state_evt) = expect_pair(&mut controller, "du-done");
    assert!(text(&done, &[1, 8, 7, 5, 2]).is_empty(), "install failed: {}", text(&done, &[1, 8, 7, 5, 2]));
    let evt = String::from_utf8_lossy(&state_evt);
    assert!(evt.contains("Installed") && evt.contains("Install"), "event: {evt}");
    assert_eq!(controller.read("Device.SoftwareModules.DeploymentUnit.1.Status"), "Installed");
    assert_eq!(controller.read("Device.SoftwareModules.DeploymentUnit.1.Version"), "1.0");
    for d in [&index_d, &m64_d, &cfg_d, &layer_d] {
        assert!(apps_dir.join(d).is_file(), "missing blob {d}");
    }

    // Delete layer, corrupt config, plant stale blob, restart: reconcile re-fetches and GC cleans up.
    std::fs::remove_file(apps_dir.join(&layer_d)).unwrap();
    std::fs::write(apps_dir.join(&cfg_d), b"corrupted").unwrap();
    let stale_d = "f".repeat(64);
    std::fs::write(apps_dir.join(&stale_d), b"stale").unwrap();
    let hits_before = *hits.lock().unwrap();

    drop(controller);
    drop(gateway);
    let _gateway = spawn();
    let mut controller = Controller::accept(&broker, "os::02D105-T1");
    controller.message();
    controller.message();
    let soon = Instant::now();
    while controller.read("Device.SoftwareModules.ExecEnv.1.Status") != "Up"
        || controller.read("Device.SoftwareModules.DeploymentUnit.1.Status") != "Installed"
        || controller.read("Device.SoftwareModules.DeploymentUnit.1.Resolved") != "true"
        || !apps_dir.join(&layer_d).is_file()
        || std::fs::read(apps_dir.join(&cfg_d)).ok().as_deref() != Some(cfg.as_slice())
        || apps_dir.join(&stale_d).exists()
    {
        assert!(soon.elapsed() < Duration::from_secs(5), "startup reconcile/GC did not complete");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(*hits.lock().unwrap() > hits_before);
    assert_eq!(controller.read("Device.SoftwareModules.DeploymentUnit.1.Status"), "Installed");
    assert_eq!(controller.read("Device.SoftwareModules.DeploymentUnit.1.Resolved"), "true");
    assert!(!apps_dir.join(&stale_d).exists());
}

#[test]
fn apps_broker_enforces_roles_budgets_revert_and_rollback() {
    use dot1os_management::usp::{pb::Writer, uds};
    use std::os::unix::net::UnixStream;

    fn uds_connect(sock: &Path, endpoint: &str) -> UnixStream {
        let mut s = UnixStream::connect(sock).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        s.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
        uds::send(&mut s, &[(uds::HANDSHAKE, endpoint.as_bytes())]).unwrap();
        let tlvs = uds::recv(&mut s).unwrap();
        assert!(tlvs.iter().any(|(t, _)| *t == uds::HANDSHAKE), "missing broker handshake");
        s
    }

    fn uds_req(
        s: &mut UnixStream,
        from: &str,
        to: &str,
        id: &str,
        kind: u64,
        build: impl FnOnce(&mut Writer),
    ) -> Vec<u8> {
        let mut msg = Writer::default();
        msg.msg(1, |w| {
            w.str(1, id).uint(2, kind);
        });
        msg.msg(2, |w| {
            w.msg(1, |w| {
                w.msg(kind as u32, build);
            });
        });
        let mut rec = Writer::default();
        rec.str(1, "1.3").str(2, to).str(3, from).msg(7, |w| {
            w.bytes(2, &msg.buf);
        });
        uds::send(s, &[(uds::RECORD, &rec.buf)]).unwrap();
        loop {
            let tlvs = uds::recv(s).unwrap();
            for (t, v) in tlvs {
                if t == uds::RECORD && String::from_utf8_lossy(&v).contains(id) {
                    return v;
                }
            }
        }
    }

    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let state = state("apps-broker");
    let apps_dir = state.join("apps");
    std::fs::create_dir_all(&apps_dir).unwrap();
    let blob = b"fake-local-app";
    let d1 = dot1os_apps::sha256_hex(blob);
    let blob2 = b"fake-local-app-2";
    let d2 = dot1os_apps::sha256_hex(blob2);

    let authority = state.join("authority.pem");
    std::fs::write(&authority, controller::authority().pem()).unwrap();
    let mut gateway = Gateway(
        command("mqtts://", &broker, &state, Path::new("/nowhere"), &authority)
            .env("DOT1OS_APPS", &apps_dir)
            .env("DOT1OS_UNDO_SECONDS", "5")
            .spawn()
            .unwrap(),
    );
    let mut controller = Controller::accept(&broker, "os::02D105-T1");
    controller.message();
    controller.message();
    let soon = Instant::now();
    while controller.read("Device.SoftwareModules.ExecEnv.1.Status") != "Up" {
        assert!(soon.elapsed() < Duration::from_secs(5), "apps manager did not start");
        std::thread::sleep(Duration::from_millis(20));
    }

    // Save initial FriendlyName.
    controller.set("FriendlyName", "orig-name");
    assert_eq!(controller.read("Device.DeviceInfo.FriendlyName"), "orig-name");

    // Create two roles: info-ro (read DeviceInfo only) and app-rw (rw FriendlyName + Subscription, InspectsHome).
    let ans = controller.add(&[
        (
            "LocalAgent.ControllerTrust.Role.".into(),
            vec![("Alias", "info-ro".into()), ("Name", "info-ro".into()), ("Enable", "true".into())],
        ),
        (
            "LocalAgent.ControllerTrust.Role.".into(),
            vec![
                ("Alias", "app-rw".into()),
                ("Name", "app-rw".into()),
                ("Enable", "true".into()),
                ("X_ISPX-CO_InspectsHome", "true".into()),
                ("X_ISPX-CO_Layer", "Provider".into()),
            ],
        ),
    ]);
    assert!(dig(&ans, &[3]).is_empty(), "add roles failed: {}", String::from_utf8_lossy(&ans));
    let ans = controller.add(&[
        (
            "LocalAgent.ControllerTrust.Role.[Alias==\"info-ro\"].Permission.".into(),
            vec![
                ("Alias", "p1".into()),
                ("Enable", "true".into()),
                ("Order", "1".into()),
                ("Targets", "Device.DeviceInfo.".into()),
                ("Param", "r---".into()),
                ("Obj", "r---".into()),
            ],
        ),
        (
            "LocalAgent.ControllerTrust.Role.[Alias==\"app-rw\"].Permission.".into(),
            vec![
                ("Alias", "p1".into()),
                ("Enable", "true".into()),
                ("Order", "1".into()),
                ("Targets", "Device.DeviceInfo.FriendlyName,Device.LocalAgent.Subscription.".into()),
                ("Param", "rwxn".into()),
                ("Obj", "rwxn".into()),
                ("InstantiatedObj", "rwxn".into()),
            ],
        ),
    ]);
    assert!(dig(&ans, &[3]).is_empty(), "add perms failed: {}", String::from_utf8_lossy(&ans));

    // Subscribe to InstallDU / Uninstall completion.
    for (id, kind, about) in [
        ("du-done", "OperationComplete", "Device.SoftwareModules.InstallDU()"),
        ("du-del", "OperationComplete", "Device.SoftwareModules.DeploymentUnit.*.Uninstall()"),
        ("du-state", "Event", "Device.SoftwareModules.DUStateChange!"),
    ] {
        let row = [("ID", id), ("NotifType", kind), ("ReferenceList", about), ("Enable", "true")]
            .map(|(k, v)| (k, v.to_string()))
            .to_vec();
        let _ = controller.add(&[("LocalAgent.Subscription.".to_string(), row)]);
    }
    let expect_op = |controller: &mut Controller, want: &str| {
        for _ in 0..10 {
            let msg = controller.message();
            if text(&msg, &[1, 8, 1]) == want {
                assert!(text(&msg, &[1, 8, 7, 5, 2]).is_empty(), "{want}: {}", text(&msg, &[1, 8, 7, 5, 2]));
                return;
            }
        }
        panic!("missing {want}");
    };

    // Install app1 (info-ro) and app2 (app-rw, marked InspectsHome).
    std::fs::write(apps_dir.join(&d1), blob).unwrap();
    std::fs::write(apps_dir.join(&d2), blob2).unwrap();
    let url1 = format!("file://one:1.0@sha256:{d1}");
    let url2 = format!("file://two:1.0@sha256:{d2}");
    controller.ask(7, |w| {
        w.str(1, "Device.SoftwareModules.InstallDU()")
            .str(2, "i1")
            .bool(3, true)
            .entry(4, "UUID", "u-one")
            .entry(4, "URL", &url1)
            .entry(4, "RequiredRoles", "info-ro");
    });
    expect_op(&mut controller, "du-done");
    controller.ask(7, |w| {
        w.str(1, "Device.SoftwareModules.InstallDU()")
            .str(2, "i2")
            .bool(3, true)
            .entry(4, "UUID", "u-two")
            .entry(4, "URL", &url2)
            .entry(4, "RequiredRoles", "app-rw");
    });
    expect_op(&mut controller, "du-done");

    // Verify marked app reporting on EU and ExecEnv.
    assert_eq!(controller.read("Device.SoftwareModules.ExecutionUnit.1.X_ISPX-CO_Marked"), "false");
    assert_eq!(controller.read("Device.SoftwareModules.ExecutionUnit.2.X_ISPX-CO_Marked"), "true");
    assert!(controller.read("Device.SoftwareModules.ExecutionUnit.2.X_ISPX-CO_MarkedReasons").contains("InspectsHome"));
    assert!(controller.read("Device.SoftwareModules.ExecEnv.1.X_ISPX-CO_MarkedApps").contains("ExecutionUnit.2"));

    // Wait for broker to create both per-app sockets.
    let sock1 = apps_dir.join(".broker/u-one/broker_agent_path");
    let sock2 = apps_dir.join(".broker/u-two/broker_agent_path");
    let soon = Instant::now();
    while !sock1.exists() || !sock2.exists() {
        assert!(soon.elapsed() < Duration::from_secs(5), "broker sockets did not appear");
        std::thread::sleep(Duration::from_millis(20));
    }

    // App 1 connects claiming app 2's identity: still bound to info-ro!
    let mut c1 = uds_connect(&sock1, "app::u-two");
    let r = uds_req(&mut c1, "app::u-two", "os::02D105-T1", "g1", 1, |w| {
        w.str(1, "Device.DeviceInfo.ModelName").str(1, "Device.LocalAgent.Subscription.");
    });
    let txt = String::from_utf8_lossy(&r);
    assert!(txt.contains("container"), "app1 should read ModelName: {txt}");
    assert!(txt.contains("not in the data model"), "app1 must not see unpermitted table: {txt}");

    // App 2 sets FriendlyName and adds a Subscription row; external controller sees both.
    let mut c2 = uds_connect(&sock2, "os::app2");
    let r = uds_req(&mut c2, "os::app2", "os::02D105-T1", "s1", 4, |w| {
        w.msg(2, |w| {
            w.str(1, "Device.DeviceInfo.").msg(2, |w| {
                w.str(1, "FriendlyName").str(2, "by-app2");
            });
        });
    });
    assert!(!String::from_utf8_lossy(&r).contains("not permitted"), "{}", String::from_utf8_lossy(&r));
    assert_eq!(controller.read("Device.DeviceInfo.FriendlyName"), "by-app2");

    let sub_before = controller.read("Device.LocalAgent.SubscriptionNumberOfEntries");
    let _ = uds_req(&mut c2, "os::app2", "os::02D105-T1", "a1", 5, |w| {
        w.msg(2, |w| {
            w.str(1, "Device.LocalAgent.Subscription.").msg(2, |w| {
                w.str(1, "Alias").str(2, "app2-sub");
            });
        });
    });
    let sub_after = controller.read("Device.LocalAgent.SubscriptionNumberOfEntries");
    assert_ne!(sub_before, sub_after, "app2 subscription row was not created");

    // App 1 floods beyond burst (40); hits 7003 while app 2 still succeeds immediately.
    let mut hit_limit = false;
    for i in 0..55 {
        let r = uds_req(&mut c1, "app::u-two", "os::02D105-T1", &format!("f{i}"), 1, |w| {
            w.str(1, "Device.DeviceInfo.ModelName");
        });
        if String::from_utf8_lossy(&r).contains("rate limit exceeded") {
            hit_limit = true;
            break;
        }
    }
    assert!(hit_limit, "flooding app should hit rate limit");
    let r2 = uds_req(&mut c2, "os::app2", "os::02D105-T1", "ok2", 1, |w| {
        w.str(1, "Device.DeviceInfo.FriendlyName");
    });
    assert!(String::from_utf8_lossy(&r2).contains("by-app2"), "app2 must stay unaffected");

    // Uninstall app 2: its Subscription row goes and FriendlyName reverts to orig-name.
    controller.ask(7, |w| {
        w.str(1, "Device.SoftwareModules.DeploymentUnit.2.Uninstall()").str(2, "d2").bool(3, true);
    });
    expect_op(&mut controller, "du-del");
    assert_eq!(controller.read("Device.LocalAgent.SubscriptionNumberOfEntries"), sub_before);
    assert_eq!(controller.read("Device.DeviceInfo.FriendlyName"), "orig-name");

    // Clean shutdown of app sockets on uninstall.
    let soon = Instant::now();
    while sock2.exists() {
        assert!(soon.elapsed() < Duration::from_secs(3), "app2 socket not removed on uninstall");
        std::thread::sleep(Duration::from_millis(20));
    }

    // Verify link-affecting change by an app is undone if the external controller does not answer.
    let ans = controller.add(&[(
        "LocalAgent.ControllerTrust.Role.".into(),
        vec![("Alias", "link-rw".into()), ("Name", "link-rw".into()), ("Enable", "true".into())],
    )]);
    assert!(dig(&ans, &[3]).is_empty());
    let ans = controller.add(&[(
        "LocalAgent.ControllerTrust.Role.[Alias==\"link-rw\"].Permission.".into(),
        vec![
            ("Alias", "p1".into()),
            ("Enable", "true".into()),
            ("Order", "1".into()),
            ("Targets", "Device.LocalAgent.Controller.1.".into()),
            ("Param", "rwxn".into()),
            ("Obj", "rwxn".into()),
        ],
    )]);
    assert!(dig(&ans, &[3]).is_empty());
    let blob3 = b"fake-local-app-3";
    let d3 = dot1os_apps::sha256_hex(blob3);
    std::fs::write(apps_dir.join(&d3), blob3).unwrap();
    let url3 = format!("file://three:1.0@sha256:{d3}");
    controller.ask(7, |w| {
        w.str(1, "Device.SoftwareModules.InstallDU()")
            .str(2, "i3")
            .bool(3, true)
            .entry(4, "UUID", "u-three")
            .entry(4, "URL", &url3)
            .entry(4, "RequiredRoles", "link-rw");
    });
    expect_op(&mut controller, "du-done");
    let sock3 = apps_dir.join(".broker/u-three/broker_agent_path");
    let soon = Instant::now();
    while !sock3.exists() {
        assert!(soon.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut c3 = uds_connect(&sock3, "os::app3");
    // Let the earlier Role addition trial be proven before testing the app's destructive change.
    std::thread::sleep(Duration::from_secs(4));
    let _ = uds_req(&mut c3, "os::app3", "os::02D105-T1", "cut1", 4, |w| {
        w.msg(2, |w| {
            w.str(1, "Device.LocalAgent.Controller.1.").msg(2, |w| {
                w.str(1, "Enable").str(2, "false");
            });
        });
    });
    // Drop the controller so nothing answers AreYouThere!; core rolls Controller.1.Enable back to true.
    drop(controller);
    let mut controller2 = Controller::accept_within(&broker, "os::02D105-T1", Duration::from_secs(15));
    assert_eq!(controller2.read("Device.LocalAgent.Controller.1.Enable"), "true");
    let _ = gateway.0.kill();
}

#[test]
fn apps_service_registers_serves_events_tables_and_cleans_up() {
    use dot1os_management::usp::{
        pb::{Writer, all, fields, get},
        uds,
    };
    use std::os::unix::net::UnixStream;
    use std::sync::{Arc, Mutex};

    fn uds_connect(sock: &Path, endpoint: &str) -> UnixStream {
        let mut s = UnixStream::connect(sock).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        s.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
        uds::send(&mut s, &[(uds::HANDSHAKE, endpoint.as_bytes())]).unwrap();
        let tlvs = uds::recv(&mut s).unwrap();
        assert!(tlvs.iter().any(|(t, _)| *t == uds::HANDSHAKE), "missing handshake");
        s
    }

    fn send_msg(s: &mut UnixStream, from: &str, to: &str, id: &str, ty: u64, body: impl FnOnce(&mut Writer)) {
        let mut msg = Writer::default();
        msg.msg(1, |h| {
            h.str(1, id).uint(2, ty);
        });
        msg.msg(2, body);
        let mut rec = Writer::default();
        rec.str(1, "1.3").str(2, to).str(3, from).msg(7, |n| {
            n.bytes(2, &msg.buf);
        });
        uds::send(s, &[(uds::RECORD, &rec.buf)]).unwrap();
    }

    fn recv_msg(s: &mut UnixStream) -> (String, u64, Vec<u8>) {
        loop {
            for (t, v) in uds::recv(s).unwrap() {
                if t != uds::RECORD {
                    continue;
                }
                let rec = fields(&v).unwrap();
                let nsc = fields(get(&rec, 7).unwrap().bytes()).unwrap();
                let msg = fields(get(&nsc, 2).unwrap().bytes()).unwrap();
                let hdr = fields(get(&msg, 1).unwrap().bytes()).unwrap();
                let id = get(&hdr, 1).unwrap().str().to_string();
                let ty = get(&hdr, 2).unwrap().uint();
                return (id, ty, v);
            }
        }
    }

    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let state = state("apps-service");
    let apps_dir = state.join("apps");
    std::fs::create_dir_all(&apps_dir).unwrap();
    let authority = state.join("authority.pem");
    std::fs::write(&authority, controller::authority().pem()).unwrap();
    let mut gateway = Gateway(
        command("mqtts://", &broker, &state, Path::new("/nowhere"), &authority)
            .env("DOT1OS_APPS", &apps_dir)
            .spawn()
            .unwrap(),
    );
    let mut controller = Controller::accept(&broker, "os::02D105-T1");
    controller.message();
    controller.message();
    let soon = Instant::now();
    while controller.read("Device.SoftwareModules.ExecEnv.1.Status") != "Up" {
        assert!(soon.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(20));
    }

    // Subscribe to OperationComplete for InstallDU() and Uninstall().
    let ans = controller.add(&[(
        "LocalAgent.Subscription.".into(),
        vec![
            ("ID", "du-done".into()),
            ("Enable", "true".into()),
            ("NotifType", "OperationComplete".into()),
            ("ReferenceList", "Device.SoftwareModules.InstallDU()".into()),
        ],
    )]);
    assert!(dig(&ans, &[3]).is_empty());
    let ans = controller.add(&[(
        "LocalAgent.Subscription.".into(),
        vec![
            ("ID", "du-del".into()),
            ("Enable", "true".into()),
            ("NotifType", "OperationComplete".into()),
            ("ReferenceList", "Device.SoftwareModules.DeploymentUnit.*.Uninstall()".into()),
        ],
    )]);
    assert!(dig(&ans, &[3]).is_empty());

    // Install two apps with distinct RegisterTrustPaths.
    let b1 = b"fake-svc-1";
    let d1 = dot1os_apps::sha256_hex(b1);
    std::fs::write(apps_dir.join(&d1), b1).unwrap();
    let b2 = b"fake-svc-2";
    let d2 = dot1os_apps::sha256_hex(b2);
    std::fs::write(apps_dir.join(&d2), b2).unwrap();

    let expect_op = |controller: &mut Controller, want: &str| {
        let soon = Instant::now();
        while soon.elapsed() < Duration::from_secs(5) {
            let msg = controller.message();
            if text(&msg, &[1, 8, 1]) == want {
                assert!(text(&msg, &[1, 8, 7, 5, 2]).is_empty(), "{want}: {}", text(&msg, &[1, 8, 7, 5, 2]));
                return;
            }
        }
        panic!("missing {want}");
    };
    for (key, uuid, d, trust) in
        [("i1", "svc-one", &d1, "Device.X_TEST_Svc."), ("i2", "svc-two", &d2, "Device.X_OTHER_Svc.")]
    {
        let url = format!("file://{uuid}:1.0@sha256:{d}");
        controller.ask(7, |w| {
            w.str(1, "Device.SoftwareModules.InstallDU()")
                .str(2, key)
                .bool(3, true)
                .entry(4, "UUID", uuid)
                .entry(4, "URL", &url)
                .entry(4, "RegisterTrustPaths", trust);
        });
        expect_op(&mut controller, "du-done");
    }

    let sock1 = apps_dir.join(".broker/svc-one/broker_controller_path");
    let sock2 = apps_dir.join(".broker/svc-two/broker_controller_path");
    let soon = Instant::now();
    while !sock1.exists() || !sock2.exists() {
        assert!(soon.elapsed() < Duration::from_secs(5), "service sockets did not appear");
        std::thread::sleep(Duration::from_millis(20));
    }

    // App 2 tries registering App 1's trusted path: refused with 7006.
    let mut s2 = uds_connect(&sock2, "os::svc2");
    send_msg(&mut s2, "os::svc2", "os::02D105-T1", "r-bad2", 19, |b| {
        b.msg(1, |r| {
            r.msg(10, |reg| {
                reg.msg(2, |p| {
                    p.str(1, "Device.X_TEST_Svc.");
                });
            });
        });
    });
    let (_, ty, raw) = recv_msg(&mut s2);
    assert_eq!(ty, 20);
    assert!(String::from_utf8_lossy(&raw).contains("RegisterTrustPaths"), "{}", String::from_utf8_lossy(&raw));

    // App 1 tries built-in path, another app's path, and its own trusted path.
    let mut s1 = uds_connect(&sock1, "os::svc1");
    send_msg(&mut s1, "os::svc1", "os::02D105-T1", "reg1", 19, |b| {
        b.msg(1, |r| {
            r.msg(10, |reg| {
                for p in ["Device.DeviceInfo.", "Device.X_OTHER_Svc.", "Device.X_TEST_Svc."] {
                    reg.msg(2, |rp| {
                        rp.str(1, p);
                    });
                }
            });
        });
    });
    let (_, ty, raw) = recv_msg(&mut s1);
    assert_eq!(ty, 20);
    let rec = fields(&raw).unwrap();
    let nsc = fields(get(&rec, 7).unwrap().bytes()).unwrap();
    let msg = fields(get(&nsc, 2).unwrap().bytes()).unwrap();
    let body = fields(get(&msg, 2).unwrap().bytes()).unwrap();
    let resp = fields(get(&body, 2).unwrap().bytes()).unwrap();
    let rr = fields(get(&resp, 10).unwrap().bytes()).unwrap();
    let statuses: Vec<bool> = all(&rr, 1)
        .map(|r| {
            let rf = fields(r.bytes()).unwrap();
            let st = fields(get(&rf, 2).unwrap().bytes()).unwrap();
            get(&st, 2).is_some()
        })
        .collect();
    assert_eq!(statuses, [false, false, true], "only trusted path should succeed");

    // Background thread impersonating the USP Service (answers GSDM, Sub sync, Get, Set, Add, Delete, emits Event).
    let interval = Arc::new(Mutex::new("10".to_string()));
    let items: Arc<Mutex<Vec<(u32, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let sub_id_out = Arc::new(Mutex::new(None::<String>));
    let sub_id_c = Arc::clone(&sub_id_out);
    let interval_c = Arc::clone(&interval);
    let items_c = Arc::clone(&items);
    let svc_thread = std::thread::spawn(move || {
        let mut next_item = 0u32;
        let mut next_sub = 0u32;
        let mut s = s1;
        while let Ok(tlvs) = uds::recv(&mut s) {
            let Some((_, v)) = tlvs.into_iter().find(|(t, _)| *t == uds::RECORD) else { continue };
            let rec = fields(&v).unwrap();
            let nsc = fields(get(&rec, 7).unwrap().bytes()).unwrap();
            let msg = fields(get(&nsc, 2).unwrap().bytes()).unwrap();
            let hdr = fields(get(&msg, 1).unwrap().bytes()).unwrap();
            let (id, ty, raw) = (get(&hdr, 1).unwrap().str().to_string(), get(&hdr, 2).unwrap().uint(), v);
            let rec = fields(&raw).unwrap();
            let nsc = fields(get(&rec, 7).unwrap().bytes()).unwrap();
            let msg = fields(get(&nsc, 2).unwrap().bytes()).unwrap();
            let body = fields(get(&msg, 2).unwrap().bytes()).unwrap();
            let Some(req) = get(&body, 1).and_then(|v| fields(v.bytes()).ok()) else { continue };
            match ty {
                12 => {
                    // GetSupportedDM
                    send_msg(&mut s, "os::svc1", "os::02D105-T1", &id, 13, |b| {
                        b.msg(2, |resp| {
                            resp.msg(2, |gsdm| {
                                gsdm.msg(1, |ror| {
                                    ror.str(1, "Device.X_TEST_Svc.")
                                        .str(4, "urn:test:svc")
                                        .msg(5, |so| {
                                            so.str(1, "Device.X_TEST_Svc.")
                                                .uint(2, 0)
                                                .bool(3, false)
                                                .msg(5, |ev| {
                                                    ev.str(1, "Sample!").str(2, "Val");
                                                })
                                                .msg(6, |p| {
                                                    p.str(1, "Interval").uint(2, 1).uint(3, 9);
                                                })
                                                .msg(6, |p| {
                                                    p.str(1, "Count").uint(2, 0).uint(3, 9);
                                                });
                                        })
                                        .msg(5, |so| {
                                            so.str(1, "Device.X_TEST_Svc.Item.{i}.")
                                                .uint(2, 1)
                                                .bool(3, true)
                                                .msg(6, |p| {
                                                    p.str(1, "Alias").uint(2, 1).uint(3, 8);
                                                })
                                                .msg(8, |uk| {
                                                    uk.str(1, "Alias");
                                                });
                                        })
                                        .msg(5, |so| {
                                            so.str(1, "Device.X_TEST_Svc.Log.{i}.").uint(2, 0).bool(3, true).msg(
                                                6,
                                                |p| {
                                                    p.str(1, "Text").uint(2, 0).uint(3, 8);
                                                },
                                            );
                                        });
                                });
                            });
                        });
                    });
                }
                1 => {
                    // Get
                    let g = fields(get(&req, 1).unwrap().bytes()).unwrap();
                    let req_path = get(&g, 1).unwrap().str().to_string();
                    let iv = interval_c.lock().unwrap().clone();
                    let its = items_c.lock().unwrap().clone();
                    send_msg(&mut s, "os::svc1", "os::02D105-T1", &id, 2, |b| {
                        b.msg(2, |resp| {
                            resp.msg(1, |gr| {
                                gr.msg(1, |rpr| {
                                    rpr.str(1, &req_path);
                                    if req_path.starts_with("Device.X_TEST_Svc.") {
                                        rpr.msg(4, |rp| {
                                            rp.str(1, "Device.X_TEST_Svc.")
                                                .entry(2, "Interval", &iv)
                                                .entry(2, "Count", "3");
                                        });
                                        for (n, alias) in &its {
                                            rpr.msg(4, |rp| {
                                                rp.str(1, &format!("Device.X_TEST_Svc.Item.{n}."))
                                                    .entry(2, "Alias", alias);
                                            });
                                        }
                                    }
                                });
                            });
                        });
                    });
                }
                14 => {
                    // GetInstances
                    let gi = fields(get(&req, 3).unwrap().bytes()).unwrap();
                    let req_path = get(&gi, 1).unwrap().str().to_string();
                    let its = items_c.lock().unwrap().clone();
                    send_msg(&mut s, "os::svc1", "os::02D105-T1", &id, 15, |b| {
                        b.msg(2, |resp| {
                            resp.msg(3, |gir| {
                                gir.msg(1, |rpr| {
                                    rpr.str(1, &req_path);
                                    for (n, alias) in &its {
                                        rpr.msg(4, |ci| {
                                            ci.str(1, &format!("Device.X_TEST_Svc.Item.{n}.")).entry(2, "Alias", alias);
                                        });
                                    }
                                });
                            });
                        });
                    });
                }
                4 => {
                    // Set
                    let sreq = fields(get(&req, 4).unwrap().bytes()).unwrap();
                    let uo = fields(get(&sreq, 2).unwrap().bytes()).unwrap();
                    let ps = fields(get(&uo, 2).unwrap().bytes()).unwrap();
                    let val = get(&ps, 2).unwrap().str().to_string();
                    if val == "0" {
                        send_msg(&mut s, "os::svc1", "os::02D105-T1", &id, 0, |b| {
                            b.msg(3, |e| {
                                e.fixed32(1, 7012).str(2, "invalid Interval");
                            });
                        });
                    } else {
                        *interval_c.lock().unwrap() = val.clone();
                        send_msg(&mut s, "os::svc1", "os::02D105-T1", &id, 5, |b| {
                            b.msg(2, |resp| {
                                resp.msg(4, |sr| {
                                    sr.msg(1, |uor| {
                                        uor.str(1, "Device.X_TEST_Svc.").msg(2, |st| {
                                            st.msg(2, |ok| {
                                                ok.msg(1, |uir| {
                                                    uir.str(1, "Device.X_TEST_Svc.").entry(3, "Interval", &val);
                                                });
                                            });
                                        });
                                    });
                                });
                            });
                        });
                    }
                }
                8 => {
                    // Add (either Broker subscription sync or Item row)
                    let add = fields(get(&req, 5).unwrap().bytes()).unwrap();
                    let co = fields(get(&add, 2).unwrap().bytes()).unwrap();
                    let table = get(&co, 1).unwrap().str().to_string();
                    let params: Vec<(String, String)> = all(&co, 2)
                        .map(|p| {
                            let pf = fields(p.bytes()).unwrap();
                            (get(&pf, 1).unwrap().str().to_string(), get(&pf, 2).unwrap().str().to_string())
                        })
                        .collect();
                    if table == "Device.LocalAgent.Subscription." {
                        next_sub += 1;
                        let sid = params.iter().find(|(k, _)| k == "ID").map(|(_, v)| v.clone()).unwrap_or_default();
                        let row = format!("Device.LocalAgent.Subscription.{next_sub}.");
                        send_msg(&mut s, "os::svc1", "os::02D105-T1", &id, 9, |b| {
                            b.msg(2, |resp| {
                                resp.msg(5, |ar| {
                                    ar.msg(1, |cor| {
                                        cor.str(1, &table).msg(2, |st| {
                                            st.msg(2, |ok| {
                                                ok.str(1, &row).entry(3, "ID", &sid);
                                            });
                                        });
                                    });
                                });
                            });
                        });
                        if params.iter().any(|(k, v)| k == "NotifType" && v == "Event") {
                            *sub_id_c.lock().unwrap() = Some(sid.clone());
                            // Emit Sample! event as soon as Controller subscribes.
                            send_msg(&mut s, "os::svc1", "os::02D105-T1", "ev-1", 3, |b| {
                                b.msg(1, |req| {
                                    req.msg(8, |n| {
                                        n.str(1, &sid).msg(3, |ev| {
                                            ev.str(1, "Device.X_TEST_Svc.").str(2, "Sample!").entry(3, "Val", "77");
                                        });
                                    });
                                });
                            });
                        }
                    } else {
                        next_item += 1;
                        let alias = params
                            .iter()
                            .find(|(k, _)| k == "Alias")
                            .map(|(_, v)| v.clone())
                            .unwrap_or_else(|| format!("cpe-{next_item}"));
                        items_c.lock().unwrap().push((next_item, alias.clone()));
                        let row = format!("Device.X_TEST_Svc.Item.{next_item}.");
                        send_msg(&mut s, "os::svc1", "os::02D105-T1", &id, 9, |b| {
                            b.msg(2, |resp| {
                                resp.msg(5, |ar| {
                                    ar.msg(1, |cor| {
                                        cor.str(1, &table).msg(2, |st| {
                                            st.msg(2, |ok| {
                                                ok.str(1, &row).entry(3, "Alias", &alias);
                                            });
                                        });
                                    });
                                });
                            });
                        });
                        send_msg(&mut s, "os::svc1", "os::02D105-T1", "oc-1", 3, |b| {
                            b.msg(1, |req| {
                                req.msg(8, |n| {
                                    n.str(1, "oc").msg(5, |c| {
                                        c.str(1, &row).entry(2, "Alias", &alias);
                                    });
                                });
                            });
                        });
                    }
                }
                10 => {
                    // Delete
                    let del = fields(get(&req, 6).unwrap().bytes()).unwrap();
                    let p = get(&del, 2).unwrap().str().to_string();
                    items_c.lock().unwrap().retain(|(n, _)| format!("Device.X_TEST_Svc.Item.{n}.") != p);
                    send_msg(&mut s, "os::svc1", "os::02D105-T1", &id, 11, |b| {
                        b.msg(2, |resp| {
                            resp.msg(6, |dr| {
                                dr.msg(1, |dor| {
                                    dor.str(1, &p).msg(2, |st| {
                                        st.msg(2, |ok| {
                                            ok.str(1, &p);
                                        });
                                    });
                                });
                            });
                        });
                    });
                    send_msg(&mut s, "os::svc1", "os::02D105-T1", "od-1", 3, |b| {
                        b.msg(1, |req| {
                            req.msg(8, |n| {
                                n.str(1, "od").msg(6, |d| {
                                    d.str(1, &p);
                                });
                            });
                        });
                    });
                }
                _ => {}
            }
        }
    });

    // Wait for GetSupportedDM + Register to complete.
    let soon = Instant::now();
    loop {
        assert!(soon.elapsed() < Duration::from_secs(5), "service never appeared in data model");
        let ans = controller.ask(2, |w| {
            w.str(1, "Device.X_TEST_Svc.").bool(3, true).bool(4, true).bool(5, true);
        });
        if String::from_utf8_lossy(&ans).contains("Sample!") {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    // Read live value.
    assert_eq!(controller.read("Device.X_TEST_Svc.Interval"), "10");

    // Set valid value and verify effect.
    let ans = controller.ask(4, |w| {
        w.msg(2, |w| {
            w.str(1, "Device.X_TEST_Svc.").msg(2, |w| {
                w.str(1, "Interval").str(2, "5");
            });
        });
    });
    assert!(String::from_utf8_lossy(&ans).contains("Interval"), "{}", String::from_utf8_lossy(&ans));
    assert_eq!(controller.read("Device.X_TEST_Svc.Interval"), "5");

    // Invalid value returns 7012.
    let ans = controller.ask(4, |w| {
        w.msg(2, |w| {
            w.str(1, "Device.X_TEST_Svc.").msg(2, |w| {
                w.str(1, "Interval").str(2, "0");
            });
        });
    });
    assert!(String::from_utf8_lossy(&ans).contains("invalid Interval"));

    // Read-only table Add is refused with 7008.
    let ans = controller.add(&[("X_TEST_Svc.Log.".into(), vec![])]);
    assert!(String::from_utf8_lossy(&ans).contains("not creatable"), "{}", String::from_utf8_lossy(&ans));

    // Creatable table Add, GetInstances, Delete.
    let ans = controller.add(&[("X_TEST_Svc.Item.".into(), vec![("Alias", "alpha".into())])]);
    assert!(String::from_utf8_lossy(&ans).contains("Device.X_TEST_Svc.Item.1."));
    let ans = controller.ask(3, |w| {
        w.str(1, "Device.X_TEST_Svc.");
    });
    assert!(String::from_utf8_lossy(&ans).contains("Device.X_TEST_Svc.Item.1."));
    let ans = controller.ask(6, |w| {
        w.str(2, "Device.X_TEST_Svc.Item.1.");
    });
    assert!(String::from_utf8_lossy(&ans).contains("Device.X_TEST_Svc.Item.1."));

    // Subscribe to Sample! and verify the event arrives from the Service.
    let ans = controller.add(&[(
        "LocalAgent.Subscription.".into(),
        vec![
            ("ID", "svc-ev".into()),
            ("Enable", "true".into()),
            ("NotifType", "Event".into()),
            ("ReferenceList", "Device.X_TEST_Svc.Sample!".into()),
        ],
    )]);
    assert!(dig(&ans, &[3]).is_empty());
    let soon = Instant::now();
    loop {
        assert!(soon.elapsed() < Duration::from_secs(5), "never received Sample! event");
        let msg = controller.message();
        let s = String::from_utf8_lossy(&msg);
        if s.contains("Sample!") && s.contains("77") {
            break;
        }
    }

    // Stop the service thread by shutting down via uninstall; objects must disappear.
    controller.ask(7, |w| {
        w.str(1, "Device.SoftwareModules.DeploymentUnit.1.Uninstall()").str(2, "d1").bool(3, true);
    });
    expect_op(&mut controller, "du-del");
    let soon = Instant::now();
    loop {
        assert!(soon.elapsed() < Duration::from_secs(5), "service objects did not disappear");
        let ans = controller.ask(1, |w| {
            w.str(1, "Device.X_TEST_Svc.");
        });
        if String::from_utf8_lossy(&ans).contains("not in the data model") {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    drop(svc_thread);
    let _ = gateway.0.kill();
}

#[test]
fn apps_application_data_persists_across_restart_and_update() {
    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let state = state("apps-data");
    let apps_dir = state.join("apps");
    std::fs::create_dir_all(&apps_dir).unwrap();
    let b1 = b"fake-data-app-v1";
    let d1 = dot1os_apps::sha256_hex(b1);
    let b2 = b"fake-data-app-v2";
    let d2 = dot1os_apps::sha256_hex(b2);
    let authority = state.join("authority.pem");
    std::fs::write(&authority, controller::authority().pem()).unwrap();

    let expect_op = |controller: &mut Controller, want: &str| {
        for _ in 0..10 {
            let msg = controller.message();
            if text(&msg, &[1, 8, 1]) == want {
                assert!(text(&msg, &[1, 8, 7, 5, 2]).is_empty(), "{want}: {}", text(&msg, &[1, 8, 7, 5, 2]));
                return;
            }
        }
        panic!("missing {want}");
    };

    let start_gw = || {
        let gateway = Gateway(
            command("mqtts://", &broker, &state, Path::new("/nowhere"), &authority)
                .env("DOT1OS_APPS", &apps_dir)
                .spawn()
                .unwrap(),
        );
        let mut controller = Controller::accept(&broker, "os::02D105-T1");
        controller.message();
        controller.message();
        let soon = Instant::now();
        while controller.read("Device.SoftwareModules.ExecEnv.1.Status") != "Up" {
            assert!(soon.elapsed() < Duration::from_secs(5), "apps manager did not start");
            std::thread::sleep(Duration::from_millis(20));
        }
        (gateway, controller)
    };

    let (mut gateway, mut controller) = start_gw();
    for (id, kind, about) in [
        ("du-done", "OperationComplete", "Device.SoftwareModules.InstallDU()"),
        ("du-upd", "OperationComplete", "Device.SoftwareModules.DeploymentUnit.*.Update()"),
        ("du-del", "OperationComplete", "Device.SoftwareModules.DeploymentUnit.*.Uninstall()"),
    ] {
        let row = [("ID", id), ("NotifType", kind), ("ReferenceList", about), ("Enable", "true")]
            .map(|(k, v)| (k, v.to_string()))
            .to_vec();
        let _ = controller.add(&[("LocalAgent.Subscription.".to_string(), row)]);
    }

    // Seed fixtures after startup GC.
    std::fs::write(apps_dir.join(&d1), b1).unwrap();
    std::fs::write(apps_dir.join(&d2), b2).unwrap();
    let url1 = format!("file://dataapp:1.0@sha256:{d1}");
    let url2 = format!("file://dataapp:2.0@sha256:{d2}");

    controller.ask(7, |w| {
        w.str(1, "Device.SoftwareModules.InstallDU()")
            .str(2, "i1")
            .bool(3, true)
            .entry(4, "UUID", "u-data")
            .entry(4, "URL", &url1)
            .entry(4, "ApplicationData.1.Name", "state")
            .entry(4, "ApplicationData.1.Capacity", "1")
            .entry(4, "ApplicationData.1.Retain", "Forever")
            .entry(4, "ApplicationData.1.AccessPath", "/data");
    });
    expect_op(&mut controller, "du-done");

    assert_eq!(controller.read("Device.SoftwareModules.ExecEnv.1.ApplicationData.1.Name"), "state");
    assert_eq!(controller.read("Device.SoftwareModules.ExecEnv.1.ApplicationData.1.AccessPath"), "/data");
    assert!(
        controller
            .read("Device.SoftwareModules.ExecutionUnit.1.ApplicationDataList")
            .contains("ExecEnv.1.ApplicationData.1")
    );
    assert!(controller.read("Device.SoftwareModules.ExecEnv.1.AvailableDiskSpace").parse::<i64>().unwrap() > 0);

    // Seed a saved archive in `.data/` (mimicking a saved container volume) and verify it survives
    // gateway restart and Update(RetainData=true).
    let data_file = apps_dir.join(".data/u-data-state.tar");
    std::fs::create_dir_all(data_file.parent().unwrap()).unwrap();
    std::fs::write(&data_file, b"saved-archive-marker").unwrap();

    drop(controller);
    let _ = gateway.0.kill();
    let _ = gateway.0.wait();

    let (mut gateway, mut controller) = start_gw();
    assert_eq!(controller.read("Device.SoftwareModules.ExecEnv.1.ApplicationData.1.Name"), "state");
    assert!(data_file.exists(), "saved archive must survive restart");

    // Update with RetainData=true keeps ApplicationData row and saved archive.
    std::fs::write(apps_dir.join(&d2), b2).unwrap();
    controller.ask(7, |w| {
        w.str(1, "Device.SoftwareModules.DeploymentUnit.1.Update()")
            .str(2, "u1")
            .bool(3, true)
            .entry(4, "URL", &url2)
            .entry(4, "RetainData", "true");
    });
    expect_op(&mut controller, "du-upd");
    assert_eq!(controller.read("Device.SoftwareModules.ExecEnv.1.ApplicationData.1.Name"), "state");
    assert_eq!(std::fs::read(&data_file).unwrap(), b"saved-archive-marker");

    // Uninstall with RetainData=false removes row and archive.
    controller.ask(7, |w| {
        w.str(1, "Device.SoftwareModules.DeploymentUnit.1.Uninstall()").str(2, "d1").bool(3, true).entry(
            4,
            "RetainData",
            "false",
        );
    });
    expect_op(&mut controller, "du-del");
    assert!(!data_file.exists(), "saved archive must be deleted on uninstall without RetainData");
    assert_eq!(
        controller.read("Device.SoftwareModules.ExecEnv.1.ApplicationDataNumberOfEntries"),
        "0",
        "name={}",
        controller.read("Device.SoftwareModules.ExecEnv.1.ApplicationData.1.Name")
    );
    let _ = gateway.0.kill();
}

#[test]
fn apps_flash_budget_stops_runaway_commits() {
    use dot1os_management::usp::pb::Writer;
    use dot1os_management::usp::uds;
    use std::os::unix::net::UnixStream;

    fn uds_connect(sock: &Path, endpoint: &str) -> UnixStream {
        let mut s = UnixStream::connect(sock).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        s.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
        uds::send(&mut s, &[(uds::HANDSHAKE, endpoint.as_bytes())]).unwrap();
        let tlvs = uds::recv(&mut s).unwrap();
        assert!(tlvs.iter().any(|(t, _)| *t == uds::HANDSHAKE), "missing broker handshake");
        s
    }

    fn uds_req(
        s: &mut UnixStream,
        from: &str,
        to: &str,
        id: &str,
        kind: u64,
        build: impl FnOnce(&mut Writer),
    ) -> Vec<u8> {
        let mut msg = Writer::default();
        msg.msg(1, |w| {
            w.str(1, id).uint(2, kind);
        });
        msg.msg(2, |w| {
            w.msg(1, |w| {
                w.msg(kind as u32, build);
            });
        });
        let mut rec = Writer::default();
        rec.str(1, "1.3").str(2, to).str(3, from).msg(7, |w| {
            w.bytes(2, &msg.buf);
        });
        uds::send(s, &[(uds::RECORD, &rec.buf)]).unwrap();
        loop {
            let tlvs = uds::recv(s).unwrap();
            for (t, v) in tlvs {
                if t == uds::RECORD && String::from_utf8_lossy(&v).contains(id) {
                    return v;
                }
            }
        }
    }

    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let state = state("apps-flash-budget");
    let apps_dir = state.join("apps");
    std::fs::create_dir_all(&apps_dir).unwrap();
    let blob = b"fake-writer-app";
    let d1 = dot1os_apps::sha256_hex(blob);
    let authority = state.join("authority.pem");
    std::fs::write(&authority, controller::authority().pem()).unwrap();

    let mut gateway = Gateway(
        command("mqtts://", &broker, &state, Path::new("/nowhere"), &authority)
            .env("DOT1OS_APPS", &apps_dir)
            .spawn()
            .unwrap(),
    );
    let mut controller = Controller::accept(&broker, "os::02D105-T1");
    controller.message();
    controller.message();
    let soon = Instant::now();
    while controller.read("Device.SoftwareModules.ExecEnv.1.Status") != "Up" {
        assert!(soon.elapsed() < Duration::from_secs(5), "apps manager did not start");
        std::thread::sleep(Duration::from_millis(20));
    }

    // Set a tight 4 KiB/day budget shared across apps.
    controller.set_in("Device.SoftwareModules.ExecEnv.1.", "X_ISPX-CO_DailyFlashBudgetKiB", "4");
    let soon = Instant::now();
    while controller.read("Device.SoftwareModules.ExecEnv.1.X_ISPX-CO_FlashDailyBudgetKiB") != "4" {
        assert!(soon.elapsed() < Duration::from_secs(5), "budget status did not update");
        std::thread::sleep(Duration::from_millis(20));
    }

    // Add write role for FriendlyName.
    let ans = controller.add(&[(
        "LocalAgent.ControllerTrust.Role.".into(),
        vec![("Alias", "writer".into()), ("Name", "writer".into()), ("Enable", "true".into())],
    )]);
    assert!(dig(&ans, &[3]).is_empty());
    let ans = controller.add(&[(
        "LocalAgent.ControllerTrust.Role.[Alias==\"writer\"].Permission.".into(),
        vec![
            ("Alias", "p1".into()),
            ("Enable", "true".into()),
            ("Order", "1".into()),
            ("Targets", "Device.DeviceInfo.FriendlyName".into()),
            ("Param", "rwxn".into()),
        ],
    )]);
    assert!(dig(&ans, &[3]).is_empty());

    let row = [
        ("ID", "du-done"),
        ("NotifType", "OperationComplete"),
        ("ReferenceList", "Device.SoftwareModules.InstallDU()"),
        ("Enable", "true"),
    ]
    .map(|(k, v)| (k, v.to_string()))
    .to_vec();
    let _ = controller.add(&[("LocalAgent.Subscription.".to_string(), row)]);

    std::fs::write(apps_dir.join(&d1), blob).unwrap();
    let url = format!("file://writer:1.0@sha256:{d1}");
    controller.ask(7, |w| {
        w.str(1, "Device.SoftwareModules.InstallDU()")
            .str(2, "i1")
            .bool(3, true)
            .entry(4, "UUID", "u-writer")
            .entry(4, "URL", &url)
            .entry(4, "RequiredRoles", "writer");
    });
    for _ in 0..10 {
        let msg = controller.message();
        if text(&msg, &[1, 8, 1]) == "du-done" {
            break;
        }
    }

    let sock = apps_dir.join(".broker/u-writer/broker_agent_path");
    let soon = Instant::now();
    while !sock.exists() {
        assert!(soon.elapsed() < Duration::from_secs(5), "broker socket did not appear");
        std::thread::sleep(Duration::from_millis(20));
    }

    // Commits exceed 4 KiB quickly because each commit serializes the full config JSON.
    let mut c = uds_connect(&sock, "os::writer");
    let mut hit_budget = false;
    for i in 0..10 {
        let r = uds_req(&mut c, "os::writer", "os::02D105-T1", &format!("w{i}"), 4, |w| {
            w.msg(2, |w| {
                w.str(1, "Device.DeviceInfo.").msg(2, |w| {
                    w.str(1, "FriendlyName").str(2, &format!("runaway-{i}"));
                });
            });
        });
        if String::from_utf8_lossy(&r).contains("budget") {
            hit_budget = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(hit_budget, "runaway committing app must hit daily flash budget");
    assert_eq!(controller.read("Device.SoftwareModules.ExecutionUnit.1.X_ISPX-CO_FlashBudgetExceeded"), "true");
    assert_eq!(controller.read("Device.SoftwareModules.ExecutionUnit.1.ExecutionFaultCode"), "FailureWhileActive");
    assert!(controller.read("Device.SoftwareModules.ExecutionUnit.1.ExecutionFaultMessage").contains("budget"));
    assert!(
        controller.read("Device.SoftwareModules.ExecEnv.1.X_ISPX-CO_FlashWrittenTodayKiB").parse::<u32>().unwrap() >= 4
    );

    // The provider's controller is unaffected and can still commit.
    controller.set("FriendlyName", "provider-ok");
    assert_eq!(controller.read("Device.DeviceInfo.FriendlyName"), "provider-ok");
    let _ = gateway.0.kill();
}

#[test]
fn diagnostics_and_redacted_in_memory_logs() {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::UdpSocket;
    use std::sync::{Arc, Mutex};

    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let state = state("diag");
    std::fs::create_dir_all(&state).unwrap();
    let secret = "Sup3rS3cretBrokerPw99";
    let mut gateway = with_a_login(&state, &[&broker], secret);
    let mut controller = Controller::accept(&broker, "os::02D105-T1");
    controller.message();
    controller.message();

    // Wait for diag manager to publish capabilities and initial VendorLogFile rows.
    let soon = Instant::now();
    while controller.read("Device.IP.Diagnostics.IPv4PingSupported") != "true" {
        assert!(soon.elapsed() < Duration::from_secs(5), "diag manager did not publish IP.Diagnostics");
        std::thread::sleep(Duration::from_millis(20));
    }

    // Trigger a repeated fault by killing usp-equivalent? Instead check logs directly:
    // the configured MQTT password must never appear in any VendorLogFile row.
    for i in 1..=10 {
        let name = controller.read(&format!("Device.DeviceInfo.VendorLogFile.{i}.Name"));
        if name.is_empty() {
            break;
        }
        let content = controller.read(&format!("Device.DeviceInfo.VendorLogFile.{i}.X_ISPX-CO_Content"));
        assert!(!content.contains(secret), "secret leaked into VendorLogFile.{i} ({name}): {content}");
    }

    // Local DNS responder answering web.test A/AAAA.
    let dns_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
    let dns_addr = dns_sock.local_addr().unwrap();
    let dns_srv = std::thread::spawn(move || {
        let mut buf = [0u8; 512];
        for _ in 0..2 {
            let (n, peer) = dns_sock.recv_from(&mut buf).unwrap();
            let mut resp = buf[..n].to_vec();
            resp[2] = 0x85; // QR=1, AA=1, RD=1
            resp[3] = 0x80; // RA=1
            resp[7] = 1; // ANCOUNT=1
            let qtype = u16::from_be_bytes([buf[n - 4], buf[n - 3]]);
            if qtype == 1 {
                resp.extend_from_slice(&[0xc0, 0x0c, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 198, 51, 100, 80]);
            } else {
                resp.extend_from_slice(&[
                    0xc0, 0x0c, 0, 28, 0, 1, 0, 0, 0, 60, 0, 16, 0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                    0, 0x80,
                ]);
            }
            dns_sock.send_to(&resp, peer).unwrap();
        }
    });

    // Local HTTP server for DownloadDiagnostics, UploadDiagnostics, and VendorLogFile Upload.
    let http_srv_sock = TcpListener::bind("127.0.0.1:0").unwrap();
    let http_port = http_srv_sock.local_addr().unwrap().port();
    let uploaded_log = Arc::new(Mutex::new(String::new()));
    let uploaded_log_bg = uploaded_log.clone();
    let http_srv = std::thread::spawn(move || {
        for _ in 0..3 {
            let (mut s, _) = http_srv_sock.accept().unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            let mut cl = 0usize;
            loop {
                let mut h = String::new();
                r.read_line(&mut h).unwrap();
                if h.trim().is_empty() {
                    break;
                }
                if let Some((k, v)) = h.split_once(':')
                    && k.eq_ignore_ascii_case("content-length")
                {
                    cl = v.trim().parse().unwrap_or(0);
                }
            }
            if line.starts_with("GET /dl ") {
                let body = vec![b'd'; 4096];
                let hdr = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
                s.write_all(hdr.as_bytes()).unwrap();
                s.write_all(&body).unwrap();
            } else if line.starts_with("PUT /ul ") {
                let mut body = vec![0u8; cl];
                r.read_exact(&mut body).unwrap();
                assert_eq!(body.len(), 2048);
                s.write_all(b"HTTP/1.1 201 Created\r\nContent-Length: 0\r\n\r\n").unwrap();
            } else if line.starts_with("PUT /log ") {
                let mut body = vec![0u8; cl];
                r.read_exact(&mut body).unwrap();
                *uploaded_log_bg.lock().unwrap() = String::from_utf8_lossy(&body).into_owned();
                s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n").unwrap();
            }
        }
    });

    for (id, about) in [
        ("ns", "Device.DNS.Diagnostics.NSLookupDiagnostics()"),
        ("dl", "Device.IP.Diagnostics.DownloadDiagnostics()"),
        ("ul", "Device.IP.Diagnostics.UploadDiagnostics()"),
        ("st", "Device.SelfTestDiagnostics()"),
        ("logup", "Device.DeviceInfo.VendorLogFile.*.Upload()"),
    ] {
        let row = [("ID", id), ("NotifType", "OperationComplete"), ("ReferenceList", about), ("Enable", "true")]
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
    let wait_op = |controller: &mut Controller, want: &str| -> String {
        for _ in 0..10 {
            let msg = controller.message();
            if text(&msg, &[1, 8, 1]) == want {
                assert!(text(&msg, &[1, 8, 7, 5, 2]).is_empty(), "{want} failed: {}", text(&msg, &[1, 8, 7, 5, 2]));
                return String::from_utf8_lossy(&msg).into_owned();
            }
        }
        panic!("did not receive OperationComplete for {want}");
    };

    let dns_str = dns_addr.to_string();
    operate(
        &mut controller,
        "Device.DNS.Diagnostics.NSLookupDiagnostics()",
        "ns1",
        &[("HostName", "web.test"), ("DNSServer", &dns_str), ("NumberOfRepetitions", "1")],
    );
    let ns_msg = wait_op(&mut controller, "ns");
    assert!(ns_msg.contains("198.51.100.80") && ns_msg.contains("2001:db8::80"), "ns_msg={ns_msg}");

    let dl_url = format!("http://127.0.0.1:{http_port}/dl");
    operate(&mut controller, "Device.IP.Diagnostics.DownloadDiagnostics()", "dl1", &[("DownloadURL", &dl_url)]);
    let dl_msg = wait_op(&mut controller, "dl");
    assert!(dl_msg.contains("Complete") && dl_msg.contains("4096"), "dl_msg={dl_msg}");

    let ul_url = format!("http://127.0.0.1:{http_port}/ul");
    operate(
        &mut controller,
        "Device.IP.Diagnostics.UploadDiagnostics()",
        "ul1",
        &[("UploadURL", &ul_url), ("TestFileLength", "2048")],
    );
    let ul_msg = wait_op(&mut controller, "ul");
    assert!(ul_msg.contains("Complete") && ul_msg.contains("2048"), "ul_msg={ul_msg}");

    assert_eq!(controller.read("Device.IP.Diagnostics.IPLayerCapacitySupported"), "true");
    assert!(controller.read("Device.IP.Diagnostics.IPLayerCapSupportedMetrics").contains("IPLR"));

    operate(&mut controller, "Device.SelfTestDiagnostics()", "st1", &[]);
    let st_msg = wait_op(&mut controller, "st");
    assert!(st_msg.contains("Complete") && st_msg.contains("memory") && st_msg.contains("sockets"), "st_msg={st_msg}");

    // PacketCaptureDiagnostics() is denied under wildcard Device. role unless explicitly granted.
    let cap_denied = operate(
        &mut controller,
        "Device.PacketCaptureDiagnostics()",
        "cap1",
        &[("Interface", "lo"), ("FileTarget", "http://127.0.0.1:9/cap")],
    );
    let cap_denied_text = String::from_utf8_lossy(&cap_denied);
    assert!(
        cap_denied_text.contains("Device.PacketCaptureDiagnostics()"),
        "expected explicit role denial message, got: {cap_denied_text}"
    );

    let log_url = format!("http://127.0.0.1:{http_port}/log");
    // Trigger a real core log event by restarting the device manager.
    kill(&gateway, "device");
    let soon = Instant::now();
    while controller.read("Device.DeviceInfo.VendorLogFile.1.Name").is_empty() {
        assert!(soon.elapsed() < Duration::from_secs(5), "no VendorLogFile row published");
        std::thread::sleep(Duration::from_millis(20));
    }
    operate(&mut controller, "Device.DeviceInfo.VendorLogFile.1.Upload()", "lup1", &[("URL", &log_url)]);
    let _ = wait_op(&mut controller, "logup");
    let got_log = uploaded_log.lock().unwrap().clone();
    assert!(!got_log.is_empty(), "uploaded log must be non-empty");
    assert!(!got_log.contains(secret), "secret leaked into uploaded log: {got_log}");

    dns_srv.join().unwrap();
    http_srv.join().unwrap();
    let _ = gateway.0.kill();
}

#[test]
fn leds_discovery_control_and_role_enforcement() {
    let leds_dir = state("leds-sysfs");
    let pwr = leds_dir.join("green:power");
    let wan = leds_dir.join("blue:wan");
    std::fs::create_dir_all(&pwr).unwrap();
    std::fs::create_dir_all(&wan).unwrap();
    std::fs::write(pwr.join("max_brightness"), "255\n").unwrap();
    std::fs::write(pwr.join("brightness"), "255\n").unwrap();
    std::fs::write(pwr.join("trigger"), "[default-on] none heartbeat\n").unwrap();
    std::fs::write(wan.join("max_brightness"), "1\n").unwrap();
    std::fs::write(wan.join("brightness"), "0\n").unwrap();
    std::fs::write(wan.join("trigger"), "[none] default-on netdev\n").unwrap();

    let main_broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let guest_broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let state = state("leds");
    std::fs::create_dir_all(&state).unwrap();
    let authority = state.join("authority.pem");
    std::fs::write(&authority, controller::authority().pem()).unwrap();
    let row = |table: &str, number: u32, values: &str| {
        format!(r#"{{"table": "Device.{table}.", "number": {number}, "values": {{{values}}}}}"#)
    };
    let role = |r: u32, n: u32, targets: &str, may: &str| {
        let rights =
            ["Param", "Obj", "InstantiatedObj", "CommandEvent"].map(|name| format!(r#""{name}": "{may}""#)).join(", ");
        let values = format!(r#""Enable": "true", "Order": "{n}", "Targets": "{targets}", {rights}"#);
        row(&format!("LocalAgent.ControllerTrust.Role.{r}.Permission"), n, &values)
    };
    let main_port = main_broker.local_addr().unwrap().port();
    let guest_port = guest_broker.local_addr().unwrap().port();
    let rows = [
        row(
            "MQTT.Client",
            1,
            &format!(r#""BrokerAddress": "127.0.0.1", "BrokerPort": "{main_port}", "TransportProtocol": "TLS""#),
        ),
        row(
            "MQTT.Client",
            2,
            &format!(r#""BrokerAddress": "127.0.0.1", "BrokerPort": "{guest_port}", "TransportProtocol": "TCP/IP""#),
        ),
        row("LocalAgent.ControllerTrust.Role", 1, r#""Name": "Admin", "Enable": "true""#),
        row("LocalAgent.ControllerTrust.Role", 2, r#""Name": "Viewer", "Enable": "true""#),
        role(1, 1, "Device.", "rwxn"),
        role(2, 1, "Device.LEDs.", "r--n"),
        row(
            "LocalAgent.Controller",
            1,
            r#""EndpointID": "self::test", "AssignedRole": "Device.LocalAgent.ControllerTrust.Role.1""#,
        ),
        row(
            "LocalAgent.Controller",
            2,
            r#""EndpointID": "self::viewer", "AssignedRole": "Device.LocalAgent.ControllerTrust.Role.2""#,
        ),
        row("LocalAgent.Controller.1.MTP", 1, r#""MQTT.Reference": "Device.MQTT.Client.1""#),
        row("LocalAgent.Controller.2.MTP", 1, r#""MQTT.Reference": "Device.MQTT.Client.2""#),
    ];
    std::fs::write(state.join("first.json"), format!("[{}]", rows.join(","))).unwrap();

    let unused = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut cmd = command("mqtts://", &unused, &state, Path::new("/nowhere"), &authority);
    let _gateway = Gateway(cmd.env("DOT1OS_LEDS", &leds_dir).spawn().unwrap());
    let mut admin = Controller::accept(&main_broker, "os::02D105-T1");
    let mut viewer = Controller::accept_open(&guest_broker, "os::02D105-T1", "self::viewer");
    admin.message();
    admin.message();
    viewer.message();

    let wait_for = |ctrl: &mut Controller, path: &str, want: &str| {
        let soon = Instant::now();
        while ctrl.read(path) != want {
            assert!(soon.elapsed() < Duration::from_secs(5), "{path} stayed {:?}, wanted {want:?}", ctrl.read(path));
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    wait_for(&mut admin, "Device.LEDs.LEDNumberOfEntries", "2");
    wait_for(&mut admin, "Device.LEDs.LED.1.Status", "InUse");
    wait_for(&mut admin, "Device.LEDs.LED.2.Status", "InUse");
    assert_eq!(admin.read("Device.LEDs.LED.1.ControllingPeripheral"), "blue:wan");
    assert_eq!(admin.read("Device.LEDs.LED.2.ControllingPeripheral"), "green:power");
    assert_eq!(admin.read("Device.LEDs.LED.2.MaxBrightness"), "255");

    // Viewer role may read Device.LEDs. but may not modify it or add CycleElement rows.
    let refused = dig(&viewer.set_in("Device.LEDs.LED.2.", "Enable", "false"), &[3]);
    assert_eq!(get(&fields(&refused).unwrap(), 1), Some(Value::Fixed32(7006)));
    let refused_add = viewer.add(&[(
        "LEDs.LED.2.CycleElement.".to_string(),
        vec![("Alias", "deny".to_string()), ("Order", "1".to_string())],
    )]);
    assert!(!String::from_utf8_lossy(&refused_add).contains("CycleElement.1"), "viewer added cycle: {refused_add:?}");

    // Global BrightnessLimiter scales PWM green:power brightness to 128.
    admin.set_in("Device.LEDs.", "BrightnessLimiter", "50");
    let soon = Instant::now();
    while std::fs::read_to_string(pwr.join("brightness")).unwrap_or_default().trim() != "128" {
        assert!(soon.elapsed() < Duration::from_secs(5), "brightness did not scale to 128");
        std::thread::sleep(Duration::from_millis(20));
    }

    // Two-step cycle runs and returns cleanly to InUse.
    admin.add(&[
        (
            "LEDs.LED.2.CycleElement.".to_string(),
            vec![
                ("Alias", "on".to_string()),
                ("Order", "1".to_string()),
                ("Color", "ffffff".to_string()),
                ("Duration", "150".to_string()),
                ("Brightness", "100".to_string()),
            ],
        ),
        (
            "LEDs.LED.2.CycleElement.".to_string(),
            vec![
                ("Alias", "off".to_string()),
                ("Order", "2".to_string()),
                ("Color", "000000".to_string()),
                ("Duration", "150".to_string()),
                ("Brightness", "100".to_string()),
            ],
        ),
    ]);
    admin.set_in("Device.LEDs.LED.2.", "CyclePeriodRepetitions", "1");
    wait_for(&mut admin, "Device.LEDs.LED.2.Status", "Controlled");
    wait_for(&mut admin, "Device.LEDs.LED.2.Status", "InUse");
    assert_eq!(std::fs::read_to_string(pwr.join("brightness")).unwrap().trim(), "128");

    // Disabling sets Status to Disabled and turns brightness off.
    admin.set_in("Device.LEDs.LED.2.", "Enable", "false");
    wait_for(&mut admin, "Device.LEDs.LED.2.Status", "Disabled");
    assert_eq!(std::fs::read_to_string(pwr.join("brightness")).unwrap().trim(), "0");
    admin.set_in("Device.LEDs.LED.2.", "Enable", "true");
    wait_for(&mut admin, "Device.LEDs.LED.2.Status", "InUse");

    let _ = std::fs::remove_dir_all(&leds_dir);
}

#[test]
fn preflight_validation_checks_without_applying() {
    use dot1os_management::usp::pb::map;

    let maker = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/maker");
    let mgr_dir = state("validate-mgr");
    std::fs::create_dir_all(&mgr_dir).unwrap();
    let file = std::fs::read_to_string(maker.join("lights.json")).unwrap();
    std::fs::write(mgr_dir.join("lights.json"), file.replace('@', maker.to_str().unwrap())).unwrap();

    let brokers = [(); 2].map(|()| TcpListener::bind("127.0.0.1:0").unwrap());
    let [admin_broker, limited_broker] = &brokers;
    let st = state("validate");
    std::fs::create_dir_all(&st).unwrap();
    let row = |table: &str, number: u32, values: &str| {
        format!(r#"{{"table": "Device.{table}.", "number": {number}, "values": {{{values}}}}}"#)
    };
    let client = |number: u32, broker: &TcpListener, proto: &str| {
        let port = broker.local_addr().unwrap().port();
        row(
            "MQTT.Client",
            number,
            &format!(r#""BrokerAddress": "127.0.0.1", "BrokerPort": "{port}", "TransportProtocol": "{proto}""#),
        )
    };
    let perm = |role: u32, order: u32, targets: &str, param: &str, obj: &str, inst: &str, cmd: &str| {
        let values = format!(
            r#""Enable": "true", "Order": "{order}", "Targets": "{targets}", "Param": "{param}", "Obj": "{obj}", "InstantiatedObj": "{inst}", "CommandEvent": "{cmd}""#
        );
        row(&format!("LocalAgent.ControllerTrust.Role.{role}.Permission"), order, &values)
    };
    let rows = [
        client(1, admin_broker, "TLS"),
        client(2, limited_broker, "TCP/IP"),
        row("LocalAgent.ControllerTrust.Role", 1, r#""Name": "Admin", "Enable": "true""#),
        row("LocalAgent.ControllerTrust.Role", 2, r#""Name": "Limited", "Enable": "true""#),
        perm(1, 1, "Device.", "rwxn", "rwxn", "rwxn", "rwxn"),
        perm(2, 1, "Device.", "r---", "r---", "r---", "r---"),
        perm(2, 2, "Device.LocalAgent.X_ISPX-CO_Validate()", "----", "----", "----", "r-xn"),
        perm(2, 3, "Device.LocalAgent.Subscription.", "rwxn", "rwxn", "rwxn", "----"),
        row(
            "LocalAgent.Controller",
            1,
            r#""EndpointID": "self::test", "AssignedRole": "Device.LocalAgent.ControllerTrust.Role.1""#,
        ),
        row(
            "LocalAgent.Controller",
            2,
            r#""EndpointID": "self::limited", "AssignedRole": "Device.LocalAgent.ControllerTrust.Role.2""#,
        ),
        row("LocalAgent.Controller.1.MTP", 1, r#""MQTT.Reference": "Device.MQTT.Client.1""#),
        row("LocalAgent.Controller.2.MTP", 1, r#""MQTT.Reference": "Device.MQTT.Client.2""#),
    ];
    std::fs::write(st.join("first.json"), format!("[{}]", rows.join(","))).unwrap();

    let unused = TcpListener::bind("127.0.0.1:0").unwrap();
    let _gateway = start_with(&unused, &st, &mgr_dir);
    let mut admin = Controller::accept(admin_broker, "os::02D105-T1");
    let mut limited = Controller::accept_open(limited_broker, "os::02D105-T1", "self::limited");
    admin.message();
    admin.message();
    limited.message();

    let colour = "Device.DeviceInfo.X_02D105_Colour";
    let soon = Instant::now();
    while admin
        .ask(1, |w| {
            w.str(1, colour);
        })
        .windows(5)
        .all(|part| part != b"white")
    {
        assert!(soon.elapsed() < Duration::from_secs(5), "lights manager did not start");
        std::thread::sleep(Duration::from_millis(20));
    }

    for (controller, sub_id) in [(&mut admin, "val-admin"), (&mut limited, "val-limited")] {
        let sub = [
            ("ID", sub_id),
            ("NotifType", "OperationComplete"),
            ("ReferenceList", "Device.LocalAgent.X_ISPX-CO_Validate()"),
            ("Enable", "true"),
        ]
        .map(|(k, v)| (k, v.to_string()))
        .to_vec();
        let ans = controller.add(&[("LocalAgent.Subscription.".to_string(), sub)]);
        assert!(dig(&ans, &[3]).is_empty(), "{sub_id}: {}", String::from_utf8_lossy(&ans));
    }

    let validate = |controller: &mut Controller, sub_id: &str, key: &str, ops_json: &str| -> Vec<(String, String)> {
        let ans = controller.ask(7, |w| {
            w.str(1, "Device.LocalAgent.X_ISPX-CO_Validate()").str(2, key).bool(3, true).entry(
                4,
                "Operations",
                ops_json,
            );
        });
        assert!(dig(&ans, &[3]).is_empty(), "{key}: {}", String::from_utf8_lossy(&ans));
        for _ in 0..10 {
            let msg = controller.message();
            if text(&msg, &[1, 8, 1]) == sub_id {
                assert!(text(&msg, &[1, 8, 7, 5, 2]).is_empty(), "{key} failed: {}", text(&msg, &[1, 8, 7, 5, 2]));
                let out = dig(&msg, &[1, 8, 7, 4]);
                return map(&fields(&out).unwrap(), 1)
                    .into_iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect();
            }
        }
        panic!("did not receive OperationComplete for {key}");
    };
    let get_val = |pairs: &[(String, String)], key: &str| -> String {
        pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone()).unwrap_or_default()
    };

    // Snapshot persisted config bytes after initial subscriptions are saved.
    let cfg_path = st.join("config.json");
    let before_name = admin.read(NAME);
    let before_colour = admin.read(colour);
    let before_port = admin.read("Device.MQTT.Client.1.BrokerPort");
    let before_subs = admin.read("Device.LocalAgent.SubscriptionNumberOfEntries");
    let config_before = std::fs::read(&cfg_path).unwrap();

    // 1. Valid multi-row change touching device, lights, and usp (no reachability trial).
    let out = validate(
        &mut admin,
        "val-admin",
        "v1",
        r#"[
            {"Set":{"path":"Device.DeviceInfo.FriendlyName","value":"Study"}},
            {"Add":{"table":"Device.LocalAgent.Subscription.","values":{"ID":"dry-sub","NotifType":"ValueChange","ReferenceList":"Device.DeviceInfo.FriendlyName","Enable":"true"}}},
            {"Set":{"path":"Device.DeviceInfo.X_02D105_Colour","value":"green"}}
        ]"#,
    );
    assert_eq!(get_val(&out, "Valid"), "true", "{out:?}");
    let mgrs = get_val(&out, "Managers");
    assert!(mgrs.contains("device") && mgrs.contains("lights") && mgrs.contains("usp"), "managers={mgrs}");
    assert_eq!(get_val(&out, "ReachabilityTrial"), "false", "{out:?}");

    // 2. Reachability-trial detection on link-affecting path.
    let out = validate(
        &mut admin,
        "val-admin",
        "v2",
        r#"[{"Set":{"path":"Device.MQTT.Client.1.BrokerPort","value":"8883"}}]"#,
    );
    assert_eq!(get_val(&out, "Valid"), "true", "{out:?}");
    assert!(get_val(&out, "Managers").contains("usp"), "{out:?}");
    assert_eq!(get_val(&out, "ReachabilityTrial"), "true", "{out:?}");

    // 3. Multiple schema/path refusals returned in one call.
    let out = validate(
        &mut admin,
        "val-admin",
        "v3",
        r#"[
            {"Set":{"path":"Device.MQTT.Client.1.BrokerPort","value":"99999"}},
            {"Set":{"path":"Device.NoSuch.Field","value":"x"}}
        ]"#,
    );
    assert_eq!(get_val(&out, "Valid"), "false", "{out:?}");
    assert_eq!(get_val(&out, "Refusals.1.Op"), "0", "{out:?}");
    assert_eq!(get_val(&out, "Refusals.1.Path"), "Device.MQTT.Client.1.BrokerPort", "{out:?}");
    assert_eq!(get_val(&out, "Refusals.1.Reason"), "bad_value", "{out:?}");
    assert_eq!(get_val(&out, "Refusals.2.Op"), "1", "{out:?}");
    assert_eq!(get_val(&out, "Refusals.2.Path"), "Device.NoSuch.Field", "{out:?}");
    assert_eq!(get_val(&out, "Refusals.2.Reason"), "unknown_path", "{out:?}");

    // 4. Manager Check refusal.
    let out = validate(
        &mut admin,
        "val-admin",
        "v4",
        r#"[{"Set":{"path":"Device.DeviceInfo.X_02D105_Colour","value":"purple"}}]"#,
    );
    assert_eq!(get_val(&out, "Valid"), "false", "{out:?}");
    assert_eq!(get_val(&out, "Refusals.1.Path"), colour, "{out:?}");
    assert_eq!(get_val(&out, "Refusals.1.Reason"), "refused", "{out:?}");
    assert_eq!(get_val(&out, "Refusals.1.Why"), "there is no purple light", "{out:?}");

    // 5. Manager Check timeout (2 seconds).
    let out = validate(
        &mut admin,
        "val-admin",
        "v5",
        r#"[{"Set":{"path":"Device.DeviceInfo.X_02D105_Colour","value":"slow"}}]"#,
    );
    assert_eq!(get_val(&out, "Valid"), "false", "{out:?}");
    assert_eq!(get_val(&out, "Refusals.1.Reason"), "no_answer", "{out:?}");

    // 6. Role-restricted validation fails locally with permission_denied.
    let out = validate(
        &mut limited,
        "val-limited",
        "v6",
        r#"[{"Set":{"path":"Device.DeviceInfo.FriendlyName","value":"Nope"}}]"#,
    );
    assert_eq!(get_val(&out, "Valid"), "false", "{out:?}");
    assert_eq!(get_val(&out, "Refusals.1.Reason"), "permission_denied", "{out:?}");

    // Stored config on disk and running state remain untouched.
    assert_eq!(std::fs::read(&cfg_path).unwrap(), config_before, "config.json changed during dry-run validation");
    assert_eq!(admin.read(NAME), before_name);
    assert_eq!(admin.read(colour), before_colour);
    assert_eq!(admin.read("Device.MQTT.Client.1.BrokerPort"), before_port);
    assert_eq!(admin.read("Device.LocalAgent.SubscriptionNumberOfEntries"), before_subs);
}

#[test]
fn event_replay_returns_buffered_events_with_role_and_prefix_filtering() {
    use dot1os_management::usp::pb::map;

    let maker = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/maker");
    let mgr_dir = state("replay-mgr");
    std::fs::create_dir_all(&mgr_dir).unwrap();
    let file = std::fs::read_to_string(maker.join("lights.json")).unwrap();
    std::fs::write(mgr_dir.join("lights.json"), file.replace('@', maker.to_str().unwrap())).unwrap();

    let brokers = [(); 2].map(|()| TcpListener::bind("127.0.0.1:0").unwrap());
    let [admin_broker, limited_broker] = &brokers;
    let st = state("replay");
    std::fs::create_dir_all(&st).unwrap();
    let row = |table: &str, number: u32, values: &str| {
        format!(r#"{{"table": "Device.{table}.", "number": {number}, "values": {{{values}}}}}"#)
    };
    let client = |number: u32, broker: &TcpListener, proto: &str| {
        let port = broker.local_addr().unwrap().port();
        row(
            "MQTT.Client",
            number,
            &format!(r#""BrokerAddress": "127.0.0.1", "BrokerPort": "{port}", "TransportProtocol": "{proto}""#),
        )
    };
    let perm = |role: u32, order: u32, targets: &str, param: &str, obj: &str, inst: &str, cmd: &str| {
        let values = format!(
            r#""Enable": "true", "Order": "{order}", "Targets": "{targets}", "Param": "{param}", "Obj": "{obj}", "InstantiatedObj": "{inst}", "CommandEvent": "{cmd}""#
        );
        row(&format!("LocalAgent.ControllerTrust.Role.{role}.Permission"), order, &values)
    };
    let rows = [
        client(1, admin_broker, "TLS"),
        client(2, limited_broker, "TCP/IP"),
        row("LocalAgent.ControllerTrust.Role", 1, r#""Name": "Admin", "Enable": "true""#),
        row("LocalAgent.ControllerTrust.Role", 2, r#""Name": "Limited", "Enable": "true""#),
        perm(1, 1, "Device.", "rwxn", "rwxn", "rwxn", "rwxn"),
        perm(2, 1, "Device.", "r---", "r---", "r---", "r---"),
        perm(2, 2, "Device.LocalAgent.", "r--n", "r--n", "r--n", "r--n"),
        perm(2, 3, "Device.LocalAgent.X_ISPX-CO_ReplayEvents()", "----", "----", "----", "r-xn"),
        perm(2, 4, "Device.LocalAgent.Subscription.", "rwxn", "rwxn", "rwxn", "----"),
        row(
            "LocalAgent.Controller",
            1,
            r#""EndpointID": "self::test", "AssignedRole": "Device.LocalAgent.ControllerTrust.Role.1""#,
        ),
        row(
            "LocalAgent.Controller",
            2,
            r#""EndpointID": "self::limited", "AssignedRole": "Device.LocalAgent.ControllerTrust.Role.2""#,
        ),
        row("LocalAgent.Controller.1.MTP", 1, r#""MQTT.Reference": "Device.MQTT.Client.1""#),
        row("LocalAgent.Controller.2.MTP", 1, r#""MQTT.Reference": "Device.MQTT.Client.2""#),
    ];
    std::fs::write(st.join("first.json"), format!("[{}]", rows.join(","))).unwrap();

    let unused = TcpListener::bind("127.0.0.1:0").unwrap();
    let _gateway = start_with(&unused, &st, &mgr_dir);
    let mut admin = Controller::accept(admin_broker, "os::02D105-T1");
    let mut limited = Controller::accept_open(limited_broker, "os::02D105-T1", "self::limited");
    admin.message();
    admin.message();
    limited.message();

    let colour = "Device.DeviceInfo.X_02D105_Colour";
    let shows = "Device.DeviceInfo.X_02D105_Shows";
    let soon = Instant::now();
    while admin
        .ask(1, |w| {
            w.str(1, colour);
        })
        .windows(5)
        .all(|part| part != b"white")
    {
        assert!(soon.elapsed() < Duration::from_secs(5), "lights manager did not start");
        std::thread::sleep(Duration::from_millis(20));
    }

    for (controller, sub_id) in [(&mut admin, "rep-admin"), (&mut limited, "rep-limited")] {
        let sub = [
            ("ID", sub_id),
            ("NotifType", "OperationComplete"),
            ("ReferenceList", "Device.LocalAgent.X_ISPX-CO_ReplayEvents()"),
            ("Enable", "true"),
        ]
        .map(|(k, v)| (k, v.to_string()))
        .to_vec();
        let ans = controller.add(&[("LocalAgent.Subscription.".to_string(), sub)]);
        assert!(dig(&ans, &[3]).is_empty(), "{sub_id}: {}", String::from_utf8_lossy(&ans));
    }

    // Trigger Broke! twice before any Event subscription exists.
    let wait_shows = |controller: &mut Controller, want: &str| {
        let deadline = Instant::now();
        while controller.read(shows) != want {
            assert!(deadline.elapsed() < Duration::from_secs(5), "lights did not show {want}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    admin.set_in("Device.DeviceInfo.", "X_02D105_Colour", "night");
    wait_shows(&mut admin, "night");
    admin.set_in("Device.DeviceInfo.", "X_02D105_Colour", "green");
    wait_shows(&mut admin, "green");
    admin.set_in("Device.DeviceInfo.", "X_02D105_Colour", "night");
    wait_shows(&mut admin, "night");
    std::thread::sleep(Duration::from_millis(50));

    let cfg_path = st.join("config.json");
    let config_before = std::fs::read(&cfg_path).unwrap();

    let replay =
        |controller: &mut Controller, sub_id: &str, key: &str, args: &[(&str, &str)]| -> Vec<(String, String)> {
            let ans = controller.ask(7, |w| {
                w.str(1, "Device.LocalAgent.X_ISPX-CO_ReplayEvents()").str(2, key).bool(3, true);
                for (k, v) in args {
                    w.entry(4, k, v);
                }
            });
            assert!(dig(&ans, &[3]).is_empty(), "{key}: {}", String::from_utf8_lossy(&ans));
            for _ in 0..10 {
                let msg = controller.message();
                if text(&msg, &[1, 8, 1]) == sub_id {
                    assert!(text(&msg, &[1, 8, 7, 5, 2]).is_empty(), "{key} failed: {}", text(&msg, &[1, 8, 7, 5, 2]));
                    let out = dig(&msg, &[1, 8, 7, 4]);
                    return map(&fields(&out).unwrap(), 1)
                        .into_iter()
                        .map(|(k, v)| (k.to_string(), v.to_string()))
                        .collect();
                }
            }
            panic!("did not receive OperationComplete for {key}");
        };
    let get_val = |pairs: &[(String, String)], key: &str| -> String {
        pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone()).unwrap_or_default()
    };

    // 1. Empty ReferenceList returns all permitted events including the collapsed Broke! event.
    let all = replay(&mut admin, "rep-admin", "r1", &[]);
    assert_eq!(get_val(&all, "Truncated"), "false", "{all:?}");
    assert!(get_val(&all, "BufferStart").ends_with('Z'), "{all:?}");
    let all_json: serde_json::Value = serde_json::from_str(&get_val(&all, "Events")).unwrap();
    let broke = all_json
        .as_array()
        .unwrap()
        .iter()
        .find(|ev| ev["path"] == "Device.X_02D105_Lamps.Broke!")
        .expect("missing Broke! event");
    assert_eq!(broke["values"]["Name"], "disco");
    assert_eq!(broke["count"], 2);
    assert!(broke["seq"].as_u64().unwrap() >= 1);

    // 2. Prefix filtering.
    let wifi = replay(&mut admin, "rep-admin", "r2", &[("ReferenceList", "Device.WiFi.")]);
    assert_eq!(get_val(&wifi, "EventCount"), "0", "{wifi:?}");
    assert_eq!(get_val(&wifi, "Events"), "[]", "{wifi:?}");
    let lamps = replay(&mut admin, "rep-admin", "r3", &[("ReferenceList", "Device.X_02D105_Lamps.")]);
    assert_eq!(get_val(&lamps, "EventCount"), "1", "{lamps:?}");

    // 3. Time-window filtering.
    let future = replay(&mut admin, "rep-admin", "r4", &[("Since", "2099-01-01T00:00:00Z")]);
    assert_eq!(get_val(&future, "EventCount"), "0", "{future:?}");
    let past = replay(&mut admin, "rep-admin", "r5", &[("Until", "2000-01-01T00:00:00Z")]);
    assert_eq!(get_val(&past, "EventCount"), "0", "{past:?}");
    let window =
        replay(&mut admin, "rep-admin", "r6", &[("Since", "2000-01-01T00:00:00Z"), ("Until", "2099-01-01T00:00:00Z")]);
    assert_eq!(get_val(&window, "EventCount"), "1", "{window:?}");

    // 4. Role filtering hides events without Notify permission.
    let denied = replay(&mut limited, "rep-limited", "r7", &[]);
    assert_eq!(get_val(&denied, "EventCount"), "0", "{denied:?}");
    assert_eq!(get_val(&denied, "Events"), "[]", "{denied:?}");

    // Zero flash writes during replay queries.
    assert_eq!(std::fs::read(&cfg_path).unwrap(), config_before, "config.json changed during event replay");

    // 5. Live TR-369 Event subscription still delivers normally.
    let live_sub = [
        ("ID", "live-broke"),
        ("NotifType", "Event"),
        ("ReferenceList", "Device.X_02D105_Lamps.Broke!"),
        ("Enable", "true"),
    ]
    .map(|(k, v)| (k, v.to_string()))
    .to_vec();
    let ans = admin.add(&[("LocalAgent.Subscription.".to_string(), live_sub)]);
    assert!(dig(&ans, &[3]).is_empty(), "live-broke: {}", String::from_utf8_lossy(&ans));
    admin.set_in("Device.DeviceInfo.", "X_02D105_Colour", "green");
    wait_shows(&mut admin, "green");
    admin.set_in("Device.DeviceInfo.", "X_02D105_Colour", "night");
    let mut saw_live = false;
    for _ in 0..10 {
        let msg = admin.message();
        if text(&msg, &[1, 8, 1]) == "live-broke" {
            assert_eq!(text(&msg, &[1, 8, 3, 2]), "Broke!");
            saw_live = true;
            break;
        }
    }
    assert!(saw_live, "did not receive live Broke! event notification");
}

#[test]
fn subscription_accepts_notif_expiration() {
    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let state = state("sub-notif-expiration");
    std::fs::create_dir_all(&state).unwrap();
    let authority = state.join("authority.pem");
    std::fs::write(&authority, controller::authority().pem()).unwrap();
    let _gateway = Gateway(command("mqtts://", &broker, &state, Path::new("/nowhere"), &authority).spawn().unwrap());
    let mut controller = Controller::accept(&broker, "os::02D105-T1");
    controller.message();
    controller.message();

    let sub = [
        ("ID", "herder-sub"),
        ("Enable", "true"),
        ("NotifType", "OperationComplete"),
        ("NotifRetry", "false"),
        ("NotifExpiration", "0"),
        ("Persistent", "true"),
        ("ReferenceList", "Device."),
    ]
    .map(|(k, v)| (k, v.to_string()))
    .to_vec();
    let ans = controller.add(&[("LocalAgent.Subscription.".to_string(), sub)]);
    assert!(dig(&ans, &[3]).is_empty(), "add subscription failed: {}", String::from_utf8_lossy(&ans));
    assert_eq!(controller.read("Device.LocalAgent.Subscription.2.NotifExpiration"), "0");
}

#[test]
fn local_usp_socket_toggles_and_dot1oscli_works_end_to_end() {
    use std::os::unix::fs::PermissionsExt;

    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let state = state("local-usp-toggle");
    std::fs::create_dir_all(&state).unwrap();
    let sock = state.join("local.sock");
    let authority = state.join("authority.pem");
    std::fs::write(&authority, controller::authority().pem()).unwrap();
    let _gateway = Gateway(
        command("mqtts://", &broker, &state, Path::new("/nowhere"), &authority)
            .env("DOT1OS_LOCAL_USP_SOCKET", &sock)
            .spawn()
            .unwrap(),
    );
    let mut controller = Controller::accept(&broker, "os::02D105-T1");
    controller.message();
    controller.message();

    // Off by default: socket must not exist before opting in.
    assert!(!sock.exists(), "local socket must stay closed by default");

    // Enabling over TR-181 opens a mode 0600 socket.
    let ans = controller.set_in("Device.LocalAgent.", "X_ISPX-CO_LocalCLIEnable", "true");
    assert!(dig(&ans, &[3]).is_empty(), "enable failed: {}", String::from_utf8_lossy(&ans));
    let deadline = Instant::now() + Duration::from_secs(5);
    while !sock.exists() {
        assert!(Instant::now() < deadline, "local socket never appeared");
        std::thread::sleep(Duration::from_millis(50));
    }
    let mode = std::fs::metadata(&sock).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "local socket must be mode 0600, got {mode:o}");

    let cli = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_dot1os")).arg("cli").arg("--socket").arg(&sock).args(args).output().unwrap()
    };

    // get, set, add, instances, del, operate, events.
    let out = cli(&["get", "Device.DeviceInfo.FriendlyName"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stdout).contains("Device.DeviceInfo.FriendlyName"));

    let out = cli(&["set", &format!("{NAME}=bench-box")]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(controller.read(NAME), "bench-box");

    let out = cli(&[
        "add",
        "Device.LocalAgent.Subscription.",
        "ID=cli-sub",
        "NotifType=ValueChange",
        "ReferenceList=Device.DeviceInfo.",
        "Enable=true",
    ]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let added = String::from_utf8_lossy(&out.stdout).trim().to_string();
    assert!(added.starts_with("Device.LocalAgent.Subscription."), "{added}");

    let out = cli(&["instances", "Device.LocalAgent.Subscription."]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stdout).contains(&added));

    let out = cli(&["del", &added]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    let out = cli(&[
        "operate",
        "--json",
        "Device.LocalAgent.X_ISPX-CO_Validate()",
        r#"Operations=[{"Set":{"path":"Device.DeviceInfo.FriendlyName","value":"dry"}}]"#,
    ]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("\"Valid\": \"true\""),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );

    let out = cli(&["events", "--json"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stdout).contains("EventCount"));

    // Toggling off over TR-181 closes and removes the socket; toggling back on reopens it.
    let ans = controller.set_in("Device.LocalAgent.", "X_ISPX-CO_LocalCLIEnable", "false");
    assert!(dig(&ans, &[3]).is_empty(), "disable failed: {}", String::from_utf8_lossy(&ans));
    let deadline = Instant::now() + Duration::from_secs(5);
    while sock.exists() {
        assert!(Instant::now() < deadline, "local socket remained after disabling");
        std::thread::sleep(Duration::from_millis(50));
    }
    let ans = controller.set_in("Device.LocalAgent.", "X_ISPX-CO_LocalCLIEnable", "true");
    assert!(dig(&ans, &[3]).is_empty(), "re-enable failed: {}", String::from_utf8_lossy(&ans));
    let deadline = Instant::now() + Duration::from_secs(5);
    while !sock.exists() {
        assert!(Instant::now() < deadline, "local socket did not reopen");
        std::thread::sleep(Duration::from_millis(50));
    }

    // Break-glass commit on a link path stays put even after disconnecting the controller.
    drop(controller);
    let out = cli(&["set", "Device.MQTT.Client.1.BrokerPort=1884"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    std::thread::sleep(Duration::from_secs(UNDO + 2));
    let out = cli(&["get", "Device.MQTT.Client.1.BrokerPort"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stdout).contains("= 1884"), "{}", String::from_utf8_lossy(&out.stdout));
}

#[test]
fn local_usp_env_enables_cli_and_leds_probe_restores_state() {
    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let state = state("local-usp-leds");
    let leds_dir = state.join("leds");
    let led1 = leds_dir.join("green:power");
    std::fs::create_dir_all(&led1).unwrap();
    std::fs::write(led1.join("max_brightness"), "255\n").unwrap();
    std::fs::write(led1.join("brightness"), "255\n").unwrap();
    std::fs::write(led1.join("trigger"), "none [default-on] timer\n").unwrap();
    let sock = state.join("local.sock");
    let symlink = state.join("dot1oscli");
    let authority = state.join("authority.pem");
    std::fs::write(&authority, controller::authority().pem()).unwrap();
    let _ = std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_dot1os"), &symlink);

    let _gateway = Gateway(
        command("mqtts://", &broker, &state, Path::new("/nowhere"), &authority)
            .env("DOT1OS_LOCAL_USP", "yes")
            .env("DOT1OS_LOCAL_USP_SOCKET", &sock)
            .env("DOT1OS_LEDS", &leds_dir)
            .spawn()
            .unwrap(),
    );
    let mut controller = Controller::accept(&broker, "os::02D105-T1");
    controller.message();
    controller.message();

    let deadline = Instant::now() + Duration::from_secs(5);
    while !sock.exists() {
        assert!(Instant::now() < deadline, "local socket never appeared with DOT1OS_LOCAL_USP=yes");
        std::thread::sleep(Duration::from_millis(50));
    }
    let out = Command::new(&symlink)
        .args(["--socket", sock.to_str().unwrap(), "leds", "probe", "--auto", "0"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("[leds]") && stdout.contains("green:power"), "{stdout}");
    assert_eq!(controller.read("Device.LEDs.LED.1.Enable"), "true");
    assert_eq!(controller.read("Device.LEDs.LED.1.X_ISPX-CO_Trigger"), "");

    // Toggling off removes the socket when DOT1OS_LOCAL_USP is not set is tested above;
    // here DOT1OS_LOCAL_USP=yes keeps it open and parts/capture work directly.
    let cap = Command::new(&symlink).args(["capture"]).output().unwrap();
    assert!(cap.status.success(), "{}", String::from_utf8_lossy(&cap.stderr));
    assert!(String::from_utf8_lossy(&cap.stdout).contains("=== CMDLINE ==="));
}

#[test]
fn apps_broker_operate_direct_notify_and_subscription_isolation() {
    use dot1os_management::usp::{pb::Writer, uds};
    use std::os::unix::net::UnixStream;

    fn uds_connect(sock: &Path, endpoint: &str) -> UnixStream {
        let mut s = UnixStream::connect(sock).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        s.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
        uds::send(&mut s, &[(uds::HANDSHAKE, endpoint.as_bytes())]).unwrap();
        let tlvs = uds::recv(&mut s).unwrap();
        assert!(tlvs.iter().any(|(t, _)| *t == uds::HANDSHAKE), "missing broker handshake");
        s
    }

    fn uds_req(
        s: &mut UnixStream,
        from: &str,
        to: &str,
        id: &str,
        kind: u64,
        build: impl FnOnce(&mut Writer),
    ) -> Vec<u8> {
        let mut msg = Writer::default();
        msg.msg(1, |w| {
            w.str(1, id).uint(2, kind);
        });
        msg.msg(2, |w| {
            w.msg(1, |w| {
                w.msg(kind as u32, build);
            });
        });
        let mut rec = Writer::default();
        rec.str(1, "1.3").str(2, to).str(3, from).msg(7, |w| {
            w.bytes(2, &msg.buf);
        });
        uds::send(s, &[(uds::RECORD, &rec.buf)]).unwrap();
        loop {
            let tlvs = uds::recv(s).unwrap();
            for (t, v) in tlvs {
                if t == uds::RECORD && String::from_utf8_lossy(&v).contains(id) {
                    return v;
                }
            }
        }
    }

    fn uds_wait_op_complete(s: &mut UnixStream, want_key: &str) -> Vec<u8> {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            let tlvs = uds::recv(s).unwrap();
            for (t, v) in tlvs {
                if t == uds::RECORD {
                    let rec = fields(&v).unwrap();
                    let payload = fields(get(&rec, 7).unwrap().bytes()).unwrap();
                    let msg = fields(get(&payload, 2).unwrap().bytes()).unwrap();
                    let hdr = fields(get(&msg, 1).unwrap().bytes()).unwrap();
                    if get(&hdr, 2).map(Value::uint) == Some(3)
                        && let Some(body) = get(&msg, 2).and_then(|x| fields(x.bytes()).ok())
                        && let Some(req) = get(&body, 1).and_then(|x| fields(x.bytes()).ok())
                        && let Some(n) = get(&req, 8).and_then(|x| fields(x.bytes()).ok())
                        && let Some(oc) = get(&n, 7).and_then(|x| fields(x.bytes()).ok())
                        && get(&oc, 3).map(Value::str) == Some(want_key)
                    {
                        return v;
                    }
                }
            }
        }
        panic!("timed out waiting for OperationComplete {want_key}");
    }

    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let state = state("apps-broker-op");
    let apps_dir = state.join("apps");
    std::fs::create_dir_all(&apps_dir).unwrap();
    let blob = b"fake-ui-app";
    let digest = dot1os_apps::sha256_hex(blob);
    let authority = state.join("authority.pem");
    std::fs::write(&authority, controller::authority().pem()).unwrap();
    let symlink = state.join("dot1oscli");
    let _ = std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_dot1os"), &symlink);

    let _gateway = Gateway(
        command("mqtts://", &broker, &state, Path::new("/nowhere"), &authority)
            .env("DOT1OS_APPS", &apps_dir)
            .spawn()
            .unwrap(),
    );
    let mut controller = Controller::accept(&broker, "os::02D105-T1");
    controller.message();
    controller.message();
    let soon = Instant::now();
    while controller.read("Device.SoftwareModules.ExecEnv.1.Status") != "Up"
        || controller.read("Device.IP.Diagnostics.IPv4PingSupported") != "true"
    {
        assert!(soon.elapsed() < Duration::from_secs(5), "apps/diag managers did not start");
        std::thread::sleep(Duration::from_millis(20));
    }

    // Create an app role with DeviceInfo, Subscription, Validate, ReplayEvents, and IPPing (no Controller.).
    let ans = controller.add(&[(
        "LocalAgent.ControllerTrust.Role.".into(),
        vec![("Alias", "ui-role".into()), ("Name", "ui-role".into()), ("Enable", "true".into())],
    )]);
    assert!(dig(&ans, &[3]).is_empty(), "add role failed: {}", String::from_utf8_lossy(&ans));
    let ans = controller.add(&[(
        "LocalAgent.ControllerTrust.Role.[Alias==\"ui-role\"].Permission.".into(),
        vec![
            ("Alias", "p1".into()),
            ("Enable", "true".into()),
            ("Order", "1".into()),
            (
                "Targets",
                "Device.DeviceInfo.,Device.LocalAgent.Subscription.,Device.LocalAgent.X_ISPX-CO_Validate(),Device.LocalAgent.X_ISPX-CO_ReplayEvents(),Device.IP.Diagnostics.IPPing()"
                    .into(),
            ),
            ("Param", "rwxn".into()),
            ("Obj", "rwxn".into()),
            ("InstantiatedObj", "rwxn".into()),
            ("CommandEvent", "rwxn".into()),
        ],
    )]);
    assert!(dig(&ans, &[3]).is_empty(), "add perm failed: {}", String::from_utf8_lossy(&ans));

    // Add ISP subscription (Subscription.1. is default-boot for Controller.1).
    assert_eq!(controller.read("Device.LocalAgent.Subscription.1.Recipient"), "Device.LocalAgent.Controller.1");
    let du_sub = [
        ("ID", "du-done"),
        ("NotifType", "OperationComplete"),
        ("ReferenceList", "Device.SoftwareModules.InstallDU()"),
        ("Enable", "true"),
    ]
    .map(|(k, v)| (k, v.to_string()))
    .to_vec();
    let _ = controller.add(&[("LocalAgent.Subscription.".to_string(), du_sub)]);

    std::fs::write(apps_dir.join(&digest), blob).unwrap();
    let url = format!("file://ui:1.0@sha256:{digest}");
    controller.ask(7, |w| {
        w.str(1, "Device.SoftwareModules.InstallDU()")
            .str(2, "i-ui")
            .bool(3, true)
            .entry(4, "UUID", "u-ui")
            .entry(4, "URL", &url)
            .entry(4, "RequiredRoles", "ui-role");
    });
    for _ in 0..10 {
        let msg = controller.message();
        if text(&msg, &[1, 8, 1]) == "du-done" {
            break;
        }
    }

    let sock = apps_dir.join(".broker/u-ui/broker_agent_path");
    let soon = Instant::now();
    while !sock.exists() {
        assert!(soon.elapsed() < Duration::from_secs(5), "broker socket did not appear");
        std::thread::sleep(Duration::from_millis(20));
    }

    let mut c1 = uds_connect(&sock, "os::ui-1");
    let mut c2 = uds_connect(&sock, "os::ui-2");

    // 1. Validate() and ReplayEvents() and IPPing() return direct OperationComplete with no app subscriptions.
    let val_ops = r#"[{"Set":{"path":"Device.DeviceInfo.FriendlyName","value":"dry"}}]"#;
    let _ = uds_req(&mut c1, "os::ui-1", "os::02D105-T1", "op-val", 7, |w| {
        w.str(1, "Device.LocalAgent.X_ISPX-CO_Validate()").str(2, "key-val").bool(3, true).entry(
            4,
            "Operations",
            val_ops,
        );
    });
    let oc_val = uds_wait_op_complete(&mut c1, "key-val");
    assert!(String::from_utf8_lossy(&oc_val).contains("Valid"), "{}", String::from_utf8_lossy(&oc_val));

    // Concurrent ReplayEvents() on second connection returns directly to c2.
    let _ = uds_req(&mut c2, "os::ui-2", "os::02D105-T1", "op-rep", 7, |w| {
        w.str(1, "Device.LocalAgent.X_ISPX-CO_ReplayEvents()").str(2, "key-rep").bool(3, true);
    });
    let oc_rep = uds_wait_op_complete(&mut c2, "key-rep");
    assert!(String::from_utf8_lossy(&oc_rep).contains("EventCount"), "{}", String::from_utf8_lossy(&oc_rep));

    // Real bus command (bus.run -> Hear::Ran): IPPing() completes on c1 with OperationComplete.
    let _ = uds_req(&mut c1, "os::ui-1", "os::02D105-T1", "op-ping", 7, |w| {
        w.str(1, "Device.IP.Diagnostics.IPPing()")
            .str(2, "key-ping")
            .bool(3, true)
            .entry(4, "Host", "127.0.0.1")
            .entry(4, "NumberOfRepetitions", "1");
    });
    let oc_ping = uds_wait_op_complete(&mut c1, "key-ping");
    let ping_txt = String::from_utf8_lossy(&oc_ping);
    assert!(ping_txt.contains("IPPing()"), "{ping_txt}");

    // 2. Subscription isolation: cannot see, modify, or delete ISP Subscription.1., nor hijack Recipient.
    let sub_get = uds_req(&mut c1, "os::ui-1", "os::02D105-T1", "sub-g", 1, |w| {
        w.str(1, "Device.LocalAgent.Subscription.");
    });
    let sub_txt = String::from_utf8_lossy(&sub_get);
    assert!(!sub_txt.contains("default-boot"), "app saw ISP subscription: {sub_txt}");
    assert!(!sub_txt.contains("du-done"), "app saw ISP subscription: {sub_txt}");

    let sub_del = uds_req(&mut c1, "os::ui-1", "os::02D105-T1", "sub-d", 6, |w| {
        w.bool(1, false).str(2, "Device.LocalAgent.Subscription.1.");
    });
    assert_eq!(get(&fields(&dig(&sub_del, &[7, 2, 2, 3])).unwrap(), 1), Some(Value::Fixed32(7006)));

    let sub_hijack = uds_req(&mut c1, "os::ui-1", "os::02D105-T1", "sub-a-bad", 5, |w| {
        w.bool(1, false).msg(2, |w| {
            w.str(1, "Device.LocalAgent.Subscription.")
                .msg(2, |w| {
                    w.str(1, "ID").str(2, "bad").bool(3, true);
                })
                .msg(2, |w| {
                    w.str(1, "Recipient").str(2, "Device.LocalAgent.Controller.1").bool(3, true);
                });
        });
    });
    assert_eq!(get(&fields(&dig(&sub_hijack, &[7, 2, 2, 3])).unwrap(), 1), Some(Value::Fixed32(7006)));

    // Adding without Recipient succeeds and assigns the app's own Controller row; app can see and delete it.
    let sub_add = uds_req(&mut c1, "os::ui-1", "os::02D105-T1", "sub-a-ok", 5, |w| {
        w.bool(1, false).msg(2, |w| {
            w.str(1, "Device.LocalAgent.Subscription.").msg(2, |w| {
                w.str(1, "ID").str(2, "ui-own").bool(3, true);
            });
        });
    });
    let add_txt = String::from_utf8_lossy(&sub_add);
    assert!(add_txt.contains("Device.LocalAgent.Subscription."), "{add_txt}");
    let own_row = uds_req(&mut c1, "os::ui-1", "os::02D105-T1", "sub-g2", 1, |w| {
        w.str(1, "Device.LocalAgent.Subscription.");
    });
    let own_txt = String::from_utf8_lossy(&own_row);
    assert!(own_txt.contains("ui-own") && !own_txt.contains("default-boot"), "{own_txt}");

    // 3. dot1oscli supported --json --first-level Device. shows permitted objects and hides Controller.
    let cli_out = Command::new(&symlink)
        .args(["--socket", sock.to_str().unwrap(), "supported", "--json", "--first-level", "Device."])
        .output()
        .unwrap();
    assert!(cli_out.status.success(), "{}", String::from_utf8_lossy(&cli_out.stderr));
    let parsed: serde_json::Value = serde_json::from_slice(&cli_out.stdout).unwrap();
    let map_obj = parsed.as_object().unwrap();
    assert!(map_obj.contains_key("Device.DeviceInfo."), "{map_obj:?}");
    assert!(!map_obj.contains_key("Device.LocalAgent.Controller."), "{map_obj:?}");
}

#[test]
fn bulkdata_profiles_push_limits_and_retention() {
    fn next_push(controller: &mut Controller) -> (String, serde_json::Value) {
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(12) {
            let body = controller.message();
            let ev = dig(&body, &[1, 8, 3]);
            if ev.is_empty() {
                continue;
            }
            let obj = text(&ev, &[1]);
            let name = text(&ev, &[2]);
            if name != "Push!" {
                continue;
            }
            let ev_fields = fields(&ev).unwrap();
            for entry in dot1os_management::usp::pb::all(&ev_fields, 3) {
                let kv = fields(entry.bytes()).unwrap();
                if get(&kv, 1).map(Value::str) == Some("Data") {
                    let raw = get(&kv, 2).map(Value::str).unwrap_or("");
                    let json: serde_json::Value = serde_json::from_str(raw).expect("valid BulkData JSON");
                    return (obj, json);
                }
            }
        }
        panic!("timed out waiting for Device.BulkData.Profile.*.Push!");
    }

    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let state = state("bulkdata");
    std::fs::create_dir_all(&state).unwrap();
    let authority = state.join("authority.pem");
    std::fs::write(&authority, controller::authority().pem()).unwrap();

    let _gateway = Gateway(
        command("mqtts://", &broker, &state, Path::new("/nowhere"), &authority)
            .env("DOT1OS_BULKDATA_MAX_PROFILES", "2")
            .env("DOT1OS_BULKDATA_MAX_PARAMS", "16")
            .env("DOT1OS_BULKDATA_MIN_INTERVAL", "2")
            .spawn()
            .unwrap(),
    );
    let mut controller = Controller::accept(&broker, "os::02D105-T1");
    controller.message();
    controller.message();

    assert_eq!(controller.read("Device.BulkData.Status"), "Enabled");
    assert_eq!(controller.read("Device.BulkData.MaxNumberOfProfiles"), "2");
    assert_eq!(controller.read("Device.BulkData.MaxNumberOfParameterReferences"), "16");
    assert_eq!(controller.read("Device.BulkData.MinReportingInterval"), "2");
    assert_eq!(controller.read("Device.BulkData.ParameterWildCardSupported"), "true");
    assert_eq!(controller.read("Device.BulkData.Protocols"), "USPEventNotif");
    assert_eq!(controller.read("Device.BulkData.EncodingTypes"), "JSON");

    // Subscribe to Push! on all profiles.
    let sub = controller.add(&[(
        "LocalAgent.Subscription.".into(),
        vec![
            ("ID", "bulk-push".into()),
            ("Enable", "true".into()),
            ("NotifType", "Event".into()),
            ("ReferenceList", "Device.BulkData.Profile.*.Push!".into()),
        ],
    )]);
    assert!(String::from_utf8_lossy(&sub).contains("LocalAgent.Subscription."), "{sub:?}");

    // Profile 1: Herder-style atomic Add with [Alias=="..."].Parameter. (ObjectHierarchy, Unix-Epoch, retain=2).
    let add1 = controller.add(&[
        (
            "BulkData.Profile.".into(),
            vec![
                ("Alias", "herder:dev:abcd1234".into()),
                ("Name", "device-uptime".into()),
                ("Enable", "true".into()),
                ("ReportingInterval", "2".into()),
                ("NumberOfRetainedFailedReports", "2".into()),
            ],
        ),
        (
            "BulkData.Profile.[Alias==\"herder:dev:abcd1234\"].Parameter.".into(),
            vec![("Reference", "Device.DeviceInfo.UpTime".into())],
        ),
    ]);
    assert!(String::from_utf8_lossy(&add1).contains("BulkData.Profile.1."), "{:?}", String::from_utf8_lossy(&add1));

    // Profile 2: wildcard parameter reference (NameValuePair, ISO-8601).
    let add2 = controller.add(&[
        (
            "BulkData.Profile.".into(),
            vec![
                ("Alias", "wild".into()),
                ("Name", "device-info".into()),
                ("Enable", "true".into()),
                ("ReportingInterval", "2".into()),
            ],
        ),
        (
            "BulkData.Profile.[Alias==\"wild\"].Parameter.".into(),
            vec![("Reference", "Device.DeviceInfo.ModelName".into())],
        ),
        (
            "BulkData.Profile.[Alias==\"wild\"].Parameter.".into(),
            vec![("Reference", "Device.DeviceInfo.SoftwareVersion".into())],
        ),
    ]);
    assert!(String::from_utf8_lossy(&add2).contains("BulkData.Profile.2."), "{:?}", String::from_utf8_lossy(&add2));
    controller.set_in("Device.BulkData.Profile.2.JSONEncoding.", "ReportFormat", "NameValuePair");
    controller.set_in("Device.BulkData.Profile.2.JSONEncoding.", "ReportTimestamp", "ISO-8601");

    // Controller ownership is populated automatically.
    assert_eq!(controller.read("Device.BulkData.Profile.1.Controller"), "Device.LocalAgent.Controller.1");
    assert_eq!(controller.read("Device.BulkData.Profile.2.Controller"), "Device.LocalAgent.Controller.1");

    // Limit enforcement: 3rd profile exceeds MaxNumberOfProfiles=2.
    let add3 = controller
        .add(&[("BulkData.Profile.".into(), vec![("Alias", "too-many".into()), ("ReportingInterval", "10".into())])]);
    assert!(
        String::from_utf8_lossy(&add3).contains("MaxNumberOfProfiles"),
        "expected MaxNumberOfProfiles refusal, got {:?}",
        String::from_utf8_lossy(&add3)
    );

    // Limit enforcement: broad wildcard exceeds MaxNumberOfParameterReferences=16.
    let wide = controller.add(&[("BulkData.Profile.2.Parameter.".into(), vec![("Reference", "Device.".into())])]);
    assert!(
        String::from_utf8_lossy(&wide).contains("MaxNumberOfParameterReferences"),
        "expected MaxNumberOfParameterReferences refusal, got {:?}",
        String::from_utf8_lossy(&wide)
    );

    // Limit enforcement: ReportingInterval below MinReportingInterval=2 fails.
    let fast = controller.set_in("Device.BulkData.Profile.1.", "ReportingInterval", "1");
    assert!(
        String::from_utf8_lossy(&fast).contains("MinReportingInterval"),
        "expected MinReportingInterval refusal, got {:?}",
        String::from_utf8_lossy(&fast)
    );

    // Wait for initial Push! from both profiles.
    let mut saw_p1 = false;
    let mut saw_p2 = false;
    while !(saw_p1 && saw_p2) {
        let (obj, json) = next_push(&mut controller);
        let report = json["Report"].as_array().expect("Report array");
        assert!(!report.is_empty());
        if obj == "Device.BulkData.Profile.1." {
            assert!(report[0]["CollectionTime"].is_u64(), "{json}");
            assert!(report[0]["Device"]["DeviceInfo"]["UpTime"].is_u64(), "{json}");
            saw_p1 = true;
        } else if obj == "Device.BulkData.Profile.2." {
            assert!(report[0]["CollectionTime"].as_str().is_some_and(|s| s.ends_with('Z')), "{json}");
            assert!(report[0]["Device.DeviceInfo.ModelName"].is_string(), "{json}");
            assert!(report[0]["Device.DeviceInfo.SoftwareVersion"].is_string(), "{json}");
            saw_p2 = true;
        }
    }

    // Disconnect broker for > 2.5 s so Profile 1 retains at least one failed report, then reconnect.
    drop(controller);
    std::thread::sleep(Duration::from_millis(2600));
    let mut controller = Controller::accept(&broker, "os::02D105-T1");
    controller.message();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut retained_ok = false;
    while Instant::now() < deadline {
        let (obj, json) = next_push(&mut controller);
        if obj == "Device.BulkData.Profile.1."
            && let Some(arr) = json["Report"].as_array()
            && arr.len() >= 2
        {
            let t0 = arr[0]["CollectionTime"].as_u64().unwrap_or(0);
            let t1 = arr[1]["CollectionTime"].as_u64().unwrap_or(0);
            assert!(t0 > 0 && t1 >= t0, "expected chronological retained reports: {json}");
            retained_ok = true;
            break;
        }
    }
    assert!(retained_ok, "expected Profile 1 to deliver retained failed reports after reconnect");
}

#[test]
fn subscriber_layer_persists_across_app_uninstall_blocks_provider_delete_and_resets() {
    use dot1os_management::usp::{pb::Writer, uds};
    use std::os::unix::net::UnixStream;

    fn uds_connect(sock: &Path, endpoint: &str) -> UnixStream {
        let mut s = UnixStream::connect(sock).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        s.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
        uds::send(&mut s, &[(uds::HANDSHAKE, endpoint.as_bytes())]).unwrap();
        let tlvs = uds::recv(&mut s).unwrap();
        assert!(tlvs.iter().any(|(t, _)| *t == uds::HANDSHAKE), "missing broker handshake");
        s
    }

    fn uds_req(
        s: &mut UnixStream,
        from: &str,
        to: &str,
        id: &str,
        kind: u64,
        build: impl FnOnce(&mut Writer),
    ) -> Vec<u8> {
        let mut msg = Writer::default();
        msg.msg(1, |w| {
            w.str(1, id).uint(2, kind);
        });
        msg.msg(2, |w| {
            w.msg(1, |w| {
                w.msg(kind as u32, build);
            });
        });
        let mut rec = Writer::default();
        rec.str(1, "1.3").str(2, to).str(3, from).msg(7, |w| {
            w.bytes(2, &msg.buf);
        });
        uds::send(s, &[(uds::RECORD, &rec.buf)]).unwrap();
        loop {
            let tlvs = uds::recv(s).unwrap();
            for (t, v) in tlvs {
                if t == uds::RECORD && String::from_utf8_lossy(&v).contains(id) {
                    return v;
                }
            }
        }
    }

    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let state = state("sub-layer");
    let apps_dir = state.join("apps");
    std::fs::create_dir_all(&apps_dir).unwrap();
    let blob = b"fake-sub-ui";
    let digest = dot1os_apps::sha256_hex(blob);

    let authority = state.join("authority.pem");
    std::fs::write(&authority, controller::authority().pem()).unwrap();
    let _gateway = Gateway(
        command("mqtts://", &broker, &state, Path::new("/nowhere"), &authority)
            .env("DOT1OS_APPS", &apps_dir)
            .spawn()
            .unwrap(),
    );
    let mut controller = Controller::accept(&broker, "os::02D105-T1");
    controller.message();
    controller.message();
    let soon = Instant::now();
    while controller.read("Device.SoftwareModules.ExecEnv.1.Status") != "Up" {
        assert!(soon.elapsed() < Duration::from_secs(5), "apps manager did not start");
        std::thread::sleep(Duration::from_millis(20));
    }
    std::fs::write(apps_dir.join(&digest), blob).unwrap();

    // Seed provider FriendlyName and a provider-owned LocalAgent.MTP row.
    controller.set("FriendlyName", "isp-default");
    let mtp_ans = controller.add(&[(
        "LocalAgent.MTP.".into(),
        vec![("Alias", "prov-mtp".into()), ("Protocol", "MQTT".into()), ("Enable", "false".into())],
    )]);
    assert!(dig(&mtp_ans, &[3]).is_empty(), "add provider MTP row failed: {}", String::from_utf8_lossy(&mtp_ans));

    // Add a subscriber role (Auto on app:: resolves to Subscriber).
    let ans = controller.add(&[(
        "LocalAgent.ControllerTrust.Role.".into(),
        vec![("Alias", "sub-ui".into()), ("Name", "sub-ui".into()), ("Enable", "true".into())],
    )]);
    assert!(dig(&ans, &[3]).is_empty(), "add role failed");
    let ans = controller.add(&[(
        "LocalAgent.ControllerTrust.Role.[Alias==\"sub-ui\"].Permission.".into(),
        vec![
            ("Alias", "p1".into()),
            ("Enable", "true".into()),
            ("Order", "1".into()),
            ("Targets", "Device.DeviceInfo.FriendlyName,Device.LocalAgent.MTP.".into()),
            ("Param", "rwxn".into()),
            ("Obj", "rwxn".into()),
            ("InstantiatedObj", "rwxn".into()),
        ],
    )]);
    assert!(dig(&ans, &[3]).is_empty(), "add perms failed");

    for (id, kind, about) in [
        ("du-done", "OperationComplete", "Device.SoftwareModules.InstallDU()"),
        ("du-del", "OperationComplete", "Device.SoftwareModules.DeploymentUnit.*.Uninstall()"),
    ] {
        let row = [("ID", id), ("NotifType", kind), ("ReferenceList", about), ("Enable", "true")]
            .map(|(k, v)| (k, v.to_string()))
            .to_vec();
        let _ = controller.add(&[("LocalAgent.Subscription.".to_string(), row)]);
    }
    let expect_op = |controller: &mut Controller, want: &str| {
        for _ in 0..10 {
            let msg = controller.message();
            if text(&msg, &[1, 8, 1]) == want {
                assert!(text(&msg, &[1, 8, 7, 5, 2]).is_empty(), "{want}: {}", text(&msg, &[1, 8, 7, 5, 2]));
                return;
            }
        }
        panic!("missing {want}");
    };

    let url = format!("file://subui:1.0@sha256:{digest}");
    controller.ask(7, |w| {
        w.str(1, "Device.SoftwareModules.InstallDU()")
            .str(2, "i1")
            .bool(3, true)
            .entry(4, "UUID", "u-sub")
            .entry(4, "URL", &url)
            .entry(4, "RequiredRoles", "sub-ui");
    });
    expect_op(&mut controller, "du-done");

    let sock = apps_dir.join(".broker/u-sub/broker_agent_path");
    let soon = Instant::now();
    while !sock.exists() {
        assert!(soon.elapsed() < Duration::from_secs(5), "broker socket did not appear");
        std::thread::sleep(Duration::from_millis(20));
    }

    let mut ui = uds_connect(&sock, "app::u-sub");
    // Subscriber edits FriendlyName and adds its own MTP row.
    let r = uds_req(&mut ui, "app::u-sub", "os::02D105-T1", "s1", 4, |w| {
        w.msg(2, |w| {
            w.str(1, "Device.DeviceInfo.").msg(2, |w| {
                w.str(1, "FriendlyName").str(2, "my-wifi-home");
            });
        });
    });
    assert!(!String::from_utf8_lossy(&r).contains("not"), "{}", String::from_utf8_lossy(&r));
    let r = uds_req(&mut ui, "app::u-sub", "os::02D105-T1", "a1", 5, |w| {
        w.msg(2, |w| {
            w.str(1, "Device.LocalAgent.MTP.")
                .msg(2, |w| {
                    w.str(1, "Alias").str(2, "sub-mtp");
                })
                .msg(2, |w| {
                    w.str(1, "Protocol").str(2, "UDS");
                })
                .msg(2, |w| {
                    w.str(1, "Enable").str(2, "false");
                });
        });
    });
    assert!(!String::from_utf8_lossy(&r).contains("error"), "{}", String::from_utf8_lossy(&r));
    assert_eq!(controller.read("Device.DeviceInfo.FriendlyName"), "my-wifi-home");
    assert_eq!(controller.read("Device.LocalAgent.MTPNumberOfEntries"), "2");

    // Subscriber cannot delete provider-owned MTP.1 (error 7006).
    let del = uds_req(&mut ui, "app::u-sub", "os::02D105-T1", "d1", 6, |w| {
        w.str(2, "Device.LocalAgent.MTP.1.");
    });
    let rec = dot1os_management::usp::pb::fields(&del).unwrap();
    let payload =
        dot1os_management::usp::pb::fields(dot1os_management::usp::pb::get(&rec, 7).unwrap().bytes()).unwrap();
    let msg =
        dot1os_management::usp::pb::fields(dot1os_management::usp::pb::get(&payload, 2).unwrap().bytes()).unwrap();
    let body = dot1os_management::usp::pb::fields(dot1os_management::usp::pb::get(&msg, 2).unwrap().bytes()).unwrap();
    let err = dot1os_management::usp::pb::fields(dot1os_management::usp::pb::get(&body, 3).unwrap().bytes()).unwrap();
    assert_eq!(
        dot1os_management::usp::pb::get(&err, 1).unwrap().uint(),
        7006,
        "expected USP 7006: {}",
        String::from_utf8_lossy(&del)
    );
    assert!(
        dot1os_management::usp::pb::get(&err, 2).unwrap().str().contains("provider-owned"),
        "expected provider-owned message: {}",
        String::from_utf8_lossy(&del)
    );
    assert_eq!(controller.read("Device.LocalAgent.MTPNumberOfEntries"), "2");

    // Uninstalling the UI app preserves subscriber edits and subscriber-added rows.
    controller.ask(7, |w| {
        w.str(1, "Device.SoftwareModules.DeploymentUnit.1.Uninstall()").str(2, "u1").bool(3, true);
    });
    expect_op(&mut controller, "du-del");
    assert_eq!(controller.read("Device.DeviceInfo.FriendlyName"), "my-wifi-home");
    assert_eq!(controller.read("Device.LocalAgent.MTPNumberOfEntries"), "2");

    // ResetSubscriberSettings() reverts FriendlyName and deletes subscriber row while keeping provider row.
    let resp = controller.ask(7, |w| {
        w.str(1, "Device.X_ISPX-CO_ResetSubscriberSettings()").str(2, "rs1").bool(3, true);
    });
    assert!(dig(&resp, &[2, 7, 1, 4]).is_empty(), "ResetSubscriberSettings failed: {}", String::from_utf8_lossy(&resp));
    assert_eq!(controller.read("Device.DeviceInfo.FriendlyName"), "isp-default");
    assert_eq!(controller.read("Device.LocalAgent.MTPNumberOfEntries"), "1");
    assert_eq!(controller.read("Device.LocalAgent.MTP.1.Alias"), "prov-mtp");

    // FactoryReset() succeeds synchronously and clears provider rows back to defaults.
    let resp = controller.ask(7, |w| {
        w.str(1, "Device.FactoryReset()").str(2, "fr1").bool(3, true);
    });
    assert!(dig(&resp, &[2, 7, 1, 4]).is_empty(), "FactoryReset failed: {}", String::from_utf8_lossy(&resp));
    assert_eq!(controller.read("Device.LocalAgent.MTPNumberOfEntries"), "0");
}

#[cfg(feature = "voice")]
#[test]
fn voice_registers_two_sip_clients_tracks_faults_leds_and_deregisters() {
    use std::net::UdpSocket;

    let dir = std::env::temp_dir().join(format!("dot1os-voice-gw-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let state = dir.join("state");
    let leds_dir = dir.join("leds");
    std::fs::create_dir_all(&state).unwrap();
    for name in ["green:voice", "amber:voice"] {
        let d = leds_dir.join(name);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("brightness"), "0\n").unwrap();
        std::fs::write(d.join("max_brightness"), "255\n").unwrap();
        std::fs::write(d.join("trigger"), "[none] timer default-on\n").unwrap();
    }

    let sip_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
    let sip_port = sip_sock.local_addr().unwrap().port();
    sip_sock.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let dereg_count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let stop_srv = stop.clone();
    let dereg_srv = dereg_count.clone();
    let sip_srv = std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        let hdr = |text: &str, name: &str| -> String {
            text.lines()
                .find_map(|l| {
                    let l = l.trim_end_matches('\r');
                    let (k, v) = l.split_once(':')?;
                    k.trim().eq_ignore_ascii_case(name).then(|| v.trim().to_string())
                })
                .unwrap_or_default()
        };
        while !stop_srv.load(std::sync::atomic::Ordering::Relaxed) {
            let Ok((n, peer)) = sip_sock.recv_from(&mut buf) else { continue };
            let text = String::from_utf8_lossy(&buf[..n]);
            let via = hdr(&text, "Via");
            let from = hdr(&text, "From");
            let to = hdr(&text, "To");
            let call_id = hdr(&text, "Call-ID");
            let cseq = hdr(&text, "CSeq");
            let auth = hdr(&text, "Authorization");
            let expires = hdr(&text, "Expires");
            let is_1001 = from.contains("1001@");
            let want_pw = if is_1001 { "pw-one" } else { "pw-two" };
            let want_user = if is_1001 { "1001" } else { "1002" };
            let req_uri = text.lines().next().unwrap_or("").split_whitespace().nth(1).unwrap_or("sip:127.0.0.1");
            if expires == "0" {
                dereg_srv.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let ok = format!(
                    "SIP/2.0 200 OK\r\nVia: {via}\r\nFrom: {from}\r\nTo: {to};tag=srv\r\nCall-ID: {call_id}\r\nCSeq: {cseq}\r\nExpires: 0\r\nContent-Length: 0\r\n\r\n"
                );
                let _ = sip_sock.send_to(ok.as_bytes(), peer);
                continue;
            }
            let nonce = "testnonce1";
            let ok_auth = if !auth.is_empty() {
                let ch = dot1os_voice::sip::auth::parse_challenge(&format!(
                    "Digest realm=\"lab\", nonce=\"{nonce}\", algorithm=MD5, qop=\"auth\""
                ))
                .unwrap();
                let nc = auth
                    .split(',')
                    .find_map(|p| p.trim().strip_prefix("nc="))
                    .and_then(|s| u32::from_str_radix(s.trim(), 16).ok())
                    .unwrap_or(1);
                let cnonce = auth
                    .split(',')
                    .find_map(|p| p.trim().strip_prefix("cnonce="))
                    .map(|s| s.trim().trim_matches('"'))
                    .unwrap_or("");
                let expected = dot1os_voice::sip::auth::digest_authorization(
                    &ch, want_user, want_pw, "REGISTER", req_uri, nc, cnonce,
                )
                .unwrap();
                let exp_resp = expected.split(',').find_map(|p| p.trim().strip_prefix("response=")).unwrap_or("");
                auth.contains(exp_resp)
            } else {
                false
            };
            let reply = if ok_auth {
                format!(
                    "SIP/2.0 200 OK\r\nVia: {via}\r\nFrom: {from}\r\nTo: {to};tag=srv\r\nCall-ID: {call_id}\r\nCSeq: {cseq}\r\nExpires: 120\r\nContent-Length: 0\r\n\r\n"
                )
            } else {
                format!(
                    "SIP/2.0 401 Unauthorized\r\nVia: {via}\r\nFrom: {from}\r\nTo: {to};tag=srv\r\nCall-ID: {call_id}\r\nCSeq: {cseq}\r\nWWW-Authenticate: Digest realm=\"lab\", nonce=\"{nonce}\", algorithm=MD5, qop=\"auth\"\r\nContent-Length: 0\r\n\r\n"
                )
            };
            let _ = sip_sock.send_to(reply.as_bytes(), peer);
        }
    });

    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let authority = dir.join("authority.pem");
    std::fs::write(&authority, controller::authority().pem()).unwrap();
    let _gateway = Gateway(
        command("mqtts://", &broker, &state, Path::new("/nowhere"), &authority)
            .env("DOT1OS_LEDS", &leds_dir)
            .spawn()
            .unwrap(),
    );
    let mut controller = Controller::accept(&broker, "os::02D105-T1");
    controller.message();
    controller.message();

    // Configure Voice LED triggers.
    let soon = Instant::now();
    while controller.read("Device.LEDs.LEDNumberOfEntries") != "2" {
        assert!(soon.elapsed() < Duration::from_secs(5), "led manager did not start");
        std::thread::sleep(Duration::from_millis(20));
    }
    let led1_name = controller.read("Device.LEDs.LED.1.Name");
    let (voice_led, fault_led) = if led1_name == "green:voice" { ("1", "2") } else { ("2", "1") };
    controller.set_in(&format!("Device.LEDs.LED.{voice_led}."), "X_ISPX-CO_Trigger", "voice");
    controller.set_in(&format!("Device.LEDs.LED.{fault_led}."), "X_ISPX-CO_Trigger", "voice-fault");

    // Add VoiceService.1 with two SIP.Network, two SIP.Client, and two CallControl.Line rows.
    let ans = controller.add(&[("Services.VoiceService.".into(), vec![("Alias", "main".into())])]);
    assert!(dig(&ans, &[3]).is_empty(), "add VoiceService failed: {}", String::from_utf8_lossy(&ans));
    for (alias, user, pw) in [("one", "1001", "pw-one"), ("two", "1002", "pw-two")] {
        let ans = controller.add(&[(
            "Services.VoiceService.1.SIP.Network.".into(),
            vec![
                ("Alias", alias.into()),
                ("Enable", "true".into()),
                ("RegistrarServer", "127.0.0.1".into()),
                ("RegistrarServerPort", sip_port.to_string()),
                ("RegistrarServerTransport", "UDP".into()),
                ("ServerDomain", "127.0.0.1".into()),
                ("RegisterExpires", "120".into()),
                ("TimerLoginRejected", "60".into()),
            ],
        )]);
        assert!(dig(&ans, &[3]).is_empty(), "add SIP.Network failed: {}", String::from_utf8_lossy(&ans));
        let idx = if alias == "one" { "1" } else { "2" };
        let ans = controller.add(&[(
            "Services.VoiceService.1.SIP.Client.".into(),
            vec![
                ("Alias", alias.into()),
                ("Enable", "true".into()),
                ("Network", format!("Device.Services.VoiceService.1.SIP.Network.{idx}")),
                ("RegisterURI", format!("sip:{user}@127.0.0.1")),
                ("AuthUserName", user.into()),
                ("AuthPassword", pw.into()),
            ],
        )]);
        assert!(dig(&ans, &[3]).is_empty(), "add SIP.Client failed: {}", String::from_utf8_lossy(&ans));
        let ans = controller.add(&[(
            "Services.VoiceService.1.CallControl.Line.".into(),
            vec![
                ("Alias", alias.into()),
                ("Enable", "true".into()),
                ("DirectoryNumber", user.into()),
                ("Provider", format!("Device.Services.VoiceService.1.SIP.Client.{idx}")),
            ],
        )]);
        assert!(dig(&ans, &[3]).is_empty(), "add CallControl.Line failed: {}", String::from_utf8_lossy(&ans));
    }

    let wait = Instant::now();
    while controller.read("Device.Services.VoiceService.1.SIP.Client.1.Status") != "Up"
        || controller.read("Device.Services.VoiceService.1.SIP.Client.2.Status") != "Up"
        || controller.read("Device.Services.VoiceService.1.CallControl.Line.1.Status") != "Up"
        || controller.read("Device.Services.VoiceService.1.CallControl.Line.2.Status") != "Up"
    {
        assert!(wait.elapsed() < Duration::from_secs(10), "SIP clients/lines did not reach Up");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(controller.read("Device.Services.VoiceService.1.CallControl.Line.1.CallStatus"), "Idle");
    assert_eq!(controller.read("Device.Services.VoiceService.1.CallControl.Line.2.CallStatus"), "Idle");
    assert_eq!(controller.read("Device.Services.VoiceService.1.SIP.Client.1.AuthPassword"), "");

    let wait_led = Instant::now();
    while std::fs::read_to_string(leds_dir.join("green:voice/brightness")).unwrap_or_default().trim() != "255" {
        assert!(wait_led.elapsed() < Duration::from_secs(5), "green:voice LED did not turn on");
        std::thread::sleep(Duration::from_millis(30));
    }
    assert_eq!(std::fs::read_to_string(leds_dir.join("amber:voice/brightness")).unwrap().trim(), "0");

    // Break client 2 password and verify Error_Registration + amber:voice fault LED.
    controller.set_in("Device.Services.VoiceService.1.SIP.Client.2.", "AuthPassword", "wrong");
    let wait_err = Instant::now();
    while controller.read("Device.Services.VoiceService.1.SIP.Client.2.Status") != "Error_Registration" {
        assert!(wait_err.elapsed() < Duration::from_secs(10), "client 2 did not reach Error_Registration");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(controller.read("Device.Services.VoiceService.1.SIP.Client.1.Status"), "Up");
    let wait_fault = Instant::now();
    while std::fs::read_to_string(leds_dir.join("amber:voice/brightness")).unwrap_or_default().trim() != "255" {
        assert!(wait_fault.elapsed() < Duration::from_secs(5), "amber:voice LED did not turn on");
        std::thread::sleep(Duration::from_millis(30));
    }

    // Disable client 1 and verify clean deregistration (Expires: 0).
    controller.set_in("Device.Services.VoiceService.1.SIP.Client.1.", "Enable", "false");
    let wait_off = Instant::now();
    while dereg_count.load(std::sync::atomic::Ordering::Relaxed) == 0 {
        assert!(wait_off.elapsed() < Duration::from_secs(5), "deregister was not sent");
        std::thread::sleep(Duration::from_millis(30));
    }

    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = sip_srv.join();
    let _ = std::fs::remove_dir_all(&dir);
}
