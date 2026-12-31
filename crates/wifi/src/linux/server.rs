//! Runs hostapd, one for each radio, so that a fault of one leaves the others on the air.
//!
//! hostapd reads frames from strangers. It has no more rights than this manager, which is
//! not root, and runs as the same user, that nothing else uses.

use super::conf;
use super::kernel::Found;
use crate::hardware::State;
use crate::plan::{Network, OnAir};
use dot1os_sdk::Gather;
use rustix::process::{Pid, Signal, getuid, kill_process};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::os::unix::net::UnixDatagram;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// hostapd is in the same file as we are (decision 0032), and this is its name there.
pub const HOSTAPD: &str = "hostapd";
/// The core makes this for us, and nobody else can look in it.
const FOLDER: &str = "/run/managers/wifi";
/// How long hostapd has to turn a radio off before it is ended.
const TIDY: Duration = Duration::from_millis(500);

/// One hostapd, and what it was told.
pub struct Server {
    child: Child,
    pub state: State,
    /// Which of the servers of this radio it is. What an earlier one says is old.
    pub life: u64,
    radio: Found,
    channel: Option<u32>,
    /// Whether it refused to go to another channel while it is on.
    is_stuck: bool,
    settings: String,
    pub first_port: String,
    /// The first network, which holds the radio, and the others by their port.
    first: String,
    others: BTreeMap<String, String>,
    last_words: Vec<String>,
}

fn texts(air: &OnAir, radio: &Found) -> (String, String, BTreeMap<String, String>) {
    let text = |network: &Network, first| conf::network(network, air, first, radio);
    let others = air.networks.iter().skip(1).map(|network| (network.device.clone(), text(network, false)));
    (
        conf::radio(air, radio),
        air.networks.first().map(|network| text(network, true)).unwrap_or_default(),
        others.gather(),
    )
}

impl Server {
    /// Starts a radio with its networks, the first of which has its port. `heard` gets each line that hostapd writes, and nothing at the end.
    pub fn start(
        radio: &Found,
        air: &OnAir,
        life: u64,
        heard: impl Fn(Option<String>) + Send + 'static,
    ) -> io::Result<Server> {
        let first_port = air.networks.first().map(|network| network.device.clone()).unwrap_or_default();
        let (settings, first, others) = texts(air, radio);
        let file = write(&radio.place, &format!("{settings}{first}{}", others.values().cloned().collect::<String>()))?;
        let _ = fs::remove_file(control(radio));
        let mut child = Command::new(std::env::current_exe()?)
            .arg(HOSTAPD)
            .arg("-g")
            .arg(control(radio))
            .arg("-b")
            .arg(format!("{}:{}", radio.name, file.display()))
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()?;
        let output = child.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?;
        thread::spawn(move || {
            BufReader::new(output).lines().map_while(Result::ok).for_each(|line| heard(Some(line)));
            heard(None);
        });
        let (state, radio) = (State::Starting, radio.clone());
        let (channel, last_words) = (air.channel, Vec::new());
        Ok(Server {
            child,
            state,
            life,
            radio,
            channel,
            is_stuck: false,
            settings,
            first_port,
            first,
            others,
            last_words,
        })
    }

    /// Whether it can go from what it does to this without a new start of the radio.
    pub fn can_become(&self, radio: &Found, air: &OnAir) -> bool {
        if self.radio.device != radio.device {
            return false;
        }
        // It can go to another channel, if nothing else is different.
        let can_move = air.channel != self.channel && !self.is_stuck && conf::change(air, radio).is_some();
        let here = OnAir { channel: if can_move { self.channel } else { air.channel }, ..air.clone() };
        let (settings, first, _) = texts(&here, radio);
        self.settings == settings && self.first == first && (!can_move || matches!(self.state, State::Up(_)))
    }

    /// Adds, changes and takes away networks while the others go on.
    pub fn become_like(&mut self, air: &OnAir) {
        if let Err(error) = self.change(air) {
            self.state = State::Failed(error.to_string());
        }
    }

    /// Every port that it runs.
    pub fn ports(&self) -> impl Iterator<Item = String> {
        self.others.keys().cloned().chain([self.first_port.clone()])
    }

