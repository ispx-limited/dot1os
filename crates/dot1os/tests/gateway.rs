//! The whole control plane as it ships, managed by a stand-in controller.

use dot1os_usp::pb::{Value, Writer, fields, get};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

const SOON: Duration = Duration::from_secs(5);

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

/// The broker and the controller in one: it accepts the gateway's connection
/// and speaks USP down it.
struct Controller(TcpStream);

impl Controller {
    fn accept(broker: &TcpListener) -> Controller {
        broker.set_nonblocking(true).unwrap();
        let started = Instant::now();
        let stream = loop {
            match broker.accept() {
                Ok((stream, _)) => break stream,
                Err(_) if started.elapsed() < SOON => std::thread::sleep(Duration::from_millis(2)),
                Err(error) => panic!("the gateway did not connect: {error}"),
            }
        };
        stream.set_nonblocking(false).unwrap();
        stream.set_read_timeout(Some(SOON)).unwrap();
        let mut controller = Controller(stream);
        assert_eq!(controller.packet().0, 0x10);
        controller.0.write_all(&[0x20, 2, 0, 0]).unwrap();
        assert_eq!(controller.packet().0, 0x82);
        controller.0.write_all(&[0x90, 3, 0, 1, 0]).unwrap();
        controller
    }

    fn packet(&mut self) -> (u8, Vec<u8>) {
        let mut byte = [0];
        self.0.read_exact(&mut byte).expect("the gateway says something");
        let kind = byte[0];
        let (mut length, mut place) = (0, 0);
        loop {
            self.0.read_exact(&mut byte).unwrap();
            length |= usize::from(byte[0] & 0x7f) << place;
            place += 7;
            if byte[0] & 0x80 == 0 {
                break;
            }
        }
        let mut body = vec![0; length];
        self.0.read_exact(&mut body).unwrap();
        (kind, body)
    }

    /// The body of the next USP message.
    fn message(&mut self) -> Vec<u8> {
        loop {
            let (kind, body) = self.packet();
            if kind & 0xf0 == 0x30 {
                let topic = usize::from(u16::from_be_bytes([body[0], body[1]]));
                return dig(&body[topic + 4..], &[7, 2, 2]);
            }
        }
    }

    fn ask(&mut self, field: u32, build: impl FnOnce(&mut Writer)) -> Vec<u8> {
        let mut message = Writer::default();
        message.msg(1, |w| {
            w.str(1, "ask");
        });
        message.msg(2, |w| {
            w.msg(1, |w| {
                w.msg(field, build);
            });
        });
        let mut record = Writer::default();
        record.str(2, "os::02D105-T1").str(3, "self::test").msg(7, |w| {
            w.bytes(2, &message.buf);
        });
        let mut body = vec![0, 1, b'x'];
        body.extend(record.buf);
        assert!(body.len() < 0x4000);
        let length = [(body.len() % 128) as u8 | 0x80, (body.len() / 128) as u8];
        self.0.write_all(&[&[0x30], &length[..], &body].concat()).unwrap();
        self.message()
    }

    fn set(&mut self, name: &str, value: &str) -> Vec<u8> {
        self.ask(4, |w| {
            w.msg(2, |w| {
                w.str(1, "Device.DeviceInfo.").msg(2, |w| {
                    w.str(1, name).str(2, value);
                });
            });
        })
    }

    fn read(&mut self, path: &str) -> String {
        let answer = self.ask(1, |w| {
            w.str(1, path);
        });
        text(&answer, &[2, 1, 1, 4, 2, 2])
    }
}

fn dig(bytes: &[u8], trail: &[u32]) -> Vec<u8> {
    let step = |bytes: Vec<u8>, number: &u32| {
        let found = fields(&bytes).unwrap();
        get(&found, *number).unwrap_or(Value::Bytes(&[])).bytes().to_vec()
    };
    trail.iter().fold(bytes.to_vec(), step)
}

fn text(bytes: &[u8], trail: &[u32]) -> String {
    String::from_utf8(dig(bytes, trail)).unwrap()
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
    let mut controller = Controller::accept(&broker);
    assert_eq!(text(&controller.message(), &[1, 8, 8, 3]), "T1", "it says who it is");
    assert_eq!(text(&controller.message(), &[1, 8, 3, 2]), "Boot!", "and that it started");
    assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
}

#[test]
fn a_change_outlives_a_crash_and_a_restart() {
    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let state = state("change");
    let gateway = start(&broker, &state);
    let mut controller = Controller::accept(&broker);
    controller.message();
    controller.message();
    controller.set("FriendlyName", "Lounge");
    assert_eq!(controller.read(NAME), "Lounge");
    let refused = controller.set("UpTime", "1");
    let refused = dig(&refused, &[3]);
    assert_eq!(get(&fields(&refused).unwrap(), 1), Some(Value::Fixed32(7013)));

    // One manager dies. The other one does not notice, and the link survives.
    let usp = manager(&gateway, "usp");
    kill(&gateway, "system");
    assert_eq!(controller.read("Device.DeviceInfo.SerialNumber"), "T1", "its last state is kept");
    assert_eq!(manager(&gateway, "usp"), usp);

    // The one that talks to us dies, and calls again.
    let killed = Instant::now();
    kill(&gateway, "usp");
    let mut controller = Controller::accept(&broker);
    assert!(killed.elapsed() < Duration::from_secs(1), "{:?}", killed.elapsed());
    assert_eq!(text(&controller.message(), &[1, 8, 8, 3]), "T1");
    // The next thing it says is the answer. A Boot! here would be a lie.
    assert_eq!(controller.read(NAME), "Lounge");

    drop(gateway);
    let _gateway = start(&broker, &state);
    let mut controller = Controller::accept(&broker);
    controller.message();
    controller.message();
    assert_eq!(controller.read(NAME), "Lounge");
}
