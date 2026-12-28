//! The core: starts the managers, carries the bus, and holds the state.
//!
//! One loop owns everything and never waits for a manager. Each connection has
//! a thread that reads and a thread that writes. A manager that stops reading
//! fills its queue and is restarted, and nobody else notices.

mod store;

use dot1os_bus::{Hear, Say, receive, send, under};
use std::collections::BTreeMap;
use std::io;
use std::net::Shutdown;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Sender, SyncSender, channel, sync_channel};
use std::thread;
use std::time::{Duration, Instant};
use store::{Changes, Store};

const QUEUE: usize = 256;
const LONGEST_PAUSE: Duration = Duration::from_secs(5);
/// A manager that ran this long was working, so its next restart is at once.
const SETTLED: Duration = Duration::from_secs(30);

/// A manager and what it is granted.
pub struct Manager {
    pub name: &'static str,
    /// It may answer for parameters under these.
    pub owns: &'static [&'static str],
    /// It may see values under these.
    pub reads: &'static [&'static str],
    pub commits: bool,
    /// Its whole environment. Nothing else is passed on.
    pub environment: Vec<(String, String)>,
}

enum Event {
    Start(usize),
    Said(usize, Say),
    Gone(usize),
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
}

/// Runs until the process is stopped. `program` is started once for each
/// manager, with the manager's name as its only argument.
pub fn run(program: PathBuf, state: &Path, managers: Vec<Manager>) -> io::Result<()> {
    let (events, inbox) = channel();
    let count = managers.len();
    let mut core = Core {
        program,
        store: Store::open(state)?,
        running: BTreeMap::new(),
        started: vec![None; count],
        failures: vec![0; count],
        managers,
        events,
    };
    for index in 0..count {
        core.start(index);
    }
    while let Ok(event) = inbox.recv() {
        match event {
            Event::Start(index) => core.start(index),
            Event::Said(index, say) => core.said(index, say),
            Event::Gone(index) => core.gone(index),
        }
    }
    Ok(())
}

impl Core {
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
        let mut child = Command::new(&self.program)
            .arg(manager.name)
            .env_clear()
            .envs(manager.environment.iter().cloned())
            .stdin(Stdio::from(OwnedFd::from(theirs)))
            .spawn()?;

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
                defs.retain(|def| manager.owns.iter().any(|prefix| under(&def.path, prefix)));
                let mut changes = self.store.own(name, defs.clone());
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
            Say::Publish { values } => {
                let changes = self.store.publish(name, values);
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
                // The change goes out first, so whoever asked for it has seen
                // it when the answer arrives.
                let result = self.store.commit(name, ops).map(|(touched, changes)| {
                    self.spread(&changes);
                    touched
                });
                self.tell(index, Hear::Committed { id, result });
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

    #[test]
    fn a_failing_manager_is_given_longer_each_time() {
        assert_eq!(pause(0), Duration::ZERO);
        assert_eq!(pause(1), Duration::from_millis(100));
        assert_eq!(pause(40), LONGEST_PAUSE);
    }
}
