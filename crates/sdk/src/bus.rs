//! A manager's end of the bus.

use crate::object::{key, written};
use crate::{Object, Values};
use dot1os_bus::{Def, Gather, Hear, Layer, Op, Say, connection, receive, send, template};
use std::any::Any;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io;
use std::ops::{Deref, DerefMut};
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::thread;
use std::time::{Duration, Instant};

/// Changes that come this close together are given as one.
const TOGETHER: Duration = Duration::from_millis(20);

/// How much can wait for the manager. Whoever has more to tell waits for it. The room is taken
/// at the start by each manager, and 1024 cost 0.3 MB in all.
const QUEUE: usize = 256;

/// What is wrong with a change: the path of the field, and why.
pub type Wrong = (String, String);

/// What happened.
#[derive(Debug, PartialEq)]
pub enum Next<E> {
    /// Values changed. They are in `Bus::values` already.
    Changed,
    /// Somebody wants these values instead. `Bus::answer` says whether they can be.
    Check(u64, Values),
    /// Somebody wants a command done: its path, and what it is given. `Bus::ran` says what came
    /// of it, now or later.
    Run(u64, String, Values),
    /// A log line captured by core (only delivered to managers with `"logs": true`).
    Log { source: String, time: u64, line: String },
    /// A TR-181 event emitted by another manager under a watched prefix.
    Event { path: String, values: Values },
    /// Something of the manager's own.
    Own(E),
    /// Nothing, for as long as it was told to wait.
    Quiet,
}

/// One thing that a manager heard, for `Bus::hear`.
pub enum Word<E> {
    Bus(Hear),
    Own(E),
}

/// The manager's own events are in a box, so that all managers have the same kind of channel.
enum Heard {
    Bus(Hear),
    Own(Box<dyn Any + Send>),
}

/// The bus, for a manager whose own events are of the kind `E`. What does not depend on `E`
/// is in `Line`, so that it is in a program once.
pub struct Bus<E> {
    sender: SyncSender<Heard>,
    inbox: Receiver<Heard>,
    /// What came in a moment that was about something else.
    waiting: VecDeque<Next<E>>,
    line: Line,
}

impl<E> Deref for Bus<E> {
    type Target = Line;

    fn deref(&self) -> &Line {
        &self.line
    }
}

impl<E> DerefMut for Bus<E> {
    fn deref_mut(&mut self) -> &mut Line {
        &mut self.line
    }
}

/// What a manager knows and has said.
pub struct Line {
    stream: UnixStream,
    /// Everything that this manager watches, as it is now.
    pub values: Values,
    /// What it has said, so that only what is new is said.
    said: Values,
    /// Its fields that somebody else sets.
    config: BTreeSet<String>,
    numbers: BTreeMap<String, Numbers>,
    /// The row of each part of the hardware that was found, by its table and place.
    places: BTreeMap<(String, String), Option<String>>,
    /// Persisted app commits waiting for the manager to drain.
    app_commits: Vec<(String, u64)>,
    /// Small runtime-state record remembered across restarts.
    remembered: String,
}

/// What something that was heard comes to.
enum Taken {
    Nothing,
    Changed,
    Check(u64, Values),
    Run(u64, String, Values),
    Log { source: String, time: u64, line: String },
    Event { path: String, values: Values },
}

/// The numbers of rows that come and go. One keeps its number while it is there.
#[derive(Default)]
struct Numbers {
    last: u32,
    rows: BTreeMap<String, u32>,
}

