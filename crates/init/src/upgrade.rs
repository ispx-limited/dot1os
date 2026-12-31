//! Upgrades that a controller asks for, with the commands that TR-181 has for them (decision 0038).
//!
//! This is a part of the program that proves a start, because it is root already and another process would cost time at each
//! start. The file is fetched by a process without rights. Nothing in it is looked at before the signature is right.

use crate::label::{self, Label};
use crate::{fetch, slot};
use dot1os_sdk::{Bus, Def, Gather, Object, Picture, Text, Values, choice, command, object};
use openssl::hash::{MessageDigest, hash};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use std::io::{self, Read};
use std::os::fd::AsFd;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const INFO: &str = "Device.DeviceInfo.";
const IMAGES: &str = "Device.DeviceInfo.FirmwareImage.";
const KEYS: &str = "Device.DeviceInfo.X_ISPX-CO_ImageKey.";
/// What it wants to hear of.
pub const WATCHED: [&str; 3] =
    ["Device.DeviceInfo.BootFirmwareImage", "Device.DeviceInfo.X_ISPX-CO_AllowSingleSlotUpgrade", KEYS];
/// Policy error returned when a controller attempts a single-slot upgrade while opted out.
const SINGLE_SLOT_DISABLED: &str = "single-slot upgrades have no A/B rollback; set Device.DeviceInfo.X_ISPX-CO_AllowSingleSlotUpgrade to true to allow them";
/// The core gives up a command after five minutes.
const LONGEST_FETCH: Duration = Duration::from_secs(240);
/// So that the controller hears that it is done before the router restarts.
const GOODBYE: Duration = Duration::from_secs(3);
/// Nobody. A process that is this one may do nothing and owns nothing.
const NOBODY: u32 = 65534;

choice!(Status {
    NoImage,
    Active,
    Downloading,
    Validating,
    Available,
    DownloadFailed,
    ValidationFailed,
    InstallationFailed,
    ActivationFailed
});
object! {
    /// The system in a slot.
    pub status struct Image in "Device.DeviceInfo.FirmwareImage.{i}." by Alias {
        Alias: Text<64>,
        Version: Text<32>,
        Available: bool,
        Status: Status,
        /// Why it is not in use, if it was meant to be.
        BootFailureLog: Text<256>,
        /// When it was made, in seconds since 1970, to tell which one is older.
        Made as "X_ISPX-CO_Made": u64,
    }
}
object! {
    /// Which of them runs.
    pub status struct Active in "Device.DeviceInfo." { ActiveFirmwareImage: Text<64> }
}
object! {
    /// Which of them is to run from the next start on. Nothing is the one that runs.
    pub config struct Next in "Device.DeviceInfo." { BootFirmwareImage: Text<64> = "" }
}
object! {
    /// Policy for single-slot upgrades without A/B fallback (decision 0012).
    pub config struct Policy in "Device.DeviceInfo." {
        AllowSingleSlotUpgrade as "X_ISPX-CO_AllowSingleSlotUpgrade": bool = "false",
    }
}
object! {
    /// Whose signature under an image counts. The image has the first ones.
    pub config struct Key in "Device.DeviceInfo.X_ISPX-CO_ImageKey.{i}." by Key {
        Enable: bool = "true",
        Alias: Text<64> = "",
        /// An ML-DSA-65 (FIPS 204) or P-384 public key as in a PEM file, on one line without header or footer.
        Key: Text<4096> = "",
    }
}
object! {
    /// What a download is told.
    pub config struct Wanted in "" {
        URL: Text<2048> = "",
        AutoActivate: bool = "false",
        Username: Text<256> = "",
        Password: Text<256> = "",
        FileSize: u32 = "0",
        CheckSumAlgorithm: Text<16> = "",
        CheckSum: Text<128> = "",
    }
}
object! {
    /// When to start with it. In seconds from now.
    pub config struct Window in "TimeWindow.{i}." {
        Start: u32 = "0",
        End: u32 = "0",
        Mode: Text<32> = "",
        UserMessage: Text<256> = "",
        MaxRetries: Text<16> = "",
    }
}

