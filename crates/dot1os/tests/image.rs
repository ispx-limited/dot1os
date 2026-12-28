//! Starts whole images in an emulated router. `make image-test` runs these,
//! because they need Docker and the parts that `make image-parts` builds.

mod controller;

use controller::{Controller, text};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

fn run(program: &str, args: &[&str]) -> Output {
    Command::new(program).args(args).output().unwrap_or_else(|error| panic!("{program}: {error}"))
}

struct Router {
    name: String,
    folder: PathBuf,
}

impl Router {
    /// Packs an image with these settings and starts it in an emulated router
    /// that is as fast as `like`.
    fn start(like: &str, settings: &str, ssh: u16) -> Router {
        let image = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../image");
        let script = |name: &str| image.join(name).to_str().unwrap().to_string();
        let name = format!("dot1os-image-{}-{ssh}", std::process::id());
        let folder = std::env::temp_dir().join(&name);
        std::fs::create_dir_all(&folder).unwrap();
        let path = |file: &str| folder.join(file).to_str().unwrap().to_string();
        std::fs::write(path("dot1os.conf"), settings).unwrap();
        assert!(run("ssh-keygen", &["-q", "-t", "ed25519", "-N", "", "-f", &path("key")]).status.success());
        std::fs::copy(path("key.pub"), path("authorized_keys")).unwrap();
        let packed = run(&script("pack.sh"), &[like, folder.to_str().unwrap(), &path("image"), "emulated"]);
        assert!(packed.status.success(), "{}", String::from_utf8_lossy(&packed.stderr));

        let router = Router { name, folder };
        let net = format!("user,id=wan,hostfwd=tcp:127.0.0.1:{ssh}-:22");
        let image = router.folder.join("image");
        let device = ["-netdev", &net, "-device", "virtio-net-device,netdev=wan"];
        let started =
            run(&script("emulator/start.sh"), &[&[like, image.to_str().unwrap(), &router.name], &device[..]].concat());
        assert!(started.status.success(), "{}", String::from_utf8_lossy(&started.stderr));
        router
    }

    /// Seconds from the start of the kernel to a start that is proven good, by
    /// the router's own clock.
    fn good_after(&self) -> f32 {
        let said = "init: this start is good, ";
        self.wait_for(said, 60);
        let console = self.console();
        console.split(said).nth(1).unwrap().split(' ').next().unwrap().parse().unwrap()
    }

    /// What the router has said on its serial port.
    fn console(&self) -> String {
        String::from_utf8_lossy(&run("docker", &["logs", &self.name]).stdout).into_owned()
    }

    fn wait_for(&self, what: &str, limit: u64) -> Duration {
        let started = Instant::now();
        while !self.console().contains(what) {
            assert!(started.elapsed() < Duration::from_secs(limit), "no {what:?} in:\n{}", self.console());
            std::thread::sleep(Duration::from_millis(200));
        }
        started.elapsed()
    }

