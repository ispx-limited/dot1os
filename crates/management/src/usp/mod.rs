//! The USP manager: lets controllers manage the gateway over USP (TR-369).
//!
//! It holds no special right. It sees the model over the bus and changes it by
//! commits, as any other way in does. There can be several controllers at once, each behind brokers of its own, and a broker
//! is a connection here (`mqtt`). Who is on which is worked out in `group`, and what a controller is answered in `agent`.

mod agent;
pub mod broker;
mod broker_service;
mod bulkdata;
mod group;
pub mod local;
mod model;
mod mqtt;
pub use dot1os_usp::{pb, uds};
mod roles;

use agent::Running;
use dot1os_sdk::{
    Bus, Def, Gather, Hear, Link, List, Number, Object, Op, Secret, Text, Time, Word, choice, command, event, object,
    sync_command, tables,
};
use dot1os_tls::{Authorities, Papers};
use group::{Group, Wanted, Work};
use model::SUBSCRIPTIONS;
pub use mqtt::address;
use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::mpsc::{Sender, SyncSender, channel};
use std::thread;
use std::time::Duration;

const CLIENTS: &str = "Device.MQTT.Client.";
const CONTROLLERS: &str = "Device.LocalAgent.Controller.";
const AGENT_MTPS: &str = "Device.LocalAgent.MTP.";
const ROLES: &str = "Device.LocalAgent.ControllerTrust.Role.";
const BOOTS: &str = "usp.Controller.";
const CHANGE_UNDONE: &str = "Device.LocalAgent.X_ISPX-CO_ChangeUndone!";
pub(crate) const VALIDATE: &str = "Device.LocalAgent.X_ISPX-CO_Validate()";
pub(crate) const REPLAY_EVENTS: &str = "Device.LocalAgent.X_ISPX-CO_ReplayEvents()";
pub(crate) const FACTORY_RESET: &str = "Device.FactoryReset()";
pub(crate) const RESET_SUBSCRIBER: &str = "Device.X_ISPX-CO_ResetSubscriberSettings()";
/// How long a change has to do its harm, before an answer of the controller proves anything.
const HARM: Duration = Duration::from_secs(3);
/// How long the controller has to answer before it is tried in another way.
const ASK_EVERY: Duration = Duration::from_secs(8);
const REQUESTS: &str = "Device.LocalAgent.Request.";

/// A connection to a broker, or the tries to have one.
struct Line {
    /// Its number, by which its events are known. One that is made anew has another.
    number: u32,
    settings: mqtt::Settings,
    queue: Option<SyncSender<mqtt::Letter>>,
    /// Without this end its thread stops.
    network: Sender<()>,
    /// Whether it could not be reached the last time.
    failed: bool,
}

/// An event of the connection with this number.
type Told = (u32, mqtt::Event);

struct Usp {
    bus: Bus<Told>,
    group: Group,
    lines: BTreeMap<String, Line>,
    last_line: u32,
    papers: Papers,
    /// Which system this is, by when it was made. Nothing once it is saved that a controller heard of it.
    system: String,
    /// The change that has to be proven.
    latest: Arc<Mutex<u64>>,
    /// Periodic `Device.BulkData.` scheduler and retained report buffer.
    bulkdata: bulkdata::Scheduler,
    /// Last published `Device.BulkData.Enable` state so status stays current.
    bulkdata_enabled: Option<bool>,
}

