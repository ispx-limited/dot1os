//! Several controllers, each with an agent of its own, over one model of the gateway. Each has brokers, in the order of its
//! rows, and is reached over one of them at a time. It is worked out here who is on which, and nothing is connected.

use super::agent::{Agent, Output, Running};
use super::model::Model;
use super::pb::{Value, fields, get};
use super::roles::{Of, Permit, Right};
use super::{AGENT_MTPS, AgentMtp, AgentMtpMqtt, BOOTS, Boot, CONTROLLERS, Client, Controller, Mtp, MtpMqtt};
use dot1os_bus::{Hear, Layer, Op};
use dot1os_sdk::{Gather, Object};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

/// The first wait after every broker of a controller was tried, and the longest.
const FIRST_WAIT: Duration = Duration::from_millis(30);
const LAST_WAIT: Duration = Duration::from_secs(30);
/// What a password is told as.
const HIDDEN: &str = "";

type ReplayJob = (u64, Running, Option<u64>, Option<u64>, String);

/// What has to be done after an event.
#[derive(Default)]
pub struct Work {
    /// The row of a broker, and what to publish there under which topic.
    pub letters: Vec<(String, String, Vec<u8>)>,
    pub commits: Vec<(u64, Vec<Op>, Layer)>,
    /// Live operations proxied to dynamic USP Services: (id, prefix, msg_type, hex_body).
    pub proxies: Vec<(u64, String, u64, String)>,
    /// With the endpoint of whoever asked.
    pub runs: Vec<(u64, Running, String)>,
    /// Dry-run validations to send to core, with the layer and endpoint of whoever asked.
    pub validations: Vec<(u64, Running, Vec<Op>, Layer, String)>,
    /// Event replay queries to send to core, with the endpoint of whoever asked.
    pub replays: Vec<ReplayJob>,
    pub done: Vec<u64>,
    pub proved: Option<u64>,
    /// Brokers whose connection is of no use, and has to be made again.
    pub hang_up: BTreeSet<String>,
}

struct Each {
    agent: Agent,
    topic: String,
    /// The rows of its brokers.
    brokers: Vec<String>,
    /// Optional configured response topic for each broker row.
    response_topics: BTreeMap<String, String>,
    at: usize,
    /// How often in a row a broker could not be reached.
    failures: u32,
    up: bool,
}

impl Each {
    fn broker(&self) -> Option<&String> {
        self.brokers.get(self.at)
    }

    /// The wait before the one it is at now. Each is tried once without any.
    fn wait(&self) -> Duration {
        match self.failures / self.brokers.len().max(1) as u32 {
            0 => Duration::ZERO,
            rounds => LAST_WAIT.min(FIRST_WAIT * 2u32.saturating_pow(rounds)),
        }
    }
}

#[derive(Default)]
pub struct Group {
    pub endpoint: String,
    pub model: Model,
    each: Vec<Each>,
    /// The row of the controller whose change was the last.
    maker: Option<String>,
    commits: u64,
    proxies: u64,
    runs: u64,
    /// The passwords of the brokers, which are not in the model, because controllers read that.
    secrets: BTreeMap<String, String>,
    /// Whether any controller has said something.
    pub heard: bool,
    /// Whether this start is the first one of another system than before.
    pub is_updated: bool,
    /// Whether somebody may change who may do what, now and before this was last another answer.
    is_managed: bool,
    was_managed: bool,
    /// Resource limits for `Device.BulkData.`.
    pub bulkdata_limits: super::bulkdata::Limits,
    /// Controller row owning each `Device.BulkData.Profile.{i}.` row.
    pub profile_owners: BTreeMap<String, String>,
    /// Whether `profile_owners` changed since it was last persisted.
    pub owners_dirty: bool,
}

/// A broker that has to be connected to.
#[derive(Debug, PartialEq)]
pub struct Wanted {
    pub client: Client,
    pub password: String,
    pub response_topic: String,
    pub wait: Duration,
}