pub fn defs() -> Vec<Def> {
    let mut defs = [Image::defs(), Active::defs(), Next::defs(), Policy::defs(), Key::defs()].concat();
    defs.push(command(&format!("{IMAGES}{{i}}.Download()"), &Wanted::defs(), &[]));
    defs.push(command(&format!("{IMAGES}{{i}}.Activate()"), &Window::defs(), &[]));
    defs
}

#[derive(PartialEq)]
pub enum Event {
    Now(usize, Status),
    /// A download with the number of its command.
    Fetched {
        id: u64,
        slot: usize,
        done: Result<Option<Label>, (Status, String)>,
        activate: bool,
    },
    /// It is time to restart with this one, or it cannot be.
    Due {
        number: u32,
        slot: usize,
        wrong: Option<String>,
    },
    Restart,
}

/// What it knows of the slots.
pub struct Upgrades {
    settings: Vec<(String, String)>,
    running: usize,
    single_slot: bool,
    staged_hashes: Option<(String, String)>,
    /// One for each slot, the first one first.
    images: Vec<Image>,
    /// How the slot was before the download that goes on now.
    before: Option<Image>,
    is_busy: bool,
    /// The last start that was put off. An earlier one no longer counts.
    due: u32,
    /// The slot to restart with once it is saved that it is the next one.
    leaving: Option<(usize, Instant)>,
    next: String,
}

fn row(slot: usize) -> String {
    format!("{IMAGES}{slot}")
}

/// The slot of a row, with or without a dot at its end.
fn slot_of(path: &str) -> Option<usize> {
    path.strip_prefix(IMAGES)?.trim_end_matches('.').parse().ok().filter(|slot| *slot > 0)
}

fn next(values: &Values) -> String {
    Next::read(values, INFO).BootFirmwareImage.0
}

fn setting<'a>(settings: &'a [(String, String)], name: &str) -> &'a str {
    settings.iter().find(|(is, _)| is == name).map_or("", |(_, value)| value.as_str())
}

impl Upgrades {
    /// Nothing on a router without dual slots or a configured single-slot UBI store.
    /// The start has to be proven, because before that the slots say nothing.
    pub fn open(settings: Vec<(String, String)>, values: &Values) -> Option<Upgrades> {
        if let Some(running) = slot::running().filter(|slot| *slot <= slot::count(&settings)) {
            let next = next(values);
            let image = |slot: usize| {
                let label = slot::label(&settings, slot);
                let made = label.as_ref().map_or(0, |label| label.made);
                // The bootloader may still go back to one that is too old, and a controller may not.
                let is_usable = slot::is_there(&settings, slot) && !is_too_old(&settings, made);
                let mut image = Image {
                    Alias: format!("slot{slot}").as_str().into(),
                    Version: label.as_ref().map_or("", |label| label.version.as_str()).into(),
                    Available: is_usable,
                    Status: if is_usable { Status::Available } else { Status::NoImage },
                    BootFailureLog: "".into(),
                    Made: made,
                };
                if slot == running {
                    (image.Status, image.Available) = (Status::Active, true);
                    image.Version = setting(&settings, "DOT1OS_VERSION").into();
                } else if slot_of(&next) == Some(slot) {
                    image.Status = Status::ActivationFailed;
                    image.BootFailureLog =
                        format!("it did not prove itself, and the router is back on slot {running}").as_str().into();
                }
                image
            };
            let images = (1..=slot::count(&settings)).map(image).gather::<Vec<_>>();
            return Some(Upgrades {
                settings,
                running,
                single_slot: false,
                staged_hashes: None,
                images,
                before: None,
                is_busy: false,
                due: 0,
                leaving: None,
                next,
            });
        }
        if slot::single_slot(&settings).is_some() {
            slot::clean_single_slot_retired(&settings);
            let active = Image {
                Alias: "slot1".into(),
                Version: setting(&settings, "DOT1OS_VERSION").into(),
                Available: true,
                Status: Status::Active,
                BootFailureLog: "".into(),
                Made: 0,
            };
            let staging = Image {
                Alias: "staging".into(),
                Version: "".into(),
                Available: false,
                Status: Status::NoImage,
                BootFailureLog: "".into(),
                Made: 0,
            };
            return Some(Upgrades {
                settings,
                running: 1,
                single_slot: true,
                staged_hashes: None,
                images: vec![active, staging],
                before: None,
                is_busy: false,
                due: 0,
                leaving: None,
                next: String::new(),
            });
        }
        None
    }