pub fn run() -> io::Result<()> {
    let file = |name: &str| std::env::var(name).ok().filter(|file| !file.is_empty()).map(PathBuf::from);
    // The names of the brokers are the provider's, so the public ones may vouch for them.
    let authorities = file("DOT1OS_USP_AUTHORITY").map_or(Authorities::Public, Authorities::File);
    let papers = Papers { authorities, own: file("DOT1OS_USP_CERTIFICATE") };

    let first = vec![boot_subscription().row(SUBSCRIPTIONS)];
    let mut bus = Bus::relay(defs(), first, &["Device.", "usp."])?;
    // Nobody waits for what an earlier life of this manager asked.
    bus.gone(REQUESTS)?;
    let (mut group, lines, latest) = (Group::default(), BTreeMap::new(), Arc::new(Mutex::new(0)));
    group.bulkdata_limits = bulkdata::Limits::from_env();
    let system = std::env::var("DOT1OS_BUILT").unwrap_or_default();
    let mut usp = Usp {
        bus,
        group,
        lines,
        last_line: 0,
        papers,
        system,
        latest,
        bulkdata: bulkdata::Scheduler::default(),
        bulkdata_enabled: None,
    };
    let tick_tell = usp.bus.teller();
    thread::spawn(move || {
        loop {
            thread::sleep(Duration::from_secs(1));
            if !tick_tell((0, mqtt::Event::BulkDataTick)) {
                break;
            }
        }
    });
    // Whether controllers or brokers are others than those that we are connected to.
    let mut is_late = false;
    loop {
        // The bus says a lot at the start, and hardly any of it is about the links.
        let word = usp.bus.hear()?;
        let is_link = matches!(word, Word::Own(_));
        let is_answer = matches!(word, Word::Bus(Hear::Committed { .. }));
        let (work, mut is_other) = match word {
            Word::Bus(hear) => usp.heard(hear),
            Word::Own((number, event)) => usp.told(number, event),
        };
        // Our name comes from the device manager, whenever it has started.
        if usp.group.endpoint.is_empty()
            && let Some(endpoint) = endpoint(&usp.group.model.values)
        {
            usp.bus.say("Device.LocalAgent.", &LocalAgent { EndpointID: endpoint.as_str().into() })?;
            usp.group.endpoint = endpoint;
            let known = Known::read(&usp.group.model.values, "usp.").System.0;
            usp.group.is_updated = !known.is_empty() && !usp.system.is_empty() && known != usp.system;
            is_other = true;
        }
        usp.work(work)?;
        usp.sync_bulkdata()?;
        if is_other {
            // What somebody may do counts at once.
            usp.group.permit();
            is_late = true;
        }
        // A change is heard before it is known whose it was. Whoever made it is told over the connection that it was
        // made over, which may be gone after that.
        let is_moving = is_late && (is_answer || !usp.group.is_asking());
        if is_moving {
            is_late = false;
            usp.group.configure();
            usp.connect();
        }
        if is_moving || is_link {
            usp.say()?;
        }
    }
}

impl Usp {
    fn heard(&mut self, hear: Hear) -> (Work, bool) {
        if let Hear::Remembered { value } = &hear {
            if let Ok(saved) = serde_json::from_str::<BTreeMap<String, String>>(value) {
                for (row, owner) in saved {
                    self.group.profile_owners.entry(row).or_insert(owner);
                }
                self.group.owners_dirty = true;
            }
            return (Work::default(), false);
        }
        if let Hear::Check { id, values } = &hear {
            let wrong = bulkdata::validate_changes(&self.group.model, values, self.group.bulkdata_limits)
                .err()
                .map(|why| (bulkdata::ROOT.into(), why));
            let _ = self.bus.answer(*id, wrong);
            return (Work::default(), false);
        }
        if let Hear::Prove { id } = &hear {
            // A thread of its own, which ends once the change is proven or is another one.
            let id = *id;
            *self.latest.lock().unwrap_or_else(|e| e.into_inner()) = id;
            let (tell, latest) = (self.bus.teller(), self.latest.clone());
            thread::spawn(move || {
                thread::sleep(HARM);
                while *latest.lock().unwrap_or_else(|e| e.into_inner()) == id && tell((0, mqtt::Event::Time(id))) {
                    thread::sleep(ASK_EVERY);
                }
            });
        }
        if let Hear::Changed { values } = &hear
            && values.iter().any(|(path, value)| is_worth_a_try(path, value.as_deref()))
        {
            self.try_now();
        }
        self.group.hear(hear)
    }

    /// Whoever waits for the next try has it now.
    fn try_now(&self) {
        for line in self.lines.values().filter(|line| line.queue.is_none()) {
            let _ = line.network.send(());
        }
    }