impl Group {
    /// Lends the model and the numbers to one of them, and takes them back.
    fn with(&mut self, index: usize, work: &mut Work, act: impl FnOnce(&mut Agent) -> Output) {
        let each = &mut self.each[index];
        std::mem::swap(&mut self.model, &mut each.agent.model);
        each.agent.bulkdata_limits = self.bulkdata_limits;
        (each.agent.commits, each.agent.proxies, each.agent.runs) = (self.commits, self.proxies, self.runs);
        let out = act(&mut each.agent);
        (self.commits, self.proxies, self.runs) = (each.agent.commits, each.agent.proxies, each.agent.runs);
        std::mem::swap(&mut self.model, &mut each.agent.model);
        let controller = &each.agent.controller;
        let layer = super::roles::layer_of(&self.model.values, &each.agent.row);
        if let Some(broker) = each.broker() {
            let letter = |record| (broker.clone(), each.topic.clone(), record);
            work.letters.extend(out.records.into_iter().map(letter));
            work.hang_up.extend(out.hang_up.then(|| broker.clone()));
        }
        work.commits.extend(out.commits.into_iter().map(|(id, ops)| (id, ops, layer)));
        work.proxies.extend(out.proxies);
        work.runs.extend(out.runs.into_iter().map(|(number, run)| (number, run, controller.clone())));
        work.validations.extend(
            out.validations.into_iter().map(|(number, run, ops)| (number, run, ops, layer, controller.clone())),
        );
        work.replays.extend(
            out.replays.into_iter().map(|(number, run, since, until)| (number, run, since, until, controller.clone())),
        );
        work.done.extend(out.done);
        if out.proved.is_some() && !self.is_managed && self.was_managed {
            eprintln!("usp: with this change nobody may change the roles any more, so it is not kept");
        } else if let Some(id) = out.proved {
            self.was_managed = self.is_managed;
            self.maker = None;
            work.proved = Some(id);
            self.each.iter_mut().for_each(|each| each.agent.is_proven(id));
        }
    }

    fn with_all(&mut self, work: &mut Work, mut act: impl FnMut(&mut Agent) -> Output) {
        (0..self.each.len()).for_each(|index| self.with(index, work, &mut act));
    }

    /// Something from the bus. The second is whether controllers or brokers may be others now.
    pub fn hear(&mut self, mut hear: Hear) -> (Work, bool) {
        let mut work = Work::default();
        let mut is_other = false;
        match &mut hear {
            Hear::Known { defs } => self.model.learn(std::mem::take(defs)),
            Hear::Service { prefix, defs, creatable } => {
                self.model.learn_service(prefix.clone(), defs.clone(), creatable.clone());
                return (work, false);
            }
            Hear::ServiceGone { prefix } => {
                self.model.forget_service(prefix);
                return (work, false);
            }
            Hear::Changed { values } => {
                for (path, value) in values.iter_mut().filter(|(path, _)| path.starts_with(super::CLIENTS)) {
                    if path.ends_with(".Password") {
                        match value.replace(HIDDEN.into()) {
                            Some(secret) => drop(self.secrets.insert(path.clone(), secret)),
                            None => {
                                self.secrets.remove(path);
                                *value = None;
                            }
                        }
                    }
                }
                self.model.update(values);
                let before_owners = self.profile_owners.len();
                self.profile_owners.retain(|row, _| {
                    !values.keys().any(|p| p.starts_with(row.as_str()))
                        || self.model.values.keys().any(|p| p.starts_with(row.as_str()))
                });
                if self.profile_owners.len() != before_owners {
                    self.owners_dirty = true;
                }
                // How a broker is comes from here, and is heard again.
                let set = |path: &String| !path.ends_with(".Status") && !path.ends_with("NumberOfEntries");
                let about = |path: &String| {
                    [super::CLIENTS, CONTROLLERS, AGENT_MTPS, super::ROLES].iter().any(|table| path.starts_with(table))
                        && set(path)
                };
                is_other = values.keys().any(about);
            }
            Hear::Committed { id, result } => {
                if let Some(maker) = self.each.iter().find(|each| each.agent.asked_for(*id)).filter(|_| result.is_ok())
                {
                    let owner = maker.agent.row.trim_end_matches('.').to_string();
                    self.maker = Some(maker.agent.row.clone());
                    if let Ok(touched) = result {
                        for path in touched {
                            if super::bulkdata::is_profile_row(path)
                                && self.profile_owners.insert(path.clone(), owner.clone()).as_deref()
                                    != Some(owner.as_str())
                            {
                                self.owners_dirty = true;
                            }
                        }
                    }
                }
            }
            // Whoever made the change has to be reached with it. If nobody knows who it was, because this process was
            // started again since, it is whoever answers first.
            Hear::Prove { .. } => {
                if let Some(index) = self.each.iter().position(|each| Some(&each.agent.row) == self.maker.as_ref()) {
                    self.with(index, &mut work, |agent| agent.heard(&hear));
                    return (work, false);
                }
            }
            Hear::Ran { id, values, wrong } => {
                if let Some((index, run)) =
                    self.each.iter_mut().enumerate().find_map(|(i, each)| Some((i, each.agent.take_run(*id)?)))
                {
                    work.done.push(*id);
                    if run.is_sync() {
                        self.with(index, &mut work, |agent| agent.ran(&run, values, wrong.as_deref()));
                        return (work, false);
                    }
                    self.with_all(&mut work, |agent| agent.ran(&run, values, wrong.as_deref()));
                }
            }
            Hear::Validated { id, valid, managers, reachability_trial, refusals } => {
                if let Some((index, (run, op_map))) =
                    self.each.iter_mut().enumerate().find_map(|(i, each)| Some((i, each.agent.take_validation(*id)?)))
                {
                    work.done.push(*id);
                    self.with(index, &mut work, |agent| {
                        agent.validated(&run, &op_map, *valid, managers, *reachability_trial, refusals)
                    });
                }
                return (work, false);
            }
            Hear::Replayed { id, buffer_start, events } => {
                if let Some((index, (run, refs))) =
                    self.each.iter_mut().enumerate().find_map(|(i, each)| Some((i, each.agent.take_replay(*id)?)))
                {
                    work.done.push(*id);
                    self.with(index, &mut work, |agent| agent.replayed(&run, &refs, *buffer_start, events));
                }
                return (work, false);
            }
            _ => {}
        }
        self.with_all(&mut work, |agent| agent.heard(&hear));
        (work, is_other)
    }