    pub fn show(&self, bus: &mut Bus<Event>) -> io::Result<()> {
        for (index, image) in self.images.iter().enumerate() {
            bus.say(&format!("{}.", row(index + 1)), image)?;
        }
        bus.say(INFO, &Active { ActiveFirmwareImage: row(self.running).as_str().into() })
    }

    fn set(&mut self, slot: usize, status: Status, why: &str) {
        let image = &mut self.images[slot - 1];
        (image.Status, image.BootFailureLog) = (status, why.into());
        if !why.is_empty() {
            eprintln!("upgrade: slot {slot}: {why}");
        }
    }

    /// Whether the settings can be like this.
    pub fn check(&self, before: &Values, wanted: &Values) -> Option<(String, String)> {
        let usable =
            |values: &Values| Key::all(values).iter().filter(|(_, key)| key.Enable && !key.Key.is_empty()).count();
        if usable(before) > 0 && usable(wanted) == 0 {
            return Some((KEYS.into(), "without any key the router could not be upgraded any more".into()));
        }
        for (row, key) in Key::all(wanted).iter().filter(|(row, key)| Key::read(before, row).Key != key.Key) {
            if !label::is_key(&key.Key) {
                return Some((
                    format!("{row}Key"),
                    "this is no ML-DSA-65 or P-384 key in the form of a PEM file".into(),
                ));
            }
        }
        let next = next(wanted);
        if next.is_empty() || next == self::next(before) {
            return None;
        }
        let can_be = slot_of(&next).and_then(|slot| self.images.get(slot - 1)).is_some_and(|image| image.Available);
        (!can_be).then(|| (format!("{INFO}BootFirmwareImage"), "there is no image to start from".into()))
    }