    fn told(&mut self, number: u32, event: mqtt::Event) -> (Work, bool) {
        if matches!(event, mqtt::Event::BulkDataTick) {
            self.tick_bulkdata();
            return (Work::default(), false);
        }
        if let mqtt::Event::Time(id) = event {
            self.try_now();
            return (self.group.time_for_proof(id), false);
        }
        // One that is no longer there. Its thread ends, because nobody has the other end of what it sent.
        let Some((broker, line)) = self.lines.iter_mut().find(|(_, line)| line.number == number) else {
            return (Work::default(), false);
        };
        match event {
            mqtt::Event::Up(queue) => {
                (line.queue, line.failed) = (Some(queue), false);
                (self.group.up(broker), false)
            }
            mqtt::Event::Record(bytes) => (self.group.record(broker, &bytes), false),
            mqtt::Event::Down | mqtt::Event::Time(_) | mqtt::Event::BulkDataTick => {
                (line.queue, line.failed) = (None, true);
                self.group.down(broker);
                (Work::default(), true)
            }
        }
    }

    fn work(&mut self, work: Work) -> io::Result<()> {
        if let Some(id) = work.proved {
            *self.latest.lock().unwrap_or_else(|e| e.into_inner()) = 0;
            self.bus.proved(id)?;
        }
        for (id, ops, layer) in work.commits {
            self.bus.commit_in_layer(id, ops, layer)?;
        }
        for (id, prefix, msg_type, body) in work.proxies {
            self.bus.proxy(id, prefix, msg_type, body)?;
        }
        for (id, Running { command, key, values, .. }, originator) in work.runs {
            let request = Request {
                Alias: format!("cpe-{id}").as_str().into(),
                Originator: originator.as_str().into(),
                Command: command.as_str().into(),
                CommandKey: key.as_str().into(),
                Status: Progress::Active,
            };
            let row = format!("{REQUESTS}{id}.");
            self.bus.say(&row, &request)?;
            // The answer names this row, and whoever reads it at once has to find it.
            self.group.model.put(&row, &request);
            self.bus.run(id, command, values)?;
        }
        for (id, Running { command, key, .. }, ops, layer, originator) in work.validations {
            let request = Request {
                Alias: format!("cpe-{id}").as_str().into(),
                Originator: originator.as_str().into(),
                Command: command.as_str().into(),
                CommandKey: key.as_str().into(),
                Status: Progress::Active,
            };
            let row = format!("{REQUESTS}{id}.");
            self.bus.say(&row, &request)?;
            self.group.model.put(&row, &request);
            self.bus.validate_in_layer(id, ops, layer)?;
        }
        for (id, Running { command, key, .. }, since, until, originator) in work.replays {
            let request = Request {
                Alias: format!("cpe-{id}").as_str().into(),
                Originator: originator.as_str().into(),
                Command: command.as_str().into(),
                CommandKey: key.as_str().into(),
                Status: Progress::Active,
            };
            let row = format!("{REQUESTS}{id}.");
            self.bus.say(&row, &request)?;
            self.group.model.put(&row, &request);
            self.bus.replay(id, since, until)?;
        }
        for id in work.done {
            let row = format!("{REQUESTS}{id}.");
            self.bus.gone(&row)?;
            self.group.model.take(&row);
        }
        for (broker, topic, record) in work.letters {
            let queue = self.lines.get(&broker).and_then(|line| line.queue.as_ref());
            if queue.is_some_and(|queue| queue.try_send((topic, record)).is_err()) {
                eprintln!("usp: the broker is not keeping up, a message was dropped");
            }
        }
        for broker in work.hang_up {
            // The connection ends with this, and a new one is made.
            if let Some(line) = self.lines.get_mut(&broker) {
                line.queue = None;
            }
        }
        Ok(())
    }

    /// Makes the connections that are wanted, and ends the others.
    fn connect(&mut self) {
        let wanted = self.group.wanted().into_iter();
        let wanted = wanted.map(|(broker, wanted)| (broker, (wanted.wait, self.settings(wanted))));
        let wanted = wanted.gather::<BTreeMap<_, _>>();
        self.lines.retain(|broker, line| wanted.get(broker).is_some_and(|(_, settings)| *settings == line.settings));
        for (broker, (wait, settings)) in wanted {
            if self.lines.contains_key(&broker) {
                continue;
            }
            self.last_line += 1;
            let (number, tell) = (self.last_line, self.bus.teller());
            let (network, wake) = channel();
            let line = Line { number, settings: settings.clone(), queue: None, network, failed: false };
            self.lines.insert(broker, line);
            thread::spawn(move || mqtt::run(settings, wait, move |event| tell((number, event)), wake));
        }
    }

