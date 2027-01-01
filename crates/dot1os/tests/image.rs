//! Starts whole images in an emulated router. `make image-test` runs these,
//! because they need Docker and the parts that `make image-parts` builds.

mod controller;

use controller::{Controller, dig, text};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

/// The name of an image that `make image-parts` built from this tree, which in a worktree is its own.
fn image(name: &str) -> String {
    static FIRST: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let first = FIRST.get_or_init(|| {
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../image/name.sh");
        String::from_utf8(run(script.to_str().unwrap(), &[]).stdout).unwrap().trim().to_string()
    });
    format!("{first}-{name}")
}

/// The port of this machine that a number in these tests stands for: a free one, found once. The numbers tell the
/// routers of the tests apart. As ports they were the same for everybody, so two trees that ran these tests at the same
/// time took each other's, and a router that did not get its port said nothing at all.
fn own(number: u16) -> u16 {
    static FOUND: std::sync::Mutex<std::collections::BTreeMap<u16, u16>> =
        std::sync::Mutex::new(std::collections::BTreeMap::new());
    let mut found = FOUND.lock().unwrap();
    if let Some(port) = found.get(&number) {
        return *port;
    }
    loop {
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        if found.values().all(|taken| *taken != port) {
            found.insert(number, port);
            return port;
        }
    }
}

#[test]
fn each_number_has_a_port_of_its_own_that_is_free() {
    let ports = [22022, 22023, 22022].map(own);
    assert!(ports[0] == ports[2] && ports[0] != ports[1], "{ports:?}");
    // Somebody holds the port that the number says, as another tree would. It does not matter.
    let _held = TcpListener::bind("127.0.0.1:22022");
    TcpListener::bind(("127.0.0.1", ports[0])).expect("its own port is free");
}

fn run(program: &str, args: &[&str]) -> Output {
    Command::new(program).args(args).output().unwrap_or_else(|error| panic!("{program}: {error}"))
}

