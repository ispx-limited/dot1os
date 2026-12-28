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
    /// Packs an image with these settings and starts it.
    fn start(name: &str, settings: &str, ssh: u16) -> Router {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let folder = std::env::temp_dir().join(format!("dot1os-image-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = |file: &str| folder.join(file).to_str().unwrap().to_string();
        std::fs::write(path("dot1os.conf"), settings).unwrap();
        assert!(run("ssh-keygen", &["-q", "-t", "ed25519", "-N", "", "-f", &path("key")]).status.success());
        std::fs::copy(path("key.pub"), path("authorized_keys")).unwrap();
        let pack = root.join("image/pack.sh");
        let packed = run(pack.to_str().unwrap(), &["virt", folder.to_str().unwrap(), &path("image")]);
        assert!(packed.status.success(), "{}", String::from_utf8_lossy(&packed.stderr));

        let router = Router { name: format!("dot1os-image-{}-{name}", std::process::id()), folder };
        let share = format!("{}:/lab:ro", router.folder.display());
        let net = format!("user,id=wan,hostfwd=tcp:127.0.0.1:{ssh}-:22");
        // With -no-reboot the emulator ends when the router restarts.
        let started = run(
            "docker",
            &[
                "run",
                "-d",
                "--network",
                "host",
                "--name",
                &router.name,
                "-v",
                &share,
                "dot1os-emulator",
                "qemu-system-arm",
                "-M",
                "virt",
                "-cpu",
                "cortex-a7",
                "-m",
                "256",
                "-nographic",
                "-no-reboot",
                "-kernel",
                "/lab/image",
                "-netdev",
                &net,
                "-device",
                "virtio-net-device,netdev=wan",
            ],
        );
        assert!(started.status.success(), "{}", String::from_utf8_lossy(&started.stderr));
        router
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

#[test]
#[ignore = "needs an emulator, see make image-test"]
fn an_image_starts_is_managed_and_can_be_logged_in_to() {
    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    // 10.0.2.2 is this machine, as the emulated router sees it.
    let settings = format!(
        "DOT1OS_OUI=02D105\nDOT1OS_SERIAL=E1\nDOT1OS_WAN=eth0\nDOT1OS_SSH=yes\n\
         DOT1OS_USP_BROKER=10.0.2.2:{}\nDOT1OS_USP_CONTROLLER=self::test\n\
         DOT1OS_PROOF=ssh.Listening,usp.ControllerHeard\nDOT1OS_PROOF_SECONDS=60\n",
        broker.local_addr().unwrap().port()
    );
    let router = Router::start("good", &settings, 22022);
    let mut controller = Controller::accept(&broker, "os::02D105-E1");
    assert_eq!(text(&controller.message(), &[1, 8, 8, 3]), "E1");
    assert_eq!(text(&controller.message(), &[1, 8, 3, 2]), "Boot!");
    assert!(!router.console().contains("this start is good"), "the controller has not answered yet");
    assert_eq!(controller.read("Device.DHCPv4.Client.1.IPAddress"), "10.0.2.15");
    router.wait_for("this start is good", 20);
    controller.set("FriendlyName", "Lounge");
    assert_eq!(controller.read("Device.DeviceInfo.FriendlyName"), "Lounge");

    let users = router.ssh(22022, "ps w");
    for (user, name) in [("root", "link"), ("dhcp", "dhcp"), ("usp", "usp"), ("system", "system")] {
        let runs = |line: &str| line.contains(&format!(" {user} ")) && line.contains(&format!("/init {name}"));
        assert!(users.lines().any(runs), "{name} is not run by {user}:\n{users}");
    }
    let open = router.ssh(22022, "netstat -ltn; ls -ld / /run /etc/dot1os.conf; free");
    let listening = open.lines().filter(|line| line.contains("LISTEN")).collect::<Vec<_>>();
    assert!(listening.iter().all(|line| line.contains(":22 ")), "something else listens: {listening:?}");
    assert!(open.contains("drwxr-xr-x") && !open.contains("drwxrwxrwt"), "{open}");
    let contents = std::fs::read_to_string(router.folder.join("image.contents")).unwrap();
    for part in ["linux 6.", "dropbear 2", "busybox 1", "serde_json 1", "rustix 1"] {
        assert!(contents.lines().any(|line| line.starts_with(part)), "{part} is not in the list:\n{contents}");
    }
}

#[test]
#[ignore = "needs an emulator, see make image-test"]
fn a_start_that_is_not_proven_is_ended() {
    let settings = "DOT1OS_OUI=02D105\nDOT1OS_SERIAL=E2\nDOT1OS_WAN=eth0\nDOT1OS_SSH=yes\n\
                    DOT1OS_PROOF=ssh.Listening,usp.ControllerHeard\nDOT1OS_PROOF_SECONDS=10\n";
    let router = Router::start("bad", settings, 22023);
    router.wait_for("restarting: this start was not proven in time", 60);
    router.wait_for("reboot: Restarting system", 10);
    assert!(!router.console().contains("this start is good"));
}