    fn settings(&self, wanted: Wanted) -> mqtt::Settings {
        let Wanted { client, password, response_topic, .. } = wanted;
        let or_our_name = |text: &str| if text.is_empty() { self.group.endpoint.clone() } else { text.into() };
        let name = client.BrokerAddress.trim_matches(['[', ']']);
        let name = if name.contains(':') { format!("[{name}]") } else { name.into() };
        let inbox = if response_topic.is_empty() {
            format!("usp/v1/agent/{}/#", self.group.endpoint)
        } else {
            format!("{}/#", response_topic.trim_end_matches('/'))
        };
        mqtt::Settings {
            broker: format!("{name}:{}", client.BrokerPort.0),
            papers: (client.TransportProtocol == Transport::Tls).then(|| self.papers.clone()),
            client: or_our_name(&client.ClientID),
            username: or_our_name(&client.Username),
            password,
            inbox,
        }
    }

    fn say(&mut self) -> io::Result<()> {
        if self.group.heard {
            self.bus.say("usp.", &Heard { ControllerHeard: true })?;
            let system = std::mem::take(&mut self.system);
            if !system.is_empty() && Known::read(&self.group.model.values, "usp.").System.0 != system {
                // Nobody asked for it, so nobody waits for an answer to this number.
                self.bus.commit(0, vec![Op::Set { path: "usp.System".into(), value: system }])?;
            }
        }
        for (row, boot) in self.group.boots() {
            self.bus.say(&row, &boot)?;
        }
        let bus = &mut self.bus;
        reconcile_client_statuses(&mut self.group.model, &self.lines, |row, now| match now {
            Some(now) => bus.say(row, now),
            None => bus.gone(row),
        })?;
        reconcile_mtp_statuses(&mut self.group.model, &self.lines, |row, state| match state {
            Some(state) => bus.say(row, state),
            None => bus.gone(row),
        })?;
        Ok(())
    }

    fn sync_bulkdata(&mut self) -> io::Result<()> {
        let enabled = bulkdata::BulkDataConfig::read(&self.group.model.values, bulkdata::ROOT).Enable;
        if self.bulkdata_enabled != Some(enabled) {
            self.bulkdata_enabled = Some(enabled);
            let status = bulkdata::status_object(enabled, self.group.bulkdata_limits);
            self.bus.say(bulkdata::ROOT, &status)?;
            self.group.model.put(bulkdata::ROOT, &status);
        }
        if self.group.owners_dirty {
            self.group.owners_dirty = false;
            if let Ok(encoded) = serde_json::to_string(&self.group.profile_owners) {
                self.bus.remember(encoded)?;
            }
            for (row, owner) in &self.group.profile_owners {
                if self.group.model.values.keys().any(|k| k.starts_with(row.as_str())) {
                    let now = bulkdata::BulkDataProfileNow { Controller: owner.as_str().into() };
                    self.bus.say(row, &now)?;
                    self.group.model.put(row, &now);
                }
            }
        }
        Ok(())
    }

    fn tick_bulkdata(&mut self) {
        let wall_secs = dot1os_clock::read().as_secs();
        let wall_synced = self.group.model.values.get("Device.Time.Status").map(String::as_str) == Some("Synchronized");
        let clock = bulkdata::TickClock { now: std::time::Instant::now(), wall_secs, wall_synced };
        let due = {
            let group = &self.group;
            self.bulkdata.take_due(
                &group.model,
                group.bulkdata_limits,
                &group.profile_owners,
                |controller| group.permit_for(controller),
                clock,
            )
        };
        for item in due {
            let work = self.group.push_bulkdata(&item.profile_row, &item.controller_row, &item.payload);
            let mut delivered = false;
            for (broker, topic, record) in work.letters {
                if let Some(queue) = self.lines.get(&broker).and_then(|line| line.queue.as_ref())
                    && queue.try_send((topic, record)).is_ok()
                {
                    delivered = true;
                }
            }
            if !delivered {
                self.bulkdata.retain_failed(&item.profile_row, item.entries, item.retain_limit);
            }
        }
    }
}