    /// Somebody wants a command done. An answer is why it is not.
    pub fn run(&mut self, bus: &mut Bus<Event>, id: u64, path: &str, given: &Values) -> Result<(), String> {
        let (row, what) = path.rsplit_once('.').unwrap_or_default();
        let slot = slot_of(row).filter(|slot| *slot <= self.images.len()).ok_or("there is no such slot")?;
        if self.is_busy || self.leaving.is_some() {
            return Err("another upgrade is on its way".into());
        }
        if slot == self.running {
            let other = if self.images.len() > 1 { "Another one is for a new image" } else { "It has no other one" };
            return Err(format!("the router runs from slot {slot}. {other}"));
        }
        if self.single_slot && !Policy::read(&bus.values, INFO).AllowSingleSlotUpgrade {
            return Err(SINGLE_SLOT_DISABLED.into());
        }
        let tell = bus.teller();
        let settings = self.settings.clone();
        if what == "Download()" {
            let wanted = Wanted::read(given, "");
            let keys = Key::all(&bus.values).into_iter().filter(|(_, key)| key.Enable).map(|(_, key)| key.Key.0);
            let keys = keys.collect::<Vec<_>>();
            self.is_busy = true;
            self.before = Some(self.images[slot - 1].clone());
            let single = self.single_slot;
            thread::spawn(move || {
                let done = if single {
                    install_single_slot(&settings, slot, &wanted, &keys, &|status| {
                        tell(Event::Now(slot, status));
                    })
                } else {
                    install(&settings, slot, &wanted, &keys, &|status| {
                        tell(Event::Now(slot, status));
                    })
                };
                tell(Event::Fetched { id, slot, done, activate: wanted.AutoActivate });
            });
            return Ok(());
        }
        if !self.images[slot - 1].Available {
            return Err("there is no image in this slot that may be used".into());
        }
        let windows = Window::all(given);
        let window = windows.iter().find(|(_, one)| matches!(&*one.Mode.0, "" | "AnyTime" | "Immediately"));
        if !windows.is_empty() && window.is_none() {
            return Err("only the modes AnyTime and Immediately are supported".into());
        }
        let wait = Duration::from_secs(window.map_or(0, |(_, one)| one.Start.into()));
        self.due += 1;
        let number = self.due;
        let single = self.single_slot;
        let expected = self.staged_hashes.clone();
        thread::spawn(move || {
            thread::sleep(wait);
            // It may have been written long ago, or by somebody else.
            let wrong = if single {
                let pair = expected.as_ref().map(|(k, s)| (k.as_str(), s.as_str()));
                slot::single_slot_staged_ok(&settings, pair).err().map(|error| error.to_string())
            } else {
                slot::is_whole(&settings, slot).err().map(|error| error.to_string())
            };
            tell(Event::Due { number, slot, wrong });
        });
        // It is answered now, because the time may be tomorrow. What comes of it is in the status of the image.
        bus.ran(id, Ok(Picture::default())).map_err(|error| error.to_string())
    }

    pub fn heard(&mut self, bus: &mut Bus<Event>, event: Event) -> io::Result<()> {
        match event {
            Event::Now(slot, status) => self.set(slot, status, ""),
            Event::Fetched { id, slot, done, activate } => {
                self.is_busy = false;
                let before = self.before.take().unwrap_or_else(|| self.images[slot - 1].clone());
                match done {
                    Ok(None) => {
                        println!("upgrade: this system runs already, so nothing was written");
                        self.images[slot - 1] = before;
                        self.show(bus)?;
                        bus.ran(id, Ok(Picture::default()))?;
                    }
                    Ok(Some(label)) => {
                        if self.single_slot {
                            self.staged_hashes = Some((label.sha256.clone(), label.system_sha256.clone()));
                        }
                        let image = &mut self.images[slot - 1];
                        (image.Version, image.Made, image.Available) =
                            (label.version.as_str().into(), label.made, true);
                        self.set(slot, Status::Available, "");
                        self.show(bus)?;
                        bus.ran(id, Ok(Picture::default()))?;
                        if activate {
                            self.leave(bus, slot)?;
                        }
                    }
                    Err((status, why)) => {
                        // It may be damaged if it was being written, and is as it was before that.
                        self.images[slot - 1].Available &= status != Status::InstallationFailed;
                        self.set(slot, status, &why);
                        bus.ran(id, Err(why))?;
                    }
                }
            }
            Event::Due { number, slot, wrong } if number == self.due && !self.is_busy => match wrong {
                None => self.leave(bus, slot)?,
                Some(why) => self.set(slot, Status::ActivationFailed, &why),
            },
            Event::Due { .. } => {}
            Event::Restart => crate::restart("a controller asked for the other system"),
        }
        self.show(bus)
    }