impl<E: Send + 'static> Bus<E> {
    /// For a manager that passes on what it hears, such as to a controller. It is given
    /// every word with `hear`, and `values` stays empty, because it keeps what it needs.
    /// A gateway that is new starts with these rows.
    pub fn relay(defs: Vec<Def>, first_rows: Vec<Op>, watch: &[&str]) -> io::Result<Bus<E>> {
        Bus::start(connection()?, defs, first_rows, watch, || std::process::exit(0))
    }

    /// Waits for the next word, whoever it is from.
    pub fn hear(&mut self) -> io::Result<Word<E>> {
        loop {
            match self.inbox.recv().map_err(|_| io::ErrorKind::BrokenPipe)? {
                Heard::Bus(hear) => return Ok(Word::Bus(hear)),
                Heard::Own(event) => {
                    // Only `teller` puts something in there, and always an `E`.
                    if let Ok(event) = event.downcast() {
                        return Ok(Word::Own(*event));
                    }
                }
            }
        }
    }

    fn start(
        stream: UnixStream,
        defs: Vec<Def>,
        first_rows: Vec<Op>,
        watch: &[&str],
        at_end: impl FnOnce() + Send + 'static,
    ) -> io::Result<Bus<E>> {
        let (sender, inbox) = sync_channel(QUEUE);
        let (mut reader, heard) = (stream.try_clone()?, sender.clone());
        thread::spawn(move || {
            while receive(&mut reader).is_ok_and(|hear| heard.send(Heard::Bus(hear)).is_ok()) {}
            at_end();
        });
        Ok(Bus { sender, inbox, waiting: VecDeque::new(), line: Line::open(stream, defs, first_rows, watch)? })
    }

    /// What other threads of the manager tell it with. It gives `false` once nobody listens.
    /// It waits while there is too much to do, so the manager itself does not use it.
    pub fn teller(&self) -> impl Fn(E) -> bool + Send + Clone + 'static {
        let sender = self.sender.clone();
        move |event| sender.send(Heard::Own(Box::new(event))).is_ok()
    }
}

impl<E: Send + PartialEq + 'static> Bus<E> {
    /// Tells the core what this manager answers for, and what it wants to see. `at_end` is
    /// called when the core has gone, and the manager ends after it.
    ///
    /// Everything that it watches is known when this returns, so that no manager acts on a
    /// gateway that only looks empty. The first `next` is then `Changed`, because all of it is new.
    pub fn open(defs: Vec<Def>, watch: &[&str], at_end: fn()) -> io::Result<Bus<E>> {
        let mut bus = Bus::on(connection()?, defs, watch, move || {
            at_end();
            std::process::exit(0);
        })?;
        bus.begin()?;
        Ok(bus)
    }

    fn begin(&mut self) -> io::Result<()> {
        while self.next(Duration::from_secs(1))? != Next::Changed {}
        self.waiting.push_front(Next::Changed);
        Ok(())
    }

    /// The same on a stream that is there already, for tests.
    pub fn on(
        stream: UnixStream,
        defs: Vec<Def>,
        watch: &[&str],
        at_end: impl FnOnce() + Send + 'static,
    ) -> io::Result<Bus<E>> {
        Bus::start(stream, defs, Vec::new(), watch, at_end)
    }

    /// Waits for the next thing to happen. All changes of a moment are given at once.
    pub fn next(&mut self, wait: Duration) -> io::Result<Next<E>> {
        if let Some(next) = self.waiting.pop_front() {
            return Ok(next);
        }
        let until = Instant::now() + wait;
        let mut changed = false;
        loop {
            let wait = if changed { TOGETHER } else { until.saturating_duration_since(Instant::now()) };
            let next = match self.inbox.recv_timeout(wait) {
                Ok(Heard::Own(event)) => match event.downcast() {
                    Ok(event) => Next::Own(*event),
                    // Only `teller` puts something in there, and always an `E`.
                    Err(_) => continue,
                },
                Ok(Heard::Bus(hear)) => match self.line.take(hear) {
                    Taken::Nothing => continue,
                    Taken::Changed => {
                        changed = true;
                        continue;
                    }
                    Taken::Check(id, wanted) => Next::Check(id, wanted),
                    Taken::Run(id, path, values) => Next::Run(id, path, values),
                    Taken::Log { source, time, line } => Next::Log { source, time, line },
                    Taken::Event { path, values } => Next::Event { path, values },
                },
                Err(RecvTimeoutError::Timeout) => Next::Quiet,
                Err(RecvTimeoutError::Disconnected) => return Err(io::ErrorKind::BrokenPipe.into()),
            };
            if !changed {
                return Ok(next);
            }
            // After the change, which was first.
            if next != Next::Quiet {
                self.waiting.push_back(next);
            }
            return Ok(Next::Changed);
        }
    }

    /// The manager's own events that come together with the last one, for those that only say
    /// that something is worth a look, and whether values changed too. A `Check` or `Run` is still to come.
    pub fn moment(&mut self) -> io::Result<(bool, Vec<E>)> {
        let (mut changed, mut events) = (false, Vec::new());
        loop {
            match self.next(TOGETHER)? {
                Next::Quiet => break,
                Next::Changed => changed = true,
                Next::Own(event) => events.push(event),
                check => {
                    self.waiting.push_front(check);
                    break;
                }
            }
        }
        Ok((changed, events))
    }
}

