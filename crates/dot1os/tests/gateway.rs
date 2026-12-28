//! The whole control plane as it ships, managed by a stand-in controller.

mod controller;

use controller::{Controller, dig, text};
use dot1os_management::usp::pb::{Value, fields, get};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

struct Gateway(Child);

impl Drop for Gateway {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(broker: &TcpListener, state: &Path) -> Gateway {
    let child = Command::new(env!("CARGO_BIN_EXE_dot1os"))
        .arg("core")
        .env("DOT1OS_STATE", state)
        .env("DOT1OS_OUI", "02D105")
        .env("DOT1OS_SERIAL", "T1")
        .env("DOT1OS_USP_BROKER", broker.local_addr().unwrap().to_string())
        .env("DOT1OS_USP_CONTROLLER", "self::test")
        .spawn();
    Gateway(child.unwrap())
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