    /// Saves that this slot is the next one, and restarts once it is saved. If the router comes back on the other one, that
    /// shows that this one did not work.
    fn leave(&mut self, bus: &mut Bus<Event>, slot: usize) -> io::Result<()> {
        if self.single_slot {
            self.leaving = Some((slot, Instant::now()));
            let pair = self.staged_hashes.as_ref().map(|(k, s)| (k.as_str(), s.as_str()));
            if let Err(error) = slot::activate_single_slot(&self.settings, pair) {
                self.leaving = None;
                self.set(slot, Status::ActivationFailed, &error.to_string());
                return self.show(bus);
            }
            let tell = bus.teller();
            thread::spawn(move || {
                thread::sleep(GOODBYE);
                tell(Event::Restart);
            });
            return Ok(());
        }
        self.leaving = Some((slot, Instant::now()));
        if self.next == row(slot) {
            return self.changed(bus);
        }
        let (path, value) = (format!("{INFO}BootFirmwareImage"), row(slot));
        bus.commit(1, vec![dot1os_sdk::Op::Set { path, value }])
    }

    /// The settings may be others now.
    pub fn changed(&mut self, bus: &mut Bus<Event>) -> io::Result<()> {
        let next = next(&bus.values);
        let is_new = next != self.next;
        self.next = next;
        let wanted = slot_of(&self.next).filter(|slot| *slot <= self.images.len());
        let Some(slot) = wanted.or(is_new.then_some(self.running)) else { return Ok(()) };
        let is_leaving = self.leaving.is_some_and(|(to, _)| to == slot);
        if !is_new && !is_leaving {
            return Ok(());
        }
        if let Err(error) = slot::choose(&self.settings, Some(&slot.to_string())) {
            self.leaving = None;
            self.set(slot, Status::ActivationFailed, &error.to_string());
            return self.show(bus);
        }
        if is_leaving {
            let tell = bus.teller();
            thread::spawn(move || {
                thread::sleep(GOODBYE);
                tell(Event::Restart);
            });
        }
        Ok(())
    }

    /// Gives up on a restart that nobody saved.
    pub fn is_late(&mut self) {
        if let Some((slot, _)) =
            self.leaving.take_if(|(slot, since)| since.elapsed() > Duration::from_secs(20) && self.next != row(*slot))
        {
            self.set(slot, Status::ActivationFailed, "it could not be saved that this one is next");
        }
    }

    pub fn is_leaving(&self) -> bool {
        self.leaving.is_some()
    }
}

/// Fetches a split image, validates signature/provider/age, and stages `~kernel`/`~rootfs` atomically.
fn install_single_slot(
    settings: &[(String, String)],
    slot: usize,
    wanted: &Wanted,
    keys: &[String],
    now: &dyn Fn(Status),
) -> Result<Option<Label>, (Status, String)> {
    let failed = |status: Status| move |error: io::Error| (status, error.to_string());
    if keys.is_empty() {
        return Err((Status::ValidationFailed, label::NO_KEY.into()));
    }
    now(Status::Downloading);
    let room = slot::room(settings, slot).map_err(failed(Status::InstallationFailed))?;
    let file = fetch(settings, wanted, room).map_err(failed(Status::DownloadFailed))?;
    now(Status::Validating);
    let refused = |why: String| (Status::ValidationFailed, why);
    is_the_file(&file, wanted).map_err(|why| refused(why.into()))?;
    let (image, behind, system) = slot::parts(&file);
    let label =
        label::check(image, behind, system, keys.iter().map(String::as_str)).map_err(|why| refused(why.into()))?;
    may_be(settings, &label).map_err(refused)?;
    slot::stage_single_slot(settings, &file, &label).map_err(failed(Status::InstallationFailed))?;
    Ok(Some(label))
}