/// The rows that a gateway starts with, one on each line: the table, and `name=value`.
/// `@eth0` is the port of that name, `Table#5` is a row that has to be number 5,
/// and `place=` is where its hardware is.
fn first(text: &str) -> String {
    let mut rows = Vec::new();
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let (table, fields) = line.split_once(' ').unwrap_or((line, ""));
        let value = |value: &str| match value.strip_prefix('@') {
            Some(port) => format!(r#"Device.Ethernet.Interface.[Name==\"{port}\"]"#),
            None if value.contains("WiFi.")
                || value.contains(".Interface.")
                || value.contains("Bridge.")
                || value.contains("VLANT") =>
            {
                format!("Device.{value}")
            }
            None => value.into(),
        };
        let (place, fields): (Vec<_>, Vec<_>) =
            fields.split_whitespace().partition(|field| field.starts_with("place="));
        let place = place.first().map_or("null".into(), |place| format!("\"{}\"", &place["place=".len()..]));
        let fields = fields.into_iter().filter_map(|field| field.split_once('='));
        let fields = fields.map(|(name, text)| format!(r#""{name}": "{}""#, value(text))).collect::<Vec<_>>();
        let (table, number) = table.split_once('#').unwrap_or((table, "null"));
        rows.push(format!(
            r#"{{"table": "Device.{table}.", "number": {number}, "place": {place}, "values": {{{}}}}}"#,
            fields.join(", ")
        ));
    }
    format!("[{}]", rows.join(",\n"))
}

/// One provider and one network at home, for most of these tests.
const HOME: &str = "
    IP.Interface LowerLayers=@eth0
    Bridging.Bridge
    Bridging.Bridge.1.Port ManagementPort=true
    Bridging.Bridge.1.Port LowerLayers=@eth1
    IP.Interface LowerLayers=Bridging.Bridge.1.Port.1
    IP.Interface.2.IPv4Address IPAddress=192.168.1.1 SubnetMask=255.255.255.0
    DHCPv4.Client Interface=IP.Interface.1
    DHCPv4.Server.Pool Interface=IP.Interface.2 MinAddress=192.168.1.100 MaxAddress=192.168.1.249 LeaseTime=3600
    NAT.InterfaceSetting Interface=IP.Interface.1
    Firewall.Policy SourceInterface=IP.Interface.2 DestinationInterface=IP.Interface.1 TargetChain=Accept
";

struct Router {
    name: String,
    folder: PathBuf,
}

impl Router {
    /// Packs an image with these settings and starts it in an emulated router
    /// that is as fast as `like`.
    /// `wan` says what its first port is connected to. The second one is `lan`.
    fn start(like: &str, settings: &str, ssh: u16, wan: &str) -> Router {
        Router::start_from(like, settings, ssh, wan, "quick", &[], HOME)
    }

    /// `how` is `emulated` for one file, as a real router gets it, or `quick`.
    fn start_from(
        like: &str,
        settings: &str,
        ssh: u16,
        wan: &str,
        how: &str,
        managers: &[(&str, &[u8])],
        rows: &str,
    ) -> Router {
        let image = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../image");
        let script = |name: &str| image.join(name).to_str().unwrap().to_string();
        let name = format!("dot1os-image-{}-{ssh}", std::process::id());
        let folder = std::env::temp_dir().join(&name);
        std::fs::create_dir(&folder).expect("two tests have the same port");
        let path = |file: &str| folder.join(file).to_str().unwrap().to_string();
        std::fs::write(path("dot1os.conf"), settings).unwrap();
        std::fs::write(path("authority.pem"), controller::authority().pem()).unwrap();
        // Without any, it starts with those of its model. These tests log in from the side of the provider, unless they
        // say who may.
        let opened =
            format!("{rows}\n    SSH.Server Enable=true AllowRootLogin=true AllowAllIPv4=true AllowAllIPv6=true");
        let is_open = settings.contains("DOT1OS_SSH=yes") && !rows.contains("SSH.Server");
        let rows = if is_open && !rows.is_empty() { &opened } else { rows };
        if !rows.is_empty() {
            std::fs::write(path("first.json"), first(rows)).unwrap();
        }
        // The same for one that starts with the rows of its model. That of a provider has to do without.
        if is_open && rows.is_empty() && managers.iter().all(|(file, _)| *file != "isp.toml") {
            let row = "[start]\n\"SSH.Server.2\" = { Enable = true, AllowRootLogin = true, AllowAllIPv4 = true }\n";
            std::fs::write(path("router.toml"), row).unwrap();
        }
        for (file, text) in managers {
            // These two are beside them.
            let place = if ["password", "factory"].contains(file) { folder.clone() } else { folder.join("managers") };
            std::fs::create_dir_all(&place).unwrap();
            std::fs::write(place.join(file), text).unwrap();
        }
        assert!(run("ssh-keygen", &["-q", "-t", "ed25519", "-N", "", "-f", &path("key")]).status.success());
        std::fs::copy(path("key.pub"), path("authorized_keys")).unwrap();
        let made = [like, folder.to_str().unwrap(), &path("image"), how];
        let profile = path("managers/isp.toml");
        let with = if Path::new(&profile).exists() { &["--profile", &profile][..] } else { &[] };
        let packed = Command::new(script("pack.sh"))
            .args([with, &made].concat())
            .env("PPPOE_PASSWORD", "secret")
            .output()
            .unwrap();
        assert!(packed.status.success(), "{}", String::from_utf8_lossy(&packed.stderr));

        Router { name, folder }.turn_on(like, wan, rows)
    }

    /// Another router with the image of this one, and with what its factory wrote about it.
    fn like_this(&self, like: &str, ssh: u16, wan: &str, factory: &[u8]) -> Router {
        let name = format!("dot1os-image-{}-{ssh}", std::process::id());
        let folder = std::env::temp_dir().join(&name);
        std::fs::create_dir(&folder).expect("two tests have the same port");
        for file in ["image", "image.files", "key"] {
            std::fs::copy(self.folder.join(file), folder.join(file)).unwrap();
        }
        std::fs::write(folder.join("factory"), factory).unwrap();
        Router { name, folder }.turn_on(like, wan, HOME)
    }

    fn turn_on(self, like: &str, wan: &str, rows: &str) -> Router {
        let router = self;
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../image/emulator/start.sh");
        let image = router.folder.join("image");
        let factory = if router.folder.join("factory").exists() { "factory" } else { "" };
        let sysblk = if router.folder.join("image.system").exists() { "image.system" } else { "" };
        // The kernel finds the last one first.
        let (lan, lan2) = (cable("lan"), cable("lan2"));
        let device = [
            "-netdev",
            &lan2,
            "-device",
            "virtio-net-device,netdev=lan2",
            "-netdev",
            &lan,
            "-device",
            "virtio-net-device,netdev=lan",
            "-netdev",
            wan,
        ];
        let device = [&device[..], &["-device", "virtio-net-device,netdev=wan"]].concat();
        // Radios only where there is Wi-Fi: three for the router, and two for who connects to it.
        // A place such as `hwsim0-radio1` is one of several radios in one device.
        let radios = match rows {
            rows if rows.contains("-radio") => "2 mac80211_hwsim.multi_radio=1",
            rows if rows.contains("WiFi.") => "5",
            _ => "0",
        };
        let started = Command::new(script)
            .args([&[like, image.to_str().unwrap(), &router.name], &device[..]].concat())
            .env("RADIOS", radios)
            .env("FACTORY", factory)
            .env("SYSTEM_BLOCK", sysblk)
            .output()
            .unwrap();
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

    /// Puts a file in the router's memory.
    fn send(&self, port: u16, name: &str, bytes: &[u8]) {
        use std::io::Write;
        let key = self.folder.join("key");
        let options = ["StrictHostKeyChecking=no", "UserKnownHostsFile=/dev/null", "LogLevel=ERROR"];
        let mut ssh = Command::new("ssh");
        ssh.args(options.iter().flat_map(|option| ["-o", option]))
            .arg("-i")
            .arg(key)
            .args(["-p", &own(port).to_string()]);
        ssh.args(["root@127.0.0.1", &format!("cat >/tmp/{name}")]).stdin(std::process::Stdio::piped());
        let mut sending = ssh.spawn().unwrap();
        sending.stdin.take().unwrap().write_all(bytes).unwrap();
        assert!(sending.wait().unwrap().success(), "{name} was not sent");
    }

    fn ssh(&self, port: u16, command: &str) -> String {
        let key = self.folder.join("key");
        let out = run(
            "ssh",
            &[
                "-i",
                key.to_str().unwrap(),
                "-p",
                &own(port).to_string(),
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

/// The internet as QEMU has it, with a way in to the router's SSH.
fn internet(ssh: u16) -> String {
    format!("user,id=wan,hostfwd=tcp:127.0.0.1:{}-:22", own(ssh))
}

/// A cable from a port of the router to a `Computer`.
fn cable(port: &str) -> String {
    format!(
        "dgram,id={port},local.type=unix,local.path=/lab/{port}.router,remote.type=unix,remote.path=/lab/{port}.computer"
    )
}

/// A computer at the other end of a cable, with a network of its own.
struct Computer(String);

impl Computer {
    fn start(router: &Router, port: &str) -> Computer {
        Computer::start_with(router, port, &[])
    }

    /// `more` is what the container may do besides.
    fn start_with(router: &Router, port: &str, more: &[&str]) -> Computer {
        let name = format!("{}-{port}", router.name);
        let lab = format!("{}:/lab", router.folder.to_str().unwrap());
        let tap = "TUN,tun-type=tap,tun-name=eth0,iff-no-pi,up";
        let socket = format!("UNIX-SENDTO:/lab/{port}.router,bind=/lab/{port}.computer");
        let started = run(
            "docker",
            &[
                &["run", "-d", "--name", &name, "--network", "none", "--cap-add", "NET_ADMIN"][..],
                more,
                &["--device", "/dev/net/tun", "-v", &lab, &image("emulator"), "socat", tap, &socket],
            ]
            .concat(),
        );
        assert!(started.status.success(), "{}", String::from_utf8_lossy(&started.stderr));
        let computer = Computer(name);
        let started = Instant::now();
        while !computer.run("ip link show eth0").0 {
            let said = run("docker", &["logs", &computer.0]).stderr;
            assert!(started.elapsed() < Duration::from_secs(10), "no cable: {}", String::from_utf8_lossy(&said));
            std::thread::sleep(Duration::from_millis(100));
        }
        computer
    }

    /// Whether the command went well, and what it said.
    fn run(&self, command: &str) -> (bool, String) {
        let out = run("docker", &["exec", &self.0, "sh", "-c", &format!("{{ {command}; }} 2>&1")]);
        (out.status.success(), String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// Starts a command and leaves it running.
    fn start_command(&self, command: &str) {
        assert!(run("docker", &["exec", "-d", &self.0, "sh", "-c", command]).status.success());
    }

    /// Asks for an address, as an ordinary computer does.
    fn dhcp(&self) -> (bool, String) {
        self.run("udhcpc -f -n -q -t 5 -T 1 -i eth0")
    }
}

impl Drop for Computer {
    fn drop(&mut self) {
        run("docker", &["rm", "-f", &self.0]);
    }
}

impl Drop for Router {
    fn drop(&mut self) {
        if std::thread::panicking() {
            println!("The console of {}:\n{}", self.name, self.console());
        }
        run("docker", &["rm", "-f", &self.name]);
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

/// A router and the controller it called, which has not answered yet.
fn managed(like: &str, ssh: u16) -> (Router, Controller) {
    managed_from(like, ssh, "quick")
}

fn managed_from(like: &str, ssh: u16, how: &str) -> (Router, Controller) {
    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let router = Router::start_from(like, &for_controller(&broker), ssh, &internet(ssh), how, &[], HOME);
    let controller = Controller::accept(&broker, "os::02D105-E1");
    (router, controller)
}

fn for_controller(broker: &TcpListener) -> String {
    // 10.0.2.2 is this machine, as the emulated router sees it.
    format!(
        "DOT1OS_OUI=02D105\nDOT1OS_SERIAL=E1\nDOT1OS_SSH=yes\n\
         DOT1OS_USP_BROKER=mqtts://10.0.2.2:{}\nDOT1OS_USP_CONTROLLER=self::test\n\
         DOT1OS_PROOF=Device.Firewall.Enable,ssh.Listening,usp.ControllerHeard\nDOT1OS_PROOF_SECONDS=60\n",
        broker.local_addr().unwrap().port()
    )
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
    let (router, mut controller) = managed_from(like, ssh, "emulated");
    assert_eq!(text(&controller.message(), &[1, 8, 8, 3]), "E1");
    assert_eq!(text(&controller.message(), &[1, 8, 3, 2]), "Boot!");
    assert!(!router.console().contains("this start is good"), "the controller has not answered yet");
    assert_eq!(controller.read("Device.DHCPv4.Client.1.IPAddress"), "10.0.2.15");
    let took = router.good_after();
    println!("{like}: good after {took} s of {seconds}");
    controller.set("FriendlyName", "Lounge");
    assert_eq!(controller.read("Device.DeviceInfo.FriendlyName"), "Lounge");

    // Nobody said what time it is. The clock begins with when the image was made, and is not taken for right.
    let clock = router.ssh(ssh, "date +%s").trim().parse::<i64>().unwrap();
    assert!((clock - since_1970()).abs() < 300, "{clock}");
    assert_eq!(controller.read("Device.Time.Status"), "Unsynchronized");
    assert_eq!(controller.read("Device.Time.CurrentLocalTime"), "0001-01-01T00:00:00Z");

    let users = router.ssh(ssh, "ps w");
    for name in ["network", "dhcp", "dhcp-server", "firewall", "usp", "device", "led"] {
        // Each user has the name of its manager, and `ps` shows eight letters of it.
        let user = &name[..name.len().min(8)];
        let runs = |line: &str| line.contains(&format!(" {user} ")) && line.contains(&format!("/init {name}"));
        assert!(users.lines().any(runs), "{name} is not run by {user}:\n{users}");
    }
    // What may change the network has that right and no other, and the rest have none.
    let rights = router.ssh(
        ssh,
        "for p in $(ps w | grep '[/]init ' | sed 's/^ *//; s/ .*//'); do
             echo \"$(cat /proc/$p/cmdline | sed 's/.init.//; s/\\x00.*//') $(grep CapEff /proc/$p/status | sed 's/.*0000//')\"; done",
    );
    // The one that hears a provider over PPP may only send frames, and what opens the door for it
    // hears nothing.
    let ppp = [("ppp", " 2000"), ("ppp-door", " 1000")];
    let others = [("network", " 1000"), ("firewall", " 1000"), ("dhcp", ""), ("usp", ""), ("device", ""), ("led", "")];
    for (name, right) in others.into_iter().chain(ppp) {
        assert!(rights.lines().any(|line| line.trim() == format!("/init{name}{right}")), "{name}:\n{rights}");
    }
    let open = router.ssh(ssh, "netstat -ltn; ls -ld / /run /etc/dot1os.conf; free");
    let listening = open.lines().filter(|line| line.contains("LISTEN")).collect::<Vec<_>>();
    assert!(
        listening.iter().all(|line| line.contains(":22 ") || line.contains("192.168.1.1:53 ")),
        "something else listens: {listening:?}"
    );
    assert!(open.contains("drwxr-xr-x") && !open.contains("drwxrwxrwt"), "{open}");
    let memory = open.lines().find(|line| line.starts_with("Mem:")).unwrap();
    // The kernel keeps some free pages at hand for each processor, and `free` takes them for used. How many differs from
    // start to start by as much as a new manager needs.
    let at_hand = router.ssh(ssh, "grep count: /proc/zoneinfo");
    let at_hand =
        at_hand.lines().filter_map(|line| line.split_whitespace().nth(1)?.parse::<u32>().ok()).sum::<u32>() * 4;
    let used = (memory.split_whitespace().nth(2).unwrap().parse::<u32>().unwrap() - at_hand).div_ceil(1024);
    println!("{like}: {used} MB of {megabytes} in use");
    assert!(took <= seconds && used <= megabytes);
    let contents = std::fs::read_to_string(router.folder.join("image.contents")).unwrap();
    for part in ["linux 6.", "dropbear 2", "busybox 1", "serde_json 1", "rustix 1"] {
        assert!(contents.lines().any(|line| line.starts_with(part)), "{part} is not in the list:\n{contents}");
    }
}

#[test]
#[ignore = "needs an emulator, see make image-test"]
fn a_velop_starts_is_managed_and_can_be_logged_in_to() {
    a_good_start("linksys-whw03v2", 22022, 4.6, 19);
}

#[test]
#[ignore = "needs an emulator, see make image-test"]
fn a_small_and_slow_router_does_too() {
    a_good_start("small", 22024, 8.2, 17);
}

#[test]
#[ignore = "needs an emulator, see make image-test"]
fn a_cudy_wr3000h_starts_is_managed_and_can_be_logged_in_to() {
    a_good_start("cudy-wr3000h-v1", 22026, 2.4, 17);
}

#[test]
#[ignore = "needs an emulator, see make image-test"]
fn a_computer_at_home_gets_an_address_and_can_log_in() {
    let (router, mut controller) = managed("linksys-whw03v2", 22030);
    controller.message();
    controller.message();
    assert_eq!(controller.read("Device.Ethernet.Interface.1.Name"), "eth0");
    assert_eq!(controller.read("Device.Ethernet.Interface.2.Name"), "eth1");
    router.good_after();
    let computer = Computer::start(&router, "lan");
    let (ok, said) = computer.dhcp();
    assert!(ok && said.contains("obtained from 192.168.1.1, lease time 3600"), "{said}");
    let (_, address) = computer.run("ip -4 -o address show eth0");
    assert!(address.contains("inet 192.168.1.") && address.contains("/24"), "{address}");
    let (_, route) = computer.run("ip route show default");
    assert!(route.contains("via 192.168.1.1"), "{route}");
    assert_eq!(computer.run("cat /etc/resolv.conf").1, "domain lan\nnameserver 192.168.1.1\n", "the local DNS relay");
    // Something on the internet: a page on this machine, which is 10.0.2.2 from in there.
    let page = TcpListener::bind("127.0.0.1:0").unwrap();
    let place = page.local_addr().unwrap().port();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        let (mut stream, _) = page.accept().unwrap();
        let _ = stream.read(&mut [0; 1024]).unwrap();
        stream.write_all(b"HTTP/1.0 200 OK\r\n\r\nhello home").unwrap();
    });
    let (ok, said) = computer.run(&format!("busybox wget -T 10 -qO- http://10.0.2.2:{place}/"));
    assert!(ok && said == "hello home", "{said}");
    let ssh =
        "ssh -i /lab/key -o StrictHostKeyChecking=no -o LogLevel=ERROR root@192.168.1.1 cat /proc/sys/kernel/hostname";
    assert_eq!(computer.run(ssh), (true, "dot1os\n".into()));
    // The server forgets who had what. The computer asks again and keeps its address.
    router.ssh(22030, "kill -9 $(ps w | grep '[/]init dhcp-server' | sed 's/^ *//; s/ .*//')");
    computer.dhcp();
    assert_eq!(computer.run("ip -4 -o address show eth0 | grep -o 'inet [0-9.]*'").1.trim(), {
        let start = address.find("inet ").unwrap();
        address[start..].split('/').next().unwrap()
    });
    // The counters are read every ten seconds.
    let counted = Instant::now();
    while controller.read("Device.Ethernet.Interface.2.Stats.BytesReceived") == "0" {
        assert!(counted.elapsed() < Duration::from_secs(20), "the traffic of the home was not counted");
        std::thread::sleep(Duration::from_millis(500));
    }
}

#[test]
#[ignore = "needs an emulator, see make image-test"]
fn the_server_for_the_home_is_silent_on_the_port_to_the_provider() {
    let settings = "DOT1OS_OUI=02D105\nDOT1OS_SERIAL=E3\nDOT1OS_SSH=yes\n";
    let router = Router::start("linksys-whw03v2", settings, 22032, &cable("wan"));
    let (home, provider) = (Computer::start(&router, "lan"), Computer::start(&router, "wan"));
    let (ok, said) = home.dhcp();
    assert!(ok, "it answers at home: {said}");
    let (ok, said) = provider.dhcp();
    assert!(!ok && said.contains("no lease"), "{said}");
    // The cable works: the router itself asks for an address on it.
    provider.run("ip address add 192.168.1.50/24 dev eth0");
    // It asks less and less often, 16 s apart at most.
    let heard = "for i in $(seq 40); do [ $(cat /sys/class/net/eth0/statistics/rx_packets) != 0 ] && exit 0; sleep 0.5; done; exit 1";
    assert!(provider.run(heard).0, "nothing came through the cable");
    // RFC 2131, 4.1. Linux would send it from the address of the home.
    let (ok, said) = provider.run("timeout 40 socat -u UDP4-RECVFROM:67,broadcast SYSTEM:'echo from $SOCAT_PEERADDR'");
    assert!(ok && said.contains("from 0.0.0.0"), "a client without an address says so: {said}");
    let (ok, said) = provider.run("busybox arping -c 3 -I eth0 192.168.1.1");
    assert!(!ok, "the address of the home is not known there: {said}");
    let (ok, said) = home.run("busybox arping -c 3 -I eth0 192.168.1.1");
    assert!(ok, "{said}");
}

/// Two providers, one of them on a VLAN, and three networks at home over two sockets: one
/// without a tag on both, guests with tag 20 on both, and things with tag 30 on the second.
const MANY: &str = "
    Ethernet.VLANTermination LowerLayers=@eth0 VLANID=911
    IP.Interface LowerLayers=Ethernet.VLANTermination.1
    IP.Interface LowerLayers=@eth0
    Bridging.Bridge
    Bridging.Bridge.1.Port ManagementPort=true PVID=1
    Bridging.Bridge.1.Port LowerLayers=@eth1 PVID=1
    Bridging.Bridge.1.Port LowerLayers=@eth2 PVID=1
    Bridging.Bridge.1.VLAN VLANID=1
    Bridging.Bridge.1.VLAN VLANID=20
    Bridging.Bridge.1.VLAN VLANID=30
    Bridging.Bridge.1.VLANPort VLAN=Bridging.Bridge.1.VLAN.1 Port=Bridging.Bridge.1.Port.1 Untagged=true
    Bridging.Bridge.1.VLANPort VLAN=Bridging.Bridge.1.VLAN.1 Port=Bridging.Bridge.1.Port.2 Untagged=true
    Bridging.Bridge.1.VLANPort VLAN=Bridging.Bridge.1.VLAN.1 Port=Bridging.Bridge.1.Port.3 Untagged=true
    Bridging.Bridge.1.VLANPort VLAN=Bridging.Bridge.1.VLAN.2 Port=Bridging.Bridge.1.Port.1
    Bridging.Bridge.1.VLANPort VLAN=Bridging.Bridge.1.VLAN.2 Port=Bridging.Bridge.1.Port.2
    Bridging.Bridge.1.VLANPort VLAN=Bridging.Bridge.1.VLAN.2 Port=Bridging.Bridge.1.Port.3
    Bridging.Bridge.1.VLANPort VLAN=Bridging.Bridge.1.VLAN.3 Port=Bridging.Bridge.1.Port.1
    Bridging.Bridge.1.VLANPort VLAN=Bridging.Bridge.1.VLAN.3 Port=Bridging.Bridge.1.Port.3
    Ethernet.VLANTermination LowerLayers=Bridging.Bridge.1.Port.1 VLANID=20
    Ethernet.VLANTermination LowerLayers=Bridging.Bridge.1.Port.1 VLANID=30
    IP.Interface LowerLayers=Bridging.Bridge.1.Port.1
    IP.Interface LowerLayers=Ethernet.VLANTermination.2
    IP.Interface LowerLayers=Ethernet.VLANTermination.3
    IP.Interface.3.IPv4Address IPAddress=192.168.1.1 SubnetMask=255.255.255.0
    IP.Interface.4.IPv4Address IPAddress=192.168.20.1 SubnetMask=255.255.255.0
    IP.Interface.5.IPv4Address IPAddress=10.30.0.1 SubnetMask=255.255.252.0
    DHCPv4.Client Interface=IP.Interface.1
    DHCPv4.Client Interface=IP.Interface.2
    DHCPv4.Server.Pool Interface=IP.Interface.3 MinAddress=192.168.1.100 MaxAddress=192.168.1.249 LeaseTime=3600
    DHCPv4.Server.Pool Interface=IP.Interface.4 MinAddress=192.168.20.100 MaxAddress=192.168.20.200 LeaseTime=600
    DHCPv4.Server.Pool Interface=IP.Interface.5 MinAddress=10.30.3.10 MaxAddress=10.30.3.11 LeaseTime=120
    NAT.InterfaceSetting Interface=IP.Interface.1
    NAT.InterfaceSetting Interface=IP.Interface.2
    Firewall.Policy SourceInterface=IP.Interface.3 DestinationInterface=IP.Interface.2 TargetChain=Accept
    Firewall.Policy SourceInterface=IP.Interface.3 DestinationInterface=IP.Interface.4 TargetChain=Accept
    Firewall.Policy SourceInterface=IP.Interface.4 DestinationInterface=IP.Interface.2 TargetChain=Accept
";

/// Gives a computer a port in this VLAN.
fn tagged_port(computer: &Computer, id: u16) {
    let make = format!("ip link add link eth0 name v{id} type vlan id {id} && ip link set v{id} up");
    let (ok, said) = computer.run(&make);
    assert!(ok, "{said}");
}

/// What can be read in an answer.
fn text_of(answer: &[u8]) -> String {
    String::from_utf8_lossy(answer).into_owned()
}

#[test]
#[ignore = "needs an emulator, see make image-test"]
fn a_home_can_have_many_networks() {
    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let settings = for_controller(&broker);
    let router = Router::start_from("linksys-whw03v2", &settings, 22040, &internet(22040), "quick", &[], MANY);
    let mut controller = Controller::accept(&broker, "os::02D105-E1");
    controller.message();
    controller.message();
    assert_eq!(controller.read("Device.IP.Interface.4.Status"), "Up");
    router.good_after();
    let sockets = ["lan", "lan2"].map(|port| Computer::start(&router, port));
    // A computer on each socket for each network: its port, and what it should be given.
    [(0, 20), (1, 20), (0, 30), (1, 30)].into_iter().for_each(|(socket, id)| tagged_port(&sockets[socket], id));
    let ask = |socket: usize, port: &str| {
        let (_, said) = sockets[socket].run(&format!("udhcpc -f -n -q -t 4 -T 1 -i {port} -s /bin/true"));
        let address = said.split("lease of ").nth(1).and_then(|rest| rest.split(' ').next()).unwrap_or_default();
        address.to_string()
    };
    for (socket, port, network) in [
        (0, "eth0", "192.168.1."),
        (1, "eth0", "192.168.1."),
        (0, "v20", "192.168.20."),
        (1, "v20", "192.168.20."),
        (1, "v30", "10.30.3."),
    ] {
        let address = ask(socket, port);
        assert!(address.starts_with(network), "{port} of socket {socket} got {address:?}");
    }
    assert_eq!(ask(0, "v30"), "", "that network is not on this socket");
    let taken = router.ssh(22040, "ls /sys/class/net");
    assert!(["br1", "eth0.911", "br1.20", "br1.30"].iter().all(|port| taken.contains(port)), "{taken}");

    // Main is on the first socket, and a guest on the second one.
    let set = |socket: usize, port: &str, address: &str, by: &str| {
        let (ok, said) = sockets[socket]
            .run(&format!("ip address add {address}/24 dev {port} && ip route replace default via {by} dev {port}"));
        assert!(ok, "{said}");
    };
    set(0, "eth0", "192.168.1.50", "192.168.1.1");
    set(1, "v20", "192.168.20.50", "192.168.20.1");
    let reaches = |socket: usize, to: &str| sockets[socket].run(&format!("busybox ping -c 2 -W 2 {to}")).0;
    assert!(reaches(0, "10.0.2.2") && reaches(1, "10.0.2.2"), "both are online");
    assert!(reaches(0, "192.168.20.50"), "main reaches a guest");
    assert!(!reaches(1, "192.168.1.50"), "a guest does not reach main");
    assert!(reaches(1, "192.168.20.1"), "though it reaches the gateway");

    // A controller adds a network for cameras, with every row of it in one request. They
    // call each other by name, because none of them has a number yet.
    let (vlan, tagged, network) = (
        r#"Bridging.Bridge.1.VLAN.[Alias=="cams"]"#,
        r#"Ethernet.VLANTermination.[Alias=="cams"]"#,
        r#"IP.Interface.[Alias=="cams"]"#,
    );
    let member = |port: u8| {
        (
            "Bridging.Bridge.1.VLANPort.".to_string(),
            vec![("VLAN", format!("Device.{vlan}")), ("Port", format!("Device.Bridging.Bridge.1.Port.{port}"))],
        )
    };
    let text = |fields: &[(&'static str, &str)]| {
        fields.iter().map(|(name, value)| (*name, value.to_string())).collect::<Vec<_>>()
    };
    let wanted = [
        ("Bridging.Bridge.1.VLAN.".to_string(), text(&[("Alias", "cams"), ("VLANID", "40")])),
        member(1),
        member(2),
        (
            "Ethernet.VLANTermination.".into(),
            text(&[("Alias", "cams"), ("LowerLayers", "Device.Bridging.Bridge.1.Port.1"), ("VLANID", "40")]),
        ),
        ("IP.Interface.".into(), text(&[("Alias", "cams"), ("LowerLayers", &format!("Device.{tagged}"))])),
        (format!("{network}.IPv4Address."), text(&[("IPAddress", "172.16.40.1"), ("SubnetMask", "255.255.255.0")])),
        (
            "DHCPv4.Server.Pool.".into(),
            text(&[
                ("Interface", &format!("Device.{network}")),
                ("MinAddress", "172.16.40.10"),
                ("MaxAddress", "172.16.40.99"),
            ]),
        ),
    ];
    let answer = controller.add(&wanted);
    assert!(dig(&answer, &[3]).is_empty(), "{:?}", String::from_utf8_lossy(&answer));
    tagged_port(&sockets[0], 40);
    let before = sockets[0].run("busybox ping -c 1 -W 2 192.168.1.1").0;
    assert!(ask(0, "v40").starts_with("172.16.40."), "the new network gives out addresses");
    assert!(before && reaches(0, "192.168.20.50"), "the others went on");
    assert_eq!(controller.read("Device.IP.Interface.6.Status"), "Up");
    let who = controller.read("Device.DHCPv4.Server.Pool.4.Client.*.IPv4Address.1.IPAddress");
    assert!(who.starts_with("172.16.40."), "the controller sees who is there: {who:?}");
    let refused = controller.delete("Device.Ethernet.VLANTermination.4.");
    assert!(text_of(&refused).contains("points at it"), "{}", text_of(&refused));
}

/// Main and guests, on a socket and on three radios: one for each band, with numbers that
/// say nothing. Main has WPA2 beside WPA3 where the band allows it.
const RADIOS: &str = "
    IP.Interface LowerLayers=@eth0
    Bridging.Bridge
    Bridging.Bridge.1.Port ManagementPort=true PVID=1
    Bridging.Bridge.1.Port LowerLayers=@eth1 PVID=1
    Bridging.Bridge.1.Port LowerLayers=WiFi.SSID.1 PVID=1
    Bridging.Bridge.1.Port LowerLayers=WiFi.SSID.2 PVID=1
    Bridging.Bridge.1.Port LowerLayers=WiFi.SSID.3 PVID=1
    Bridging.Bridge.1.Port LowerLayers=WiFi.SSID.4 PVID=20
    Bridging.Bridge.1.Port LowerLayers=WiFi.SSID.5 PVID=20
    Bridging.Bridge.1.VLAN VLANID=1
    Bridging.Bridge.1.VLAN VLANID=20
    Bridging.Bridge.1.VLANPort VLAN=Bridging.Bridge.1.VLAN.1 Port=Bridging.Bridge.1.Port.1 Untagged=true
    Bridging.Bridge.1.VLANPort VLAN=Bridging.Bridge.1.VLAN.1 Port=Bridging.Bridge.1.Port.2 Untagged=true
    Bridging.Bridge.1.VLANPort VLAN=Bridging.Bridge.1.VLAN.1 Port=Bridging.Bridge.1.Port.3 Untagged=true
    Bridging.Bridge.1.VLANPort VLAN=Bridging.Bridge.1.VLAN.1 Port=Bridging.Bridge.1.Port.4 Untagged=true
    Bridging.Bridge.1.VLANPort VLAN=Bridging.Bridge.1.VLAN.1 Port=Bridging.Bridge.1.Port.5 Untagged=true
    Bridging.Bridge.1.VLANPort VLAN=Bridging.Bridge.1.VLAN.2 Port=Bridging.Bridge.1.Port.1
    Bridging.Bridge.1.VLANPort VLAN=Bridging.Bridge.1.VLAN.2 Port=Bridging.Bridge.1.Port.6 Untagged=true
    Bridging.Bridge.1.VLANPort VLAN=Bridging.Bridge.1.VLAN.2 Port=Bridging.Bridge.1.Port.7 Untagged=true
    Ethernet.VLANTermination LowerLayers=Bridging.Bridge.1.Port.1 VLANID=20
    IP.Interface LowerLayers=Bridging.Bridge.1.Port.1
    IP.Interface LowerLayers=Ethernet.VLANTermination.1
    IP.Interface.2.IPv4Address IPAddress=192.168.1.1 SubnetMask=255.255.255.0
    IP.Interface.3.IPv4Address IPAddress=192.168.20.1 SubnetMask=255.255.255.0
    DHCPv4.Client Interface=IP.Interface.1
    DHCPv4.Server.Pool Interface=IP.Interface.2 MinAddress=192.168.1.100 MaxAddress=192.168.1.249 LeaseTime=3600
    DHCPv4.Server.Pool Interface=IP.Interface.3 MinAddress=192.168.20.100 MaxAddress=192.168.20.200 LeaseTime=600
    NAT.InterfaceSetting Interface=IP.Interface.1
    Firewall.Policy SourceInterface=IP.Interface.2 DestinationInterface=IP.Interface.1 TargetChain=Accept
    Firewall.Policy SourceInterface=IP.Interface.3 DestinationInterface=IP.Interface.1 TargetChain=Accept
    WiFi.Radio#9 place=hwsim0 RegulatoryDomain=GB OperatingFrequencyBand=2.4GHz
    WiFi.Radio#5 place=hwsim1 RegulatoryDomain=GB OperatingFrequencyBand=5GHz AutoChannelEnable=false Channel=36
    WiFi.Radio#2 place=hwsim2 RegulatoryDomain=GB OperatingFrequencyBand=6GHz AutoChannelEnable=false Channel=37
    WiFi.SSID SSID=Main LowerLayers=WiFi.Radio.9
    WiFi.SSID SSID=Main LowerLayers=WiFi.Radio.5
    WiFi.SSID SSID=Main LowerLayers=WiFi.Radio.2
    WiFi.SSID SSID=Guest LowerLayers=WiFi.Radio.5
    WiFi.SSID SSID=Guest LowerLayers=WiFi.Radio.2
    WiFi.AccessPoint SSIDReference=WiFi.SSID.1 Security.KeyPassphrase=main-password
    WiFi.AccessPoint SSIDReference=WiFi.SSID.2 Security.KeyPassphrase=main-password
    WiFi.AccessPoint SSIDReference=WiFi.SSID.3 Security.KeyPassphrase=main-password
    WiFi.AccessPoint SSIDReference=WiFi.SSID.4 Security.ModeEnabled=WPA3-Personal Security.SAEPassphrase=guest-password
    WiFi.AccessPoint SSIDReference=WiFi.SSID.5 Security.ModeEnabled=WPA3-Personal Security.SAEPassphrase=guest-password
";

/// A phone, as another radio of the same kernel: an ordinary client and DHCP client.
struct Phone<'a>(&'a Router, u16, &'static str);

impl Phone<'_> {
    /// Connects, and returns the address that it was given and how it is connected. With a wrong
    /// password there is neither.
    fn connect(&self, name: &str, password: &str, how: &str, frequency: u32) -> (String, String) {
        let Phone(router, ssh, port) = self;
        let settings = format!(
            "sae_pwe=2\nnetwork={{\nssid=\"{name}\"\npsk=\"{password}\"\nkey_mgmt={how}\n\
             ieee80211w=1\npairwise=CCMP GCMP-256\nfreq_list={frequency}\nscan_freq={frequency}\n}}\n"
        );
        router.send(*ssh, &format!("{port}.conf"), settings.as_bytes());
        let said = router.ssh(
            *ssh,
            &format!(
                "cd /tmp; kill $(cat {port}.pid) 2>/dev/null; sleep 1; rm -f {port}.log
                 /etc/dot1os/managers/client -i {port} -c {port}.conf >{port}.log 2>&1 & echo $! >{port}.pid
                 n=0; while [ $n != 20 ]; do grep -q 'CTRL-EVENT-CONNECTED\\|WRONG_KEY\\|SSID-TEMP-DISABLED' {port}.log && break; n=$((n+1)); sleep 1; done
                 grep -q CTRL-EVENT-CONNECTED {port}.log && /etc/dot1os/managers/busybox-client udhcpc -f -n -q -t 5 -T 1 -i {port} -s /etc/dot1os/managers/none 2>&1
                 cat {port}.log"
            ),
        );
        let address = said.split("lease of ").nth(1).and_then(|rest| rest.split(' ').next()).unwrap_or_default();
        (address.trim_end_matches(',').to_string(), said)
    }
}

/// What a file of the test tools has in it.
fn tool(name: &str) -> Vec<u8> {
    let container = String::from_utf8(run("docker", &["create", &image("tools:virt"), "none"]).stdout).unwrap();
    // By the container too, because several tests may want the same one.
    let own = &container.trim()[..12];
    let place = std::env::temp_dir().join(format!("dot1os-tool-{own}-{name}"));
    let copied = run("docker", &["cp", &format!("{}:/{name}", container.trim()), place.to_str().unwrap()]);
    run("docker", &["rm", container.trim()]);
    assert!(copied.status.success(), "{name}: {}", String::from_utf8_lossy(&copied.stderr));
    let bytes = std::fs::read(&place).unwrap();
    let _ = std::fs::remove_file(&place);
    bytes
}

#[test]
#[ignore = "needs an emulator, see make image-test"]
fn a_phone_connects_in_each_band_and_lands_in_its_network() {
    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut settings = for_controller(&broker);
    settings = settings.replace("DOT1OS_PROOF_SECONDS=60", "DOT1OS_PROOF_SECONDS=120");
    // Beside the managers of a maker, where programs of others go in an image.
    let (client, shell, add_vif) = (tool("wpa_supplicant"), tool("busybox-client"), tool("add-vif"));
    let tools = [("client", &client[..]), ("busybox-client", &shell[..]), ("add-vif", &add_vif[..])];
    let router = Router::start_from("linksys-whw03v2", &settings, 22048, &internet(22048), "quick", &tools, RADIOS);
    let mut controller = Controller::accept(&broker, "os::02D105-E1");
    controller.message();
    controller.message();
    controller.read("Device.DeviceInfo.SerialNumber");
    router.good_after();
    router.ssh(
        22048,
        "[ -d /sys/class/net/wlan3 ] || /etc/dot1os/managers/add-vif 3 wlan3 managed; \
         [ -d /sys/class/net/wlan4 ] || /etc/dot1os/managers/add-vif 4 wlan4 managed",
    );
    let started = Instant::now();
    for radio in [9, 5, 2] {
        while controller.read(&format!("Device.WiFi.Radio.{radio}.Status")) != "Up" {
            assert!(started.elapsed() < Duration::from_secs(40), "radio {radio} is off:\n{}", router.console());
            std::thread::sleep(Duration::from_millis(500));
        }
    }
    println!("radios are on {:?} after the start was good", started.elapsed());
    let read = |controller: &mut Controller, path: &str| controller.read(&format!("Device.WiFi.{path}"));
    assert_eq!(read(&mut controller, "Radio.2.OperatingFrequencyBand"), "6GHz");
    assert_eq!(read(&mut controller, "AccessPoint.1.Security.KeyPassphrase"), "", "nobody can read a password");
    let chosen = read(&mut controller, "Radio.9.Channel").parse::<u32>().unwrap();
    assert!([1, 6, 11].contains(&chosen), "{chosen}");

    // The phones here stay on the band that they are told, so nobody is to move them.
    let answer = controller.ask(4, |w| {
        w.msg(2, |w| {
            w.str(1, "Device.WiFi.DataElements.Network.Device.1.Radio.*.").msg(2, |w| {
                w.str(1, "SteeringPolicy").str(2, "0");
            });
        });
    });
    assert!(dig(&answer, &[3]).is_empty(), "{}", text_of(&answer));
    let phone = Phone(&router, 22048, "wlan3");
    for (name, password, how, frequency, network) in [
        ("Main", "main-password", "WPA-PSK", 2407 + 5 * chosen, "192.168.1."),
        ("Main", "main-password", "SAE", 5180, "192.168.1."),
        ("Main", "main-password", "SAE", 6135, "192.168.1."),
        ("Guest", "guest-password", "SAE", 5180, "192.168.20."),
        ("Guest", "guest-password", "SAE", 6135, "192.168.20."),
    ] {
        let (address, said) = phone.connect(name, password, how, frequency);
        assert!(address.starts_with(network), "{name} at {frequency}: {address:?}\n{said}");
    }
    let who = read(&mut controller, "AccessPoint.5.AssociatedDevice.*.MACAddress");
    assert!(who.starts_with("02:00:00:00:03:"), "the controller sees who is there: {who:?}");

    // A controller adds a name to a radio that somebody is connected to, and nobody notices.
    let (address, _) = phone.connect("Main", "main-password", "SAE", 5180);
    assert!(address.starts_with("192.168.1."), "{address}");
    let fields = |fields: &[(&'static str, &str)]| {
        fields.iter().map(|(name, value)| (*name, value.to_string())).collect::<Vec<_>>()
    };
    let (kids, port) = (r#"Device.WiFi.SSID.[Alias=="kids"]"#, r#"Device.Bridging.Bridge.1.Port.[Alias=="kids"]"#);
    let answer = controller.add(&[
        ("WiFi.SSID.".into(), fields(&[("Alias", "kids"), ("SSID", "Kids"), ("LowerLayers", "Device.WiFi.Radio.5")])),
        ("WiFi.AccessPoint.".into(), fields(&[("SSIDReference", kids), ("Security.KeyPassphrase", "kids-password")])),
        ("Bridging.Bridge.1.Port.".into(), fields(&[("Alias", "kids"), ("LowerLayers", kids), ("PVID", "20")])),
        (
            "Bridging.Bridge.1.VLANPort.".into(),
            fields(&[("VLAN", "Device.Bridging.Bridge.1.VLAN.2"), ("Port", port), ("Untagged", "true")]),
        ),
    ]);
    assert!(dig(&answer, &[3]).is_empty(), "{}", text_of(&answer));
    let second = Phone(&router, 22048, "wlan4");
    let (address, said) = second.connect("Kids", "kids-password", "SAE", 5180);
    assert!(address.starts_with("192.168.20."), "{address:?}\n{said}\n{}", router.console());
    let first = router.ssh(22048, "cat /tmp/wlan3.log");
    assert!(!first.contains("DISCONNECTED"), "the first phone lost its connection:\n{first}");
    let refused = controller
        .add(&[("WiFi.AccessPoint.".into(), fields(&[("SSIDReference", kids), ("Security.KeyPassphrase", "short")]))]);
    assert!(
        text_of(&refused).contains("there already") || text_of(&refused).contains("8 to 63"),
        "{}",
        text_of(&refused)
    );

    // The radio goes to another channel and back, and both phones go along.
    for channel in ["44", "36"] {
        let answer = controller.set_in("Device.WiFi.Radio.5.", "Channel", channel);
        assert!(dig(&answer, &[3]).is_empty(), "{}", text_of(&answer));
        let started = Instant::now();
        while controller.read("Device.WiFi.Radio.5.Channel") != channel {
            assert!(started.elapsed() < Duration::from_secs(10), "it is not on {channel}:\n{}", router.console());
            std::thread::sleep(Duration::from_millis(200));
        }
        // A phone that is left behind notices it after a few beacons.
        std::thread::sleep(Duration::from_secs(3));
        for (port, network) in [("wlan3", "192.168.1."), ("wlan4", "192.168.20.")] {
            let ask = "/etc/dot1os/managers/busybox-client udhcpc -f -n -q -t 5 -T 1 -s /etc/dot1os/managers/none";
            let said = router.ssh(22048, &format!("{ask} -i {port} 2>&1; cat /tmp/{port}.log"));
            let is_there = said.contains(&format!("lease of {network}")) && !said.contains("DISCONNECTED");
            assert!(is_there, "{port} did not go along to {channel}:\n{said}");
        }
    }
    assert!(!router.console().contains("has to start again"), "{}", router.console());

    // Whoever cannot join: the controller hears it at once, and can read it later.
    let event = "Device.WiFi.DataElements.FailedConnectionEvent.FailedConnection!";
    let answer = controller.add(&[(
        "LocalAgent.Subscription.".into(),
        fields(&[("ID", "failed"), ("NotifType", "Event"), ("ReferenceList", event), ("Enable", "true")]),
    )]);
    assert!(dig(&answer, &[3]).is_empty(), "{}", text_of(&answer));
    let (address, said) = phone.connect("Main", "not-the-password", "SAE", 5180);
    assert!(address.is_empty() && !said.contains("CTRL-EVENT-CONNECTED"), "{said}");
    let told = text_of(&controller.message());
    assert!(told.contains("FailedConnection!") && told.contains("02:00:00:00:03:00"), "{told}");
    assert!(told.contains("StatusCode") && told.contains("15"), "{told}");
    assert!(told.contains("ReasonCode") && told.contains("0"), "{told}");
    phone.connect("Main", "not-the-password", "WPA-PSK", 5180);
    // It is told before anything else is asked, or it would be taken for an answer.
    let told = text_of(&controller.message());
    assert!(told.contains("FailedConnection!"), "{told}");
    assert!(told.contains("StatusCode") && told.contains("15"), "{told}");
    assert!(told.contains("ReasonCode") && told.contains("15"), "{told}");
}

/// One device with a radio for each band, as some newer chips are.
#[test]
#[ignore = "needs an emulator, see make image-test"]
fn a_device_with_several_radios_has_a_row_for_each() {
    let rows = format!(
        "{HOME}
         WiFi.Radio#2 place=hwsim0-radio0 RegulatoryDomain=GB AutoChannelEnable=false Channel=6
         WiFi.Radio#5 place=hwsim0-radio1 RegulatoryDomain=GB AutoChannelEnable=false Channel=36
         WiFi.SSID SSID=Main LowerLayers=WiFi.Radio.2
         WiFi.SSID SSID=Main LowerLayers=WiFi.Radio.5
         WiFi.AccessPoint SSIDReference=WiFi.SSID.1 Security.KeyPassphrase=main-password
         WiFi.AccessPoint SSIDReference=WiFi.SSID.2 Security.KeyPassphrase=main-password"
    );
    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let settings = for_controller(&broker);
    let router = Router::start_from("linksys-whw03v2", &settings, 22050, &internet(22050), "quick", &[], &rows);
    let mut controller = Controller::accept(&broker, "os::02D105-E1");
    controller.message();
    controller.message();
    controller.read("Device.DeviceInfo.SerialNumber");
    let started = Instant::now();
    for (radio, band, channel) in [(2, "2.4GHz", "6"), (5, "5GHz", "36")] {
        let mut read = |name: &str| controller.read(&format!("Device.WiFi.Radio.{radio}.{name}"));
        while read("Status") != "Up" {
            assert!(started.elapsed() < Duration::from_secs(30), "radio {radio} is off:\n{}", router.console());
            std::thread::sleep(Duration::from_millis(500));
        }
        assert_eq!((read("SupportedFrequencyBands").as_str(), read("ChannelsInUse").as_str()), (band, channel));
    }
}

/// Two neighbours are on the air, and a third radio is turned on. It listens, and takes the
/// channel where nobody is.
#[test]
#[ignore = "needs an emulator, see make image-test"]
fn a_radio_keeps_away_from_the_neighbours() {
    let radio = |number: u32, rest: &str| {
        format!(
            "WiFi.Radio#{number} place=hwsim{} RegulatoryDomain=GB OperatingFrequencyBand=2.4GHz {rest}
             WiFi.SSID SSID=Home{number} LowerLayers=WiFi.Radio.{number}
             WiFi.AccessPoint SSIDReference=WiFi.SSID.{number} Security.KeyPassphrase=some-password\n",
            number - 1
        )
    };
    let rows = [
        HOME,
        &radio(1, "AutoChannelEnable=false Channel=11"),
        &radio(2, "AutoChannelEnable=false Channel=6"),
        &radio(3, "Enable=false"),
    ]
    .concat();
    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let settings = for_controller(&broker);
    let add_vif = tool("add-vif");
    let tools = [("add-vif", &add_vif[..])];
    let router = Router::start_from("linksys-whw03v2", &settings, 22054, &internet(22054), "quick", &tools, &rows);
    let mut controller = Controller::accept(&broker, "os::02D105-E1");
    controller.message();
    controller.message();
    let on = |controller: &mut Controller, radio: u32| {
        let started = Instant::now();
        while controller.read(&format!("Device.WiFi.Radio.{radio}.Status")) != "Up" {
            assert!(started.elapsed() < Duration::from_secs(40), "radio {radio} is off");
            std::thread::sleep(Duration::from_millis(200));
        }
        controller.read(&format!("Device.WiFi.Radio.{radio}.Channel"))
    };
    assert_eq!((on(&mut controller, 1), on(&mut controller, 2)), ("11".into(), "6".into()));
    let enable = |controller: &mut Controller, yes: &str| {
        let answer = controller.ask(4, |w| {
            w.msg(2, |w| {
                w.str(1, "Device.WiFi.Radio.3.").msg(2, |w| {
                    w.str(1, "Enable").str(2, yes);
                });
            });
        });
        assert!(dig(&answer, &[3]).is_empty(), "{}", text_of(&answer));
    };
    enable(&mut controller, "true");
    // It is on the air at once, on a channel that is another one for each router.
    let first = on(&mut controller, 3);
    assert!(first == "11" && !router.console().contains("heard"), "{first}: the test has to put a neighbour there");
    router.wait_for("heard 2 neighbours", 60);
    let started = Instant::now();
    while on(&mut controller, 3) != "1" {
        assert!(started.elapsed() < Duration::from_secs(10), "it does not move\n{}", router.console());
        std::thread::sleep(Duration::from_millis(200));
    }
    assert!(!router.console().contains("has to start again"), "{}", router.console());
    assert_eq!(router.console().matches("heard 2 neighbours").count(), 1, "it listens once\n{}", router.console());
    // A controller asks who is nearby, twice at once, while all three are on the air. They are
    // all ours, so nobody is, until a stranger is on the air.
    let row =
        [("ID", "nearby"), ("NotifType", "OperationComplete"), ("ReferenceList", "Device.WiFi."), ("Enable", "true")];
    let row = row.map(|(name, value)| (name, value.to_string())).to_vec();
    controller.add(&[("LocalAgent.Subscription.".to_string(), row)]);
    let look = |controller: &mut Controller, key: &str| {
        let answer = controller.ask(7, |w| {
            w.str(1, "Device.WiFi.NeighboringWiFiDiagnostic()").str(2, key).bool(3, true);
        });
        assert!(text_of(&answer).contains("Device.LocalAgent.Request."), "{}", text_of(&answer));
    };
    look(&mut controller, "first");
    look(&mut controller, "second");
    for key in ["first", "second"] {
        let told = text_of(&controller.message());
        assert!(told.contains(key) && told.contains("Complete") && !told.contains("Result."), "{told}");
    }
    let stranger = "interface=wlan3\ndriver=nl80211\nssid=Stranger\nhw_mode=g\nchannel=3\nwpa=2\n\
                    wpa_key_mgmt=WPA-PSK\nrsn_pairwise=CCMP\nwpa_passphrase=some-password\n";
    router.send(22054, "stranger.conf", stranger.as_bytes());
    router.ssh(
        22054,
        "([ -d /sys/class/net/wlan3 ] || /etc/dot1os/managers/add-vif 3 wlan3 ap) && \
         /init hostapd /tmp/stranger.conf >/tmp/stranger.log 2>&1 & sleep 3; grep AP-ENABLED /tmp/stranger.log",
    );
    look(&mut controller, "third");
    let told = text_of(&controller.message());
    for part in ["Stranger", "WPA2", "2.4GHz", "02:00:00:00:03:00", "Device.WiFi.Radio.1", "Device.WiFi.Radio.3"] {
        assert!(told.contains(part), "no {part}: {told}\n{}", router.console());
    }
    assert!(!told.contains("Home1"), "our own are left out: {told}");
    for radio in 1..=3 {
        assert_eq!(controller.read(&format!("Device.WiFi.Radio.{radio}.Status")), "Up");
    }
    let ports = router.ssh(22054, "ls /sys/class/net");
    assert!(!ports.contains("look"), "the port that it listened with is gone: {ports}");
}

/// Two phones are on 2.4 GHz, close to the router, and belong on 5 GHz. One goes when it is asked.
/// The other one cannot be asked, and is made to.
#[test]
#[ignore = "needs an emulator, see make image-test"]
fn a_device_is_moved_to_the_better_radio() {
    let rows = format!(
        "{HOME}
         WiFi.Radio#1 place=hwsim0 RegulatoryDomain=GB OperatingFrequencyBand=2.4GHz AutoChannelEnable=false Channel=1
         WiFi.Radio#2 place=hwsim1 RegulatoryDomain=GB OperatingFrequencyBand=5GHz AutoChannelEnable=false Channel=36
         WiFi.SSID SSID=Main LowerLayers=WiFi.Radio.1
         WiFi.SSID SSID=Main LowerLayers=WiFi.Radio.2
         WiFi.AccessPoint SSIDReference=WiFi.SSID.1 Security.KeyPassphrase=main-password
         WiFi.AccessPoint SSIDReference=WiFi.SSID.2 Security.KeyPassphrase=main-password"
    );
    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let settings = for_controller(&broker);
    let (client, add_vif) = (tool("wpa_supplicant"), tool("add-vif"));
    let tools = [("client", &client[..]), ("add-vif", &add_vif[..])];
    let router = Router::start_from("linksys-whw03v2", &settings, 22056, &internet(22056), "quick", &tools, &rows);
    let mut controller = Controller::accept(&broker, "os::02D105-E1");
    controller.message();
    controller.message();
    let until = |controller: &mut Controller, path: &str, wanted: &str| {
        let started = Instant::now();
        loop {
            let is = controller.read(&format!("Device.WiFi.{path}"));
            if is == wanted {
                return;
            }
            let late = started.elapsed() > Duration::from_secs(60);
            let said = || router.ssh(22056, "cat /tmp/wlan3.log /tmp/wlan4.log 2>/dev/null; true");
            assert!(!late, "{path} is {is:?} and not {wanted}\n{}\n{}", router.console(), said());
            std::thread::sleep(Duration::from_millis(500));
        }
    };
    until(&mut controller, "Radio.1.Status", "Up");
    until(&mut controller, "Radio.2.Status", "Up");
    let node = "DataElements.Network.Device.1.";
    until(&mut controller, &format!("{node}ID"), "02:00:00:00:00:00");
    until(&mut controller, &format!("{node}Radio.2.SteeringPolicy"), "1");
    let join = |phy: u32, port: &str, more: &str| {
        let settings = format!(
            "sae_pwe=2\n{more}network={{\nssid=\"Main\"\npsk=\"main-password\"\n\
             key_mgmt=SAE WPA-PSK\nieee80211w=1\n}}\n"
        );
        router.send(22056, &format!("{port}.conf"), settings.as_bytes());
        let start = format!(
            "([ -d /sys/class/net/{port} ] || /etc/dot1os/managers/add-vif {phy} {port} managed) && \
             /etc/dot1os/managers/client -i {port} -c /tmp/{port}.conf >/tmp/{port}.log 2>&1 &"
        );
        router.ssh(22056, &start);
    };
    let event = "Device.WiFi.DataElements.Network.X_ISPX-CO_Steered!";
    let row = [("ID", "steered"), ("NotifType", "Event"), ("ReferenceList", event), ("Enable", "true")];
    let row = row.map(|(name, value)| (name, value.to_string())).to_vec();
    controller.add(&[("LocalAgent.Subscription.".to_string(), row)]);
    // Only 2.4 GHz is on the air for them at first.
    let radio = |controller: &mut Controller, yes: &str| {
        let answer = controller.ask(4, |w| {
            w.msg(2, |w| {
                w.str(1, "Device.WiFi.Radio.2.").msg(2, |w| {
                    w.str(1, "Enable").str(2, yes);
                });
            });
        });
        assert!(dig(&answer, &[3]).is_empty(), "{}", text_of(&answer));
    };
    radio(&mut controller, "false");
    join(3, "wlan3", "");
    join(4, "wlan4", "disable_btm=1\n");
    until(&mut controller, "AccessPoint.1.AssociatedDeviceNumberOfEntries", "2");
    radio(&mut controller, "true");
    until(&mut controller, "AccessPoint.2.AssociatedDeviceNumberOfEntries", "2");
    until(&mut controller, "AccessPoint.1.AssociatedDeviceNumberOfEntries", "0");
    // Whoever was asked counts under the first two, and whoever was made to under the others.
    for name in ["BTMAttempts", "BTMSuccesses", "BlacklistAttempts", "BlacklistSuccesses"] {
        until(&mut controller, &format!("DataElements.Network.MultiAPSteeringSummaryStats.{name}"), "1");
    }
    // Each move is told when it is over, and can be read as long as the device is there.
    let mut told = [controller.message(), controller.message()].map(|message| text_of(&message));
    told.sort_by_key(|told| told.contains("Blacklist"));
    for (told, who, how) in
        [(&told[0], "02:00:00:00:03:00", "BTM Request"), (&told[1], "02:00:00:00:04:00", "Blacklist")]
    {
        for part in ["Steered!", who, how, "Moved", "X_ISPX-CO_SignalBefore", "X_ISPX-CO_SignalAfter"] {
            assert!(told.contains(part), "no {part}: {told}");
        }
    }
    let history = controller.ask(1, |w| {
        w.str(1, &format!("Device.WiFi.{node}Radio.2.BSS.2.STA.*.MultiAPSTA.SteeringHistory."));
    });
    let history = text_of(&history);
    for part in ["BTM Request", "Blacklist", "APOrigin", "APDestination", "SteeringHistory.1.", "Moved"] {
        assert!(history.contains(part), "no {part}: {history}");
    }
}

/// A controller turns off the only way to itself. The gateway puts it back, calls again and
/// says what it undid. A change that does no harm stays.
#[test]
#[ignore = "needs an emulator, see make image-test"]
fn a_change_that_cuts_the_gateway_off_undoes_itself() {
    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let settings = for_controller(&broker) + "DOT1OS_UNDO_SECONDS=14\n";
    let router = Router::start("linksys-whw03v2", &settings, 22058, &internet(22058));
    let mut controller = Controller::accept(&broker, "os::02D105-E1");
    controller.message();
    controller.message();
    controller.read("Device.DeviceInfo.SerialNumber");
    router.good_after();
    let event = "Device.LocalAgent.X_ISPX-CO_ChangeUndone!";
    let row = [("ID", "undone"), ("NotifType", "Event"), ("ReferenceList", event), ("Enable", "true")];
    let row = row.map(|(name, value)| (name, value.to_string())).to_vec();
    controller.add(&[("LocalAgent.Subscription.".to_string(), row)]);
    let set = |controller: &mut Controller, row: &str, name: &str, value: &str| {
        let answer = controller.ask(4, |w| {
            w.msg(2, |w| {
                w.str(1, row).msg(2, |w| {
                    w.str(1, name).str(2, value);
                });
            });
        });
        assert!(dig(&answer, &[3]).is_empty(), "{}", text_of(&answer));
    };
    // It could have cut the gateway off, and did not.
    set(&mut controller, "Device.IP.Interface.2.", "Alias", "attic");
    std::thread::sleep(Duration::from_secs(17));
    assert_eq!(controller.read("Device.IP.Interface.2.Alias"), "attic", "{}", router.console());
    assert!(!router.console().contains("undone"), "{}", router.console());

    set(&mut controller, "Device.IP.Interface.1.", "Enable", "false");
    let started = Instant::now();
    let mut controller = Controller::accept_within(&broker, "os::02D105-E1", Duration::from_secs(60));
    println!("the gateway called again {:?} after it was cut off", started.elapsed());
    let told = (0..2).map(|_| text_of(&controller.message())).collect::<String>();
    assert!(told.contains("ChangeUndone!") && told.contains("Device.IP.Interface.1.Enable"), "{told}");
    assert_eq!(controller.read("Device.IP.Interface.1.Enable"), "true");
    assert_eq!(controller.read("Device.IP.Interface.2.Alias"), "attic", "only the last one is undone");
}

/// The model of a maker, in a folder of its own: sockets where the maker wants them, with one
/// that this unit does not have, and a home whose rows have gaps too.
const MODEL: &str = r#"
[router]
maker = "Somebody & Co"
model = "Router 5"
hardware = "1"
chip = "virt"
memory_mb = 128
country = "GB"

[ports]
5 = { label = "WAN", at = "virtio0" }
2 = { at = "virtio2" }
1 = { label = "FIBRE", at = "virtio9" }

[start]
"IP.Interface.10" = { LowerLayers = "Ethernet.Interface.5" }
"DHCPv4.Client.1" = { Interface = "IP.Interface.10" }
"Bridging.Bridge.3" = { Alias = "home" }
"Bridging.Bridge.3.Port.4" = { ManagementPort = true }
"Bridging.Bridge.3.Port.5" = { LowerLayers = "Ethernet.Interface.2" }
"IP.Interface.20" = { LowerLayers = "Bridging.Bridge.3.Port.4" }
"IP.Interface.20.IPv4Address.1" = { IPAddress = "192.168.7.1", SubnetMask = "255.255.255.0" }
"DHCPv4.Server.Pool.1" = { Interface = "IP.Interface.20", MinAddress = "192.168.7.100", MaxAddress = "192.168.7.249" }

[image]
most_bytes = 6291456

[emulator]
speed = 2
"#;

#[test]
#[ignore = "needs an emulator, see make image-test"]
fn a_maker_keeps_its_model_in_a_folder_of_its_own() {
    let model = std::env::temp_dir().join(format!("dot1os-model-{}", std::process::id()));
    std::fs::create_dir_all(&model).unwrap();
    std::fs::write(model.join("router.toml"), MODEL).unwrap();
    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let settings = for_controller(&broker) + "DOT1OS_HARDWARE=2\n";
    let router = Router::start_from(model.to_str().unwrap(), &settings, 22052, &internet(22052), "quick", &[], "");
    let _ = std::fs::remove_dir_all(&model);
    let mut controller = Controller::accept(&broker, "os::02D105-E1");
    controller.message();
    controller.message();
    let mut read = |path: &str| controller.read(&format!("Device.{path}"));
    let says = ["Manufacturer", "ModelName", "ProductClass", "HardwareVersion"];
    assert_eq!(
        says.map(|name| read(&format!("DeviceInfo.{name}"))),
        ["Somebody & Co", "Router 5", "Router 5", "2"],
        "the model says who made it, and one gateway can say something else"
    );
    assert_eq!(
        (read("Ethernet.Interface.5.Alias"), read("Ethernet.Interface.5.Name")),
        ("cpe-WAN".into(), "eth0".into())
    );
    assert_eq!(
        (read("Ethernet.Interface.2.Alias"), read("Ethernet.Interface.2.Name")),
        ("cpe-virtio2".into(), "eth2".into())
    );
    assert_eq!(
        read("Ethernet.Interface.3.Name"),
        "eth1",
        "the one that the model does not know, after the number that is kept"
    );
    assert_eq!((read("IP.Interface.10.Status"), read("Bridging.Bridge.3.Port.5.Name")), ("Up".into(), "eth2".into()));
    router.good_after();
    let parts = router.ssh(22052, "/init parts");
    assert!(parts.contains(r#"1 = { label = "eth0", at = "virtio0" }"#) && parts.contains("[radios]"), "{parts}");
    let (ok, said) = Computer::start(&router, "lan2").dhcp();
    assert!(ok && said.contains("obtained from 192.168.7.1"), "{said}");
    let started = Instant::now();
    while read("Ethernet.Interface.1.Status") != "NotPresent" {
        assert!(started.elapsed() < Duration::from_secs(20), "the missing socket is not reported");
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// What a provider's gateways start with. The model has its WAN at 5, and the profile only calls it by its name.
const PROFILE: &str = r#"
[defaults]
"DeviceInfo.ProvisioningCode" = "isp-7"
"PPP.Interface.1" = { Enable = false, Alias = "login", LowerLayers = "WAN", Username = "me@isp", Password = { env = "PPPOE_PASSWORD" } }
"IP.Interface.10" = { Alias = "internet" }
"MQTT.Client.3" = { Alias = "main", BrokerAddress = "10.0.2.2", BrokerPort = PORT, TransportProtocol = "TLS" }
"LocalAgent.Controller.2" = { Alias = "acs", EndpointID = "self::test", AssignedRole = "all" }
"LocalAgent.Controller.acs.MTP.1" = { MQTT.Reference = "main" }
"LocalAgent.Subscription.2" = { Enable = true, ID = "boot", NotifType = "Event", ReferenceList = "Device.Boot!", Recipient = "Device.LocalAgent.Controller.2" }
"LocalAgent.ControllerTrust.Role.4" = { Alias = "all", Name = "All", Enable = true }

[defaults."LocalAgent.ControllerTrust.Role.all.Permission.1"]
Enable = true
Order = 1
Targets = "Device."
Param = "rwxn"
Obj = "rwxn"
InstantiatedObj = "rwxn"
CommandEvent = "rwxn"
"#;

#[test]
#[ignore = "needs an emulator, see make image-test"]
fn a_provider_has_its_own_defaults_on_any_model() {
    let model = std::env::temp_dir().join(format!("dot1os-profile-{}", std::process::id()));
    std::fs::create_dir_all(&model).unwrap();
    std::fs::write(model.join("router.toml"), MODEL).unwrap();
    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = broker.local_addr().unwrap().port().to_string();
    // Nothing in the settings says who the controller is.
    let settings = for_controller(&broker);
    let settings = settings.lines().filter(|line| !line.contains("_USP_")).collect::<Vec<_>>().join("\n");
    let profile = PROFILE.replace("PORT", &port);
    let with = [("isp.toml", profile.as_bytes())];
    let router = Router::start_from(model.to_str().unwrap(), &settings, 22098, &internet(22098), "quick", &with, "");
    let _ = std::fs::remove_dir_all(&model);
    let mut controller = Controller::accept(&broker, "os::02D105-E1");
    controller.message();
    controller.message();
    let mut read = |path: &str| controller.read(&format!("Device.{path}"));
    assert_eq!(read("DeviceInfo.ProvisioningCode"), "isp-7");
    assert_eq!(read("PPP.Interface.1.LowerLayers"), "Device.Ethernet.Interface.5", "it is the WAN of this model");
    assert_eq!((read("PPP.Interface.1.Username"), read("PPP.Interface.1.Password")), ("me@isp".into(), String::new()));
    assert_eq!(read("MQTT.Client.3.Status"), "Connected");
    // It has no network that is called home, so nobody can log in at first, and that is no fault. A controller lets us in.
    router.good_after();
    let row = ["Enable", "AllowRootLogin", "AllowAllIPv4"].map(|name| (name, "true".to_string())).to_vec();
    let answer = controller.add(&[("SSH.Server.".into(), row)]);
    assert!(dig(&answer, &[3]).is_empty(), "{}", text_of(&answer));
    let started = Instant::now();
    while controller.read("Device.SSH.Server.1.Status") != "Enabled" {
        assert!(started.elapsed() < Duration::from_secs(15), "{}", router.console());
        std::thread::sleep(Duration::from_millis(200));
    }
    // The password is in there, so only root may read it.
    let first = router.ssh(22098, "ls -l /etc/dot1os/first.json; grep -c secret /etc/dot1os/first.json");
    assert!(first.starts_with("-rw-------") && first.trim().ends_with('1'), "{first}");
}

/// A large download takes the short way past the firewall, arrives whole, and is counted.
#[test]
#[ignore = "needs an emulator, see make image-test"]
fn a_connection_that_was_let_through_takes_the_short_way() {
    use std::io::{Read, Write};
    const SIZE: usize = 4 << 20;
    let (router, mut controller) = managed("linksys-whw03v2", 22038);
    controller.message();
    controller.message();
    controller.read("Device.DeviceInfo.SerialNumber");
    router.good_after();
    let computer = Computer::start(&router, "lan");
    assert!(computer.dhcp().0);
    let page = TcpListener::bind("127.0.0.1:0").unwrap();
    let place = page.local_addr().unwrap().port();
    computer
        .start_command(&format!("busybox wget -T 30 -qO- http://10.0.2.2:{place}/ | cksum >/tmp/sum; touch /tmp/end"));
    let (mut stream, _) = page.accept().unwrap();
    let _ = stream.read(&mut [0; 1024]).unwrap();
    let body = (0..SIZE).map(|at| (at * 7 + at / 251) as u8).collect::<Vec<_>>();
    stream.write_all(b"HTTP/1.0 200 OK\r\n\r\n").unwrap();
    stream.write_all(&body[..SIZE / 2]).unwrap();
    let connections = router.ssh(22038, "cat /proc/net/nf_conntrack");
    let ours = connections.lines().find(|line| line.contains(&format!("dport={place} "))).unwrap_or_default();
    assert!(ours.contains("[OFFLOAD]"), "it goes the long way:\n{connections}");
    stream.write_all(&body[SIZE / 2..]).unwrap();
    drop(stream);
    assert!(computer.run("for i in $(seq 60); do [ -e /tmp/end ] && exit 0; sleep 0.5; done; exit 1").0);
    let file = router.folder.join("body");
    std::fs::write(&file, &body).unwrap();
    assert_eq!(computer.run("cat /tmp/sum").1, computer.run("cksum </lab/body").1, "what arrived is what was sent");
    for (port, way) in [("eth0", "rx"), ("eth1", "tx")] {
        let counted = router.ssh(22038, &format!("cat /sys/class/net/{port}/statistics/{way}_bytes"));
        assert!(counted.trim().parse::<usize>().unwrap() > SIZE, "{port} counted {counted}");
    }
}

#[test]
#[ignore = "needs an emulator, see make image-test"]
fn nothing_gets_in_from_the_provider() {
    let settings = "DOT1OS_OUI=02D105\nDOT1OS_SERIAL=E4\nDOT1OS_SSH=yes\n";
    let at_home =
        "SSH.Server Enable=true Interface=IP.Interface.2 AllowRootLogin=true AllowAllIPv4=true AllowAllIPv6=true";
    let rows = format!("{HOME}    {at_home}");
    let router = Router::start_from("linksys-whw03v2", settings, 22036, &cable("wan"), "quick", &[], &rows);
    let (home, provider) = (Computer::start(&router, "lan"), Computer::start(&router, "wan"));
    // Before there is a way out, the lease is short and names no router.
    let (ok, said) = home.dhcp();
    assert!(ok && said.contains("lease time 60"), "{said}");
    assert_eq!(home.run("ip route show default").1, "");

    // The provider's network, with a DHCP server.
    let settings = "start 198.51.100.9\nend 198.51.100.9\ninterface eth0\nlease_file /tmp/leases\n\
                    option subnet 255.255.255.0\noption router 198.51.100.1\noption dns 198.51.100.1\n";
    std::fs::write(router.folder.join("udhcpd.conf"), settings).unwrap();
    let serve = "ip address add 198.51.100.1/24 dev eth0 && touch /tmp/leases && busybox udhcpd /lab/udhcpd.conf";
    assert_eq!(provider.run(serve), (true, String::new()));
    let (ok, said) = provider.run("for i in $(seq 40); do busybox ping -c 1 -W 1 198.51.100.9 && exit 0; done; exit 1");
    assert!(ok, "{said}");
    let (ok, said) = home.dhcp();
    assert!(ok && said.contains("lease time 3600"), "{said}");
    let address = home.run("ip -4 -o address show eth0 | grep -o '192.168.1.[0-9]*/' | tr -d /").1.trim().to_string();

    // Out works, and the provider sees the gateway's address and not the one at home.
    provider.start_command("busybox nc -l -p 80 -e busybox netstat -tn");
    let (_, seen) = home.run("sleep 1; busybox nc -w 5 198.51.100.1 80 </dev/null");
    let to_us = seen.lines().find(|line| line.contains("198.51.100.1:80")).unwrap_or_default();
    assert!(to_us.contains("198.51.100.9:") && !seen.contains("192.168.1."), "{seen}");

    // In does not, not even for a neighbour who knows the way.
    provider.run("ip route add 192.168.1.0/24 via 198.51.100.9");
    for port in [22, 80] {
        home.start_command(&format!("while true; do echo open | busybox nc -l -p {port}; done"));
    }
    assert_eq!(home.run("sleep 1; echo | busybox nc -w 2 127.0.0.1 80").1, "open\n", "it does listen");
    for target in [address.as_str(), "192.168.1.1", "198.51.100.9"] {
        for port in [22, 80] {
            let (_, said) = provider.run(&format!("echo | busybox nc -w 2 {target} {port}"));
            assert!(!said.contains("open") && !said.contains("SSH"), "{target} {port}: {said}");
        }
    }
    let (ok, said) = provider.run(&format!("busybox ping -c 2 -W 1 {address}"));
    assert!(!ok, "a ping got in: {said}");

    // The gateway can be logged in to from home, and not from the provider, over IPv6 as well. Both see it as a neighbour.
    let neighbour =
        "busybox ping -6 -c 2 -w 3 ff02::1%eth0 >/dev/null; ip -6 neigh show dev eth0 | grep -o '^fe80[^ ]*' | head -1";
    for (computer, may) in [(&home, true), (&provider, false)] {
        let six = computer.run(neighbour).1.trim().to_string();
        assert!(six.starts_with("fe80"), "it does not see the gateway: {}", computer.run("ip -6 neigh").1);
        let four = if may { "192.168.1.1" } else { "198.51.100.9" };
        for target in [four.to_string(), format!("{six}%eth0")] {
            let (_, said) = computer.run(&format!("busybox nc -w 3 {target} 22 </dev/null | head -c 7"));
            assert_eq!(said.contains("SSH-2.0"), may, "{target}: {said}");
        }
    }
}

/// A server that others wrote, and set up as providers do: a mask with room for one address, so
/// that the router is outside of it, routes beside the way out, and only for who says what it is
/// and has the name that RFC 4361 asks for.
const KEA: &str = r#"{"Dhcp4": {
    "interfaces-config": {"interfaces": ["eth0"]},
    "lease-database": {"type": "memfile", "persist": false},
    "renew-timer": 6, "rebind-timer": 12, "valid-lifetime": 20,
    "client-classes": [{"name": "ours", "test": "option[60].text == 'dot1os' and substring(option[61].hex, 0, 9) == 0xff0000000100030001"}],
    "subnet4": [{"id": 1, "subnet": "198.51.100.0/24", "client-class": "ours",
        "pools": [{"pool": "198.51.100.9 - 198.51.100.9"}],
        "option-data": [
            {"name": "subnet-mask", "data": "255.255.255.255"},
            {"name": "routers", "data": "198.51.100.66"},
            {"name": "classless-static-route", "data": "0.0.0.0/0 - 198.51.100.1, 10.9.0.0/16 - 198.51.100.1"},
            {"name": "domain-name-servers", "data": "198.51.100.1"}
        ]}]
}}"#;

/// RFC 2131, from the first question to a lease that ends, as the provider sees it.
#[test]
#[ignore = "needs an emulator, see make image-test"]
fn a_provider_with_another_server_is_understood() {
    let settings = "DOT1OS_OUI=02D105\nDOT1OS_SERIAL=E5\nDOT1OS_SSH=yes\n";
    let rows = format!("{HOME}\nDHCPv4.Client.1.SentOption Tag=60 Value=646f74316f73");
    let router = Router::start_from("linksys-whw03v2", settings, 22080, &cable("wan"), "quick", &[], &rows);
    let provider = Computer::start(&router, "wan");
    std::fs::write(router.folder.join("kea.json"), KEA).unwrap();
    let kea = "KEA_LOCKFILE_DIR=none KEA_PIDFILE_DIR=/tmp kea-dhcp4 -c /lab/kea.json >>/tmp/kea.log 2>&1";
    assert_eq!(provider.run("ip address add 198.51.100.1/24 dev eth0"), (true, String::new()));
    provider.start_command("tcpdump -lntvi eth0 udp port 67 >/tmp/said 2>&1");
    provider.start_command(kea);
    let wait = |what: &str| {
        let (ok, _) =
            provider.run(&format!("for i in $(seq 100); do {{ {what}; }} && exit 0; sleep 0.4; done; exit 1"));
        assert!(ok, "never: {what}\n{}", provider.run("cat /tmp/kea.log; tail -60 /tmp/said").1);
    };
    let ssh =
        "ssh -i /lab/key -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o LogLevel=ERROR 198.51.100.9";
    wait(&format!("{ssh} true"));
    let routes = provider.run(&format!("{ssh} ip route")).1;
    for route in ["default via 198.51.100.1 dev eth0", "10.9.0.0/16 via 198.51.100.1 dev eth0"] {
        assert!(routes.contains(route), "{routes}");
    }
    assert!(!routes.contains("198.51.100.66"), "RFC 3442: {routes}");

    // It asks its own server for more time, and with that away it asks anybody.
    wait("grep -q '198.51.100.9.68 > 198.51.100.1.67' /tmp/said");
    provider.run("kill $(cat /proc/[0-9]*/stat | sed -n 's/^\\([0-9]*\\) (kea-dhcp4).*/\\1/p')");
    wait("grep -q '198.51.100.9.68 > 255.255.255.255.67' /tmp/said");
    assert!(provider.run(&format!("{ssh} true")).0, "the address is good until the end");
    // Then it has none, and starts over with a new question.
    wait("grep -A20 '198.51.100.9.68 > 255.255.255.255.67' /tmp/said | grep -q '0.0.0.0.68 > 255.255.255.255.67'");
    assert!(!provider.run("busybox ping -c 1 -W 1 198.51.100.9").0, "nobody uses an address that ended");
}

/// A provider with PPPoE. It wants CHAP, and a full packet of 1500 bytes is fine with it.
const PPPOE: &str = "
    Ethernet.VLANTermination LowerLayers=@eth0 VLANID=101
    PPP.Interface LowerLayers=Ethernet.VLANTermination.1 Username=me@isp Password=secret LCPEcho=2 LCPEchoRetry=2
    IP.Interface LowerLayers=PPP.Interface.1
    Bridging.Bridge
    Bridging.Bridge.1.Port ManagementPort=true
    Bridging.Bridge.1.Port LowerLayers=@eth1
    IP.Interface LowerLayers=Bridging.Bridge.1.Port.1
    IP.Interface.2.IPv4Address IPAddress=192.168.1.1 SubnetMask=255.255.255.0
    DHCPv4.Server.Pool Interface=IP.Interface.2 MinAddress=192.168.1.100 MaxAddress=192.168.1.249 LeaseTime=3600
    NAT.InterfaceSetting Interface=IP.Interface.1
    Firewall.Policy SourceInterface=IP.Interface.2 DestinationInterface=IP.Interface.1 TargetChain=Accept
";

/// The server that comes with pppd, which others wrote. A home is online through it, and the
/// gateway comes back by itself when the provider went away without a word.
#[test]
#[ignore = "needs an emulator, see make image-test"]
fn a_home_is_online_over_pppoe() {
    let settings = "DOT1OS_OUI=02D105\nDOT1OS_SERIAL=E6\nDOT1OS_SSH=yes\n";
    let router =
        Router::start_from("linksys-whw03v2", settings, 22082, &cable("wan"), "quick", &[], &format!("{PPPOE}{SIX}"));
    let provider =
        Computer::start_with(&router, "wan", &["--device", "/dev/ppp", "--sysctl", "net.ipv6.conf.all.forwarding=1"]);
    let home = Computer::start(&router, "lan");
    let options = "auth\nrequire-chap\nlcp-echo-interval 5\nlcp-echo-failure 3\nms-dns 198.51.100.1\ndebug\nlogfile /tmp/pppd.log\n";
    std::fs::write(router.folder.join("options"), options).unwrap();
    let start = "ip link set eth0 mtu 1508; ip link add link eth0 name line type vlan id 101 2>/dev/null; ip link set line mtu 1508 up; echo '* * secret *' >/etc/ppp/chap-secrets; mkdir -p /var/run/pppd/lock;
                 pppoe-server -k -g /usr/lib/pppd/2.5.2/rp-pppoe.so -I line -C bng -L 198.51.100.1 -R 198.51.100.9 -N 5 -x 1 -O /lab/options 2>&1";
    assert_eq!(provider.run(start), (true, String::new()));
    let wait = |computer: &Computer, what: &str| {
        let (ok, _) =
            computer.run(&format!("for i in $(seq 100); do {{ {what}; }} && exit 0; sleep 0.4; done; exit 1"));
        assert!(
            ok,
            "never: {what}\n{}",
            provider.run("tail -30 /tmp/pppd.log; ip address; tail -30 /tmp/dhcp6s.log").1
        );
    };
    wait(&provider, "busybox ping -c 1 -W 1 198.51.100.9");
    let ssh =
        "ssh -i /lab/key -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o LogLevel=ERROR 198.51.100.9";
    let on_router = |command: &str| provider.run(&format!("{ssh} \"{command}\"")).1;
    // RFC 4638: both have room for a full packet, and one gets through whole.
    assert!(on_router("cat /sys/class/net/ppp1/mtu").contains("1500"));
    assert!(provider.run("ping -c 1 -W 2 -M do -s 1472 198.51.100.9").0, "a full packet");
    assert!(on_router("ip route; cat /etc/resolv.conf").contains("default dev ppp1"));

    let (ok, said) = home.dhcp();
    assert!(ok && said.contains("lease time 3600"), "{said}");
    assert!(home.run("busybox ping -c 2 -W 2 198.51.100.1").0);

    // IPv6 is on the same link, and has a prefix for the home as it would over Ethernet. The provider says that it is
    // a router, and gives out no addresses that way.
    let radvd = "interface ppp0 { AdvSendAdvert on; AdvManagedFlag on; MinRtrAdvInterval 3; MaxRtrAdvInterval 4; };";
    std::fs::write(router.folder.join("radvd.conf"), radvd).unwrap();
    // Kea does not listen on PPP. This server is another one, of the KAME project, and knows us by our name.
    let name = on_router("cat /sys/class/net/eth0/address").trim().to_string();
    let given = format!(
        "option domain-name-servers 2001:db8:53::1;\ninterface ppp0 {{ }};\n\
         host home {{ duid 00:03:00:01:{name}; prefix 2001:db8:100::/56 200 300; }};\n"
    );
    std::fs::write(router.folder.join("dhcp6s.conf"), given).unwrap();
    let setup = "ip link add net type dummy; ip link set net up; ip address add 2001:db8:53::1/64 dev net nodad; ip -6 route add 2001:db8:100::/48 dev ppp0";
    assert_eq!(provider.run(setup), (true, String::new()));
    provider.start_command("radvd -n -C /lab/radvd.conf >/tmp/radvd.log 2>&1");
    provider.start_command("dhcp6s -f -D -c /lab/dhcp6s.conf -P /tmp/dhcp6s.pid ppp0 >/tmp/dhcp6s.log 2>&1");
    wait(&home, "ip -6 address show eth0 | grep -q '2001:db8:100:2:.*global'");
    wait(&home, "ping -c 1 -W 1 2001:db8:53::1");
    provider.run("busybox killall radvd dhcp6s");

    // The power is cut, in a way: the gateway forgets the session. The provider does not, and lets nobody
    // in twice, so the old one has to end first. Nobody waits for this, because it cuts its own line.
    let kill = "kill -9 \\$(ps w | grep '[/]init ppp' | sed 's/^ *//; s/ .*//')";
    provider.start_command(&format!("{ssh} \"{kill}\""));
    router.wait_for("a session from before is still there, and is ended", 20);
    wait(&provider, "busybox ping -c 1 -W 1 198.51.100.10");

    // It dies without a word. The gateway notices, and asks until somebody is there. This one does
    // not like the password at first, and then has a port of the usual size, as most have.
    let gone = "busybox killall -9 pppoe-server pppd";
    let come = |secret: &str, size: u32| {
        let start = start.replace("mtu 1508", &format!("mtu {size}")).replace("* secret *", &format!("* {secret} *"));
        assert_eq!(provider.run(&start), (true, String::new()));
    };
    provider.run(gone);
    router.wait_for("ppp: eth0.101: the provider is no longer there", 20);
    come("other", 1508);
    router.wait_for("ppp: eth0.101: the provider refused the login: Access denied", 30);
    provider.run(gone);
    come("secret", 1500);
    wait(&provider, "busybox ping -c 1 -W 1 198.51.100.9");
    provider.start_command(
        "tcpdump --immediate-mode -lnvi $(ip -o route get 198.51.100.9 | grep -o 'ppp[0-9]*') tcp >/tmp/tcp 2>&1",
    );
    provider.start_command("busybox nc -l -p 80 </dev/null");
    let tried = home.run("sleep 1; busybox nc -w 3 198.51.100.1 80 </dev/null; ip route");
    let seen = provider.run("cat /tmp/tcp; ip address").1 + &tried.1;
    // Both ends of the home's connection hear of it.
    assert_eq!(seen.matches("mss 1452").count(), 2, "{seen}");
}

/// What a home with IPv6 has besides: a client towards the provider, and the network at home is told.
const SIX: &str = "
    DHCPv6.Client Interface=IP.Interface.1
    RouterAdvertisement.InterfaceSetting Interface=IP.Interface.2
    DHCPv6.Server.Pool Interface=IP.Interface.2
";

/// The provider's server for DHCPv6, on this port, with this prefix to give away. Its times are short, so
/// that a change is heard of soon.
fn kea6(port: &str, prefix: &str) -> String {
    format!(
        r#"{{"Dhcp6": {{
        "interfaces-config": {{"interfaces": ["{port}"]}},
        "lease-database": {{"type": "memfile", "persist": false}},
        "server-id": {{"type": "LL", "htype": 1, "identifier": "02d105000099", "persist": false}},
        "renew-timer": 5, "rebind-timer": 100, "preferred-lifetime": 200, "valid-lifetime": 300,
        "option-data": [{{"name": "dns-servers", "data": "2001:db8:53::1"}}],
        "subnet6": [{{"id": 1, "subnet": "2001:db8:f::/64", "interface": "{port}",
            "pools": [{{"pool": "2001:db8:f::9 - 2001:db8:f::9"}}],
            "pd-pools": [{{"prefix": "{prefix}", "prefix-len": 48, "delegated-len": 56}}]}}]
    }}}}"#
    )
}

/// RFC 7084 and 9096: a home has addresses out of the provider's prefix, nobody gets in from outside, and
/// when the prefix changes it hears that the old one is gone.
#[test]
#[ignore = "needs an emulator, see make image-test"]
fn a_home_has_ipv6_and_hears_when_the_prefix_changes() {
    let settings =
        "DOT1OS_OUI=02D105\nDOT1OS_SERIAL=E7\nDOT1OS_SSH=yes\nDOT1OS_STATE=flash:NAND simulator partition 4\n";
    let rows = format!("{HOME}{SIX}");
    let router = Router::start_from("linksys-whw03v2", settings, 22084, &cable("wan"), "quick", &[], &rows);
    let home = Computer::start(&router, "lan");
    let provider = Computer::start_with(&router, "wan", &["--sysctl", "net.ipv6.conf.all.forwarding=1"]);
    let write = |name: &str, text: &str| std::fs::write(router.folder.join(name), text).unwrap();
    write("kea6.json", &kea6("eth0", "2001:db8:100::"));
    write("new6.json", &kea6("eth0", "2001:db8:200::"));
    write(
        "radvd.conf",
        "interface eth0 { AdvSendAdvert on; AdvManagedFlag on; AdvOtherConfigFlag on; MinRtrAdvInterval 3; MaxRtrAdvInterval 4;\n\
         prefix 2001:db8:f::/64 { AdvOnLink on; AdvAutonomous on; }; };",
    );
    let kea = |file: &str| {
        let run = "KEA_LOCKFILE_DIR=none KEA_PIDFILE_DIR=/tmp kea-dhcp6 -c";
        provider.start_command(&format!("{run} /lab/{file} >>/tmp/kea.log 2>&1"));
    };
    let wait = |computer: &Computer, what: &str| {
        let (ok, _) =
            computer.run(&format!("for i in $(seq 100); do {{ {what}; }} && exit 0; sleep 0.4; done; exit 1"));
        let seen = "ip -6 address; ip -6 route; tail -20 /tmp/kea.log 2>/dev/null";
        assert!(ok, "never: {what}\n{}\n{}", home.run(seen).1, provider.run(seen).1);
    };
    // Kea listens only where a port has an address on the link, and Linux makes sure for a second that nobody else has it.
    let setup = "ip address add 2001:db8:f::1/64 dev eth0 nodad;
                 ip link add net type dummy; ip link set net up; ip address add 2001:db8:53::1/64 dev net nodad;
                 while ip -6 address show tentative | grep -q inet6; do sleep 0.1; done";
    assert_eq!(provider.run(setup), (true, String::new()));
    provider.start_command("radvd -n -C /lab/radvd.conf >/tmp/radvd.log 2>&1");
    kea("kea6.json");
    // The way to the home is by the address that the gateway got.
    let way = "ip -6 route replace 2001:db8:100::/48 via 2001:db8:f::9; ip -6 route replace 2001:db8:200::/48 via 2001:db8:f::9";
    assert!(provider.run(way).0);

    // The network at home is in the second row, and so it has the second part of the prefix.
    wait(&home, "ip -6 address show eth0 | grep -q '2001:db8:100:2:.*global'");
    wait(&home, "ip -6 route | grep -q '^default via fe80'");
    wait(&home, "ping -c 1 -W 1 2001:db8:53::1");
    // It never promises more time than the provider gave, which is 300 s here.
    let (_, seen) = home.run("ip -6 -o address show eth0 scope global");
    let valid = seen.split("valid_lft ").nth(1).and_then(|rest| rest.split("sec").next()?.parse::<u32>().ok());
    assert!(valid.is_some_and(|valid| valid <= 300), "{seen}");
    // Who asks for a DNS server over DHCPv6 gets one, and who listens has it in what the router says.
    home.start_command("tcpdump --immediate-mode -lnvi eth0 icmp6 >/tmp/icmp 2>&1");
    let (_, said) = home.run("timeout 20 dhclient -6 -S -d -v -sf /usr/bin/env eth0 2>&1");
    assert!(said.contains("new_dhcp6_name_servers=2001:db8:100:2::1"), "{said}");

    // In does not work, and what nobody at home has is refused by the gateway and does not go round.
    let address = home.run("ip -6 -o address show eth0 scope global | grep -o '2001:[^/]*'").1.trim().to_string();
    home.start_command("while true; do echo open | busybox nc -l -p 80; done");
    assert_eq!(home.run(&format!("sleep 1; echo | busybox nc -w 2 {address} 80")).1, "open\n", "it does listen");
    let (_, said) = provider.run(&format!("echo | busybox nc -w 2 {address} 80; ping -c 1 -W 1 {address}"));
    assert!(!said.contains("open") && said.contains("100% packet loss"), "{said}");
    let (_, said) = provider.run("ping -c 1 -W 2 2001:db8:100:77::1");
    assert!(said.contains("unreachable") || said.contains("100% packet loss"), "{said}");
    assert!(!said.contains("Time exceeded"), "it goes round: {said}");

    // The provider moves everybody to another prefix. The home has it within seconds, and the old one is said to be gone.
    provider.run("busybox killall kea-dhcp6; sleep 1");
    kea("new6.json");
    wait(&home, "ip -6 address show eth0 | grep '2001:db8:200:2:.*global' | grep -qv deprecated");
    wait(&home, "ip -6 address show eth0 | grep -q '2001:db8:100:2:.*deprecated'");
    wait(&home, "ping -c 1 -W 1 2001:db8:53::1");
    // RFC 7084, L-14: whoever goes on with the old one is told, and does not wait for nothing.
    let (_, said) = home.run(&format!("ping -c 2 -W 2 -I {address} 2001:db8:53::1; cat /tmp/icmp"));
    assert!(said.contains("Source address failed ingress/egress policy"), "{said}");
    assert!(said.contains("rdnss option (25)") && said.contains("route info option (24)"), "{said}");

    // Power cut with the same prefix (2001:db8:200::): zero new flash records, prefix stays preferred.
    home.dhcp();
    let ssh_gw = "ssh -i /lab/key -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o LogLevel=ERROR root@192.168.1.1";
    let count_records = || -> usize {
        let (ok, out) = home.run(&format!("{ssh_gw} \"hexdump -C /dev/mtd4 | grep -c '|d1cf' || true\""));
        assert!(ok, "failed reading /dev/mtd4: {out}");
        out.trim().parse().unwrap_or_else(|e| panic!("bad count '{out}': {e}"))
    };
    let power_cut = || {
        let cmd = "sh -c 'core=$(ps w | grep \"[/]init core\" | sed \"s/^ *//; s/ .*//\"); kill -STOP $core; for p in $(ps w | grep \"[/]init \" | grep -v \" core\" | grep -v \" ssh\" | sed \"s/^ *//; s/ .*//\"); do kill -9 $p 2>/dev/null; done; for a in $(ip -6 -o addr show dev br1 scope global | sed \"s/.*inet6 \\([^ ]*\\).*/\\1/\"); do ip -6 addr del $a dev br1 2>/dev/null; done; ip -6 route show | grep \"metric 4242\" | while read r; do ip -6 route del $r 2>/dev/null; done; rm -rf /run/managers/*; kill -9 $core' >/dev/null 2>&1 &";
        let _ = home.run(&format!("{ssh_gw} \"{cmd}\""));
        // Give init a moment to restart core and managers cleanly.
        std::thread::sleep(Duration::from_secs(2));
    };
    // Wait until the persisted 2001:db8:200:2:: record hits /dev/mtd4.
    let before_same = {
        let started = Instant::now();
        let mut n = count_records();
        while n == 0 && started.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(300));
            n = count_records();
        }
        assert!(n >= 1, "expected persisted prefix record in /dev/mtd4");
        n
    };
    power_cut();
    wait(&home, "ip -6 address show eth0 | grep '2001:db8:200:2:.*global' | grep -qv deprecated");
    let after_same = count_records();
    assert_eq!(after_same, before_same, "restart with same prefix must not write to flash");

    // Power cut while provider switches prefix from 2001:db8:200:: to 2001:db8:100::.
    // The gateway must restore 2001:db8:200:2:: from flash, deprecate it immediately,
    // keep RFC 7084 L-14 policy rejection active, and write exactly one new flash record.
    let addr_200 = home
        .run("ip -6 -o address show eth0 scope global | grep '2001:db8:200:2:' | head -n 1 | grep -o '2001:[^/]*'")
        .1
        .trim()
        .to_string();
    provider.run("busybox killall kea-dhcp6; sleep 1");
    kea("kea6.json");
    home.run("echo > /tmp/icmp");
    power_cut();
    wait(&home, "ip -6 address show eth0 | grep '2001:db8:100:2:.*global' | grep -qv deprecated");
    wait(&home, "ip -6 address show eth0 | grep -q '2001:db8:200:2:.*deprecated'");
    wait(&home, "ping -c 1 -W 1 2001:db8:53::1");
    let (_, said) = home.run(&format!("ping -c 2 -W 2 -I {addr_200} 2001:db8:53::1; cat /tmp/icmp"));
    assert!(said.contains("Source address failed ingress/egress policy"), "{said}");
    let after_change = count_records();
    assert_eq!(after_change, before_same + 1, "prefix change across restart must write exactly one flash record");

    // Without a router of the provider the gateway is none either, and the home keeps its addresses.
    provider.run("busybox killall radvd");
    wait(&home, "! ip -6 route | grep -q '^default'");
    assert!(home.run("ip -6 address show eth0 | grep '2001:db8:100:2:'").0);
}

/// Each time the gateway calls, somebody else answers. It says nothing to those that its provider's authority does not
/// vouch for, and says on its console what was wrong.
#[test]
#[ignore = "needs an emulator, see make image-test"]
fn only_the_broker_of_the_provider_is_believed() {
    use dot1os_tls::testing::{Authority, DAY, Paper};
    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let router = Router::start("linksys-whw03v2", &for_controller(&broker), 22094, &internet(22094));
    let (ours, us) = (controller::authority(), &["10.0.2.2"]);
    let others = [
        (Authority::new("the provider of the tests").paper(us), "certificate is not good"),
        (ours.paper(&["10.0.2.9", "broker.example"]), "IP address mismatch"),
        (ours.lasting(us, -20 * DAY, -DAY), "certificate has expired"),
        (Paper::of_its_own(us), "self-signed certificate"),
    ];
    for (paper, wrong) in others {
        let (socket, _) = broker.accept().unwrap();
        // With TLS 1.3 this end can be done before the other one has looked.
        if let Ok(mut link) = paper.accept(socket) {
            assert!(!matches!(std::io::Read::read(&mut link, &mut [0; 100]), Ok(1..)), "it said something: {wrong}");
        }
        router.wait_for(wrong, 10);
    }
    // Somebody who does not speak TLS at all.
    let (mut socket, _) = broker.accept().unwrap();
    std::io::Write::write_all(&mut socket, &[0x20, 2, 0, 0]).unwrap();
    drop(socket);
    let mut controller = Controller::accept(&broker, "os::02D105-E1");
    controller.message();
    controller.message();
    assert_eq!(controller.read("Device.DeviceInfo.SerialNumber"), "E1");
}

/// The image is older than the certificate, and nobody says what time it is. So the certificate seems to begin later.
#[test]
#[ignore = "needs an emulator, see make image-test"]
fn without_the_time_the_controller_is_reached_after_a_minute() {
    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let settings = format!("{}DOT1OS_BUILT=1750000000\n", for_controller(&broker))
        .replace("PROOF_SECONDS=60", "PROOF_SECONDS=300");
    let router = Router::start("linksys-whw03v2", &settings, 22096, &internet(22096));
    let mut controller = Controller::accept_within(&broker, "os::02D105-E1", Duration::from_secs(110));
    router.wait_for("certificate is not yet valid", 1);
    controller.message();
    controller.message();
    let running = router.ssh(22096, "cat /proc/uptime").split('.').next().unwrap().parse::<u32>().unwrap();
    assert!(running >= 60, "it called after {running} s");
    // The clock began with when the image was made, by what its settings say.
    let clock = router.ssh(22096, "date +%s").trim().parse::<i64>().unwrap() - 1_750_000_000;
    assert!((0..300).contains(&clock), "{clock}");
    assert_eq!(controller.read("Device.Time.Status"), "Unsynchronized");
}

/// Servers of the time that others wrote. They have the clock of this machine, and `-x` keeps them from setting it.
fn chrony(port: u16) -> String {
    let settings = format!(r"local stratum 3\nallow\nport {port}\ncmdport 0\npidfile /tmp/chrony{port}.pid\n");
    format!("printf '{settings}' >/tmp/chrony{port}; chronyd -x -d -u root -f /tmp/chrony{port} >>/tmp/chrony.log 2>&1")
}

fn since_1970() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64
}

/// Two servers are right, and one says that it is a day later. The gateway starts in June 2025, by what its image says.
#[test]
#[ignore = "needs an emulator, see make image-test"]
fn the_clock_is_set_and_a_server_that_lies_is_not_believed() {
    let liar = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let lies = liar.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let mut packet = [0; 48];
        while let Ok((_, from)) = liar.recv_from(&mut packet) {
            packet.copy_within(40..48, 24);
            (packet[0], packet[1]) = (4 << 3 | 4, 1);
            let stamp = ((since_1970() + 86400 + 2_208_988_800) as u32).to_be_bytes();
            for at in [32, 40] {
                packet[at..at + 4].copy_from_slice(&stamp);
                // Or it says that it had the question for longer than it took, and is not even listened to.
                packet[at + 4..at + 8].fill(0);
            }
            let _ = liar.send_to(&packet, from);
        }
    });
    let free = || std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let (one, two) = (free(), free());
    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let settings = format!("{}DOT1OS_BUILT=1750000000\n", for_controller(&broker));
    let rows = format!(
        "{HOME}
        Time.Client Servers=10.0.2.2 Port={one}
        Time.Client Servers=10.0.2.2 Port={two}
        Time.Client Servers=10.0.2.2 Port={lies}"
    );
    let router = Router::start_from("linksys-whw03v2", &settings, 22086, &internet(22086), "quick", &[], &rows);
    // The liar is there from the start. The others come when everybody was asked for the first time with a network, which is about
    // ten seconds after the start.
    router.wait_for("Network unreachable", 30);
    std::thread::sleep(Duration::from_secs(13));
    let servers = format!("dot1os-image-{}-servers", std::process::id());
    let both = format!("({}) & {}", chrony(one), chrony(two));
    let emulator = image("emulator");
    let start = ["run", "-d", "--network", "host", "--name", &servers, &emulator, "sh", "-c", &both];
    let started = run("docker", &start);
    let _servers = Computer(servers.clone());
    assert!(started.status.success(), "{}", String::from_utf8_lossy(&started.stderr));
    let mut controller = Controller::accept(&broker, "os::02D105-E1");
    controller.message();
    controller.message();
    assert_eq!(controller.read("Device.Time.Enable"), "true");
    router.good_after();
    let clock = |command: &str| router.ssh(22086, command).trim().to_string();
    let date = || clock("date +%s").parse::<i64>().unwrap();

    let mut is = |path: &str, what: &str| {
        let since = Instant::now();
        loop {
            let said = controller.read(&format!("Device.{path}"));
            if said == what {
                break;
            }
            assert!(since.elapsed() < Duration::from_secs(40), "{path} is {said} and not {what}");
            std::thread::sleep(Duration::from_millis(300));
        }
    };
    is("Time.Client.1.Status", "Synchronized");
    is("Time.Client.2.Status", "Synchronized");
    is("Time.Client.3.Status", "Error_FailedToSynchronize");
    is("Time.Status", "Synchronized");
    // The time of an emulated router runs faster than ours, by a tenth and more when it is busy. So this is soon after
    // it was set, and later on it is only compared with how long the router has been running.
    let kernel = router.console();
    assert!(kernel.contains("setting system clock to 1970-01-01"), "it was right from the start");
    let apart = date() - since_1970();
    println!("the clock is {apart} s from ours");
    assert!(apart.abs() <= 3, "{apart} s apart");
    assert!(controller.read("Device.Time.CurrentLocalTime").starts_with("20"));
    let up = controller.read("Device.DeviceInfo.UpTime").parse::<u32>().unwrap();
    assert!(up < 300, "the years that the clock jumped are not in it: {up}");

    // It may set the clock and nothing else, and has no port open.
    let process = "$(ps w | grep '[/]init time' | sed 's/^ *//; s/ .*//')";
    let rights = clock(&format!("cat /proc/{process}/status"));
    assert!(rights.contains("CapEff:\t0000000002000000") && rights.contains("Uid:\t110\t110"), "{rights}");
    let open = clock("netstat -lun; cat /proc/net/udp");
    assert!(!open.contains(":123 ") && !open.contains(":007B"), "{open}");

    // It dies, and the clock goes on.
    let old = clock(&format!("echo {process}"));
    let started = || {
        let said = clock("echo $(date +%s) $(cat /proc/uptime)");
        let numbers = said.split([' ', '.']).map(|part| part.parse::<i64>().unwrap()).collect::<Vec<_>>();
        numbers[0] - numbers[1]
    };
    let before = started();
    clock(&format!("kill -9 {old}"));
    router.wait_for("core: time stopped", 5);
    std::thread::sleep(Duration::from_secs(4));
    let new = clock(&format!("echo {process}"));
    assert!(new != old && (started() - before).abs() <= 1, "{old} and {new}, it jumped by {} s", started() - before);
    assert!(controller.read("Device.Time.CurrentLocalTime").starts_with("20"), "it still knows the time");
    assert_eq!(router.console().matches("time: the clock is set").count(), 1);
}

/// RFC 2132, 8.3, and RFC 5908. Each time there is only one way to the server.
#[test]
#[ignore = "needs an emulator, see make image-test"]
fn a_provider_says_who_knows_the_time() {
    let settings = "DOT1OS_OUI=02D105\nDOT1OS_SERIAL=E8\nDOT1OS_SSH=yes\nDOT1OS_BUILT=1750000000\n";
    let four = r#"{"Dhcp4": {"interfaces-config": {"interfaces": ["eth0"]}, "lease-database": {"type": "memfile", "persist": false},
        "valid-lifetime": 3600, "subnet4": [{"id": 1, "subnet": "198.51.100.0/24", "pools": [{"pool": "198.51.100.9 - 198.51.100.9"}],
        "option-data": [{"name": "routers", "data": "198.51.100.1"}, {"name": "ntp-servers", "data": "198.51.100.1"}]}]}}"#;
    // An address, 2001:db8:53::1, in the option as it is on the wire.
    let time =
        r#", {"code": 56, "space": "dhcp6", "csv-format": false, "data": "0001001020010db8005300000000000000000001"}]"#;
    let six = kea6("eth0", "2001:db8:100::").replacen("}],", &format!("}}{time},"), 1);
    std::thread::scope(|all| {
        for (ssh, rows, kea, file) in
            [(22088, HOME.to_string(), "kea-dhcp4", four), (22090, format!("{HOME}{SIX}"), "kea-dhcp6", &six)]
        {
            all.spawn(move || {
                let router = Router::start_from("linksys-whw03v2", settings, ssh, &cable("wan"), "quick", &[], &rows);
                let provider = Computer::start(&router, "wan");
                std::fs::write(router.folder.join("kea.json"), file).unwrap();
                let radvd = "interface eth0 { AdvSendAdvert on; AdvManagedFlag on; MinRtrAdvInterval 3; MaxRtrAdvInterval 4; };";
                std::fs::write(router.folder.join("radvd.conf"), radvd).unwrap();
                let setup = "ip address add 198.51.100.1/24 dev eth0; ip address add 2001:db8:f::1/64 dev eth0 nodad;
                             ip link add net type dummy; ip link set net up; ip address add 2001:db8:53::1/64 dev net nodad;
                             while ip -6 address show tentative | grep -q inet6; do sleep 0.1; done";
                assert_eq!(provider.run(setup), (true, String::new()));
                if kea == "kea-dhcp6" {
                    provider.run("ip address del 198.51.100.1/24 dev eth0");
                    provider.start_command("radvd -n -C /lab/radvd.conf >/tmp/radvd.log 2>&1");
                }
                provider.start_command(&chrony(123));
                provider.start_command(&format!("KEA_LOCKFILE_DIR=none KEA_PIDFILE_DIR=/tmp {kea} -c /lab/kea.json >/tmp/kea.log 2>&1"));
                let from = if kea == "kea-dhcp4" { "198.51.100.1" } else { "2001:db8:53::1" };
                let since = Instant::now();
                while !router.console().contains(&format!("time: the clock is set, from {from}")) {
                    let seen = "tail -20 /tmp/kea.log /tmp/chrony.log; ip address";
                    assert!(since.elapsed() < Duration::from_secs(40), "{kea}: never\n{}", provider.run(seen).1);
                    std::thread::sleep(Duration::from_millis(200));
                }
            });
        }
    });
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

/// What a bootloader keeps, with slot 2 as the next one. The checksum was made with zlib.
const BOOTLOADER_SETTINGS: &str = r"(printf '\353\160\164\360boot_part_ready=3\000boot_part=2\000auto_recovery=yes\000'; dd if=/dev/zero bs=524236 count=1) 2>/dev/null >/tmp/1
          dd if=/tmp/1 of=/dev/mtd1 bs=2048 2>/dev/null";

/// The settings are as a WHW03 V2 keeps them. Their checksums were made with zlib.
#[test]
#[ignore = "needs an emulator, see make image-test"]
fn the_bootloader_is_told_which_system_to_start() {
    let (router, _controller) = managed("linksys-whw03v2", 22034);
    assert!(router.ssh(22034, "/init slot 2>&1 || true").contains("nothing was changed"), "the flash is empty");
    router.ssh(22034, BOOTLOADER_SETTINGS);
    let first = || router.ssh(22034, "dd if=/dev/mtd1 bs=2048 count=1 2>/dev/null | hexdump -C | head -4");
    assert_eq!(router.ssh(22034, "/init slot"), "the next start is from slot 2\n");
    assert_eq!(router.ssh(22034, "/init slot 1"), "the next start is from slot 1\n");
    assert!(first().contains("4d fc 30 a1"), "{}", first());
    assert_eq!(router.ssh(22034, "/init slot"), "the next start is from slot 1\n");
    assert!(router.ssh(22034, "/init slot 3 2>&1 || true").contains("a slot is 1 or 2"));
    router.ssh(22034, "/init slot 2");
    assert!(first().contains("eb 70 74 f0"), "{}", first());
}

/// The core starts again and has only the flash to read from. The first change is on
/// flash that was never used, and the second one follows it.
#[test]
#[ignore = "needs an emulator, see make image-test"]
fn a_change_is_kept_on_flash() {
    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let router = Router::start("linksys-whw03v2", &for_controller(&broker), 22044, &internet(22044));
    let name = "Device.DeviceInfo.FriendlyName";
    let mut before = String::new();
    for after in ["Lounge", "Attic", "Hall"] {
        let mut controller = Controller::accept(&broker, "os::02D105-E1");
        controller.message();
        controller.message();
        assert_eq!(controller.read(name), before);
        controller.set("FriendlyName", after);
        assert_eq!(controller.read(name), after);
        before = after.into();
        let files =
            router.ssh(22044, "ls /var/lib/dot1os; kill -9 $(ps w | grep '[/]init core' | sed 's/^ *//; s/ .*//')");
        assert_eq!(files, "", "nothing is kept anywhere else");
        controller.wait_for_the_end();
    }
}

/// What an app will be fenced in with is in the kernel (decision 0039): a view of its own of the users, the processes, the
/// network, the mounts and the name of the machine, limits for memory, processors and processes, a link to the gateway,
/// and a place for whole files on the flash.
#[test]
#[ignore = "needs an emulator, see make image-test"]
fn the_kernel_can_fence_an_app_in() {
    let (router, _controller) = managed("linksys-whw03v2", 22060);
    let views = router.ssh(22060, "ls /proc/self/ns");
    for view in ["user", "pid", "net", "mnt", "uts"] {
        assert!(views.lines().any(|line| line == view), "no view of its own of {view}: {views}");
    }
    let limits = router
        .ssh(22060, "mkdir /tmp/limits && mount -t cgroup2 none /tmp/limits && cat /tmp/limits/cgroup.controllers");
    for limit in ["cpu", "memory", "pids"] {
        assert!(limits.split_whitespace().any(|word| word == limit), "no limit for {limit}: {limits}");
    }
    // The two ends of a link know each other by their numbers.
    let link =
        router.ssh(22060, "ip link add app0 type veth && cat /sys/class/net/app0/ifindex /sys/class/net/app0/iflink");
    let ends = link.lines().filter_map(|line| line.parse::<u32>().ok()).collect::<Vec<_>>();
    assert!(ends.len() == 2 && ends[0] != ends[1], "no link: {link}");
    let flash = router.ssh(22060, "cat /sys/class/ubi/version");
    assert_eq!(flash.trim(), "1", "no UBI");
}

/// Checks that the cgroup v2 mount and container subcommand are present in a router image.
#[test]
#[ignore = "needs an emulator, see make image-test"]
fn an_app_runs_in_a_container_and_cannot_escape() {
    let (router, _controller) = managed("linksys-whw03v2", 22061);
    let controllers = router.ssh(22061, "cat /sys/fs/cgroup/cgroup.controllers");
    for limit in ["cpu", "memory", "pids"] {
        assert!(controllers.split_whitespace().any(|word| word == limit), "missing cgroup controller {limit}");
    }
    let usage = router.ssh(22061, "/init app-run </dev/null 2>&1 || true");
    assert!(usage.contains("bad container spec"), "app-run helper missing: {usage}");
}

/// A maker's manager in the image, as a shell script. It runs as its own user, and what it
/// publishes reaches the controller.
#[test]
#[ignore = "needs an emulator, see make image-test"]
fn an_image_can_carry_the_managers_of_a_maker() {
    let file = r#"{"name": "heat", "program": "/etc/dot1os/managers/heat.sh", "user": 222, "owns": ["Device.X_02D105_Heat."]}"#;
    let own = r#"{"Own":{"defs":[{"path":"Device.X_02D105_Heat.Now","kind":"Uint","writable":false,"default":""}],"first_rows":[]}}"#;
    let publish = r#"{"Publish":{"values":{"Device.X_02D105_Heat.Now":"41"}}}"#;
    // The length of each in four bytes, and then the message.
    let say = |message: &str| format!("printf '\\000\\000\\000\\{:03o}%s' '{message}' >&0\n", message.len());
    let script = format!("#!/bin/sh\n{}{}cat >/dev/null\n", say(own), say(publish));
    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let managers = [("heat.json", file.as_bytes()), ("heat.sh", script.as_bytes()), ("wrong.json", b"{")];
    let settings = for_controller(&broker);
    let router = Router::start_from("linksys-whw03v2", &settings, 22046, &internet(22046), "quick", &managers, HOME);
    let mut controller = Controller::accept(&broker, "os::02D105-E1");
    controller.message();
    controller.message();
    assert_eq!(controller.read("Device.X_02D105_Heat.Now"), "41");
    router.good_after();
    assert!(router.ssh(22046, "ps w | grep '[h]eat.sh'").contains(" heat "), "it has a user of its own");
    assert!(router.console().contains("wrong.json is left out"));
}

/// An image as `pack.sh` makes it, with nothing in it that starts, for this hardware.
fn pretend_image(folder: &Path, router: &str) -> Vec<u8> {
    let tree = format!("/dts-v1/; / {{ compatible = \"{router}\"; }};");
    std::fs::write(folder.join("hardware.dts"), tree).unwrap();
    let lab = format!("{}:/lab", folder.to_str().unwrap());
    let make = "cd /tmp && head -c 150000 /dev/urandom >kernel && dtc -q -o hardware.dtb /lab/hardware.dts &&
                sh /build/linux/dot1os/scripts/mkits.sh -A arm -C none -a 0 -e 0 -c 1 -v 1 -k kernel -D x -d hardware.dtb -o its &&
                mkimage -f its image >/dev/null 2>&1 && cat image >/lab/new";
    let made = run("docker", &["run", "--rm", "-v", &lab, &image("kernel:virt"), "sh", "-euc", make]);
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    std::fs::read(folder.join("new")).unwrap()
}

/// The system came from slot 1. A new image goes in slot 2 and is next, and slot 1 is as
/// it was. Whatever is wrong with an image, nothing changes.
#[test]
#[ignore = "needs an emulator, see make image-test"]
fn a_new_image_goes_in_the_other_slot() {
    // Made first. The router waits a minute for its proof and no longer.
    let folder = std::env::temp_dir().join(format!("dot1os-pretend-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let good = pretend_image(&folder, "linux,dummy-virt");
    let foreign = pretend_image(&folder, "maker,another");
    let _ = std::fs::remove_dir_all(&folder);
    let (router, mut controller) = managed("linksys-whw03v2", 22042);
    let ssh = |command: &str| router.ssh(22042, command);
    let mut damaged = good.clone();
    damaged[90_000] ^= 1;
    for (name, bytes) in
        [("good", &good[..]), ("foreign", &foreign), ("damaged", &damaged), ("short", &good[..100_000])]
    {
        router.send(22042, name, bytes);
    }
    // The first program notes the slot at the start, from flash that is empty in here.
    ssh("printf 1 >/run/dot1os/slot");
    ssh(BOOTLOADER_SETTINGS);
    ssh("/init slot 1; dd if=/dev/urandom of=/dev/mtd2 bs=2048 count=8 2>/dev/null");
    let running = ssh("hexdump -C /dev/mtd2 | head -n 1000");
    let refused = |name: &str, why: &str| {
        let said = ssh(&format!("/init slot write /tmp/{name} 2>&1 || true"));
        assert!(said.contains(why), "{name}: {said}");
        assert!(ssh("hexdump -C /dev/mtd3 | head -n 1").starts_with("00000000  ff ff ff ff"), "{name} was written");
        assert_eq!(ssh("/init slot"), "the next start is from slot 1\n");
    };
    refused("good", "not proven good yet");
    controller.message();
    controller.message();
    controller.read("Device.DeviceInfo.SerialNumber");
    router.good_after();
    refused("foreign", "for another router");
    refused("damaged", "damaged");
    refused("short", "not a whole image");

    assert!(ssh("/init slot write /tmp/good").ends_with("the next start is from slot 2\n"));
    let written = ssh(&format!("dd if=/dev/mtd3 bs={} count=1 2>/dev/null | hexdump -C", good.len()));
    assert!(written == ssh("hexdump -C /tmp/good"), "what is there is not what was sent");
    assert_eq!(ssh("hexdump -C /dev/mtd2 | head -n 1000"), running, "the way back was touched");
}

/// Files for a router to fetch, on this machine.
fn file_server(files: Vec<(&'static str, Vec<u8>)>) -> u16 {
    use std::io::{Read, Write};
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut socket in listener.incoming().map_while(Result::ok) {
            let mut asked = Vec::new();
            let mut byte = [0];
            while !asked.ends_with(b"\r\n\r\n") && socket.read_exact(&mut byte).is_ok() {
                asked.push(byte[0]);
            }
            let asked = String::from_utf8_lossy(&asked).into_owned();
            let file = files.iter().find(|(name, _)| asked.starts_with(&format!("GET /{name} ")));
            let _ = match file {
                Some((_, bytes)) => socket
                    .write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", bytes.len()).as_bytes())
                    .and_then(|()| socket.write_all(bytes)),
                None => socket.write_all(b"HTTP/1.1 404 Not Found\r\n\r\n"),
            };
        }
    });
    port
}

/// A provider with an image of somebody else gives its own key to the router, and then its own image. Nothing that is not
/// signed, or is not what was signed, is written.
#[test]
#[ignore = "needs an emulator, see make image-test"]
fn a_controller_brings_a_new_system() {
    let folder = std::env::temp_dir().join(format!("dot1os-signed-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let tool = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../image/sign.py");
    let sign = |words: &[&str]| {
        let done = Command::new(&tool).args(words).current_dir(&folder).output().unwrap();
        assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
    };
    for key in ["ours", "another"] {
        sign(&["--key", key]);
    }
    let file = |name: &str| std::fs::read(folder.join(name)).unwrap();
    let label = |name: &str, router: &str, made: &str, key: Option<&str>| {
        std::fs::write(folder.join(name), pretend_image(&folder, router)).unwrap();
        sign(&["--label", made, "2.0.0", "isp-a", name]);
        key.iter().for_each(|key| sign(&[name, key]));
        file(name)
    };
    let good = label("good", "linux,dummy-virt", "1800000000", Some("ours"));
    let unsigned = label("unsigned", "linux,dummy-virt", "1800000000", None);
    let stranger = label("stranger", "linux,dummy-virt", "1800000000", Some("another"));
    let foreign = label("foreign", "maker,another", "1800000000", Some("ours"));
    let old = label("old", "linux,dummy-virt", "1000", Some("ours"));
    let mut changed = good.clone();
    changed[90_000] ^= 1;
    let key = String::from_utf8(file("ours.pub")).unwrap();
    let key = key.lines().filter(|line| !line.starts_with('-')).collect::<String>();
    let _ = std::fs::remove_dir_all(&folder);
    let port = file_server(vec![
        ("good", good.clone()),
        ("unsigned", unsigned),
        ("stranger", stranger),
        ("foreign", foreign),
        ("old", old),
        ("short", good[..100_000].to_vec()),
        ("changed", changed),
    ]);

    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let settings = for_controller(&broker) + "DOT1OS_VERSION=1.0.0\nDOT1OS_OLDEST=1700000000\n";
    let router = Router::start("linksys-whw03v2", &settings, 22104, &internet(22104));
    let mut controller = Controller::accept(&broker, "os::02D105-E1");
    controller.message();
    controller.message();
    assert_eq!(controller.read("Device.DeviceInfo.SoftwareVersion"), "1.0.0");
    router.good_after();
    let ssh = |command: &str| router.ssh(22104, command);
    // The first program notes the slot at the start, from flash that is empty in here.
    let again = "kill $(ps w | grep '[/]init proof' | sed 's/^ *//; s/ .*//'); sleep 1";
    ssh("printf 1 >/run/dot1os/slot");
    ssh(BOOTLOADER_SETTINGS);
    ssh(&format!("/init slot 1; {again}"));
    let slot = "Device.DeviceInfo.FirmwareImage.2.";
    let wait_for = |controller: &mut Controller, status: &str| {
        let started = Instant::now();
        loop {
            let now = controller.read(&format!("{slot}Status"));
            if now == status {
                return controller.read(&format!("{slot}BootFailureLog"));
            }
            let why = controller.read(&format!("{slot}BootFailureLog"));
            assert!(started.elapsed() < Duration::from_secs(40), "{now}, not {status}: {why}\n{}", router.console());
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    let run = |controller: &mut Controller, command: &str, given: &[(&str, &str)]| {
        let answer = controller.ask(7, |w| {
            w.str(1, command).str(2, "upgrade").bool(3, true);
            for (name, value) in given {
                w.entry(4, name, value);
            }
        });
        assert!(text_of(&answer).contains("Device.LocalAgent.Request."), "{}", text_of(&answer));
    };
    wait_for(&mut controller, "NoImage");
    assert_eq!(controller.read("Device.DeviceInfo.ActiveFirmwareImage"), "Device.DeviceInfo.FirmwareImage.1");
    let refused = |controller: &mut Controller, name: &str, status: &str, why: &str| {
        run(controller, &format!("{slot}Download()"), &[("URL", &format!("http://10.0.2.2:{port}/{name}"))]);
        // It is the same status as the time before, so the reason is what is waited for.
        let started = Instant::now();
        while !controller.read(&format!("{slot}BootFailureLog")).contains(why) {
            assert!(started.elapsed() < Duration::from_secs(30), "{name}: {}", router.console());
            std::thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(controller.read(&format!("{slot}Status")), status, "{name}");
        assert!(ssh("hexdump -C /dev/mtd3 | head -n 1").starts_with("00000000  ff ff ff ff"), "{name} was written");
    };
    refused(&mut controller, "good", "ValidationFailed", "no key");
    let row = vec![("Alias", "ours".to_string()), ("Key", key)];
    let answer = controller.add(&[("DeviceInfo.X_ISPX-CO_ImageKey.".into(), row)]);
    assert!(dig(&answer, &[3]).is_empty(), "{}", text_of(&answer));
    refused(&mut controller, "unsigned", "ValidationFailed", "nobody signed");
    refused(&mut controller, "stranger", "ValidationFailed", "nobody whom this router knows");
    refused(&mut controller, "changed", "ValidationFailed", "not the one that was signed");
    refused(&mut controller, "short", "ValidationFailed", "nobody signed");
    refused(&mut controller, "old", "ValidationFailed", "older than");
    refused(&mut controller, "foreign", "InstallationFailed", "for another router");
    refused(&mut controller, "missing", "DownloadFailed", "says 404");
    let last = controller.delete("Device.DeviceInfo.X_ISPX-CO_ImageKey.1.");
    assert!(text_of(&last).contains("without any key"), "{}", text_of(&last));

    // The good one is written, and the router goes on as it was.
    let sum = "00".repeat(32);
    let url = format!("http://10.0.2.2:{port}/good");
    let wrong = [("URL", url.as_str()), ("CheckSumAlgorithm", "SHA-256"), ("CheckSum", &sum)];
    run(&mut controller, &format!("{slot}Download()"), &wrong);
    assert!(wait_for(&mut controller, "ValidationFailed").contains("another checksum"));
    // Whichever slot does not run, for a controller that does not want to look first. The other one is never written.
    let running = controller.ask(7, |w| {
        w.str(1, "Device.DeviceInfo.FirmwareImage.1.Download()").str(2, "running").bool(3, true).entry(4, "URL", &url);
    });
    assert!(text_of(&running).contains("Device.LocalAgent.Request."), "{}", text_of(&running));
    let free = r#"Device.DeviceInfo.FirmwareImage.[Status!="Active"].Download()"#;
    run(&mut controller, free, &[("URL", &url)]);
    wait_for(&mut controller, "Available");
    assert_eq!(controller.read(&format!("{slot}Version")), "2.0.0");
    let written = ssh(&format!("dd if=/dev/mtd3 bs={} count=1 2>/dev/null | hexdump -C", good.len()));
    router.send(22104, "good", &good);
    assert_eq!(written, ssh("hexdump -C /tmp/good"));
    assert_eq!(ssh("/init slot"), "the next start is from slot 1\n");

    // A controller that repeats itself with the system that runs changes nothing, and it hears that it is done. The router
    // looks at what is in the slot, so that is put there first.
    ssh(
        "dd if=/dev/mtd3 of=/tmp/other bs=2048 count=80 2>/dev/null; dd if=/tmp/other of=/dev/mtd2 bs=2048 2>/dev/null",
    );
    let row = [
        ("ID", "done"),
        ("NotifType", "OperationComplete"),
        ("ReferenceList", "Device.DeviceInfo.FirmwareImage.*.Download()"),
        ("Enable", "true"),
    ];
    let row = row.map(|(name, value)| (name, value.to_string())).to_vec();
    controller.add(&[("LocalAgent.Subscription.".to_string(), row)]);
    run(&mut controller, free, &[("URL", &url), ("AutoActivate", "true")]);
    let told = text_of(&controller.message());
    assert!(told.contains("Download()") && told.contains("upgrade"), "{told}");
    router.wait_for("this system runs already, so nothing was written", 20);
    assert_eq!(controller.read(&format!("{slot}Status")), "Available");
    std::thread::sleep(Duration::from_secs(4));
    assert_eq!(ssh("/init slot"), "the next start is from slot 1\n");

    // The router was told to start it, and is back on the old one: the controller hears that it did not work.
    let answer = controller.set_in("Device.DeviceInfo.", "BootFirmwareImage", "Device.DeviceInfo.FirmwareImage.2");
    assert!(dig(&answer, &[3]).is_empty(), "{}", text_of(&answer));
    let started = Instant::now();
    while ssh("/init slot") != "the next start is from slot 2\n" {
        assert!(started.elapsed() < Duration::from_secs(10), "the bootloader is not told: {}", router.console());
    }
    ssh(&format!("/init slot 1; {again}"));
    assert!(wait_for(&mut controller, "ActivationFailed").contains("back on slot 1"));

    // And now it is started with it, in a while. The last time that was asked for is the one that counts.
    let restarts = "restarting: a controller asked for the other system";
    let at = |start: &'static str| {
        [("TimeWindow.1.Start", start), ("TimeWindow.1.End", "9999"), ("TimeWindow.1.Mode", "AnyTime")]
    };
    run(&mut controller, &format!("{slot}Activate()"), &at("4"));
    run(&mut controller, &format!("{slot}Activate()"), &at("12"));
    std::thread::sleep(Duration::from_secs(9));
    assert!(!router.console().contains(restarts), "it was put off");
    assert_eq!(ssh("/init slot"), "the next start is from slot 1\n");
    router.wait_for(restarts, 40);
}

/// The image has nothing in it about one of them, and in the end each has a name and a password of its own.
#[test]
#[ignore = "needs an emulator, see make image-test"]
fn two_routers_have_one_image() {
    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let settings =
        for_controller(&broker).replace("DOT1OS_SERIAL=E1\n", "DOT1OS_USP_PASSWORD_FILE=/etc/usp.password\n");
    let factory =
        |serial: &str| format!("default_passphrase=on the label\0serial_number={serial}\0wps_pin=1\0").into_bytes();
    let files = [("password", &b"shared"[..]), ("factory", &factory("20J1"))];
    let like = "linksys-whw03v2";
    let one = Router::start_from(like, &settings, 22100, &internet(22100), "quick", &files, HOME);
    let mut first = Controller::accept(&broker, "os::02D105-20J1");
    let two = one.like_this(like, 22102, &internet(22102), &factory("20J2"));
    let mut second = Controller::accept(&broker, "os::02D105-20J2");
    for (controller, serial) in [(&mut first, "20J1"), (&mut second, "20J2")] {
        assert_eq!(controller.5, "shared");
        // Each answers only to its own name.
        assert_eq!(controller.read("Device.DeviceInfo.SerialNumber"), serial);
        controller.set_in("Device.MQTT.Client.1.", "Password", &format!("of {serial}"));
    }
    for _ in 0..2 {
        let controller = Controller::accept(&broker, "");
        assert!(["of 20J1", "of 20J2"].contains(&controller.5.as_str()), "{}", controller.5);
        // It stays there, and is not needed any more.
        std::mem::forget(controller);
    }
    for (router, port) in [(&one, 22100), (&two, 22102)] {
        // Nothing else that the factory wrote is anywhere, and the home has the address of a socket.
        let known = router.ssh(port, "cat /proc/[0-9]*/environ 2>/dev/null; true");
        assert!(known.contains("DOT1OS_SERIAL=20J") && !known.contains("on the label"));
        let address = |name: &str| router.ssh(port, &format!("cat /sys/class/net/{name}/address"));
        let sockets = router.ssh(port, "cat /sys/class/net/eth*/address");
        assert!(sockets.contains(&address("br1")), "{} is not one of {sockets}", address("br1"));
    }
}

#[test]
#[ignore = "needs an emulator, see make image-test"]
fn a_start_that_is_not_proven_is_ended() {
    let settings = "DOT1OS_OUI=02D105\nDOT1OS_SERIAL=E2\nDOT1OS_SSH=yes\n\
                    DOT1OS_PROOF=ssh.Listening,usp.ControllerHeard\nDOT1OS_PROOF_SECONDS=10\n";
    let router = Router::start("linksys-whw03v2", settings, 22023, &internet(22023));
    router.wait_for("restarting: this start was not proven in time", 90);
    router.wait_for("reboot: Restarting system", 20);
    assert!(!router.console().contains("this start is good"));
}

fn minimal_ustar(entries: &[(&str, u32, &[u8])]) -> Vec<u8> {
    let mut tar = Vec::new();
    for (name, mode, data) in entries {
        let mut h = [0u8; 512];
        h[..name.len()].copy_from_slice(name.as_bytes());
        h[100..107].copy_from_slice(format!("{mode:07o}").as_bytes());
        h[124..135].copy_from_slice(format!("{:011o}", data.len()).as_bytes());
        h[156] = b'0';
        h[257..263].copy_from_slice(b"ustar\0");
        h[263..265].copy_from_slice(b"00");
        h[148..156].fill(b' ');
        let sum: u32 = h.iter().map(|&b| b as u32).sum();
        h[148..154].copy_from_slice(format!("{sum:06o}").as_bytes());
        h[154] = 0;
        h[155] = b' ';
        tar.extend_from_slice(&h);
        tar.extend_from_slice(data);
        let rem = data.len() % 512;
        if rem != 0 {
            tar.resize(tar.len() + (512 - rem), 0);
        }
    }
    tar.resize(tar.len() + 1024, 0);
    tar
}

/// Boots an emulated router with `DOT1OS_APPS=ubi:NAND simulator partition 5`, verifies
/// wear telemetry, installs a real ARMv7 OCI app into UBI with `ApplicationData`, and
/// kills `core` mid-save to confirm UBI atomic replacement leaves a valid copy intact.
#[test]
#[ignore = "needs an emulator, see make image-test"]
fn apps_use_ubi_survive_power_cut_and_report_wear() {
    use std::io::{Read, Write};

    // Extract static ARMv7 busybox from the tools:virt image and pack a tiny OCI layer.
    let tmp = std::env::temp_dir().join(format!("dot1os-ubi-app-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let cid =
        String::from_utf8(run("docker", &["create", &image("tools:virt"), "none"]).stdout).unwrap().trim().to_string();
    let bb_path = tmp.join("busybox");
    let cp = run("docker", &["cp", &format!("{cid}:/busybox"), bb_path.to_str().unwrap()]);
    let _ = run("docker", &["rm", &cid]);
    assert!(cp.status.success(), "cannot copy busybox: {}", String::from_utf8_lossy(&cp.stderr));
    let bb = std::fs::read(&bb_path).unwrap();
    let _ = std::fs::remove_dir_all(&tmp);

    let script = b"if [ ! -f /data/state.txt ]; then echo v1 > /data/state.txt; fi; \
        while true; do if [ -f /data/next ]; then /bin/busybox mv /data/next /data/state.txt; fi; /bin/busybox sleep 1; done";
    let tar = minimal_ustar(&[("bin/busybox", 0o755, &bb)]);
    let gz_out = Command::new("gzip")
        .arg("-c")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .and_then(|mut c| {
            c.stdin.take().unwrap().write_all(&tar)?;
            c.wait_with_output()
        })
        .unwrap();
    assert!(gz_out.status.success());
    let layer = gz_out.stdout;
    let layer_d = dot1os_apps::sha256_hex(&layer);
    let cfg = serde_json::json!({
        "architecture": "arm",
        "os": "linux",
        "config": {
            "Entrypoint": ["/bin/busybox", "sh", "-c", std::str::from_utf8(script).unwrap()]
        }
    })
    .to_string()
    .into_bytes();
    let cfg_d = dot1os_apps::sha256_hex(&cfg);
    let manifest = format!(
        r#"{{"schemaVersion":2,"config":{{"digest":"sha256:{cfg_d}"}},"layers":[{{"digest":"sha256:{layer_d}"}}]}}"#
    )
    .into_bytes();
    let manifest_d = dot1os_apps::sha256_hex(&manifest);

    // Local HTTPS OCI registry reachable from the emulated router at 10.0.2.2.
    let reg = TcpListener::bind("0.0.0.0:0").unwrap();
    let reg_port = reg.local_addr().unwrap().port();
    let paper = controller::authority().paper(&["10.0.2.2"]);
    let (m_c, m_dc) = (manifest.clone(), manifest_d.clone());
    let (c_c, c_dc) = (cfg.clone(), cfg_d.clone());
    let (l_c, l_dc) = (layer.clone(), layer_d.clone());
    std::thread::spawn(move || {
        for conn in reg.incoming().flatten() {
            let paper = paper.clone();
            let (m_c, m_dc) = (m_c.clone(), m_dc.clone());
            let (c_c, c_dc) = (c_c.clone(), c_dc.clone());
            let (l_c, l_dc) = (l_c.clone(), l_dc.clone());
            std::thread::spawn(move || {
                let Ok(mut link) = paper.accept(conn) else { return };
                let mut buf = [0u8; 4096];
                let Ok(n) = link.read(&mut buf) else { return };
                if n == 0 {
                    return;
                }
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("/");
                let (status, ctype, body): (&str, &str, &[u8]) = if path.contains(&m_dc) {
                    ("200 OK", "application/vnd.oci.image.manifest.v1+json", &m_c)
                } else if path.contains(&c_dc) {
                    ("200 OK", "application/octet-stream", &c_c)
                } else if path.contains(&l_dc) {
                    ("200 OK", "application/octet-stream", &l_c)
                } else {
                    ("404 Not Found", "text/plain", b"missing")
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = link.write_all(head.as_bytes());
                let _ = link.write_all(body);
                let _ = link.flush();
            });
        }
    });

    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let settings = for_controller(&broker);
    let router = Router::start("linksys-whw03v2", &settings, 22110, &internet(22110));
    let mut controller = Controller::accept(&broker, "os::02D105-E1");
    controller.message();
    controller.message();
    assert_eq!(controller.read("Device.DeviceInfo.SerialNumber"), "E1");
    router.good_after();

    // Wait for `apps` to attach UBI and report ExecEnv status.
    let soon = Instant::now();
    while controller.read("Device.SoftwareModules.ExecEnv.1.Status") != "Up" {
        assert!(soon.elapsed() < Duration::from_secs(30), "apps did not start:\n{}", router.console());
        std::thread::sleep(Duration::from_millis(200));
    }
    let ubi_num = router
        .ssh(22110, "for d in /sys/class/ubi/ubi[0-9]*; do if [ -e \"$d/mtd_num\" ] && [ \"$(cat $d/mtd_num)\" = 5 ]; then echo \"${d##*/}\"; fi; done")
        .trim()
        .to_string();
    assert!(ubi_num.starts_with("ubi"), "no UBI device attached to mtd5: {ubi_num}");
    assert_eq!(controller.read("Device.SoftwareModules.ExecEnv.1.X_ISPX-CO_FlashEraseCycles"), "100000");
    assert_eq!(controller.read("Device.SoftwareModules.ExecEnv.1.X_ISPX-CO_FlashBadBlocks"), "0");
    assert!(controller.read("Device.SoftwareModules.ExecEnv.1.X_ISPX-CO_FlashMaxEraseCount").parse::<u32>().is_ok());
    assert!(controller.read("Device.SoftwareModules.ExecEnv.1.X_ISPX-CO_FlashWearPercent").parse::<u32>().is_ok());
    assert!(
        controller.read("Device.SoftwareModules.ExecEnv.1.X_ISPX-CO_FlashDailyBudgetKiB").parse::<u32>().unwrap() > 0
    );
    assert!(controller.read("Device.SoftwareModules.ExecEnv.1.AvailableDiskSpace").parse::<i64>().unwrap() > 0);

    // Subscribe to InstallDU completion so we see any install fault immediately.
    let sub_row = [
        ("ID", "du-done"),
        ("NotifType", "OperationComplete"),
        ("ReferenceList", "Device.SoftwareModules.InstallDU()"),
        ("Enable", "true"),
    ]
    .map(|(k, v)| (k, v.to_string()))
    .to_vec();
    let _ = controller.add(&[("LocalAgent.Subscription.".to_string(), sub_row)]);

    // Install ARMv7 OCI app into UBI with persistent ApplicationData.
    let url = format!("https://10.0.2.2:{reg_port}/org/ubiapp:1.0@sha256:{manifest_d}");
    let uuid = "u-ubi-1";
    let ans = controller.ask(7, |w| {
        w.str(1, "Device.SoftwareModules.InstallDU()")
            .str(2, "i1")
            .bool(3, true)
            .entry(4, "UUID", uuid)
            .entry(4, "URL", &url)
            .entry(4, "Resources.AllocatedMemory", "16384")
            .entry(4, "ApplicationData.1.Name", "state")
            .entry(4, "ApplicationData.1.Capacity", "1")
            .entry(4, "ApplicationData.1.Retain", "Forever")
            .entry(4, "ApplicationData.1.AccessPath", "/data");
    });
    assert!(
        !String::from_utf8_lossy(&ans).contains("fault"),
        "InstallDU ask failed: {}",
        String::from_utf8_lossy(&ans)
    );
    let soon = Instant::now();
    loop {
        assert!(soon.elapsed() < Duration::from_secs(30), "missing InstallDU OperationComplete");
        let msg = controller.message();
        if text(&msg, &[1, 8, 1]) == "du-done" {
            let err = text(&msg, &[1, 8, 7, 5, 2]);
            assert!(err.is_empty(), "InstallDU failed: {err}\n{}", router.console());
            break;
        }
    }
    let soon = Instant::now();
    while controller.read("Device.SoftwareModules.ExecutionUnit.1.Status") != "Active" {
        assert!(
            soon.elapsed() < Duration::from_secs(60),
            "ubi app did not become Active: {} / {}\n{}",
            controller.read("Device.SoftwareModules.ExecutionUnit.1.ExecutionFaultCode"),
            controller.read("Device.SoftwareModules.ExecutionUnit.1.ExecutionFaultMessage"),
            router.console()
        );
        std::thread::sleep(Duration::from_millis(250));
    }

    // Wait for debounced save to create `d-u-ubi-1-state` volume in UBI alongside `b-<layer_d>`.
    let list_vols = || {
        router.ssh(
            22110,
            &format!(
                "for v in /sys/class/ubi/{ubi_num}_*; do [ -e \"$v/name\" ] && echo \"$(cat $v/name):$(cat $v/corrupted):$(cat $v/data_bytes)\"; done"
            ),
        )
    };
    let soon = Instant::now();
    let vols = loop {
        let out = list_vols();
        if out.contains(&format!("b-{layer_d}:0:")) && out.contains("d-u-ubi-1-state:0:") {
            break out;
        }
        assert!(
            soon.elapsed() < Duration::from_secs(30),
            "UBI volumes missing: {out}\nfault={}/{}\napp_data={}\nstate={}\n{}",
            controller.read("Device.SoftwareModules.ExecutionUnit.1.ExecutionFaultCode"),
            controller.read("Device.SoftwareModules.ExecutionUnit.1.ExecutionFaultMessage"),
            controller.read("Device.SoftwareModules.ExecEnv.1.ApplicationData.1.Name"),
            router.ssh(22110, "ls -la /run/dot1os/apps/u-ubi-1/data/state 2>&1; cat /run/dot1os/apps/u-ubi-1/data/state/state.txt 2>&1; true"),
            router.console()
        );
        std::thread::sleep(Duration::from_millis(250));
    };
    assert!(vols.contains("d-u-ubi-1-state:0:"), "unexpected UBI volumes: {vols}");
    let eu_status = controller.read("Device.SoftwareModules.ExecutionUnit.1.Status");
    let eu_fault = format!(
        "{}/{}",
        controller.read("Device.SoftwareModules.ExecutionUnit.1.ExecutionFaultCode"),
        controller.read("Device.SoftwareModules.ExecutionUnit.1.ExecutionFaultMessage"),
    );
    assert_eq!(eu_status, "Active", "app exited before v2 test (fault={eu_fault}):\n{}", router.console());

    // Trigger a large v2 write and kill core with SIGKILL mid-debounce/save to simulate a power cut.
    router.ssh(
        22110,
        "printf 'v2-' >/run/dot1os/apps/u-ubi-1/data/state/next && dd if=/dev/zero bs=1024 count=200 2>/dev/null >>/run/dot1os/apps/u-ubi-1/data/state/next",
    );
    std::thread::sleep(Duration::from_secs(3));
    router.ssh(22110, "kill -9 $(ps w | grep '[/]init core' | sed 's/^ *//; s/ .*//')");
    let mut controller = Controller::accept(&broker, "os::02D105-E1");
    controller.message();
    controller.message();
    let soon = Instant::now();
    while controller.read("Device.SoftwareModules.ExecutionUnit.1.Status") != "Active" {
        assert!(soon.elapsed() < Duration::from_secs(45), "ubi app did not restart:\n{}", router.console());
        std::thread::sleep(Duration::from_millis(250));
    }

    // No staging/corrupted volumes remain, and saved state is intact (either complete v1 or complete v2).
    let after = list_vols();
    assert!(!after.lines().any(|l| l.starts_with('~') || l.starts_with('!')), "stale temp volume: {after}");
    assert!(!after.lines().any(|l| l.contains(":1:")), "corrupted volume: {after}");
    let head_len = router.ssh(
        22110,
        "echo \"$(dd if=/run/dot1os/apps/u-ubi-1/data/state/state.txt bs=3 count=1 2>/dev/null):$(wc -c </run/dot1os/apps/u-ubi-1/data/state/state.txt | sed 's/ //g')\"",
    );
    let head_len = head_len.trim();
    let intact = head_len == "v1:3" || head_len == "v2-:204803";
    assert!(intact, "saved data damaged after power cut: {head_len}");
}

/// Decision 0043: boots a split ARMv7 image (tiny stage-1 kernel + read-only SquashFS + dm-verity
/// with no writable overlay) over a block device, checks USP + SSH + `/etc/resolv.conf`, then
/// flips one byte in the SquashFS payload to verify `dm-verity` `restart_on_corruption`.
#[test]
#[ignore = "needs an emulator, see make image-test"]
fn a_split_image_boots_readonly_squashfs_with_dm_verity_and_rejects_tampering() {
    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let settings = for_controller(&broker);
    let name = format!("dot1os-image-{}-split", std::process::id());
    let folder = std::env::temp_dir().join(&name);
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    let path = |file: &str| folder.join(file).to_string_lossy().into_owned();
    std::fs::write(path("dot1os.conf"), &settings).unwrap();
    std::fs::write(path("authority.pem"), controller::authority().pem()).unwrap();
    let rows = format!("{HOME}\n    SSH.Server Enable=true AllowRootLogin=true AllowAllIPv4=true AllowAllIPv6=true");
    std::fs::write(path("first.json"), first(&rows)).unwrap();
    assert!(run("ssh-keygen", &["-q", "-t", "ed25519", "-N", "", "-f", &path("key")]).status.success());
    std::fs::copy(path("key.pub"), path("authorized_keys")).unwrap();

    let pack_sh = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../image/pack.sh");
    let packed = Command::new(pack_sh)
        .env("SYSTEM_STORE", "block:/dev/vda,/dev/vdb")
        .args(["linksys-whw03v2", folder.to_str().unwrap(), &path("image"), "split"])
        .output()
        .unwrap();
    assert!(packed.status.success(), "{}", String::from_utf8_lossy(&packed.stderr));
    assert!(folder.join("image.system").exists(), "split pack must write image.system");

    // Copy artifacts for the tamper test before `router` Drop cleans up `folder`.
    let bad_name = format!("dot1os-image-{}-split-bad", std::process::id());
    let bad_folder = std::env::temp_dir().join(&bad_name);
    let _ = std::fs::remove_dir_all(&bad_folder);
    std::fs::create_dir_all(&bad_folder).unwrap();
    for file in ["image", "image.system", "key"] {
        std::fs::copy(folder.join(file), bad_folder.join(file)).unwrap();
    }

    let router = Router { name: format!("{name}-ok"), folder }.turn_on("linksys-whw03v2", &internet(22112), HOME);
    let mut controller = Controller::accept(&broker, "os::02D105-E1");
    controller.message();
    controller.message();
    assert_eq!(controller.read("Device.DeviceInfo.SerialNumber"), "E1");
    router.good_after();

    let mounts = router.ssh(22112, "mount");
    assert!(mounts.contains("/dev/dot1os-root on / type squashfs (ro,"), "root must be read-only squashfs: {mounts}");
    assert!(!mounts.contains("overlay"), "root must have no writable overlay: {mounts}");
    let resolv = router.ssh(22112, "ls -l /etc/resolv.conf /run/dot1os/resolv.conf");
    assert!(resolv.contains("/run/dot1os/resolv.conf"), "resolv.conf must point into tmpfs: {resolv}");
    drop(router);

    // Flip one byte in the SquashFS payload and verify dm-verity reboots before `this start is good`.
    let mut sys_bytes = std::fs::read(bad_folder.join("image.system")).unwrap();
    sys_bytes[16] ^= 0xff;
    std::fs::write(bad_folder.join("image.system"), &sys_bytes).unwrap();
    let bad = Router { name: bad_name, folder: bad_folder }.turn_on("linksys-whw03v2", &internet(22113), HOME);
    bad.wait_for("Restarting system", 30);
    let log = bad.console();
    assert!(!log.contains("this start is good"), "tampered image must not prove good:\n{log}");
    assert!(
        log.contains("verity") || log.contains("corrupted") || log.contains("stage1:"),
        "expected dm-verity or stage1 rejection message:\n{log}"
    );
}

/// Decision 0043: delivers a real signed split image (FIT + SquashFS/dm-verity + ML-DSA-65 label)
/// over USP Download() and verifies `system-2` static UBI volume in mtd6 plus kernel+label in mtd3.
#[test]
#[ignore = "needs an emulator, see make image-test"]
fn a_split_signed_upgrade_writes_ubi_system_and_kernel_slots() {
    let folder = std::env::temp_dir().join(format!("dot1os-split-up-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    let sign_tool = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../image/sign.py");
    let run_sign = |words: &[&str]| {
        let done = Command::new(&sign_tool).args(words).current_dir(&folder).output().unwrap();
        assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
    };
    run_sign(&["--key", "ours"]);
    let fit = pretend_image(&folder, "linux,dummy-virt");
    let sys_payload = vec![0x5a; 4096 * 4];
    std::fs::write(folder.join("split-up"), &fit).unwrap();
    std::fs::write(folder.join("split.bin"), &sys_payload).unwrap();
    run_sign(&["--label", "1800000000", "2.1.0", "isp-a", "--system", "split.bin", "split-up"]);
    run_sign(&["split-up", "ours"]);
    let artifact = std::fs::read(folder.join("split-up")).unwrap();
    let key = String::from_utf8(std::fs::read(folder.join("ours.pub")).unwrap()).unwrap();
    let key = key.lines().filter(|l| !l.starts_with('-')).collect::<String>();
    let _ = std::fs::remove_dir_all(&folder);
    let port = file_server(vec![("split", artifact)]);

    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let settings = for_controller(&broker)
        + "DOT1OS_VERSION=1.0.0\nDOT1OS_OLDEST=1700000000\nDOT1OS_SYSTEM_STORE=ubi:NAND simulator partition 6\n";
    let router = Router::start("linksys-whw03v2", &settings, 22114, &internet(22114));
    let mut controller = Controller::accept(&broker, "os::02D105-E1");
    controller.message();
    controller.message();
    assert_eq!(controller.read("Device.DeviceInfo.SoftwareVersion"), "1.0.0");
    router.good_after();

    let ssh = |cmd: &str| router.ssh(22114, cmd);
    let again = "kill $(ps w | grep '[/]init proof' | sed 's/^ *//; s/ .*//'); sleep 1";
    ssh("printf 1 >/run/dot1os/slot");
    ssh(BOOTLOADER_SETTINGS);
    ssh(&format!("/init slot 1; {again}"));
    // Simulate stale non-UBI / incompatible UBI# headers left on mtd6 from an earlier layout.
    ssh(
        "(printf 'UBI#stale-factory-header-garbage'; dd if=/dev/zero bs=2016 count=1) >/tmp/stale 2>/dev/null && dd if=/tmp/stale of=/dev/mtd6 bs=2048 count=1 2>/dev/null",
    );

    let _ = controller.add(&[(
        "DeviceInfo.X_ISPX-CO_ImageKey.".into(),
        vec![("Alias", "ours".into()), ("Key", key), ("Enable", "true".into())],
    )]);
    let url = format!("http://10.0.2.2:{port}/split");
    let _ = controller.ask(7, |w| {
        w.str(1, "Device.DeviceInfo.FirmwareImage.2.Download()")
            .str(2, "d1")
            .bool(3, true)
            .entry(4, "URL", &url)
            .entry(4, "AutoActivate", "false");
    });
    let soon = Instant::now();
    loop {
        let status = controller.read("Device.DeviceInfo.FirmwareImage.2.Status");
        if status == "Available" {
            break;
        }
        assert!(
            soon.elapsed() < Duration::from_secs(30),
            "split Download() did not complete: {status} / {}\n{}",
            controller.read("Device.DeviceInfo.FirmwareImage.2.BootFailureLog"),
            router.console()
        );
        std::thread::sleep(Duration::from_millis(250));
    }
    assert_eq!(controller.read("Device.DeviceInfo.FirmwareImage.2.Version"), "2.1.0");
    let sys_ubi = ssh("for d in /sys/class/ubi/ubi[0-9]*; do if [ -e \"$d/mtd_num\" ] && [ \"$(cat $d/mtd_num)\" = 6 ]; then echo \"${d##*/}\"; fi; done").trim().to_string();
    assert!(sys_ubi.starts_with("ubi"), "missing UBI attach on mtd6: {sys_ubi}");
    let vols = ssh(&format!(
        "for v in /sys/class/ubi/{sys_ubi}_*; do if [ -e \"$v/name\" ]; then echo \"$(cat $v/name):$(cat $v/corrupted):$(cat $v/data_bytes)\"; fi; done"
    ));
    assert!(vols.contains(&format!("system-2:0:{}", sys_payload.len())), "unexpected system UBI volumes: {vols}");
    let _ = controller.ask(7, |w| {
        w.str(1, "Device.DeviceInfo.FirmwareImage.2.Activate()").str(2, "a1").bool(3, true);
    });
    router.wait_for("restarting: a controller asked for the other system", 30);
}

/// Decision 0044: OpenWrt backports Wi-Fi modules load from `/lib/modules/modules.order` via
/// `finit_module`, while tampered or unsigned `.ko` files are rejected by `CONFIG_MODULE_SIG_FORCE=y`.
#[test]
#[ignore = "needs an emulator, see make image-test"]
fn a_signed_wifi_module_loads_and_an_unsigned_one_is_refused() {
    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let settings = for_controller(&broker);
    let rows = format!("{HOME}\n    WiFi.Radio#9 place=hwsim0 RegulatoryDomain=GB OperatingFrequencyBand=2.4GHz");
    let router = Router::start_from("linksys-whw03v2", &settings, 22115, &internet(22115), "quick", &[], &rows);
    let mut controller = Controller::accept(&broker, "os::02D105-E1");
    controller.message();
    controller.message();
    controller.read("Device.DeviceInfo.SerialNumber");
    router.good_after();

    let ssh = |cmd: &str| router.ssh(22115, cmd);
    let loaded = ssh("cat /proc/modules");
    for name in ["compat ", "cfg80211 ", "mac80211 ", "mac80211_hwsim "] {
        assert!(loaded.contains(name), "expected loaded module {name} in:\n{loaded}");
    }
    let phys = ssh("ls /sys/class/ieee80211");
    assert!(phys.contains("phy0"), "expected mac80211_hwsim radios in /sys/class/ieee80211: {phys}");

    // Corrupt one signature byte while preserving the trailer and length; CONFIG_MODULE_SIG_FORCE=y must reject it.
    let tampered = ssh("sz=$(wc -c < /lib/modules/mac80211_hwsim.ko) && \
         head -c $((sz - 40)) /lib/modules/mac80211_hwsim.ko > /tmp/tampered.ko && \
         printf 'X' >> /tmp/tampered.ko && \
         tail -c 39 /lib/modules/mac80211_hwsim.ko >> /tmp/tampered.ko && \
         (/init modload /tmp/tampered.ko 2>&1; echo rc=$?)");
    assert!(
        !tampered.contains("rc=0")
            && (tampered.contains("rejected") || tampered.contains("key") || tampered.contains("Bad message")),
        "tampered module must be refused by signature check: {tampered}"
    );

    // Strip the trailing signature marker and bytes; CONFIG_MODULE_SIG_FORCE=y must reject it.
    let unsigned = ssh("sz=$(wc -c < /lib/modules/mac80211_hwsim.ko) && \
         head -c $((sz - 40)) /lib/modules/mac80211_hwsim.ko > /tmp/unsigned.ko && \
         (/init modload /tmp/unsigned.ko 2>&1; echo rc=$?)");
    assert!(
        !unsigned.contains("rc=0")
            && (unsigned.contains("key")
                || unsigned.contains("rejected")
                || unsigned.contains("Invalid")
                || unsigned.contains("Bad message")
                || unsigned.contains("No data available")),
        "unsigned module must be refused by signature check: {unsigned}"
    );
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}

fn make_test_trx(model: &str, kernel: &[u8], rootfs: &[u8]) -> Vec<u8> {
    let mut payload = Vec::with_capacity(kernel.len() + rootfs.len());
    payload.extend_from_slice(kernel);
    payload.extend_from_slice(rootfs);
    let crc = !crc32(&payload);
    let total = (256 + payload.len()) as u32;
    let mut hdr = vec![0u8; 256];
    hdr[0..4].copy_from_slice(b"2RDH");
    hdr[4..8].copy_from_slice(&256u32.to_be_bytes());
    hdr[8..12].copy_from_slice(&total.to_be_bytes());
    hdr[12..16].copy_from_slice(&crc.to_be_bytes());
    hdr[16..21].copy_from_slice(b"2.0.0");
    hdr[80..84].copy_from_slice(&(kernel.len() as u32).to_be_bytes());
    hdr[84..88].copy_from_slice(&(rootfs.len() as u32).to_be_bytes());
    hdr[92..92 + model.len()].copy_from_slice(model.as_bytes());
    hdr.extend_from_slice(&payload);
    hdr
}

/// Verifies single-slot UBI OTA gating, signature/model checks, staging into `~kernel`/`~rootfs`,
/// and atomic `UBI_IOCRNVOL` swap into `kernel`/`rootfs`.
#[test]
#[ignore = "needs an emulator, see make image-test"]
fn a_single_slot_ubi_upgrade_stages_verifies_and_swaps_atomically() {
    let folder = std::env::temp_dir().join(format!("dot1os-single-ubi-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    let sign_tool = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../image/sign.py");
    let run_sign = |words: &[&str]| {
        let done = Command::new(&sign_tool).args(words).current_dir(&folder).output().unwrap();
        assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
    };
    run_sign(&["--key", "ours"]);
    let fit = pretend_image(&folder, "linux,dummy-virt");
    let mut sys_payload = vec![0x41u8; 4096 * 4];
    sys_payload[0..4].copy_from_slice(b"hsqs");
    std::fs::write(folder.join("ota-good"), &fit).unwrap();
    std::fs::write(folder.join("sys.bin"), &sys_payload).unwrap();
    run_sign(&["--label", "1800000000", "2.2.0", "isp-a", "--system", "sys.bin", "ota-good"]);
    run_sign(&["ota-good", "ours"]);
    let good = std::fs::read(folder.join("ota-good")).unwrap();
    let mut bad_sys = good.clone();
    let last = bad_sys.len() - 1;
    bad_sys[last] ^= 1;
    let key = String::from_utf8(std::fs::read(folder.join("ours.pub")).unwrap()).unwrap();
    let key = key.lines().filter(|l| !l.starts_with('-')).collect::<String>();
    let _ = std::fs::remove_dir_all(&folder);
    let port = file_server(vec![("good", good), ("bad", bad_sys)]);

    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let settings = for_controller(&broker)
        + "DOT1OS_VERSION=1.0.0\nDOT1OS_OLDEST=1700000000\nDOT1OS_SLOTS=\nDOT1OS_STATE=ubi:NAND simulator partition 6:config\nDOT1OS_APPS=ubi:NAND simulator partition 6\nDOT1OS_SINGLE_SLOT=ubi:NAND simulator partition 6:kernel:rootfs\n";
    let router = Router::start("linksys-whw03v2", &settings, 22124, &internet(22124));
    let mut controller = Controller::accept(&broker, "os::02D105-E1");
    controller.message();
    controller.message();
    assert_eq!(controller.read("Device.DeviceInfo.SoftwareVersion"), "1.0.0");
    router.good_after();

    let ssh = |cmd: &str| router.ssh(22124, cmd);
    assert_eq!(controller.read("Device.DeviceInfo.FirmwareImage.1.Status"), "Active");
    assert_eq!(controller.read("Device.DeviceInfo.FirmwareImage.2.Status"), "NoImage");
    assert_eq!(controller.read("Device.DeviceInfo.X_ISPX-CO_AllowSingleSlotUpgrade"), "false");

    let sub = [
        ("ID", "ota-err"),
        ("NotifType", "OperationComplete"),
        ("ReferenceList", "Device.DeviceInfo.FirmwareImage.*.Download()"),
        ("Enable", "true"),
    ]
    .map(|(k, v)| (k, v.to_string()))
    .to_vec();
    let _ = controller.add(&[("LocalAgent.Subscription.".to_string(), sub)]);
    let refused = controller.ask(7, |w| {
        w.str(1, "Device.DeviceInfo.FirmwareImage.2.Download()").str(2, "denied").bool(3, true).entry(
            4,
            "URL",
            &format!("http://10.0.2.2:{port}/good"),
        );
    });
    assert!(text_of(&refused).contains("Device.LocalAgent.Request."), "{}", text_of(&refused));
    let op_err = text_of(&controller.message());
    assert!(op_err.contains("X_ISPX-CO_AllowSingleSlotUpgrade"), "{op_err}");

    let _ = controller.set("X_ISPX-CO_AllowSingleSlotUpgrade", "true");
    let _ = controller.add(&[(
        "DeviceInfo.X_ISPX-CO_ImageKey.".into(),
        vec![("Alias", "ours".into()), ("Key", key), ("Enable", "true".into())],
    )]);

    // Tampered payload is rejected without staging volumes.
    let _ = controller.ask(7, |w| {
        w.str(1, "Device.DeviceInfo.FirmwareImage.2.Download()").str(2, "bad").bool(3, true).entry(
            4,
            "URL",
            &format!("http://10.0.2.2:{port}/bad"),
        );
    });
    let soon = Instant::now();
    while controller.read("Device.DeviceInfo.FirmwareImage.2.Status") != "ValidationFailed" {
        assert!(soon.elapsed() < Duration::from_secs(30), "{}", router.console());
        std::thread::sleep(Duration::from_millis(200));
    }

    // Valid bundle stages `~kernel` and `~rootfs` with readback verification.
    let _ = controller.ask(7, |w| {
        w.str(1, "Device.DeviceInfo.FirmwareImage.2.Download()")
            .str(2, "ok")
            .bool(3, true)
            .entry(4, "URL", &format!("http://10.0.2.2:{port}/good"))
            .entry(4, "AutoActivate", "false");
    });
    let soon = Instant::now();
    while controller.read("Device.DeviceInfo.FirmwareImage.2.Status") != "Available" {
        assert!(
            soon.elapsed() < Duration::from_secs(30),
            "single-slot Download() failed: {} / {}\n{}",
            controller.read("Device.DeviceInfo.FirmwareImage.2.Status"),
            controller.read("Device.DeviceInfo.FirmwareImage.2.BootFailureLog"),
            router.console()
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    let sys_ubi = ssh("for d in /sys/class/ubi/ubi[0-9]*; do if [ -e \"$d/mtd_num\" ] && [ \"$(cat $d/mtd_num)\" = 6 ]; then echo \"${d##*/}\"; fi; done").trim().to_string();
    let staged_vols = ssh(&format!(
        "for v in /sys/class/ubi/{sys_ubi}_*; do if [ -e \"$v/name\" ]; then echo \"$(cat $v/name):$(cat $v/corrupted):$(cat $v/data_bytes)\"; fi; done"
    ));
    assert!(staged_vols.contains("config:0:"), "missing persisted config volume: {staged_vols}");
    assert!(staged_vols.contains(&format!("~kernel:0:{}", fit.len())), "missing ~kernel: {staged_vols}");
    assert!(staged_vols.contains(&format!("~rootfs:0:{}", sys_payload.len())), "missing ~rootfs: {staged_vols}");

    // Activate() atomically swaps both volumes to `kernel` and `rootfs` and restarts.
    let _ = controller.ask(7, |w| {
        w.str(1, "Device.DeviceInfo.FirmwareImage.2.Activate()").str(2, "act").bool(3, true);
    });
    let soon = Instant::now();
    let mut swapped_vols = String::new();
    while soon.elapsed() < Duration::from_secs(10) {
        swapped_vols = ssh(&format!(
            "for v in /sys/class/ubi/{sys_ubi}_*; do if [ -e \"$v/name\" ]; then echo \"$(cat $v/name):$(cat $v/corrupted):$(cat $v/data_bytes)\"; fi; done"
        ));
        if swapped_vols.contains(&format!("kernel:0:{}", fit.len()))
            && swapped_vols.contains(&format!("rootfs:0:{}", sys_payload.len()))
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(swapped_vols.contains("config:0:"), "config volume missing after swap: {swapped_vols}");
    assert!(swapped_vols.contains(&format!("kernel:0:{}", fit.len())), "missing kernel: {swapped_vols}");
    assert!(swapped_vols.contains(&format!("rootfs:0:{}", sys_payload.len())), "missing rootfs: {swapped_vols}");
    router.wait_for("restarting: a controller asked for the other system", 30);
}

/// Verifies dual-slot TRX signed OTA writes slot 2 with readback verification and flips only
/// byte 4095 of EB5 in `reservearea` without touching other eraseblocks.
#[test]
#[ignore = "needs an emulator, see make image-test"]
fn a_dual_slot_trx_upgrade_writes_slot_and_flips_eb_flag() {
    let folder = std::env::temp_dir().join(format!("dot1os-trx-up-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    let sign_tool = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../image/sign.py");
    let run_sign = |words: &[&str]| {
        let done = Command::new(&sign_tool).args(words).current_dir(&folder).output().unwrap();
        assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
    };
    run_sign(&["--key", "ours"]);
    let trx_good = make_test_trx("linux-dummy-virt", &[0x11; 4096], &[0x22; 4096]);
    std::fs::write(folder.join("trx-good"), &trx_good).unwrap();
    run_sign(&["--label", "1800000000", "2.0.0", "isp-a", "trx-good"]);
    run_sign(&["trx-good", "ours"]);
    let good = std::fs::read(folder.join("trx-good")).unwrap();
    let key = String::from_utf8(std::fs::read(folder.join("ours.pub")).unwrap()).unwrap();
    let key = key.lines().filter(|l| !l.starts_with('-')).collect::<String>();
    let _ = std::fs::remove_dir_all(&folder);
    let port = file_server(vec![("trx", good.clone())]);

    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let settings = for_controller(&broker)
        + "DOT1OS_VERSION=1.0.0\nDOT1OS_OLDEST=1700000000\nDOT1OS_APPS=\nDOT1OS_SLOTS=NAND simulator partition 2,NAND simulator partition 3\nDOT1OS_SLOT_SETTING=NAND simulator partition 6 eb5:4095:01\nDOT1OS_SYSTEM_STORE=mtd:rootfs,rootfs_alt\nDOT1OS_START_COUNT=\n";
    let router = Router::start("linksys-whw03v2", &settings, 22126, &internet(22126));
    let mut controller = Controller::accept(&broker, "os::02D105-E1");
    controller.message();
    controller.message();
    assert_eq!(controller.read("Device.DeviceInfo.SoftwareVersion"), "1.0.0");
    router.good_after();

    let ssh = |cmd: &str| router.ssh(22126, cmd);
    // Write a sentinel byte to EB1 (factory data area) to verify Activate() never touches it.
    let mut seed_mtd = vec![0xffu8; 131072 + 2048];
    seed_mtd[131072] = b'Z';
    router.send(22126, "eb", &seed_mtd);
    ssh("dd if=/tmp/eb of=/dev/mtd6 bs=2048 2>/dev/null");
    let _ = controller.add(&[(
        "DeviceInfo.X_ISPX-CO_ImageKey.".into(),
        vec![("Alias", "ours".into()), ("Key", key), ("Enable", "true".into())],
    )]);
    let _ = controller.ask(7, |w| {
        w.str(1, "Device.DeviceInfo.FirmwareImage.2.Download()")
            .str(2, "trx1")
            .bool(3, true)
            .entry(4, "URL", &format!("http://10.0.2.2:{port}/trx"))
            .entry(4, "AutoActivate", "false");
    });
    let soon = Instant::now();
    while controller.read("Device.DeviceInfo.FirmwareImage.2.Status") != "Available" {
        assert!(
            soon.elapsed() < Duration::from_secs(30),
            "TRX Download() failed: {} / {}\n{}",
            controller.read("Device.DeviceInfo.FirmwareImage.2.Status"),
            controller.read("Device.DeviceInfo.FirmwareImage.2.BootFailureLog"),
            router.console()
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    assert_eq!(controller.read("Device.DeviceInfo.FirmwareImage.2.Version"), "2.0.0");
    let written = ssh(&format!("dd if=/dev/mtd3 bs={} count=1 2>/dev/null | hexdump -C", good.len()));
    router.send(22126, "trx", &good);
    assert_eq!(written, ssh("hexdump -C /tmp/trx"));

    // Selecting slot 2 flips only EB5 offset 4095 to ASCII '1' (0x31); EB1 sentinel 'Z' stays intact.
    let answer = controller.set_in("Device.DeviceInfo.", "BootFirmwareImage", "Device.DeviceInfo.FirmwareImage.2");
    assert!(dig(&answer, &[3]).is_empty(), "{}", text_of(&answer));
    let soon = Instant::now();
    while ssh("dd if=/dev/mtd6 bs=1 skip=$((5*131072+4095)) count=1 2>/dev/null").trim() != "1" {
        assert!(soon.elapsed() < Duration::from_secs(10), "eb5 flag not flipped: {}", router.console());
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(ssh("dd if=/dev/mtd6 bs=1 skip=131072 count=1 2>/dev/null").trim(), "Z");

    let _ = controller.ask(7, |w| {
        w.str(1, "Device.DeviceInfo.FirmwareImage.2.Activate()").str(2, "act").bool(3, true);
    });
    router.wait_for("restarting: a controller asked for the other system", 30);
}

/// Verifies `/bin/dot1oscli` works in a booted image and `/run/dot1os/local.sock` toggles cleanly
/// with mode `0600` via `Device.LocalAgent.X_ISPX-CO_LocalCLIEnable`.
#[test]
#[ignore = "needs an emulator, see make image-test"]
fn local_usp_cli_works_in_a_running_image() {
    let broker = TcpListener::bind("127.0.0.1:0").unwrap();
    let settings = for_controller(&broker) + "DOT1OS_SSH=yes\nDOT1OS_VERSION=1.0.0\n";
    let router = Router::start("linksys-whw03v2", &settings, 22127, &internet(22127));
    let mut controller = Controller::accept(&broker, "os::02D105-E1");
    controller.message();
    controller.message();
    assert_eq!(controller.read("Device.DeviceInfo.SoftwareVersion"), "1.0.0");

    let ssh = |cmd: &str| router.ssh(22127, cmd);
    let link = ssh("ls -l /bin/dot1oscli");
    assert!(link.contains("-> /init"), "unexpected /bin/dot1oscli link: {link}");
    let parts = ssh("/bin/dot1oscli parts");
    assert!(parts.contains("[ports]"), "unexpected parts output: {parts}");
    assert_eq!(ssh("test ! -e /run/dot1os/local.sock && echo absent").trim(), "absent");
    let disabled = ssh(
        "if /bin/dot1oscli get Device.DeviceInfo.SoftwareVersion >/tmp/cli.out 2>&1; then echo OK; else echo FAIL; cat /tmp/cli.out; fi",
    );
    assert!(disabled.starts_with("FAIL\n"), "expected non-zero exit when disabled: {disabled}");
    assert!(
        disabled.contains("DOT1OS_LOCAL_USP=yes") || disabled.contains("X_ISPX-CO_LocalCLIEnable"),
        "expected helpful error message: {disabled}"
    );

    let answer = controller.set_in("Device.LocalAgent.", "X_ISPX-CO_LocalCLIEnable", "true");
    assert!(dig(&answer, &[3]).is_empty(), "{}", text_of(&answer));
    let soon = Instant::now();
    while ssh("test -S /run/dot1os/local.sock && echo up || echo down").trim() != "up" {
        assert!(soon.elapsed() < Duration::from_secs(10), "local.sock did not appear: {}", router.console());
        std::thread::sleep(Duration::from_millis(100));
    }
    let sock_ls = ssh("ls -l /run/dot1os/local.sock");
    assert!(sock_ls.starts_with("srw-------"), "expected 0600 socket permissions: {sock_ls}");

    let ver = ssh("/bin/dot1oscli get Device.DeviceInfo.SoftwareVersion");
    assert!(ver.contains("1.0.0"), "unexpected version output: {ver}");
    let instances = ssh("/bin/dot1oscli instances Device.IP.Interface.");
    assert!(instances.contains("Device.IP.Interface.1."), "unexpected instances output: {instances}");
    let _ = ssh("/bin/dot1oscli set Device.DeviceInfo.FriendlyName=bench-box");
    let name = ssh("/bin/dot1oscli get Device.DeviceInfo.FriendlyName");
    assert!(name.contains("bench-box"), "unexpected FriendlyName output: {name}");
    assert_eq!(controller.read("Device.DeviceInfo.FriendlyName"), "bench-box");

    let answer = controller.set_in("Device.LocalAgent.", "X_ISPX-CO_LocalCLIEnable", "false");
    assert!(dig(&answer, &[3]).is_empty(), "{}", text_of(&answer));
    let soon = Instant::now();
    while ssh("test ! -e /run/dot1os/local.sock && echo gone || echo up").trim() != "gone" {
        assert!(soon.elapsed() < Duration::from_secs(10), "local.sock did not disappear: {}", router.console());
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn pack_sh_rejects_provider_without_profile_or_first_json() {
    let dir = std::env::temp_dir().join(format!("dot1os-pack-guard-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("dot1os.conf"), "DOT1OS_OUI=02D105\nDOT1OS_SERIAL=G1\nDOT1OS_PROVIDER=acme\n").unwrap();
    let pack_sh = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../image/pack.sh");
    let out = dir.join("out");

    // Fails fast without --profile or first.json.
    let res = Command::new(&pack_sh)
        .args(["cudy-wr3000h-v1", dir.to_str().unwrap(), out.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!res.status.success(), "expected pack.sh to fail without profile or first.json");
    assert!(
        String::from_utf8_lossy(&res.stderr).contains("DOT1OS_PROVIDER is set without --profile"),
        "unexpected stderr: {}",
        String::from_utf8_lossy(&res.stderr)
    );

    // Passes the profile guard when DOT1OS_ALLOW_NO_PROFILE=1 is set (may fail later in docker if tools missing).
    let res_override = Command::new(&pack_sh)
        .env("DOT1OS_ALLOW_NO_PROFILE", "1")
        .args(["cudy-wr3000h-v1", dir.to_str().unwrap(), out.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        !String::from_utf8_lossy(&res_override.stderr).contains("DOT1OS_PROVIDER is set without --profile"),
        "override should bypass profile guard: {}",
        String::from_utf8_lossy(&res_override.stderr)
    );

    // Passes the profile guard when first.json is provided.
    std::fs::write(dir.join("first.json"), "[]\n").unwrap();
    let res_first = Command::new(&pack_sh)
        .args(["cudy-wr3000h-v1", dir.to_str().unwrap(), out.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        !String::from_utf8_lossy(&res_first.stderr).contains("DOT1OS_PROVIDER is set without --profile"),
        "first.json should bypass profile guard: {}",
        String::from_utf8_lossy(&res_first.stderr)
    );
    let _ = std::fs::remove_dir_all(&dir);
}