    /// Reads from the model who the controllers are, and over which brokers each is reached. One that is there already
    /// goes on as it was.
    pub fn configure(&mut self) {
        let mut before = std::mem::take(&mut self.each);
        if self.endpoint.is_empty() {
            return;
        }
        let values = &self.model.values;
        for (row, controller) in Controller::all(values) {
            if !controller.Enable || controller.EndpointID.is_empty() {
                continue;
            }
            if self.each.iter().any(|each| each.agent.controller == *controller.EndpointID) {
                eprintln!("usp: {row} is the same controller as another row, and is left out");
                continue;
            }
            let (mut brokers, mut topic) = (Vec::new(), String::new());
            let mut response_topics = BTreeMap::new();
            let mut configured_reply_to = String::new();
            let mut has_uds = false;
            for (mtp, about) in Mtp::inside(values, &row).into_iter().filter(|(_, mtp)| mtp.Enable) {
                if about.Protocol == super::Protocol::UDS {
                    has_uds = true;
                    continue;
                }
                if about.Protocol != super::Protocol::MQTT {
                    continue;
                }
                let mqtt = MtpMqtt::read(values, &format!("{mtp}MQTT."));
                let (client_ref, resp_topic) = match mqtt.AgentMTPReference.0 {
                    Some(agent_mtp_row) => {
                        let agent_mtp = AgentMtp::read(values, &agent_mtp_row);
                        if !agent_mtp.Enable || agent_mtp.Protocol != super::Protocol::MQTT {
                            continue;
                        }
                        let agent_mqtt = AgentMtpMqtt::read(values, &format!("{agent_mtp_row}MQTT."));
                        (agent_mqtt.Reference.0, agent_mqtt.ResponseTopicConfigured.0)
                    }
                    None => (mqtt.Reference.0, String::new()),
                };
                let Some(client) = client_ref else {
                    continue;
                };
                let usable = Client::read(values, &client);
                if usable.Enable && !usable.BrokerAddress.is_empty() && !brokers.contains(&client) {
                    if !resp_topic.is_empty() {
                        response_topics.insert(client.clone(), resp_topic.clone());
                        if configured_reply_to.is_empty() {
                            configured_reply_to = resp_topic;
                        }
                    }
                    brokers.push(client);
                }
                if topic.is_empty() {
                    topic = mqtt.Topic.0;
                }
            }
            if has_uds && brokers.is_empty() {
                continue;
            }
            if topic.is_empty() {
                topic = format!("usp/v1/controller/{}", self.endpoint);
            }
            let reply_to = if configured_reply_to.is_empty() {
                format!("usp%2Fv1%2Fagent%2F{}", self.endpoint)
            } else {
                configured_reply_to.trim_end_matches('/').replace('/', "%2F")
            };
            let topic = format!("{topic}/reply-to={reply_to}");
            let same =
                before.iter().position(|each| each.agent.row == row && each.agent.controller == *controller.EndpointID);
            let each = match same.map(|index| before.swap_remove(index)) {
                Some(mut each) => {
                    let now = each.broker().and_then(|now| brokers.iter().position(|broker| broker == now));
                    if now.is_none() {
                        // The one it was on is no longer its.
                        (each.failures, each.up) = (0, false);
                        each.agent.link_down();
                    }
                    Each { topic, brokers, response_topics, at: now.unwrap_or(0), ..each }
                }
                None => {
                    let mut agent = Agent::new(self.endpoint.clone(), controller.EndpointID.0.clone(), row.clone());
                    let boot = Boot::read(values, &boot_row(&row));
                    agent.boot_said = boot.BootSaid && boot.EndpointID == controller.EndpointID;
                    agent.is_updated = self.is_updated;
                    agent.bulkdata_limits = self.bulkdata_limits;
                    Each { agent, topic, brokers, response_topics, at: 0, failures: 0, up: false }
                }
            };
            self.each.push(each);
        }
        self.permit();
    }