/// Fetches an image, looks at it and writes it. Nothing if it is the one that runs.
fn install(
    settings: &[(String, String)],
    slot: usize,
    wanted: &Wanted,
    keys: &[String],
    now: &dyn Fn(Status),
) -> Result<Option<Label>, (Status, String)> {
    let failed = |status: Status| move |error: io::Error| (status, error.to_string());
    // Known before anything is fetched, and slow lines are not kept busy for nothing.
    if keys.is_empty() {
        return Err((Status::ValidationFailed, label::NO_KEY.into()));
    }
    now(Status::Downloading);
    let room = slot::room(settings, slot).map_err(failed(Status::InstallationFailed))?;
    let file = fetch(settings, wanted, room).map_err(failed(Status::DownloadFailed))?;
    now(Status::Validating);
    let refused = |why: String| (Status::ValidationFailed, why);
    is_the_file(&file, wanted).map_err(|why| refused(why.into()))?;
    let (image, behind, system) = slot::parts(&file);
    let label =
        label::check(image, behind, system, keys.iter().map(String::as_str)).map_err(|why| refused(why.into()))?;
    may_be(settings, &label).map_err(refused)?;
    // The other slot is the way back, and a second copy of what runs is none.
    // For split images, a matching kernel with a new system archive must still be installed.
    let runs = slot::running().and_then(|slot| slot::image(settings, slot).ok());
    if system.is_empty() && runs.is_some_and(|runs| label::is_about(&label, &runs)) {
        return Ok(None);
    }
    slot::put(settings, slot, &file).map_err(failed(Status::InstallationFailed))?;
    Ok(Some(label))
}

/// Whether the one that runs may be replaced by this one.
fn may_be(settings: &[(String, String)], label: &Label) -> Result<(), String> {
    let ours = setting(settings, "DOT1OS_PROVIDER");
    if !ours.is_empty() && ours != label.provider {
        let whose = if label.provider.is_empty() { "nobody in particular" } else { &label.provider };
        return Err(format!("the image is for {whose}, and this router is one of {ours}"));
    }
    if is_too_old(settings, label.made) {
        Err("the image is older than the one that runs allows".into())
    } else {
        Ok(())
    }
}

fn is_too_old(settings: &[(String, String)], made: u64) -> bool {
    setting(settings, "DOT1OS_OLDEST").parse::<u64>().is_ok_and(|oldest| made < oldest)
}

/// Whether it is what the controller said that it is.
fn is_the_file(file: &[u8], wanted: &Wanted) -> Result<(), &'static str> {
    if wanted.CheckSum.is_empty() {
        return Ok(());
    }
    let kind = match &*wanted.CheckSumAlgorithm.0 {
        "SHA-1" => MessageDigest::sha1(),
        "SHA-224" => MessageDigest::sha224(),
        "SHA-256" => MessageDigest::sha256(),
        "SHA-384" => MessageDigest::sha384(),
        "SHA-512" => MessageDigest::sha512(),
        _ => return Err("the checksum is of a kind that is not known"),
    };
    let sum = hash(kind, file).map_err(|_| "the file cannot be checked")?;
    let sum = sum.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
    if sum.eq_ignore_ascii_case(&wanted.CheckSum) { Ok(()) } else { Err("the file has another checksum") }
}

fn fetch(settings: &[(String, String)], wanted: &Wanted, room: usize) -> io::Result<Vec<u8>> {
    let mut command = Command::new(std::env::current_exe()?);
    command.arg("fetch").env_clear().env(fetch::URL, &*wanted.URL.0);
    if !wanted.Username.is_empty() {
        // Not as an argument, which everybody can read.
        command.env(fetch::LOGIN, format!("{}:{}", wanted.Username.0, wanted.Password.0));
    }
    command.env(fetch::AUTHORITY, setting(settings, fetch::AUTHORITY)).current_dir("/");
    if rustix::process::getuid().is_root() {
        command.uid(NOBODY).gid(NOBODY);
    }
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let mut file = Vec::with_capacity(usize::try_from(wanted.FileSize).unwrap_or(0).min(room));
    let taken = child.stdout.take().map_or(Ok(()), |mut out| take(&mut out, &mut file, room));
    if taken.is_err() {
        let _ = child.kill();
    }
    // It says one line at most, so it never waits for somebody to read it.
    let mut said = String::new();
    if let Some(from) = child.stderr.take() {
        let _ = from.take(400).read_to_string(&mut said);
    }
    let ended = child.wait()?;
    taken?;
    if ended.success() {
        return Ok(file);
    }
    let said = said.trim().trim_start_matches("fetch: ");
    Err(io::Error::other(if said.is_empty() { "it could not be fetched" } else { said }.to_string()))
}

