//! The core: starts the managers, carries the bus, and holds the state.
//!
//! One loop owns everything and never waits, for a manager or for the disk. Each
//! connection has a thread that reads and a thread that writes, and one more
//! thread saves. A manager that stops reading
//! fills its queue and is restarted, and nobody else notices.

mod log;
mod store;

use dot1os_bus::{Def, Hear, Op, Reason, Refusal, Say, receive, send, template, under};
use dot1os_flash::Part;
use log::Log;
use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::net::Shutdown;
use std::os::fd::OwnedFd;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Sender, SyncSender, channel, sync_channel};
use std::thread;
use std::time::{Duration, Instant};
use store::{Changes, Prepared, Store, save};

const QUEUE: usize = 256;
const LONGEST_PAUSE: Duration = Duration::from_secs(5);
/// A manager that ran this long was working, so its next restart is at once.
const SETTLED: Duration = Duration::from_secs(30);

/// A manager and what it is granted.
pub struct Manager {
    pub name: &'static str,
    /// It may answer for parameters under these. No two managers may share one. Of a
    /// table that is only status it may own single rows, `Device.A.2.`.
    pub owns: Vec<String>,
    /// It may see values under these.
    pub reads: Vec<String>,
    pub commits: bool,
    /// The user it runs as, when the core is root. `None` stays root.
    pub user: Option<u32>,
    /// Its whole environment. Nothing else is passed on.
    pub environment: Vec<(String, String)>,
}

/// For a grant that is known when this is written.
pub fn paths(paths: &[&str]) -> Vec<String> {
    paths.iter().map(|path| path.to_string()).collect()
}

impl Manager {
    fn may_own(&self, def: &Def) -> bool {
        // Rows of configuration come and go, so nobody can be given one of them.
        let row = |prefix| !def.writable && under(&def.path, &template(prefix));
        self.owns.iter().any(|prefix| under(&def.path, prefix) || row(prefix))
    }
}

/// Where the configuration is kept.
enum Keep {
    Folder(PathBuf),
    Flash(Box<Log<Part>>),
}

impl Keep {
    /// `state` is a folder, or `flash:` and the name of a part of the flash.
    fn open(state: &str) -> io::Result<(Keep, Store)> {
        let Some(part) = state.strip_prefix("flash:") else {
            return Ok((Keep::Folder(state.into()), Store::open(Path::new(state))?));
        };
        let (log, saved) = Log::open(Part::open(part)?)?;
        Ok((Keep::Flash(Box::new(log)), Store::read(saved.as_deref())))
    }

    fn save(&mut self, bytes: &[u8]) -> io::Result<()> {
        match self {
            Keep::Folder(folder) => save(folder, bytes),
            Keep::Flash(log) => log.save(bytes),
        }
    }
}

/// Two managers that were granted the same thing.
fn overlap(managers: &[Manager]) -> Option<(&'static str, &'static str)> {
    let share =
        |a: &Manager, b: &Manager| a.owns.iter().any(|one| b.owns.iter().any(|two| under(one, two) || under(two, one)));
    managers
        .iter()
        .enumerate()
        .find_map(|(index, a)| managers[index + 1..].iter().find(|b| share(a, b)).map(|b| (a.name, b.name)))
}

enum Event {
    Start(usize),
    Said(usize, Say),
    Gone(usize),
    Saved(bool),
}

/// A commit that somebody asked for.
struct Asked {
    by: usize,
    id: u64,
    ops: Vec<Op>,
}

/// What is on its way to the disk.
#[derive(Default)]
struct Saving {
    /// The manager that asked for it and its number for it. It may have died
    /// since, and rows that a new gateway starts with were asked for by nobody.
    asker: Option<(usize, u64)>,
    made: Option<Prepared>,
}

struct Running {
    stream: UnixStream,
    queue: SyncSender<Hear>,
    watches: Vec<String>,
}

struct Core {
    program: PathBuf,
    managers: Vec<Manager>,
    running: BTreeMap<usize, Running>,
    started: Vec<Option<Instant>>,
    failures: Vec<u32>,
    store: Store,
    events: Sender<Event>,
    asked: VecDeque<Asked>,
    saving: Option<Saving>,
    disk: Sender<Vec<u8>>,
}