    /// Whether somebody waits to hear that a change was made.
    pub fn is_asking(&self) -> bool {
        self.each.iter().any(|each| each.agent.is_asking())
    }

    /// Reads from the model what each controller may do.
    pub fn permit(&mut self) {
        for each in &mut self.each {
            let permit = Permit::read(&self.model.values, &each.agent.row);
            if permit != each.agent.permit && permit.is_nothing() {
                eprintln!("usp: {} has no role that allows anything", each.agent.controller);
            }
            each.agent.permit = permit;
        }
        let roles = format!("{}{{i}}.Permission.{{i}}.Param", super::ROLES);
        let may = |each: &Each| each.broker().is_some() && each.agent.permit.may(Of::Param, Right::Write, &roles);
        let is_managed = self.each.iter().any(may);
        if is_managed != self.is_managed {
            self.was_managed = std::mem::replace(&mut self.is_managed, is_managed);
        }
    }

    /// The brokers that somebody is on now, or tries to be.
    pub fn wanted(&self) -> BTreeMap<String, Wanted> {
        let mut wanted = Vec::<(String, Wanted)>::new();
        for each in &self.each {
            let Some(broker) = each.broker() else { continue };
            let response_topic = each.response_topics.get(broker).cloned().unwrap_or_default();
            match wanted.iter_mut().find(|(row, _)| row == broker) {
                Some((_, wanted)) => {
                    wanted.wait = wanted.wait.min(each.wait());
                    if wanted.response_topic.is_empty() && !response_topic.is_empty() {
                        wanted.response_topic = response_topic;
                    }
                }
                None => {
                    let client = Client::read(&self.model.values, broker);
                    let password = self.secrets.get(&format!("{broker}Password")).cloned().unwrap_or_default();
                    wanted.push((broker.clone(), Wanted { client, password, response_topic, wait: each.wait() }));
                }
            }
        }
        wanted.into_iter().gather()
    }

    pub fn up(&mut self, broker: &str) -> Work {
        let mut work = Work::default();
        for index in 0..self.each.len() {
            if self.each[index].broker().is_some_and(|one| one == broker) {
                (self.each[index].up, self.each[index].failures) = (true, 0);
                self.with(index, &mut work, Agent::link_up);
            }
        }
        work
    }

    /// It could not be reached, or is no longer. Whoever has another one goes there. After one that worked, that is the
    /// first again.
    pub fn down(&mut self, broker: &str) {
        for each in self.each.iter_mut().filter(|each| each.broker().is_some_and(|one| one == broker)) {
            each.agent.link_down();
            if std::mem::take(&mut each.up) {
                (each.at, each.failures) = (0, 0);
            } else {
                each.failures = each.failures.saturating_add(1);
                each.at = (each.at + 1) % each.brokers.len().max(1);
            }
        }
    }

    /// Something came from a broker. It counts only for a controller that is on this one, so that a broker of
    /// one cannot speak for another.
    pub fn record(&mut self, broker: &str, bytes: &[u8]) -> Work {
        let mut work = Work::default();
        let Ok(record) = fields(bytes) else { return work };
        let from = get(&record, 3).map_or("", Value::str);
        let is_it = |each: &Each| each.agent.controller == from && each.broker().is_some_and(|one| one == broker);
        match self.each.iter().position(is_it) {
            Some(index) => {
                self.heard = true;
                self.with(index, &mut work, |agent| agent.record(bytes));
            }
            None => eprintln!("usp: dropped a record from {from:?}, who is no controller on this broker"),
        }
        work
    }

    /// Some time went by since a change that has to be proven.
    pub fn time_for_proof(&mut self, id: u64) -> Work {
        let mut work = Work::default();
        self.with_all(&mut work, |agent| agent.time_for_proof(id).unwrap_or_default());
        work
    }

    /// Who was told that the gateway started, for the bus to keep while this process is started again.
    pub fn boots(&self) -> Vec<(String, Boot)> {
        let said = self.each.iter().filter(|each| each.agent.boot_said);
        said.map(|each| {
            (boot_row(&each.agent.row), Boot { EndpointID: each.agent.controller.as_str().into(), BootSaid: true })
        })
        .collect()
    }

    /// Returns the permissions of the controller matching `controller_row`, if configured.
    pub fn permit_for(&self, controller_row: &str) -> Option<&Permit> {
        self.each
            .iter()
            .find(|each| super::bulkdata::same_controller(&each.agent.row, controller_row))
            .map(|each| &each.agent.permit)
    }

    /// Emits `Device.BulkData.Profile.{i}.Push!` solely to the owning controller.
    pub fn push_bulkdata(&mut self, profile_row: &str, controller_row: &str, data: &str) -> Work {
        let mut work = Work::default();
        if let Some(index) =
            self.each.iter().position(|each| super::bulkdata::same_controller(&each.agent.row, controller_row))
        {
            self.with(index, &mut work, |agent| agent.push_bulkdata(profile_row, data));
        }
        work
    }
}