fn reconcile_client_statuses(
    model: &mut model::Model,
    lines: &BTreeMap<String, Line>,
    mut emit: impl FnMut(&str, Option<&ClientNow>) -> io::Result<()>,
) -> io::Result<()> {
    for (row, client) in Client::all(&model.values) {
        if !Client::has_fields(&model.values, &row) {
            emit(&row, None)?;
            model.take(&row);
            continue;
        }
        let line = lines.get(&row);
        let status = match line {
            _ if client.Enable && client.BrokerAddress.is_empty() => ClientStatus::Misconfigured,
            None => ClientStatus::Disabled,
            Some(line) if line.queue.is_some() => ClientStatus::Connected,
            Some(line) if line.failed => ClientStatus::Unreachable,
            Some(_) => ClientStatus::Connecting,
        };
        publish_client_status(model, &row, status, |now| emit(&row, Some(now)))?;
    }
    Ok(())
}

fn reconcile_mtp_statuses(
    model: &mut model::Model,
    lines: &BTreeMap<String, Line>,
    mut emit: impl FnMut(&str, Option<&AgentMtpState>) -> io::Result<()>,
) -> io::Result<()> {
    for (row, mtp) in AgentMtp::all(&model.values) {
        if !AgentMtp::has_fields(&model.values, &row) {
            emit(&row, None)?;
            model.take(&row);
            continue;
        }
        let status = if !mtp.Enable {
            AgentMtpStatus::Down
        } else if mtp.Protocol == Protocol::UDS {
            AgentMtpStatus::Up
        } else {
            let mqtt = AgentMtpMqtt::read(&model.values, &format!("{row}MQTT."));
            match mqtt.Reference.0 {
                None => AgentMtpStatus::Error,
                Some(client_row) => match lines.get(&client_row) {
                    Some(line) if line.queue.is_some() => AgentMtpStatus::Up,
                    Some(line) if line.failed => AgentMtpStatus::Error,
                    _ => AgentMtpStatus::Down,
                },
            }
        };
        emit(&row, Some(&AgentMtpState { Status: status }))?;
    }
    Ok(())
}

fn publish_client_status(
    model: &mut model::Model,
    row: &str,
    status: ClientStatus,
    emit: impl FnOnce(&ClientNow) -> io::Result<()>,
) -> io::Result<()> {
    let now = ClientNow { Status: status };
    emit(&now)?;
    // Keep the local mirror current so a Get right after Boot! sees the new status immediately.
    model.put(row, &now);
    Ok(())
}

/// An address that came, or the time, without which a certificate may look as if it began later.
fn is_worth_a_try(path: &str, value: Option<&str>) -> bool {
    path.ends_with(".IPAddress") && value > Some("") || path == "Device.Time.Status" && value == Some("Synchronized")
}

fn endpoint(values: &BTreeMap<String, String>) -> Option<String> {
    let oui = values.get("Device.DeviceInfo.ManufacturerOUI")?;
    let serial = values.get("Device.DeviceInfo.SerialNumber")?;
    Some(format!("os::{oui}-{serial}"))
}