impl Line {
    fn open(stream: UnixStream, defs: Vec<Def>, first_rows: Vec<Op>, watch: &[&str]) -> io::Result<Line> {
        let mut line = Line {
            stream,
            values: Values::new(),
            said: Values::new(),
            config: defs.iter().filter(|def| def.writable).map(|def| def.path.clone()).gather(),
            numbers: BTreeMap::new(),
            places: BTreeMap::new(),
            app_commits: Vec::new(),
            remembered: String::new(),
        };
        line.send(&Say::Own { defs, first_rows })?;
        line.send(&Say::Watch { prefixes: watch.iter().map(|prefix| prefix.to_string()).collect() })?;
        Ok(line)
    }

    fn take(&mut self, hear: Hear) -> Taken {
        match hear {
            Hear::Changed { values } => {
                // Others now see what was asked for, until they are told again what is in use.
                // Status is only an echo of what was said here.
                for path in values.keys().filter(|path| self.config.contains(&template(path))) {
                    self.said.remove(path);
                }
                merge(&mut self.values, values);
                Taken::Changed
            }
            Hear::Place { table, place, row } => {
                self.places.insert((table, place), Some(row));
                Taken::Changed
            }
            Hear::Check { id, values } => {
                let mut wanted = self.values.clone();
                merge(&mut wanted, values);
                Taken::Check(id, wanted)
            }
            Hear::Run { id, path, values } => Taken::Run(id, path, values),
            Hear::AppCommit { owner, bytes } => {
                self.app_commits.push((owner, bytes));
                Taken::Changed
            }
            Hear::Remembered { value } => {
                self.remembered = value;
                Taken::Nothing
            }
            Hear::Log { source, time, line } => Taken::Log { source, time, line },
            Hear::Event { path, values } => Taken::Event { path, values },
            _ => Taken::Nothing,
        }
    }

    /// Drains app-attributed configuration commits persisted since the last call.
    pub fn take_app_commits(&mut self) -> Vec<(String, u64)> {
        std::mem::take(&mut self.app_commits)
    }

    /// Returns the runtime-state record restored by core at startup.
    pub fn remembered(&self) -> &str {
        &self.remembered
    }

    /// Persists a small runtime-state record across restarts, sending nothing when unchanged.
    pub fn remember(&mut self, value: impl Into<String>) -> io::Result<()> {
        let value = value.into();
        if value == self.remembered {
            return Ok(());
        }
        self.remembered = value.clone();
        self.send(&Say::Remember { value })
    }

    /// Says whether a change can be.
    pub fn answer(&mut self, id: u64, wrong: Option<Wrong>) -> io::Result<()> {
        self.send(&Say::Checked { id, wrong })
    }

    /// Asks for a change of the configuration, which only a manager may whose file says so. It is
    /// answered by a `Committed` with this number.
    pub fn commit(&mut self, id: u64, ops: Vec<Op>) -> io::Result<()> {
        self.send(&Say::Commit { id, ops, owner: None, layer: Layer::Provider, no_trial: false })
    }

    /// Asks for a change of the configuration inside an explicit ownership layer.
    pub fn commit_in_layer(&mut self, id: u64, ops: Vec<Op>, layer: Layer) -> io::Result<()> {
        self.send(&Say::Commit { id, ops, owner: None, layer, no_trial: false })
    }

    /// Asks for a local break-glass change that skips the remote-controller reachability rollback.
    pub fn commit_local(&mut self, id: u64, ops: Vec<Op>) -> io::Result<()> {
        self.send(&Say::Commit { id, ops, owner: None, layer: Layer::Provider, no_trial: true })
    }

    /// Asks for a change attributed to a specific app owner so its writes can be budgeted and reverted.
    pub fn commit_as(&mut self, id: u64, ops: Vec<Op>, owner: String) -> io::Result<()> {
        self.send(&Say::Commit { id, ops, owner: Some(owner), layer: Layer::Provider, no_trial: false })
    }

    /// Asks for a change attributed to an app owner inside an explicit ownership layer.
    pub fn commit_as_in_layer(&mut self, id: u64, ops: Vec<Op>, owner: String, layer: Layer) -> io::Result<()> {
        self.send(&Say::Commit { id, ops, owner: Some(owner), layer, no_trial: false })
    }

