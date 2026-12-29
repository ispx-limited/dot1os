//! The USP manager: lets a controller manage the gateway over USP (TR-369).
//!
//! It holds no special right. It sees the model over the bus and changes it by
//! commits, as any other way in does.

mod agent;
mod model;
mod mqtt;
pub mod pb;

use agent::{Agent, Output, Running};
use dot1os_sdk::{Bus, Def, Hear, Object, Text, Word, choice, event, object};
use dot1os_tls::{Authorities, Papers};
use model::{BOOT_SAID, CONTROLLER_HEARD, SUBSCRIPTIONS};
use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{SyncSender, channel};
use std::thread;
use std::time::Duration;

const CONTROLLER: &str = "Device.LocalAgent.Controller.1.";
const CHANGE_UNDONE: &str = "Device.LocalAgent.X_ISPX-CO_ChangeUndone!";
/// How long a change has to do its harm, before an answer of the controller proves anything.
const HARM: Duration = Duration::from_secs(3);
/// How long the controller has to answer before it is tried in another way.
const ASK_EVERY: Duration = Duration::from_secs(8);
const REQUESTS: &str = "Device.LocalAgent.Request.";

pub fn run() -> io::Result<()> {
    let setting = |name: &str| std::env::var(name).unwrap_or_default();
    let (broker, controller) = (setting("DOT1OS_USP_BROKER"), setting("DOT1OS_USP_CONTROLLER"));
    let password = match setting("DOT1OS_USP_PASSWORD_FILE") {
        file if file.is_empty() => String::new(),
        file => std::fs::read_to_string(file)?.trim().to_string(),
    };
    let file = |name: &str| Some(setting(name)).filter(|file| !file.is_empty()).map(PathBuf::from);
    // The broker's name is from the provider's own settings, so the public ones may vouch for it.
    let authorities = file("DOT1OS_USP_AUTHORITY").map_or(Authorities::Public, Authorities::File);
    let papers = Papers { authorities, own: file("DOT1OS_USP_CERTIFICATE") };
    // Whether it is TLS is in the address, as the provider wrote it.
    let address = mqtt::address(&broker);
    if address.is_none() && !broker.is_empty() {
        eprintln!("usp: {broker} is no address of a broker. It is mqtt://name:port, or mqtts://name:port for TLS");
    }

    let first = vec![boot_subscription().row(SUBSCRIPTIONS)];
    let mut bus = Bus::<mqtt::Event>::relay(defs(), first, &["Device.", BOOT_SAID, CONTROLLER_HEARD])?;
    bus.say(CONTROLLER, &Controller { EndpointID: controller.as_str().into(), Enable: true })?;

    // Nobody waits for what an earlier life of this manager asked.
    bus.gone(REQUESTS)?;

    let originator = controller.clone();
    let mut agent = Agent::new(controller);
    let mut link: Option<SyncSender<Vec<u8>>> = None;
    let (network, wake) = channel();
    let mut wake = Some(wake);
    // The number of the change that has to be proven.
    let latest = Arc::new(AtomicU64::new(0));
    loop {
        let out = match bus.hear()? {
            Word::Bus(hear) => {
                if let Hear::Prove { id } = hear {
                    // A thread of its own, which ends once the change is proven or is another one.
                    latest.store(id, Ordering::Relaxed);
                    let (tell, latest) = (bus.teller(), latest.clone());
                    thread::spawn(move || {
                        thread::sleep(HARM);
                        while latest.load(Ordering::Relaxed) == id && tell(mqtt::Event::Time(id)) {
                            thread::sleep(ASK_EVERY);
                        }
                    });
                }
                // It is tried now, and not at the next time.
                if link.is_none()
                    && let Hear::Changed { values } = &hear
                    && values.iter().any(|(path, value)| is_worth_a_try(path, value.as_deref()))
                {
                    let _ = network.send(());
                }
                agent.heard(hear)
            }
            Word::Own(mqtt::Event::Up(queue)) => {
                link = Some(queue);
                agent.link_up()
            }
            Word::Own(mqtt::Event::Record(bytes)) => agent.record(&bytes),
            Word::Own(mqtt::Event::Down) => {
                link = None;
                agent.link_down();
                Output::default()
            }
            Word::Own(mqtt::Event::Time(id)) => {
                if link.is_none() {
                    let _ = network.send(());
                }
                agent.time_for_proof(id).unwrap_or_default()
            }
        };
        if let Some(id) = out.proved {
            latest.store(0, Ordering::Relaxed);
            bus.proved(id)?;
        }
        bus.say("usp.", &agent.said)?;
        for (id, ops) in out.commits {
            bus.commit(id, ops)?;
        }
        for (id, Running { command, key, values }) in out.runs {
            let request = Request {
                Alias: format!("cpe-{id}").as_str().into(),
                Originator: originator.as_str().into(),
                Command: command.as_str().into(),
                CommandKey: key.as_str().into(),
                Status: Progress::Active,
            };
            let row = format!("{REQUESTS}{id}.");
            bus.say(&row, &request)?;
            // The answer names this row, and whoever reads it at once has to find it.
            agent.model.put(&row, &request);
            bus.run(id, command, values)?;
        }
        for id in out.done {
            let row = format!("{REQUESTS}{id}.");
            bus.gone(&row)?;
            agent.model.take(&row);
        }
        for record in out.records {
            if link.as_ref().is_some_and(|link| link.try_send(record).is_err()) {
                eprintln!("usp: the broker is not keeping up, a message was dropped");
            }
        }
        if out.hang_up {
            // The connection ends with this, and a new one is made.
            link = None;
            agent.link_down();
        }
        // Our name comes from the device manager, whenever it has started.
        if agent.endpoint.is_empty()
            && let Some(endpoint) = endpoint(&agent.model.values)
        {
            agent.endpoint.clone_from(&endpoint);
            bus.say("Device.LocalAgent.", &LocalAgent { EndpointID: endpoint.as_str().into() })?;
            if let Some((wake, (is_tls, broker))) = wake.take().zip(address.clone()) {
                let settings = mqtt::Settings {
                    broker,
                    papers: is_tls.then(|| papers.clone()),
                    client: endpoint.clone(),
                    username: endpoint.clone(),
                    password: password.clone(),
                    inbox: format!("usp/v1/agent/{endpoint}/#"),
                    outbox: format!("usp/v1/controller/{endpoint}/reply-to=usp%2Fv1%2Fagent%2F{endpoint}"),
                };
                let tell = bus.teller();
                thread::spawn(move || mqtt::run(settings, tell, wake));
            }
        }
    }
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
    pub status struct Said in "usp." { BootSaid: Option<bool>, ControllerHeard: Option<bool> }
}
object! {
    pub status struct LocalAgent in "Device.LocalAgent." { EndpointID: Text<64> }
}
object! {
    pub status struct Controller in "Device.LocalAgent.Controller.{i}." by EndpointID {
        EndpointID: Text<64>,
        Enable: bool,
    }
}
object! {
    pub config struct Subscription in "Device.LocalAgent.Subscription.{i}." by Alias, Recipient, ID {
        Alias: Text<64> = "",
        Enable: bool = "false",
        ID: Text<64> = "",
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

/// The parameters this manager answers for.
pub fn defs() -> Vec<Def> {
    [
        Said::defs(),
        LocalAgent::defs(),
        Controller::defs(),
        Subscription::defs(),
        Request::defs(),
        vec![event(CHANGE_UNDONE, &[Undone::FIELDS])],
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
    let mut agent = Agent::new("self::acs".into());
    agent.endpoint = "os::gateway".into();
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
        agent.heard(Hear::Committed { id, result: if id % 2 == 0 { Err(refusal) } else { Ok(paths) } });
    }
    agent.record(bytes);
}