object! {
    /// For the gateway itself. No controller can see it.
    pub status struct Heard in "usp." { ControllerHeard: bool }
}
object! {
    /// The system of the last start that a controller heard of, by when it was made. It is kept over a restart.
    pub config struct Known in "usp." { System: Text<32> = "" }
}
object! {
    /// The bus keeps it, so that a restart of this manager alone is not told as one of the gateway.
    pub status struct Boot in "usp.Controller.{i}." by EndpointID { EndpointID: Text<256>, BootSaid: bool }
}
object! {
    pub status struct LocalAgent in "Device.LocalAgent." { EndpointID: Text<64> }
}
tables!(
    /// Brokers.
    Clients = "Device.MQTT.Client."
);
choice!(Transport { Tcp = "TCP/IP", Tls = "TLS" });
object! {
    /// A broker. Without a name of its own the gateway is known there by its endpoint, for both `ClientID` and `Username`.
    pub config struct Client in "Device.MQTT.Client.{i}." by Alias {
        Enable: bool = "true",
        Alias: Text<64> = "",
        BrokerAddress: Text<256> = "",
        BrokerPort: Number<1, 65535> = "1883",
        TransportProtocol: Transport = "TCP/IP",
        ClientID: Text<256> = "",
        Username: Text<256> = "",
        Password: Secret<256> = "",
    }
}
choice!(
    /// One that nobody is on now, such as a second one while the first is there, is `Disabled`.
    ClientStatus {
        Disabled,
        Connecting,
        Connected,
        Misconfigured = "Error_Misconfigured",
        Unreachable = "Error_BrokerUnreachable",
    }
);
object! {
    pub status struct ClientNow in "Device.MQTT.Client.{i}." { Status: ClientStatus }
}
object! {
    pub config struct Controller in "Device.LocalAgent.Controller.{i}." by Alias, EndpointID {
        Enable: bool = "true",
        Alias: Text<64> = "",
        EndpointID: Text<256> = "",
        /// What it may do is what any of these allow. Without one it may do nothing.
        AssignedRole: List<Link<Roles>, 8> = "",
    }
}
tables!(
    /// What somebody may do.
    Roles = "Device.LocalAgent.ControllerTrust.Role."
);
choice!(
    /// Configuration layer for writes made under this role (decision 0042).
    RoleLayer { Auto, Provider, Subscriber }
);
object! {
    pub config struct Role in "Device.LocalAgent.ControllerTrust.Role.{i}." by Alias, Name {
        Enable: bool = "false",
        Alias: Text<64> = "",
        Name: Text<64> = "",
        InspectsHome as "X_ISPX-CO_InspectsHome": bool = "false",
        Layer as "X_ISPX-CO_Layer": RoleLayer = "Auto",
    }
}
object! {
    /// The rights are `rwxn`: to read, to write, to execute and to be told, with `-` for each that is not there. They are for
    /// parameters, for objects, for the rows of a table, and for commands and events. Among those of a role that are about
    /// a path the one with the highest `Order` counts.
    pub config struct Permission in "Device.LocalAgent.ControllerTrust.Role.{i}.Permission.{i}." by Alias, Order {
        Enable: bool = "false",
        Alias: Text<64> = "",
        Order: u32 = "0",
        /// Each is an object, a row or a parameter, with `*` for any row, and with all that is below it.
        Targets: List<Text<256>, 32> = "",
        Param: Text<4> = "----",
        Obj: Text<4> = "----",
        InstantiatedObj: Text<4> = "----",
        CommandEvent: Text<4> = "----",
    }
}
choice!(Protocol { MQTT, UDS });
object! {
    /// A way to the controller. The first that works is used, in the order of the rows.
    pub config struct Mtp in "Device.LocalAgent.Controller.{i}.MTP.{i}." by Alias, Protocol {
        Enable: bool = "true",
        Alias: Text<64> = "",
        Protocol: Protocol = "MQTT",
    }
}
tables!(
    /// Agent MTP instances.
    AgentMtps = "Device.LocalAgent.MTP."
);
choice!(AgentMtpStatus { Up, Down, Error });
object! {
    pub config struct AgentMtp in "Device.LocalAgent.MTP.{i}." by Alias, Protocol {
        Enable: bool = "false",
        Alias: Text<64> = "",
        Protocol: Protocol = "MQTT",
    }
}
object! {
    pub status struct AgentMtpState in "Device.LocalAgent.MTP.{i}." {
        Status: AgentMtpStatus,
    }
}
object! {
    pub config struct AgentMtpMqtt in "Device.LocalAgent.MTP.{i}.MQTT." {
        Reference: Link<Clients> = "",
        ResponseTopicConfigured: Text<256> = "",
    }
}
object! {
    pub config struct MtpMqtt in "Device.LocalAgent.Controller.{i}.MTP.{i}.MQTT." {
        /// Standard TR-181 reference to the `Device.LocalAgent.MTP.{i}.` row used by this controller.
        AgentMTPReference: Link<AgentMtps> = "",
        /// Deprecated TR-181 alias kept for compatibility when `AgentMTPReference` is empty.
        Reference: Link<Clients> = "",
        /// Where the controller listens. Without one it is `usp/v1/controller/` and the endpoint of the gateway.
        Topic: Text<256> = "",
    }
}
object! {
    pub config struct Subscription in "Device.LocalAgent.Subscription.{i}." by Alias, Recipient, ID {
        Alias: Text<64> = "",
        Enable: bool = "false",
        ID: Text<64> = "",
        NotifExpiration: u32 = "0",
        NotifType: Text<32> = "",
        NotifRetry: bool = "false",
        Persistent: bool = "false",
        Recipient: Text<256> = "Device.LocalAgent.Controller.1",
        ReferenceList: Text<16384> = "",
        TimeToLive: u32 = "0",
    }
}