    /// Asks the core to validate a proposed change without applying, saving, or announcing it.
    pub fn validate(&mut self, id: u64, ops: Vec<Op>) -> io::Result<()> {
        self.send(&Say::Validate { id, ops, layer: Layer::Provider })
    }

    /// Asks the core to validate a proposed change inside an explicit ownership layer.
    pub fn validate_in_layer(&mut self, id: u64, ops: Vec<Op>, layer: Layer) -> io::Result<()> {
        self.send(&Say::Validate { id, ops, layer })
    }

    /// Asks the core for buffered events within an optional UTC second window.
    pub fn replay(&mut self, id: u64, since: Option<u64>, until: Option<u64>) -> io::Result<()> {
        self.send(&Say::Replay { id, since, until })
    }

    /// Registers a dynamic USP Service subtree owned by this manager.
    pub fn register_service(&mut self, prefix: String, defs: Vec<Def>, creatable: Vec<String>) -> io::Result<()> {
        self.send(&Say::Register { prefix, defs, creatable })
    }

    /// Withdraws a dynamic USP Service subtree owned by this manager.
    pub fn deregister_service(&mut self, prefix: String) -> io::Result<()> {
        self.send(&Say::Deregister { prefix })
    }

    /// Announces rows created or deleted inside a dynamic USP Service subtree.
    pub fn service_rows(&mut self, created: Vec<(String, Values)>, deleted: Vec<String>) -> io::Result<()> {
        self.send(&Say::ServiceRows { created, deleted })
    }

    /// Sends a raw USP `Msg.body` (hex-encoded) to the owner of a dynamic service prefix.
    pub fn proxy(&mut self, id: u64, prefix: String, msg_type: u64, body: String) -> io::Result<()> {
        self.send(&Say::Proxy { id, prefix, msg_type, body })
    }

    /// Replies to a proxied USP operation. When `code == 0`, `body` is hex-encoded `Msg.body`.
    pub fn proxied(&mut self, id: u64, msg_type: u64, code: u32, body: String) -> io::Result<()> {
        self.send(&Say::Proxied { id, msg_type, code, body })
    }

    /// Says what came of a command, or why it could not be done.
    pub fn ran(&mut self, id: u64, result: Result<Picture, String>) -> io::Result<()> {
        let (values, wrong) = match result {
            Ok(picture) => (picture.values, None),
            Err(why) => (Values::new(), Some(why)),
        };
        self.send(&Say::Ran { id, values, wrong })
    }

    /// Says what came of a command using raw field name/value pairs.
    pub fn ran_values(&mut self, id: u64, values: Values) -> io::Result<()> {
        self.send(&Say::Ran { id, values, wrong: None })
    }

    /// The controller answered after the change that a `Prove` was about.
    pub fn proved(&mut self, id: u64) -> io::Result<()> {
        self.send(&Say::Proved { id })
    }

    /// Has the owner of a command do it, for a manager that may commit. The answer is a `Ran`
    /// with this number.
    pub fn run(&mut self, id: u64, path: String, values: Values) -> io::Result<()> {
        self.send(&Say::Run { id, path, values })
    }

    /// Everything that was said of this row or table is gone, also by a life before this one.
    pub fn gone(&mut self, path: &str) -> io::Result<()> {
        self.said.retain(|said, _| !said.starts_with(path));
        self.send(&Say::Withdraw { prefixes: vec![path.into()] })
    }

    /// Says how one object is, and nothing about the others. What is the same as before is not said.
    pub fn say<T: Object>(&mut self, row: &str, object: &T) -> io::Result<()> {
        self.publish(row, written(T::FIELDS, object.parts()))
    }

    /// The same for something that comes and goes, such as a device. It is known by its keys,
    /// and keeps its number in this table until it is gone.
    pub fn say_in<T: Object>(&mut self, table: &str, object: &T) -> io::Result<()> {
        const { assert!(!T::KEYS.is_empty(), "say what a row is known by, with `by`") };
        let fields = written(T::FIELDS, object.parts());
        let row = self.numbers.entry(table.into()).or_default().row(table, &key(&fields, T::KEYS));
        self.publish(&row, fields)
    }

    /// It has gone, and everything that was said about it. `key` is the text of its key, or of
    /// all of them with commas between them.
    pub fn gone_from(&mut self, table: &str, key: &str) -> io::Result<()> {
        let number = self.numbers.get_mut(table).and_then(|numbers| numbers.rows.remove(key));
        let Some(number) = number else { return Ok(()) };
        let row = format!("{table}{number}.");
        self.withdraw(|path| path.starts_with(&row))
    }