/// Reads all of it, if it is not too much and does not take too long.
fn take(from: &mut (impl Read + AsFd), file: &mut Vec<u8>, room: usize) -> io::Result<()> {
    let until = Instant::now() + LONGEST_FETCH;
    let mut piece = [0; 64 * 1024];
    loop {
        let left = until.saturating_duration_since(Instant::now());
        let left = Timespec { tv_sec: left.as_secs() as _, tv_nsec: 0 };
        if poll(&mut [PollFd::new(from, PollFlags::IN)], Some(&left))? == 0 {
            return Err(io::Error::other("the file took too long"));
        }
        let count = from.read(&mut piece)?;
        if count == 0 {
            return Ok(());
        }
        if file.len() + count > room {
            return Err(io::Error::other("the file does not fit in a slot"));
        }
        file.extend_from_slice(&piece[..count]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_slot_policy_defaults_off_and_names_setting() {
        let values = Values::new();
        assert!(!Policy::read(&values, INFO).AllowSingleSlotUpgrade);
        assert!(SINGLE_SLOT_DISABLED.contains("Device.DeviceInfo.X_ISPX-CO_AllowSingleSlotUpgrade"));
    }

    #[test]
    fn an_image_has_to_be_for_this_router_and_not_too_old() {
        let of = |provider: &str, made| Label { provider: provider.into(), made, ..Label::default() };
        let router = |provider: &str, oldest: &str| {
            [("DOT1OS_PROVIDER", provider), ("DOT1OS_OLDEST", oldest)]
                .map(|(name, value)| (name.to_string(), value.to_string()))
        };
        assert_eq!(may_be(&router("", ""), &of("isp-a", 1)), Ok(()), "a base image becomes that of a provider");
        assert_eq!(may_be(&router("isp-a", ""), &of("isp-a", 1)), Ok(()));
        assert!(may_be(&router("isp-a", ""), &of("isp-b", 1)).unwrap_err().contains("isp-b"));
        assert!(may_be(&router("isp-a", ""), &of("", 1)).is_err());
        assert!(may_be(&router("", "100"), &of("", 99)).unwrap_err().contains("older"));
        assert_eq!(may_be(&router("", "100"), &of("", 100)), Ok(()));
    }

    #[test]
    fn a_file_that_is_too_long_is_not_read_to_its_end() {
        let of = |room: usize| {
            let (mut ours, mut theirs) = std::os::unix::net::UnixStream::pair().unwrap();
            thread::spawn(move || drop(std::io::Write::write_all(&mut theirs, &[7; 100_000])));
            let mut file = Vec::new();
            take(&mut ours, &mut file, room).map(|()| file.len()).map_err(|error| error.to_string())
        };
        assert_eq!(of(100_000), Ok(100_000));
        assert!(of(99_999).unwrap_err().contains("does not fit"));
    }

    #[test]
    fn the_file_is_what_the_controller_said() {
        let sum = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let wanted =
            |kind: &str, sum: &str| Wanted { CheckSumAlgorithm: kind.into(), CheckSum: sum.into(), ..Wanted::first() };
        assert_eq!(is_the_file(b"abc", &wanted("SHA-256", sum)), Ok(()));
        assert_eq!(is_the_file(b"abc", &wanted("SHA-256", &sum.to_uppercase())), Ok(()));
        assert_eq!(is_the_file(b"abc", &wanted("", "")), Ok(()));
        assert!(is_the_file(b"abd", &wanted("SHA-256", sum)).is_err());
        assert!(is_the_file(b"abc", &wanted("MD5", sum)).is_err());
    }
}