    fn ssh(&self, port: u16, command: &str) -> String {
        let key = self.folder.join("key");
        let out = run(
            "ssh",
            &[
                "-i",
                key.to_str().unwrap(),
                "-p",
                &port.to_string(),
                "-o",
                "StrictHostKeyChecking=no",
                "-o",
                "UserKnownHostsFile=/dev/null",
                "-o",
                "LogLevel=ERROR",
                "-o",
                "IdentitiesOnly=yes",
                "-o",
                "ConnectTimeout=20",
                "root@127.0.0.1",
                command,
            ],
        );
        assert!(out.status.success(), "{command}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).into_owned()
    }
}

impl Drop for Router {
    fn drop(&mut self) {
        run("docker", &["rm", "-f", &self.name]);
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

/// A router and the controller it called, which has not answered yet.
fn managed(like: &str, ssh: u16) -> (Router, Controller) {
    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    // 10.0.2.2 is this machine, as the emulated router sees it.
    let settings = format!(
        "DOT1OS_OUI=02D105\nDOT1OS_SERIAL=E1\nDOT1OS_WAN=eth0\nDOT1OS_SSH=yes\n\
         DOT1OS_USP_BROKER=10.0.2.2:{}\nDOT1OS_USP_CONTROLLER=self::test\n\
         DOT1OS_PROOF=ssh.Listening,usp.ControllerHeard\nDOT1OS_PROOF_SECONDS=60\n",
        broker.local_addr().unwrap().port()
    );
    let router = Router::start(like, &settings, ssh);
    let controller = Controller::accept(&broker, "os::02D105-E1");
    (router, controller)
}

/// `starts` is how many times the bootloader has counted before, in a part of
/// the flash that has room for 128.
fn the_count_is_reset(ssh: u16, starts: u32) {
    let (router, mut controller) = managed("linksys-whw03v2", ssh);
    controller.message();
    controller.message();
    // What the bootloader does: a record that says 1, for each start.
    router.ssh(
        ssh,
        &format!(
            r"(printf '\021\010\021\040\001\000\000\000\022\010\021\040'; dd if=/dev/zero bs=2036 count=1) 2>/dev/null >/tmp/1
              n=0; while [ $n != {starts} ]; do cat /tmp/1; n=$((n+1)); done >/dev/mtd0"
        ),
    );
    controller.read("Device.DeviceInfo.SerialNumber");
    router.good_after();
    // The next record says 0. It is on the first page when the rest was full.
    let page = starts % 128;
    let record = |page| {
        router.ssh(ssh, &format!("dd if=/dev/mtd0 bs=2048 skip={page} count=1 2>/dev/null | hexdump -C | head -1"))
    };
    assert!(record(page).contains("11 08 11 20 00 00 00 00  11 08 11 20"), "{}", record(page));
    assert!(record(page + 1).contains("ff ff ff ff ff ff ff ff"), "{}", record(page + 1));
}

/// Starts, is managed and is logged in to, all within these seconds and with
/// at most this memory in use.
fn a_good_start(like: &str, ssh: u16, seconds: f32, megabytes: u32) {
    let (router, mut controller) = managed(like, ssh);
    assert_eq!(text(&controller.message(), &[1, 8, 8, 3]), "E1");
    assert_eq!(text(&controller.message(), &[1, 8, 3, 2]), "Boot!");
    assert!(!router.console().contains("this start is good"), "the controller has not answered yet");
    assert_eq!(controller.read("Device.DHCPv4.Client.1.IPAddress"), "10.0.2.15");
    let took = router.good_after();
    controller.set("FriendlyName", "Lounge");
    assert_eq!(controller.read("Device.DeviceInfo.FriendlyName"), "Lounge");

    let users = router.ssh(ssh, "ps w");
    for (user, name) in [("root", "wan"), ("dhcp", "dhcp"), ("usp", "usp"), ("device", "device")] {
        let runs = |line: &str| line.contains(&format!(" {user} ")) && line.contains(&format!("/init {name}"));
        assert!(users.lines().any(runs), "{name} is not run by {user}:\n{users}");
    }
    let open = router.ssh(ssh, "netstat -ltn; ls -ld / /run /etc/dot1os.conf; free");
    let listening = open.lines().filter(|line| line.contains("LISTEN")).collect::<Vec<_>>();
    assert!(listening.iter().all(|line| line.contains(":22 ")), "something else listens: {listening:?}");
    assert!(open.contains("drwxr-xr-x") && !open.contains("drwxrwxrwt"), "{open}");
    let memory = open.lines().find(|line| line.starts_with("Mem:")).unwrap();
    let used = memory.split_whitespace().nth(2).unwrap().parse::<u32>().unwrap() / 1024;
    println!("{like}: good after {took} s of {seconds}, {used} MB of {megabytes} in use");
    assert!(took <= seconds && used <= megabytes);
    let contents = std::fs::read_to_string(router.folder.join("image.contents")).unwrap();
    for part in ["linux 6.", "dropbear 2", "busybox 1", "serde_json 1", "rustix 1"] {
        assert!(contents.lines().any(|line| line.starts_with(part)), "{part} is not in the list:\n{contents}");
    }
}

#[test]
#[ignore = "needs an emulator, see make image-test"]
fn a_velop_starts_is_managed_and_can_be_logged_in_to() {
    a_good_start("linksys-whw03v2", 22022, 2.0, 12);
}

#[test]
#[ignore = "needs an emulator, see make image-test"]
fn a_small_and_slow_router_does_too() {
    a_good_start("small", 22024, 4.0, 12);
}

#[test]
#[ignore = "needs an emulator, see make image-test"]
fn the_bootloader_is_told_that_a_start_was_good() {
    the_count_is_reset(22026, 1);
}

#[test]
#[ignore = "needs an emulator, see make image-test"]
fn a_full_count_of_starts_is_erased_first() {
    the_count_is_reset(22028, 128);
}

#[test]
#[ignore = "needs an emulator, see make image-test"]
fn a_start_that_is_not_proven_is_ended() {
    let settings = "DOT1OS_OUI=02D105\nDOT1OS_SERIAL=E2\nDOT1OS_WAN=eth0\nDOT1OS_SSH=yes\n\
                    DOT1OS_PROOF=ssh.Listening,usp.ControllerHeard\nDOT1OS_PROOF_SECONDS=10\n";
    let router = Router::start("linksys-whw03v2", settings, 22023);
    router.wait_for("restarting: this start was not proven in time", 90);
    router.wait_for("reboot: Restarting system", 20);
    assert!(!router.console().contains("this start is good"));
}