    /// Something happened. The fields are those of an object, and `path` ends with `!`.
    pub fn event<T: Object>(&mut self, path: &str, fields: &T) -> io::Result<()> {
        let mut picture = Picture::default();
        picture.say("", fields);
        self.event_with(path, picture)
    }

    /// The same with the fields of several objects.
    pub fn event_with(&mut self, path: &str, fields: Picture) -> io::Result<()> {
        self.send(&Say::Event { path: path.into(), values: fields.values })
    }

    /// Emits an event with raw field name/value pairs (for dynamic USP Services).
    pub fn event_values(&mut self, path: &str, values: Values) -> io::Result<()> {
        self.send(&Say::Event { path: path.into(), values })
    }

    /// A part of the hardware is there. The row that it has is known a little later, and the
    /// manager then hears `Changed`.
    pub fn find(&mut self, table: &str, place: &str) -> io::Result<Option<String>> {
        let at = (table.to_string(), place.to_string());
        if let Some(row) = self.places.get(&at) {
            return Ok(row.clone());
        }
        self.places.insert(at, None);
        self.send(&Say::Found { table: table.into(), place: place.into() })?;
        Ok(None)
    }

    /// Says how everything is. What was said before and is not in the picture is gone.
    pub fn show(&mut self, picture: Picture) -> io::Result<()> {
        let mut now = picture.values;
        for (table, objects) in picture.comers {
            let numbers = self.numbers.entry(table.clone()).or_default();
            numbers.rows.retain(|key, _| objects.contains_key(key));
            for (key, values) in objects {
                let row = numbers.row(&table, &key);
                now.extend(values.into_iter().map(|(name, value)| (format!("{row}{name}"), value)));
            }
        }
        self.withdraw(|path| !now.contains_key(path))?;
        self.publish("", now.into_iter().collect())
    }

    /// Says those that are new.
    fn publish<N: AsRef<str>>(&mut self, row: &str, fields: Vec<(N, String)>) -> io::Result<()> {
        let mut values = Values::new();
        for (name, value) in fields {
            let path = format!("{row}{}", name.as_ref());
            if self.said.get(&path) != Some(&value) {
                self.said.insert(path.clone(), value.clone());
                values.insert(path, value);
            }
        }
        if values.is_empty() { Ok(()) } else { self.send(&Say::Publish { values }) }
    }

    fn withdraw(&mut self, is_gone: impl Fn(&str) -> bool) -> io::Result<()> {
        let prefixes = self.said.keys().filter(|path| is_gone(path)).cloned().collect::<Vec<_>>();
        if prefixes.is_empty() {
            return Ok(());
        }
        prefixes.iter().for_each(|path| drop(self.said.remove(path)));
        self.send(&Say::Withdraw { prefixes })
    }

    fn send(&mut self, say: &Say) -> io::Result<()> {
        send(&mut self.stream, say)
    }
}

impl Numbers {
    fn row(&mut self, table: &str, key: &str) -> String {
        let number = self.rows.entry(key.into()).or_insert_with(|| {
            self.last += 1;
            self.last
        });
        format!("{table}{number}.")
    }
}

/// How everything of a manager is, for `Bus::show`.
#[derive(Debug, Default)]
pub struct Picture {
    values: Values,
    /// Those that come and go, by their table and what they are known by.
    comers: BTreeMap<String, BTreeMap<String, Values>>,
}

impl Picture {
    pub fn say<T: Object>(&mut self, row: &str, object: &T) {
        self.add(row, written(T::FIELDS, object.parts()));
    }

    /// Something that comes and goes, as in `Bus::say_in`.
    pub fn say_in<T: Object>(&mut self, table: &str, object: &T) {
        const { assert!(!T::KEYS.is_empty(), "say what a row is known by, with `by`") };
        let fields = written(T::FIELDS, object.parts());
        let values = self.comers.entry(table.into()).or_default().entry(key(&fields, T::KEYS)).or_default();
        values.extend(fields.into_iter().map(|(name, value)| (name.to_string(), value)));
    }

    fn add(&mut self, row: &str, fields: Vec<(&str, String)>) {
        self.values.extend(fields.into_iter().map(|(name, value)| (format!("{row}{name}"), value)));
    }