fn boot_row(controller: &str) -> String {
    format!("{BOOTS}{}", &controller[CONTROLLERS.len()..])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usp::pb::Writer;
    use crate::usp::{SUBSCRIPTIONS, defs};

    /// A main controller with two brokers, and a partner who is on the second of these as well.
    const ROWS: &str = "
        Device.DeviceInfo.FriendlyName=home
        Device.MQTT.Client.1.BrokerAddress=one.example Device.MQTT.Client.1.Password=first
        Device.MQTT.Client.2.BrokerAddress=two.example Device.MQTT.Client.2.TransportProtocol=TLS
        Device.LocalAgent.Controller.1.EndpointID=self::main
        Device.LocalAgent.Controller.1.MTP.1.MQTT.Reference=Device.MQTT.Client.1
        Device.LocalAgent.Controller.1.MTP.2.MQTT.Reference=Device.MQTT.Client.2
        Device.LocalAgent.Controller.2.EndpointID=self::partner
        Device.LocalAgent.Controller.2.MTP.1.MQTT.Reference=Device.MQTT.Client.2
        Device.LocalAgent.Controller.2.MTP.1.MQTT.Topic=partner/in
        Device.LocalAgent.Controller.1.AssignedRole=Device.LocalAgent.ControllerTrust.Role.1
        Device.LocalAgent.Controller.2.AssignedRole=Device.LocalAgent.ControllerTrust.Role.1 Device.LocalAgent.ControllerTrust.Role.1.Enable=true
        Device.LocalAgent.ControllerTrust.Role.1.Permission.1.Enable=true Device.LocalAgent.ControllerTrust.Role.1.Permission.1.Targets=Device. Device.LocalAgent.ControllerTrust.Role.1.Permission.1.Param=rwxn
        Device.LocalAgent.ControllerTrust.Role.1.Permission.1.Obj=rwxn Device.LocalAgent.ControllerTrust.Role.1.Permission.1.InstantiatedObj=rwxn Device.LocalAgent.ControllerTrust.Role.1.Permission.1.CommandEvent=rwxn
        Device.LocalAgent.Subscription.1.ID=a Device.LocalAgent.Subscription.1.Enable=true
        Device.LocalAgent.Subscription.1.NotifType=ValueChange
        Device.LocalAgent.Subscription.1.ReferenceList=Device.DeviceInfo.
        Device.LocalAgent.Subscription.1.Recipient=Device.LocalAgent.Controller.2";
    const ONE: &str = "Device.MQTT.Client.1.";
    const TWO: &str = "Device.MQTT.Client.2.";
    const NAME: &str = "Device.DeviceInfo.FriendlyName";

    fn values(text: &str) -> Hear {
        let values = text.split_whitespace().filter_map(|part| part.split_once('='));
        Hear::Changed { values: values.map(|(path, value)| (path.to_string(), Some(value.to_string()))).collect() }
    }

    fn group() -> Group {
        let mut group = Group { endpoint: "os::gateway".into(), ..Group::default() };
        let name = dot1os_bus::Def::config(NAME, dot1os_bus::Kind::Text { max: 64 }, "");
        group.hear(Hear::Known { defs: [defs(), vec![name]].concat() });
        assert!(group.hear(values(ROWS)).1);
        group.configure();
        group
    }

    fn at(group: &Group) -> Vec<String> {
        group.wanted().into_keys().collect()
    }

    fn ask(from: &str, field: u32, build: impl FnOnce(&mut Writer)) -> Vec<u8> {
        let mut message = Writer::default();
        message.msg(1, |w| {
            w.str(1, "m1");
        });
        message.msg(2, |w| {
            w.msg(1, |w| {
                w.msg(field, build);
            });
        });
        let mut record = Writer::default();
        record.str(2, "os::gateway").str(3, from).msg(7, |w| {
            w.bytes(2, &message.buf);
        });
        record.buf
    }

    fn get_name(from: &str) -> Vec<u8> {
        ask(from, 1, |w| {
            w.str(1, NAME);
        })
    }

    fn set_name(from: &str) -> Vec<u8> {
        ask(from, 4, |w| {
            w.msg(2, |w| {
                w.str(1, "Device.DeviceInfo.").msg(2, |w| {
                    w.str(1, "FriendlyName").str(2, "attic");
                });
            });
        })
    }

    /// Where records go: the broker, and the topic.
    fn topics(work: &Work) -> Vec<(&str, &str)> {
        work.letters
            .iter()
            .map(|(broker, topic, _)| (broker.as_str(), topic.split("/reply-to").next().unwrap()))
            .collect()
    }

    #[test]
    fn each_controller_is_reached_over_its_own_broker() {
        let mut group = group();
        assert_eq!(at(&group), [ONE, TWO]);
        assert_eq!(topics(&group.up(ONE)), [(ONE, "usp/v1/controller/os::gateway")], "nobody else is there yet");
        assert_eq!(topics(&group.up(TWO)), [(TWO, "partner/in")]);
        // The partner subscribed, and nobody else hears of it.
        assert_eq!(topics(&group.hear(values(&format!("{NAME}=attic"))).0), [(TWO, "partner/in")]);
        assert_eq!(topics(&group.record(TWO, &get_name("self::partner"))), [(TWO, "partner/in")]);
    }

    /// Whoever runs the partner's broker can write any name on a record.
    #[test]
    fn a_broker_cannot_speak_for_a_controller_of_another() {
        let mut group = group();
        group.up(ONE);
        group.up(TWO);
        for (broker, from) in [(TWO, "self::main"), (ONE, "self::partner"), (ONE, "self::stranger")] {
            let work = group.record(broker, &set_name(from));
            assert!(work.letters.is_empty() && work.commits.is_empty() && !group.heard, "{from}");
        }
        assert_eq!(group.record(ONE, &set_name("self::main")).commits.len(), 1);
        assert!(group.heard);
    }

    #[test]
    fn the_second_broker_is_used_when_the_first_is_gone() {
        let mut group = group();
        group.down(ONE);
        assert_eq!((at(&group), group.wanted()[TWO].wait), (vec![TWO.to_string()], Duration::ZERO));
        assert_eq!(topics(&group.up(TWO)).len(), 2, "both are there now");
        // It worked and is lost, so the first gets its chance again.
        group.down(TWO);
        assert_eq!(at(&group), [ONE, TWO]);
        // Neither is there. After each was tried there is a wait, and it gets longer.
        let mut waits = Vec::new();
        for _ in 0..30 {
            let broker = group.each[0].broker().unwrap().clone();
            group.down(&broker);
            waits.push(group.each[0].wait());
        }
        assert_eq!(waits[..4], [0, 60, 60, 120].map(Duration::from_millis));
        assert_eq!(waits.last(), Some(&LAST_WAIT));
    }

    #[test]
    fn a_controller_that_is_there_goes_on_when_the_rows_change() {
        let mut group = group();
        group.up(ONE);
        group.up(TWO);
        group.hear(values("Device.LocalAgent.Controller.3.EndpointID=self::third Device.LocalAgent.Controller.3.MTP.1.MQTT.Reference=Device.MQTT.Client.1"));
        group.configure();
        assert!(group.each[0].up && group.each[0].agent.boot_said);
        assert_eq!(group.each.len(), 3);
        group.hear(values("Device.LocalAgent.Controller.1.Enable=false Device.LocalAgent.Controller.3.Enable=false"));
        group.configure();
        assert_eq!(at(&group), [TWO]);
        // Two rows for the same one are a mistake, and it is answered once.
        group.hear(values(
            "Device.LocalAgent.Controller.3.Enable=true Device.LocalAgent.Controller.3.EndpointID=self::partner",
        ));
        group.configure();
        assert_eq!(group.each.len(), 1);
    }

    #[test]
    fn what_it_says_itself_changes_nothing() {
        let mut group = group();
        assert!(
            !group
                .hear(values(
                    "Device.MQTT.Client.1.Status=Connected Device.LocalAgent.Controller.1.MTPNumberOfEntries=2"
                ))
                .1
        );
        assert!(group.hear(values("Device.MQTT.Client.1.BrokerPort=1")).1);
    }

    #[test]
    fn whoever_made_a_change_has_to_answer() {
        let mut group = group();
        group.up(ONE);
        group.up(TWO);
        let (id, _, _) = group.record(TWO, &set_name("self::partner")).commits.remove(0);
        let (other, _, _) = group.record(ONE, &set_name("self::main")).commits.remove(0);
        assert_ne!(id, other, "the core has to tell them apart");
        group.hear(Hear::Committed { id: other, result: Ok(vec![NAME.into()]) });
        let answer = group.hear(Hear::Committed { id, result: Ok(vec![NAME.into()]) }).0;
        assert_eq!(topics(&answer), [(TWO, "partner/in")]);
        group.hear(Hear::Prove { id: 7 });
        assert_eq!(topics(&group.time_for_proof(7)), [(TWO, "partner/in")], "only the partner is asked");
        assert_eq!(group.time_for_proof(7).hang_up.into_iter().collect::<Vec<_>>(), [TWO]);
        // After a restart of this process nobody knows, and anybody will do.
        group.maker = None;
        group.hear(Hear::Prove { id: 8 });
        assert_eq!(group.time_for_proof(8).letters.len(), 2);
    }

    /// It would be for good, because whoever could mend it is locked out as well.
    #[test]
    fn a_change_after_which_nobody_can_change_the_roles_is_not_proven() {
        let role = "Device.LocalAgent.ControllerTrust.Role.1.Permission.1.Param";
        let mut group = group();
        group.up(ONE);
        let answer = |group: &mut Group, id: u64| {
            group.hear(Hear::Prove { id });
            let asked = group.time_for_proof(id).letters.remove(0).2;
            let message =
                fields(get(&fields(get(&fields(&asked).unwrap(), 7).unwrap().bytes()).unwrap(), 2).unwrap().bytes())
                    .unwrap();
            let number = get(&fields(get(&message, 1).unwrap().bytes()).unwrap(), 1).unwrap().str().to_string();
            let mut message = Writer::default();
            message.msg(1, |w| {
                w.str(1, &number);
            });
            message.msg(2, |w| {
                w.msg(2, |w| {
                    w.msg(8, |_| {});
                });
            });
            let mut record = Writer::default();
            record.str(2, "os::gateway").str(3, "self::main").msg(7, |w| {
                w.bytes(2, &message.buf);
            });
            group.record(ONE, &record.buf).proved
        };
        assert_eq!(answer(&mut group, 1), Some(1));
        group.hear(values(&format!("{role}=r---")));
        group.configure();
        assert_eq!(answer(&mut group, 2), None, "it answers, and it is locked out");
        group.hear(values(&format!("{role}=rwxn")));
        group.configure();
        assert_eq!(answer(&mut group, 3), Some(3));
    }

    /// The gateway needs it, and no controller may read it.
    #[test]
    fn the_password_of_a_broker_is_told_to_nobody() {
        let mut group = group();
        group.up(ONE);
        assert_eq!((group.wanted()[ONE].password.as_str(), group.wanted()[TWO].password.as_str()), ("first", ""));
        let answer = group.record(
            ONE,
            &ask("self::main", 1, |w| {
                w.str(1, "Device.MQTT.");
            }),
        );
        let text = String::from_utf8_lossy(&answer.letters[0].2).into_owned();
        assert!(text.contains("one.example") && text.contains("Password") && !text.contains("first"), "{text}");
        let id = format!("{SUBSCRIPTIONS}2.");
        group.hear(values(&format!("{id}ID=b {id}Enable=true {id}NotifType=ValueChange {id}ReferenceList=Device.MQTT. {id}Recipient=Device.LocalAgent.Controller.1")));
        let told = group.hear(values("Device.MQTT.Client.1.Password=second")).0;
        assert!(told.letters.iter().all(|(_, _, record)| !String::from_utf8_lossy(record).contains("second")));
        assert_eq!(group.wanted()[ONE].password, "second");
    }

    #[test]
    fn validation_result_goes_only_to_the_controller_that_asked() {
        let mut group = group();
        group.up(ONE);
        group.up(TWO);
        for (idx, recipient) in [(3, 1), (4, 2)] {
            let id = format!("{SUBSCRIPTIONS}{idx}.");
            group.hear(values(&format!(
                "{id}ID=v{idx} {id}Enable=true {id}NotifType=OperationComplete {id}ReferenceList={} {id}Recipient=Device.LocalAgent.Controller.{recipient}",
                crate::usp::VALIDATE
            )));
        }
        let ops_json = r#"[{"Set":{"path":"Device.DeviceInfo.FriendlyName","value":"x"}}]"#;
        let work = group.record(
            ONE,
            &ask("self::main", 7, |w| {
                w.str(1, crate::usp::VALIDATE).str(2, "k").bool(3, true).entry(4, "Operations", ops_json);
            }),
        );
        assert_eq!(work.validations.len(), 1);
        let vid = work.validations[0].0;
        let out = group
            .hear(Hear::Validated {
                id: vid,
                valid: true,
                managers: vec!["device".into()],
                reachability_trial: false,
                refusals: vec![],
            })
            .0;
        assert_eq!(topics(&out), [(ONE, "usp/v1/controller/os::gateway")]);
        assert_eq!(out.done, [vid]);
    }

    #[test]
    fn replay_result_goes_only_to_the_controller_that_asked() {
        let mut group = group();
        group.up(ONE);
        group.up(TWO);
        for (idx, recipient) in [(3, 1), (4, 2)] {
            let id = format!("{SUBSCRIPTIONS}{idx}.");
            group.hear(values(&format!(
                "{id}ID=r{idx} {id}Enable=true {id}NotifType=OperationComplete {id}ReferenceList={} {id}Recipient=Device.LocalAgent.Controller.{recipient}",
                crate::usp::REPLAY_EVENTS
            )));
        }
        let work = group.record(
            ONE,
            &ask("self::main", 7, |w| {
                w.str(1, crate::usp::REPLAY_EVENTS).str(2, "rk").bool(3, true);
            }),
        );
        assert_eq!(work.replays.len(), 1);
        let rid = work.replays[0].0;
        let out = group.hear(Hear::Replayed { id: rid, buffer_start: 100, events: vec![] }).0;
        assert_eq!(topics(&out), [(ONE, "usp/v1/controller/os::gateway")]);
        assert_eq!(out.done, [rid]);
    }

    #[test]
    fn mtp_mqtt_prefers_agent_mtp_reference_over_legacy_reference() {
        let mut group = group();
        group.hear(values(&format!(
            "{AGENT_MTPS}1.Enable=true {AGENT_MTPS}1.Protocol=MQTT {AGENT_MTPS}1.MQTT.Reference={TWO} \
             {AGENT_MTPS}1.MQTT.ResponseTopicConfigured=custom/agent/in \
             {CONTROLLERS}1.MTP.1.MQTT.AgentMTPReference={AGENT_MTPS}1 {CONTROLLERS}1.MTP.1.MQTT.Reference={ONE}"
        )));
        group.configure();
        assert_eq!(group.each[0].broker().map(String::as_str), Some(TWO));
        assert!(group.each[0].topic.ends_with("/reply-to=custom%2Fagent%2Fin"));
        assert_eq!(group.wanted()[TWO].response_topic, "custom/agent/in");

        // When the referenced Agent MTP is disabled, do not fall back to legacy Reference.
        group.hear(values(&format!("{AGENT_MTPS}1.Enable=false")));
        group.configure();
        assert_eq!(group.each[0].broker().map(String::as_str), Some(TWO));
        // Remove the second controller MTP so only MTP.1 remains.
        group.hear(Hear::Changed {
            values: [(format!("{CONTROLLERS}1.MTP.2.Enable"), Some("false".into()))].into_iter().collect(),
        });
        group.configure();
        assert_eq!(group.each[0].broker(), None);

        // When AgentMTPReference is cleared, legacy Reference still works.
        group.hear(Hear::Changed {
            values: [(format!("{CONTROLLERS}1.MTP.1.MQTT.AgentMTPReference"), None)].into_iter().collect(),
        });
        group.configure();
        assert_eq!(group.each[0].broker().map(String::as_str), Some(ONE));
    }

    #[test]
    fn sync_operate_response_goes_only_to_the_controller_that_asked() {
        let mut group = group();
        group.up(ONE);
        group.up(TWO);
        let kind = dot1os_bus::Kind::Command { input: vec!["State".into()], output: vec![], longest: 0, sync: true };
        group.hear(Hear::Known { defs: vec![dot1os_sdk::Def::status("Device.Lamp.Switch()", kind)] });
        let work = group.record(
            ONE,
            &ask("self::main", 7, |w| {
                w.str(1, "Device.Lamp.Switch()").str(2, "sk").bool(3, true).entry(4, "State", "Active");
            }),
        );
        assert!(work.letters.is_empty(), "sync command waits for core completion");
        assert_eq!(work.runs.len(), 1);
        let rid = work.runs[0].0;
        let out = group.hear(Hear::Ran { id: rid, values: BTreeMap::new(), wrong: None }).0;
        assert_eq!(topics(&out), [(ONE, "usp/v1/controller/os::gateway")]);
        assert_eq!(out.done, [rid]);
        let mut at = out.letters[0].2.as_slice();
        for tag in [7, 2, 2, 2, 7, 1] {
            at = crate::usp::pb::get(&crate::usp::pb::fields(at).unwrap(), tag).unwrap().bytes();
        }
        assert!(crate::usp::pb::get(&crate::usp::pb::fields(at).unwrap(), 3).is_some(), "expected req_output_args");
    }

    #[test]
    fn bulkdata_push_reaches_only_the_owning_controller() {
        let mut group = group();
        group.up(ONE);
        group.up(TWO);
        group.hear(values(&format!(
            "{SUBSCRIPTIONS}2.ID=bd1 {SUBSCRIPTIONS}2.Enable=true {SUBSCRIPTIONS}2.NotifType=Event \
             {SUBSCRIPTIONS}2.ReferenceList=Device.BulkData.Profile.*.Push! {SUBSCRIPTIONS}2.Recipient={CONTROLLERS}1 \
             {SUBSCRIPTIONS}3.ID=bd2 {SUBSCRIPTIONS}3.Enable=true {SUBSCRIPTIONS}3.NotifType=Event \
             {SUBSCRIPTIONS}3.ReferenceList=Device.BulkData.Profile.*.Push! {SUBSCRIPTIONS}3.Recipient={CONTROLLERS}2"
        )));
        let work =
            group.push_bulkdata("Device.BulkData.Profile.1.", "Device.LocalAgent.Controller.1", "{\"Report\":[]}");
        assert_eq!(topics(&work), [(ONE, "usp/v1/controller/os::gateway")]);
    }
}