/// Runs until the process is stopped. `program` is started once for each
/// manager, with the manager's name as its only argument.
pub fn run(program: PathBuf, state: &str, managers: Vec<Manager>) -> io::Result<()> {
    if let Some((one, two)) = overlap(&managers) {
        return Err(io::Error::other(format!("{one} and {two} may not own the same parameters")));
    }
    let (events, inbox) = channel();
    let count = managers.len();
    let (disk, work) = channel::<Vec<u8>>();
    let (mut keep, store) = Keep::open(state)?;
    let saved = events.clone();
    thread::spawn(move || {
        for bytes in work {
            let result = keep.save(&bytes);
            if let Err(error) = &result {
                eprintln!("core: cannot save the configuration: {error}");
            }
            if saved.send(Event::Saved(result.is_ok())).is_err() {
                return;
            }
        }
    });
    let mut core = Core {
        program,
        store,
        running: BTreeMap::new(),
        started: vec![None; count],
        failures: vec![0; count],
        managers,
        events,
        asked: VecDeque::new(),
        saving: None,
        disk,
    };
    for index in 0..count {
        core.start(index);
    }
    while let Ok(event) = inbox.recv() {
        core.handle(event);
    }
    Ok(())
}

impl Core {
    fn handle(&mut self, event: Event) {
        match event {
            Event::Start(index) => self.start(index),
            Event::Said(index, say) => self.said(index, say),
            Event::Gone(index) => self.gone(index),
            Event::Saved(ok) => self.saved(ok),
        }
        self.save_next();
    }

    /// Sends the next thing to the disk, if it is free.
    fn save_next(&mut self) {
        while self.saving.is_none() {
            let bytes = if let Some(asked) = self.asked.pop_front() {
                match self.store.prepare(self.managers[asked.by].name, asked.ops) {
                    Ok(mut made) => {
                        let bytes = std::mem::take(&mut made.bytes);
                        self.saving = Some(Saving { asker: Some((asked.by, asked.id)), made: Some(made) });
                        bytes
                    }
                    Err(refusal) => {
                        self.tell(asked.by, Hear::Committed { id: asked.id, result: Err(refusal) });
                        continue;
                    }
                }
            } else if let Some(bytes) = self.store.unsaved() {
                self.saving = Some(Saving::default());
                bytes
            } else {
                return;
            };
            let _ = self.disk.send(bytes);
        }
    }

    fn saved(&mut self, ok: bool) {
        let done = self.saving.take().unwrap_or_default();
        self.store.settle(ok);
        let Some(made) = done.made else { return };
        // The change goes out first, so whoever asked for it has seen it when
        // the answer arrives.
        let result = if ok {
            self.spread(&made.changes);
            Ok(made.touched)
        } else {
            Err(Refusal { op: 0, path: String::new(), reason: Reason::NotSaved })
        };
        if let Some((by, id)) = done.asker {
            self.tell(by, Hear::Committed { id, result });
        }
    }

    fn start(&mut self, index: usize) {
        self.started[index] = Some(Instant::now());
        if let Err(error) = self.try_start(index) {
            eprintln!("core: cannot start {}: {error}", self.managers[index].name);
            self.gone(index);
        }
    }

    fn try_start(&mut self, index: usize) -> io::Result<()> {
        let manager = &self.managers[index];
        let (ours, theirs) = UnixStream::pair()?;
        let mut command = Command::new(&self.program);
        command.arg(manager.name).env_clear().envs(manager.environment.iter().cloned());
        command.stdin(Stdio::from(OwnedFd::from(theirs)));
        if let Some(user) = manager.user.filter(|_| std::fs::metadata("/proc/self").is_ok_and(|me| me.uid() == 0)) {
            command.uid(user).gid(user);
        }
        let mut child = command.spawn()?;

        let (queue, outbox) = sync_channel::<Hear>(QUEUE);
        let mut writer = ours.try_clone()?;
        thread::spawn(move || {
            for message in outbox {
                if send(&mut writer, &message).is_err() {
                    break;
                }
            }
            let _ = writer.shutdown(Shutdown::Both);
        });

        let mut reader = ours.try_clone()?;
        let events = self.events.clone();
        thread::spawn(move || {
            while let Ok(say) = receive(&mut reader) {
                if events.send(Event::Said(index, say)).is_err() {
                    break;
                }
            }
            let _ = child.kill();
            let _ = child.wait();
            let _ = events.send(Event::Gone(index));
        });
        self.running.insert(index, Running { stream: ours, queue, watches: Vec::new() });
        Ok(())
    }