    /// How many fields there are.
    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// A field as it is on the bus.
    pub fn get(&self, path: &str) -> Option<&str> {
        self.values.get(path).map(String::as_str)
    }
}

fn merge(values: &mut Values, changes: BTreeMap<String, Option<String>>) {
    for (path, value) in changes {
        match value {
            Some(value) => values.insert(path, value),
            None => values.remove(&path),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Link, List, Mac, Number, Secret, Text, choice, object, tables};
    use std::net::Ipv4Addr;

    choice!(
        /// How a lamp is.
        Mood { Fine, NotWell = "Not_Well" }
    );
    tables!(
        /// What a lamp stands on.
        Below = "Device.Shelf.",
        "Device.Table.{i}.Corner."
    );
    object! {
        pub config struct Lamp in "Device.Lamp.{i}." {
            On: bool = "true",
            Colour: Text<8> = "white",
            Code: Secret<8> = "",
            StandsOn: Link<Below> = "",
            Hours: List<Number<0, 23>, 4> = "7,8",
        }
    }
    object! {
        pub status struct Bulb in "Device.Lamp.{i}.Bulb.{i}." by Address {
            Heat: Option<Number<-50, 200>>,
            Mood: Mood,
            Address: Option<Ipv4Addr>,
        }
    }
    object! {
        pub view struct Shown in "Device.Lamp.{i}." { Colour: Text<8> }
    }

    fn core() -> (Bus<u8>, UnixStream) {
        let (ours, mut core) = UnixStream::pair().unwrap();
        let defs = [Lamp::defs(), Bulb::defs(), Shown::defs()].concat();
        assert_eq!(defs.len(), 8, "a view adds nothing");
        let keys = defs.iter().filter(|def| def.key).map(|def| def.path.as_str()).collect::<Vec<_>>();
        assert_eq!(keys, ["Device.Lamp.{i}.Bulb.{i}.Address"]);
        let bus = Bus::on(ours, defs, &["Device.Lamp."], || {}).unwrap();
        for _ in 0..2 {
            receive::<Say>(&mut core).unwrap();
        }
        (bus, core)
    }

    fn values(all: &[(&str, &str)]) -> Values {
        all.iter().map(|(path, value)| (path.to_string(), value.to_string())).collect()
    }

    #[test]
    fn an_object_is_read_as_it_was_described() {
        let shelf = values(&[
            ("Device.Lamp.2.On", "0"),
            ("Device.Lamp.2.StandsOn", "Device.Table.1.Corner.[Alias==\"far\"]"),
            ("Device.Lamp.2.Hours", "1, 2,x,3"),
            ("Device.Lamp.10.Colour", "red"),
            ("Device.Table.1.Corner.4.Alias", "far"),
        ]);
        let lamps = Lamp::all(&shelf);
        assert_eq!(
            lamps.iter().map(|(row, _)| row.as_str()).collect::<Vec<_>>(),
            ["Device.Lamp.2.", "Device.Lamp.10."]
        );
        let [(_, first), (_, second)] = &lamps[..] else { panic!() };
        assert_eq!((first.On, &*first.Colour, first.Hours.0.len()), (false, "white", 3));
        assert_eq!(first.StandsOn.0.as_deref(), Some("Device.Table.1.Corner.4."));
        assert_eq!((second.On, &*second.Colour, second.Hours.0.len()), (true, "red", 2));
        assert_eq!(second.StandsOn.0, None);
        let kinds = Lamp::defs().into_iter().map(|def| (def.path, def.kind)).collect::<BTreeMap<_, _>>();
        assert_eq!(kinds["Device.Lamp.{i}.Code"], dot1os_bus::Kind::Secret { max: 8 });
        assert_eq!(kinds["Device.Lamp.{i}.StandsOn"], dot1os_bus::Kind::row(Below::TABLES_FOR_TESTS));
        let bulbs = values(&[("Device.Lamp.2.Bulb.7.Mood", "Not_Well"), ("Device.Lamp.3.Bulb.1.Mood", "Fine")]);
        assert_eq!(Bulb::all(&bulbs).len(), 2);
        assert_eq!(Bulb::inside(&bulbs, "Device.Lamp.2.")[0].1.Mood, Mood::NotWell);
    }

    impl Below {
        const TABLES_FOR_TESTS: &'static [&'static str] = <Below as crate::Tables>::TABLES;
    }

    /// Only what is new is said, and what is gone is taken away with every field.
    #[test]
    fn a_manager_says_only_what_is_new() {
        let (mut bus, mut core) = core();
        let table = "Device.Lamp.2.Bulb.";
        let mut heard = |bus: Bus<u8>| {
            bus.stream.shutdown(std::net::Shutdown::Both).unwrap();
            let mut all = Vec::new();
            while let Ok(say) = receive::<Say>(&mut core) {
                all.push(match say {
                    Say::Publish { values } => {
                        values.into_iter().map(|(path, value)| format!("{path}={value}")).collect()
                    }
                    Say::Withdraw { prefixes } => {
                        prefixes.into_iter().map(|path| format!("-{path}")).collect::<Vec<_>>()
                    }
                    other => panic!("{other:?}"),
                });
            }
            all
        };
        let at = |last| Some(Ipv4Addr::new(192, 0, 2, last));
        let bulb = |last, heat| Bulb { Heat: heat, Address: at(last), ..Bulb::default() };
        bus.say_in(table, &bulb(1, Some(Number(40)))).unwrap();
        bus.say_in(table, &bulb(1, Some(Number(40)))).unwrap();
        bus.say_in(table, &bulb(2, None)).unwrap();
        bus.say_in(table, &bulb(1, Some(Number(999)))).unwrap();
        bus.gone_from(table, "192.0.2.1").unwrap();
        let mut picture = Picture::default();
        picture.say_in(table, &bulb(3, None));
        bus.show(picture).unwrap();
        let row =
            |number: u32, rest: &[&str]| rest.iter().map(|one| format!("{table}{number}.{one}")).collect::<Vec<_>>();
        let less = |number| {
            row(number, &["Address", "Heat", "Mood"]).into_iter().map(|path| format!("-{path}")).collect::<Vec<_>>()
        };
        assert_eq!(
            heard(bus),
            [
                row(1, &["Address=192.0.2.1", "Heat=40", "Mood=Fine"]),
                row(2, &["Address=192.0.2.2", "Mood=Fine"]),
                row(1, &["Heat=200"]),
                less(1),
                vec![format!("-{table}2.Address"), format!("-{table}2.Mood")],
                row(3, &["Address=192.0.2.3", "Mood=Fine"]),
            ]
        );
    }

    /// What is in use of a setting is said again once the setting changed, and status that the
    /// core repeats is not forgotten.
    #[test]
    fn the_core_repeats_what_was_said() {
        let (mut bus, mut core) = core();
        let shown = Shown { Colour: "warm".into() };
        bus.say("Device.Lamp.2.", &shown).unwrap();
        bus.say("Device.Lamp.2.Bulb.1.", &Bulb::default()).unwrap();
        let echo = [("Device.Lamp.2.Colour", "red"), ("Device.Lamp.2.Bulb.1.Mood", "Fine")];
        let echo = echo.map(|(path, value)| (path.to_string(), Some(value.to_string()))).into();
        send(&mut core, &Hear::Changed { values: echo }).unwrap();
        assert_eq!(bus.next(Duration::from_secs(5)).unwrap(), Next::Changed);
        assert_eq!(&*Lamp::all(&bus.values)[0].1.Colour, "red");
        assert_eq!(bus.said.len(), 2, "the mood and the address are known, and the colour is to be said again");
        bus.say("Device.Lamp.2.", &shown).unwrap();
        assert_eq!(bus.said["Device.Lamp.2.Colour"], "warm");
        assert_eq!(Mac::parse("02:00:00:00:00:0a").map(|mac| mac.0[5]), Some(10));
    }

    #[test]
    fn a_relay_is_told_every_word() {
        let (ours, mut core) = UnixStream::pair().unwrap();
        let lamp = Lamp { Colour: "red".into(), ..Lamp::first() };
        let mut bus = Bus::<u8>::start(ours, Vec::new(), vec![lamp.row("Device.Lamp.")], &["Device."], || {}).unwrap();
        let Say::Own { first_rows, .. } = receive(&mut core).unwrap() else { panic!() };
        let Op::Add { table, values, .. } = &first_rows[0] else { panic!() };
        let of = |name: &str| values[name].as_str();
        assert_eq!((table.as_str(), of("Colour"), of("On"), of("Hours")), ("Device.Lamp.", "red", "true", "7,8"));
        for colour in ["red", "blue"] {
            let values = [("Device.Lamp.1.Colour".to_string(), Some(colour.to_string()))].into();
            send(&mut core, &Hear::Changed { values }).unwrap();
        }
        send(&mut core, &Hear::Rows { new: vec!["Device.Lamp.1.".into()], gone: Vec::new() }).unwrap();
        for _ in 0..2 {
            assert!(matches!(bus.hear().unwrap(), Word::Bus(Hear::Changed { .. })), "each by itself");
        }
        assert!(matches!(bus.hear().unwrap(), Word::Bus(Hear::Rows { .. })));
        assert!(bus.teller()(7) && matches!(bus.hear().unwrap(), Word::Own(7)));
        bus.commit(3, vec![Op::Delete { path: "Device.Lamp.1.".into() }]).unwrap();
        assert!(matches!(receive(&mut core).unwrap(), Say::Watch { .. }));
        assert!(matches!(receive(&mut core).unwrap(), Say::Commit { id: 3, .. }));
    }

    /// A manager that was started again hears once of everything that there is, and must not
    /// wait for the next change to do its work.
    #[test]
    fn what_was_there_at_the_start_is_a_change() {
        let (mut bus, mut core) = core();
        send(&mut core, &Hear::Known { defs: Vec::new() }).unwrap();
        let colour = [("Device.Lamp.2.Colour".to_string(), Some("red".to_string()))];
        send(&mut core, &Hear::Changed { values: colour.into() }).unwrap();
        bus.begin().unwrap();
        assert_eq!(Lamp::all(&bus.values).len(), 1);
        assert_eq!(bus.next(Duration::ZERO).unwrap(), Next::Changed);
        assert_eq!(bus.next(Duration::ZERO).unwrap(), Next::Quiet);
    }

    #[test]
    fn everything_that_happens_comes_in_order() {
        let (mut bus, mut core) = core();
        assert_eq!(bus.next(Duration::ZERO).unwrap(), Next::Quiet);
        assert_eq!(bus.find("Device.Lamp.", "left").unwrap(), None);
        let one = |colour: &str| [("Device.Lamp.2.Colour".to_string(), Some(colour.to_string()))].into();
        send(&mut core, &Hear::Changed { values: one("red") }).unwrap();
        send(
            &mut core,
            &Hear::Place { table: "Device.Lamp.".into(), place: "left".into(), row: "Device.Lamp.2.".into() },
        )
        .unwrap();
        assert_eq!(bus.next(Duration::from_secs(5)).unwrap(), Next::Changed);
        assert_eq!(bus.find("Device.Lamp.", "left").unwrap().as_deref(), Some("Device.Lamp.2."));
        send(&mut core, &Hear::Check { id: 3, values: one("blue") }).unwrap();
        let Next::Check(3, wanted) = bus.next(Duration::from_secs(5)).unwrap() else { panic!() };
        assert_eq!((&*Lamp::all(&wanted)[0].1.Colour, &*Lamp::all(&bus.values)[0].1.Colour), ("blue", "red"));
        let tell = bus.teller();
        assert!(tell(9) && tell(8));
        assert_eq!(bus.next(Duration::from_secs(5)).unwrap(), Next::Own(9));
        send(&mut core, &Hear::Check { id: 4, values: one("blue") }).unwrap();
        assert_eq!(bus.moment().unwrap(), (false, vec![8]));
        assert!(matches!(bus.next(Duration::from_secs(5)).unwrap(), Next::Check(4, _)));
    }

    #[test]
    fn runtime_state_is_captured_before_begin_and_deduped() {
        let (mut bus, mut core) = core();
        send(&mut core, &Hear::Remembered { value: "a=1\n".into() }).unwrap();
        send(&mut core, &Hear::Known { defs: Vec::new() }).unwrap();
        send(&mut core, &Hear::Changed { values: BTreeMap::new() }).unwrap();
        bus.begin().unwrap();
        assert_eq!(bus.remembered(), "a=1\n");
        bus.remember("a=1\n").unwrap();
        core.set_read_timeout(Some(Duration::from_millis(50))).unwrap();
        assert!(receive::<Say>(&mut core).is_err(), "unchanged value must send nothing");
        bus.remember("a=2\n").unwrap();
        assert_eq!(receive::<Say>(&mut core).unwrap(), Say::Remember { value: "a=2\n".into() });
        assert_eq!(bus.remembered(), "a=2\n");
    }
}