choice!(Progress { Requested, Active, Success, Error });
object! {
    /// A command that is being done. It is gone afterwards.
    pub status struct Request in "Device.LocalAgent.Request.{i}." by Alias {
        Alias: Text<64>,
        Originator: Text<256>,
        Command: Text<256>,
        CommandKey: Text<256>,
        Status: Progress,
    }
}

object! {
    /// What was changed and is as before, because the controller could not be reached with it.
    pub status struct Undone in "" { Paths: Text<65536> }
}

object! {
    pub status struct ValidateInput in "" {
        Operations: Text<65536>,
    }
}

object! {
    pub status struct ValidateOutput in "" {
        Valid: bool,
        Managers: Text<1024>,
        ReachabilityTrial: bool,
    }
}

object! {
    pub status struct ValidateRefusal in "Refusals.{i}." {
        Op: u32,
        Path: Text<256>,
        Reason: Text<64>,
        Why: Text<256>,
    }
}

object! {
    pub status struct ReplayInput in "" {
        Since: Text<32>,
        Until: Text<32>,
        ReferenceList: Text<16384>,
    }
}

object! {
    pub status struct ReplayOutput in "" {
        BufferStart: Time,
        EventCount: u32,
        Truncated: bool,
        Events: Text<65536>,
    }
}

object! {
    /// Whether the root-only local TR-369 Unix domain socket is open (decision 0045).
    pub config struct LocalCli in "Device.LocalAgent." {
        Enable as "X_ISPX-CO_LocalCLIEnable": bool = "false",
    }
}

/// The parameters this manager answers for.
pub fn defs() -> Vec<Def> {
    [
        Heard::defs(),
        Boot::defs(),
        Known::defs(),
        LocalAgent::defs(),
        LocalCli::defs(),
        Client::defs(),
        ClientNow::defs(),
        Controller::defs(),
        Role::defs(),
        Permission::defs(),
        AgentMtp::defs(),
        AgentMtpState::defs(),
        AgentMtpMqtt::defs(),
        Mtp::defs(),
        MtpMqtt::defs(),
        Subscription::defs(),
        Request::defs(),
        bulkdata::defs(),
        vec![
            event(CHANGE_UNDONE, &[Undone::FIELDS]),
            command(VALIDATE, &ValidateInput::defs(), &[ValidateOutput::defs(), ValidateRefusal::defs()].concat()),
            command(REPLAY_EVENTS, &ReplayInput::defs(), &ReplayOutput::defs()),
            sync_command(FACTORY_RESET, &[], &[]),
            sync_command(RESET_SUBSCRIBER, &[], &[]),
        ],
    ]
    .concat()
}

/// A new gateway says that it started, so a controller can find it.
fn boot_subscription() -> Subscription {
    Subscription {
        ID: "default-boot".into(),
        NotifType: "Event".into(),
        ReferenceList: "Device.Boot!".into(),
        Enable: true,
        ..Subscription::first()
    }
}

/// Runs `check` on many short runs of random bytes. The same ones each time,
/// so a failure can be repeated.
#[cfg(test)]
fn noise(rounds: u32, mut check: impl FnMut(&[u8])) {
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for _ in 0..rounds {
        let length = (next() % 48) as usize;
        let bytes = (0..length).map(|_| next() as u8).collect::<Vec<_>>();
        check(&bytes);
    }
}

/// What a broker sends, for `make fuzz`.
#[cfg(fuzzing)]
pub fn fuzz_mqtt(bytes: &[u8]) {
    mqtt::fuzz(bytes);
}