    /// Brings a manager back: at once the first time, then after a pause that
    /// grows while it keeps failing.
    fn gone(&mut self, index: usize) {
        self.running.remove(&index);
        // Its next life counts its commits from the start again, so nothing may
        // be answered that this one asked. What is being saved still counts.
        self.asked.retain(|asked| asked.by != index);
        if let Some(saving) = &mut self.saving {
            saving.asker = saving.asker.filter(|(by, _)| *by != index);
        }
        if self.started[index].is_some_and(|at| at.elapsed() > SETTLED) {
            self.failures[index] = 0;
        }
        let pause = pause(self.failures[index]);
        self.failures[index] += 1;
        eprintln!("core: {} stopped, starting it again in {pause:?}", self.managers[index].name);
        let events = self.events.clone();
        thread::spawn(move || {
            thread::sleep(pause);
            let _ = events.send(Event::Start(index));
        });
    }

    fn said(&mut self, index: usize, say: Say) {
        let manager = &self.managers[index];
        let name = manager.name;
        match say {
            Say::Own { mut defs, first_rows } => {
                defs.retain(|def| manager.may_own(def));
                let mut changes = self.store.own(defs.clone());
                changes.extend(self.store.first_rows(name, first_rows));
                for watcher in self.running.keys().copied().collect::<Vec<_>>() {
                    let watches = &self.running[&watcher].watches;
                    let new = self.store.known(watches).into_iter().filter(|def| defs.contains(def));
                    let new = new.collect::<Vec<_>>();
                    if !new.is_empty() {
                        self.tell(watcher, Hear::Known { defs: new });
                    }
                }
                self.spread(&changes);
            }
            Say::Publish { mut values } => {
                values.retain(|path, _| {
                    let granted = manager.owns.iter().any(|prefix| under(path, prefix));
                    if !granted {
                        eprintln!("core: {name} may not publish {path}");
                    }
                    granted
                });
                let changes = self.store.publish(values);
                self.spread(&changes);
            }
            Say::Watch { mut prefixes } => {
                prefixes.retain(|wanted| manager.reads.iter().any(|prefix| under(wanted, prefix)));
                let defs = self.store.known(&prefixes);
                let values = self.store.values(&prefixes);
                if let Some(running) = self.running.get_mut(&index) {
                    running.watches = prefixes;
                }
                self.tell(index, Hear::Known { defs });
                self.tell(index, Hear::Changed { values });
            }
            Say::Commit { id, ops } => {
                if !manager.commits {
                    eprintln!("core: {name} may not commit");
                    return self.cut(index);
                }
                self.asked.push_back(Asked { by: index, id, ops });
            }
        }
    }

    fn spread(&mut self, changes: &Changes) {
        for index in self.running.keys().copied().collect::<Vec<_>>() {
            let watches = &self.running[&index].watches;
            let values = changes
                .iter()
                .filter(|(path, _)| watches.iter().any(|prefix| under(path, prefix)))
                .map(|(path, value)| (path.clone(), value.clone()))
                .collect::<Changes>();
            if !values.is_empty() {
                self.tell(index, Hear::Changed { values });
            }
        }
    }

    fn tell(&mut self, index: usize, message: Hear) {
        let full = self.running.get(&index).is_some_and(|to| to.queue.try_send(message).is_err());
        if full {
            eprintln!("core: {} is not listening", self.managers[index].name);
            self.cut(index);
        }
    }

    /// Ends a connection. Its reader then stops the process and reports it gone.
    fn cut(&mut self, index: usize) {
        if let Some(running) = self.running.remove(&index) {
            let _ = running.stream.shutdown(Shutdown::Both);
        }
    }
}