    fn change(&mut self, air: &OnAir) -> io::Result<()> {
        if air.channel != self.channel
            && let Some(change) = conf::change(air, &self.radio)
        {
            if let Err(error) = self.tell(&format!("IFNAME={} {change}", self.first_port)) {
                // Then it is started there, the next time that it is looked at.
                eprintln!("wifi: {}: {error}, so it has to start again", self.radio.place);
                self.is_stuck = true;
                return Ok(());
            }
            self.channel = air.channel;
            self.settings = texts(air, &self.radio).0;
        }
        let (settings, _, wanted) = texts(air, &self.radio);
        if wanted == self.others || !matches!(self.state, State::Up(_)) {
            return Ok(());
        }
        let same = |device: &String, text: &String, all: &BTreeMap<String, String>| all.get(device) == Some(text);
        for device in self.others.iter().filter(|(device, text)| !same(device, text, &wanted)).map(|(device, _)| device)
        {
            self.tell(&format!("REMOVE {device}"))?;
        }
        for (device, text) in wanted.iter().filter(|(device, text)| !same(device, text, &self.others)) {
            let text = text.replacen("bss=", "interface=", 1);
            let file = write(device, &[settings.as_str(), &text].concat())?;
            self.tell(&format!("ADD bss_config={}:{}", self.radio.name, file.display()))?;
        }
        self.others = wanted;
        Ok(())
    }

    /// Has it do something, which it says that it did.
    pub fn tell(&self, what: &str) -> io::Result<()> {
        match self.ask(what)?.as_str() {
            "OK\n" => Ok(()),
            _ => Err(io::Error::other(format!("hostapd would not {}", what.split(' ').next().unwrap_or_default()))),
        }
    }

    pub fn ask(&self, what: &str) -> io::Result<String> {
        let own = PathBuf::from(FOLDER).join("asking");
        let _ = fs::remove_file(&own);
        let socket = UnixDatagram::bind(&own)?;
        socket.set_read_timeout(Some(Duration::from_secs(1)))?;
        socket.send_to(what.as_bytes(), control(&self.radio))?;
        let mut answer = vec![0; 4096];
        let length = socket.recv(&mut answer)?;
        Ok(String::from_utf8_lossy(&answer[..length]).into_owned())
    }

    /// Takes in a line that hostapd wrote, or that it ended. Says whether the radio is in another state.
    pub fn heard(&mut self, line: Option<&str>) -> bool {
        let before = self.state.clone();
        let failed = matches!(self.state, State::Failed(_));
        match line {
            None if failed => {}
            None => self.state = State::Failed(self.why()),
            Some(line) if line.contains(": AP-ENABLED") => self.state = State::Up(None),
            Some(line) if line.contains(": DFS-CAC-START") => self.state = State::Listening,
            Some(line) if line.contains(": AP-DISABLED") || line.contains(": ACS-FAILED") => {
                self.state = State::Failed(self.why());
            }
            // About somebody who joins, leaves, or replies to an 802.11k request, not about the radio.
            Some(line) if line.contains(": AP-STA-") || line.contains(": STA ") || line.contains("BEACON-RESP-RX") => {}
            Some(line) => {
                self.last_words.push(line.into());
                if self.last_words.len() > 4 {
                    self.last_words.remove(0);
                }
            }
        }
        self.state != before
    }

    /// The last things it said, which are the best there is about why it stopped.
    fn why(&self) -> String {
        if self.last_words.is_empty() { "hostapd stopped".into() } else { self.last_words.join(", ") }
    }

    pub fn ask_to_stop(&self) {
        if let Some(pid) = i32::try_from(self.child.id()).ok().and_then(Pid::from_raw) {
            let _ = kill_process(pid, Signal::TERM);
        }
    }

    /// Waits until it has turned the radio off.
    pub fn stop(mut self) {
        self.ask_to_stop();
        let asked = Instant::now();
        while matches!(self.child.try_wait(), Ok(None)) {
            if asked.elapsed() > TIDY {
                let _ = self.child.kill();
                let _ = self.child.wait();
                return;
            }
            thread::sleep(Duration::from_millis(5));
        }
    }
}

fn control(radio: &Found) -> PathBuf {
    PathBuf::from(FOLDER).join(format!("{}.control", radio.place))
}

/// The passwords are in it, so nobody else may read it.
fn write(name: &str, text: &str) -> io::Result<PathBuf> {
    let path = PathBuf::from(FOLDER).join(format!("{name}.conf"));
    let _ = fs::remove_file(&path);
    OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path)?.write_all(text.as_bytes())?;
    Ok(path)
}

/// hostapd outlives a manager that was killed, and would keep the radios.
pub fn end_old() {
    let own = getuid().as_raw();
    let entries = fs::read_dir("/proc").into_iter().flatten().filter_map(Result::ok);
    for entry in entries {
        let words = fs::read(entry.path().join("cmdline")).unwrap_or_default();
        let hostapd = words.split(|byte| *byte == 0).nth(1) == Some(HOSTAPD.as_bytes());
        let ours = entry.metadata().is_ok_and(|about| about.uid() == own);
        let pid = entry.file_name().to_str().and_then(|name| name.parse().ok()).and_then(Pid::from_raw);
        if let Some(pid) = pid.filter(|_| hostapd && ours) {
            let _ = kill_process(pid, Signal::KILL);
        }
    }
}