/// What a controller asks, for `make fuzz`, by an agent that knows the data model and has two
/// subscriptions. The bytes are a message, in a record that is for us.
#[cfg(fuzzing)]
pub fn fuzz_message(bytes: &[u8]) {
    let mut agent = agent::Agent::new("os::gateway".into(), "self::acs".into(), format!("{CONTROLLERS}1."));
    // Half of them may do everything, and the others nothing.
    if bytes.len() % 2 == 0 {
        agent.permit = roles::Permit::full();
    }
    agent.model.learn(defs());
    for row in 1..=2 {
        let dot1os_sdk::Op::Add { values, .. } = boot_subscription().row(SUBSCRIPTIONS) else { return };
        agent
            .model
            .values
            .extend(values.into_iter().map(|(name, value)| (format!("{SUBSCRIPTIONS}{row}.{name}"), value)));
    }
    agent.link_up();
    let mut record = pb::Writer::default();
    record.str(2, "os::gateway").str(3, "self::acs").msg(7, |w| {
        w.bytes(2, bytes);
    });
    let out = agent.record(&record.buf);
    // The core refuses a commit, or takes it.
    for (id, ops) in out.commits {
        let refusal = dot1os_bus::Refusal {
            op: 0,
            path: "Device.".into(),
            reason: dot1os_bus::Reason::BadValue,
            why: String::new(),
        };
        let paths = ops.iter().map(|_| format!("{SUBSCRIPTIONS}1.ID")).collect();
        agent.heard(&Hear::Committed { id, result: if id % 2 == 0 { Err(refusal) } else { Ok(paths) } });
    }
    agent.record(bytes);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publish_client_status_updates_local_mirror() {
        let mut model = model::Model::default();
        model.learn(defs());
        let row = "Device.MQTT.Client.2.";
        let mut seen = None;
        publish_client_status(&mut model, row, ClientStatus::Connecting, |now| {
            seen = Some(now.Status);
            Ok(())
        })
        .unwrap();
        assert_eq!(seen, Some(ClientStatus::Connecting));
        assert_eq!(model.values.get("Device.MQTT.Client.2.Status").map(String::as_str), Some("Connecting"));

        publish_client_status(&mut model, row, ClientStatus::Connected, |_| Ok(())).unwrap();
        assert_eq!(model.values.get("Device.MQTT.Client.2.Status").map(String::as_str), Some("Connected"));
    }

    #[test]
    fn withdraws_deleted_mqtt_client_and_mtp_status_ghost_rows() {
        let mut model = model::Model::default();
        model.learn(defs());
        // Real MQTT client row 1 + status-only ghost row 2.
        model.values.insert("Device.MQTT.Client.1.Enable".into(), "true".into());
        model.values.insert("Device.MQTT.Client.1.BrokerAddress".into(), "192.0.2.1".into());
        model.values.insert("Device.MQTT.Client.2.Status".into(), "Connected".into());
        // Real MTP row 1 + status-only ghost row 2.
        model.values.insert("Device.LocalAgent.MTP.1.Enable".into(), "true".into());
        model.values.insert("Device.LocalAgent.MTP.1.Protocol".into(), "UDS".into());
        model.values.insert("Device.LocalAgent.MTP.2.Status".into(), "Up".into());

        let lines = BTreeMap::new();
        let mut client_events = Vec::new();
        reconcile_client_statuses(&mut model, &lines, |row, now| {
            client_events.push((row.to_string(), now.map(|n| n.Status)));
            Ok(())
        })
        .unwrap();
        assert_eq!(
            client_events,
            vec![
                ("Device.MQTT.Client.1.".to_string(), Some(ClientStatus::Disabled)),
                ("Device.MQTT.Client.2.".to_string(), None),
            ]
        );
        assert!(!model.values.contains_key("Device.MQTT.Client.2.Status"));

        let mut mtp_events = Vec::new();
        reconcile_mtp_statuses(&mut model, &lines, |row, state| {
            mtp_events.push((row.to_string(), state.map(|s| s.Status)));
            Ok(())
        })
        .unwrap();
        assert_eq!(
            mtp_events,
            vec![
                ("Device.LocalAgent.MTP.1.".to_string(), Some(AgentMtpStatus::Up)),
                ("Device.LocalAgent.MTP.2.".to_string(), None),
            ]
        );
        assert!(!model.values.contains_key("Device.LocalAgent.MTP.2.Status"));
    }
}