fn pause(failures: u32) -> Duration {
    match failures {
        0 => Duration::ZERO,
        n => LONGEST_PAUSE.min(Duration::from_millis(50) * 2u32.saturating_pow(n)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dot1os_bus::Kind;
    use std::sync::mpsc::Receiver;

    /// A core with two managers that are only queues, and a disk that is a queue.
    fn core(name: &str) -> (Core, [Receiver<Hear>; 2], Receiver<Vec<u8>>) {
        let directory = std::env::temp_dir().join(format!("dot1os-core-{}-{name}", std::process::id()));
        let manager = |name, owns, commits| Manager {
            name,
            owns: paths(owns),
            reads: paths(&["Device."]),
            commits,
            user: None,
            environment: vec![],
        };
        let (disk, written) = channel();
        let mut core = Core {
            program: PathBuf::new(),
            managers: vec![
                manager("one", &["Device.Name", "Device.Up", "Device.Port.1."], true),
                manager("two", &["Device.Port.2."], false),
            ],
            running: BTreeMap::new(),
            started: vec![None; 2],
            failures: vec![0; 2],
            store: Store::open(&directory).unwrap(),
            events: channel().0,
            asked: VecDeque::new(),
            saving: None,
            disk,
        };
        let heard = [0, 1].map(|index| {
            let (queue, heard) = sync_channel(QUEUE);
            let watches = vec!["Device.".to_string()];
            core.running.insert(index, Running { stream: UnixStream::pair().unwrap().0, queue, watches });
            heard
        });
        (core, heard, written)
    }

    fn values(heard: &Receiver<Hear>) -> Vec<String> {
        let changed = |hear| if let Hear::Changed { values } = hear { Some(values) } else { None };
        heard.try_iter().filter_map(changed).flatten().map(|(path, value)| format!("{path}={value:?}")).collect()
    }

    #[test]
    fn a_slow_disk_holds_up_only_the_change_it_is_saving() {
        let (mut core, [one, two], written) = core("slow");
        let defs = vec![Def::config("Device.Name", Kind::Text { max: 9 }, "a"), Def::status("Device.Up", Kind::Uint)];
        core.handle(Event::Said(0, Say::Own { defs, first_rows: vec![] }));
        values(&one);
        values(&two);
        let set = |id, value: &str| {
            let ops = vec![Op::Set { path: "Device.Name".into(), value: value.into() }];
            Event::Said(0, Say::Commit { id, ops })
        };
        core.handle(set(1, "b"));
        core.handle(set(2, "c"));
        core.handle(Event::Said(0, Say::Publish { values: [("Device.Up".into(), "5".into())].into() }));
        assert_eq!(values(&two), ["Device.Up=Some(\"5\")"], "status goes on while the disk is busy");
        assert_eq!(written.try_iter().count(), 1, "one save at a time");

        core.handle(Event::Saved(true));
        assert_eq!(values(&two), ["Device.Name=Some(\"b\")"]);
        core.handle(Event::Saved(false));
        assert_eq!(values(&two).len(), 0, "what is not saved is not said");
        let answers = one.try_iter().filter_map(|hear| {
            if let Hear::Committed { id, result } = hear { Some((id, result.is_ok())) } else { None }
        });
        assert_eq!(answers.collect::<Vec<_>>(), [(1, true), (2, false)]);
    }

    #[test]
    fn a_manager_answers_only_for_what_it_was_granted() {
        let (mut core, [_one, two], _written) = core("grants");
        assert_eq!(overlap(&core.managers), None);
        let port = || vec![Def::status("Device.Port.{i}.Up", Kind::Uint)];
        let publish = |by, path: &str| Event::Said(by, Say::Publish { values: [(path.into(), "1".into())].into() });
        let own = |by, defs| Event::Said(by, Say::Own { defs, first_rows: vec![] });
        core.handle(own(0, [port(), vec![Def::status("Device.Up", Kind::Uint)]].concat()));
        core.handle(own(1, port()));
        for (by, path) in [(0, "Device.Port.1.Up"), (1, "Device.Port.2.Up"), (0, "Device.Port.2.Up"), (1, "Device.Up")]
        {
            core.handle(publish(by, path));
        }
        assert_eq!(values(&two), ["Device.Port.1.Up=Some(\"1\")", "Device.Port.2.Up=Some(\"1\")"]);

        let two = &core.managers[1];
        assert!(!two.may_own(&Def::status("Device.Up", Kind::Uint)));
        assert!(!two.may_own(&Def::config("Device.Port.{i}.Name", Kind::Uint, "")), "a row of configuration");
        core.managers[0].owns = paths(&["Device.Port."]);
        assert_eq!(overlap(&core.managers), Some(("one", "two")));
    }

    #[test]
    fn a_failing_manager_is_given_longer_each_time() {
        assert_eq!(pause(0), Duration::ZERO);
        assert_eq!(pause(1), Duration::from_millis(100));
        assert_eq!(pause(40), LONGEST_PAUSE);
    }
}
