//! The USP manager: lets a controller manage the gateway over USP (TR-369).
//!
//! It holds no special right. It sees the model over the bus and changes it by
//! commits, as any other way in does.

mod agent;
mod model;
mod mqtt;
pub mod pb;

use agent::{Agent, Output};
use dot1os_bus::{Gather, Hear, Op, Say, connection, receive, send};
use dot1os_sdk::{Def, Object, Text, object};
use model::{BOOT_SAID, CONTROLLER_HEARD, SUBSCRIPTIONS};
use std::collections::BTreeMap;
use std::io;
use std::sync::mpsc::{SyncSender, channel, sync_channel};
use std::thread;

const CONTROLLER: &str = "Device.LocalAgent.Controller.1.";
const QUEUE: usize = 1024;

enum Event {
    Bus(Hear),
    BusClosed,
    Link(mqtt::Event),
}

impl From<mqtt::Event> for Event {
    fn from(event: mqtt::Event) -> Event {
        Event::Link(event)
    }
}

pub fn run() -> io::Result<()> {
    let setting = |name: &str| std::env::var(name).unwrap_or_default();
    let (broker, controller) = (setting("DOT1OS_USP_BROKER"), setting("DOT1OS_USP_CONTROLLER"));
    let password = match setting("DOT1OS_USP_PASSWORD_FILE") {
        file if file.is_empty() => String::new(),
        file => std::fs::read_to_string(file)?.trim().to_string(),
    };

    let mut bus = connection()?;
    let mut reader = bus.try_clone()?;
    let (events, inbox) = sync_channel(QUEUE);
    let heard = events.clone();
    thread::spawn(move || {
        while let Ok(hear) = receive(&mut reader) {
            if heard.send(Event::Bus(hear)).is_err() {
                return;
            }
        }
        let _ = heard.send(Event::BusClosed);
    });
    send(&mut bus, &Say::Own { defs: defs(), first_rows: vec![boot_subscription()] })?;
    let known = [("EndpointID", controller.as_str()), ("Enable", "true")];
    let values = known.map(|(name, value)| (format!("{CONTROLLER}{name}"), value.to_string())).into();
    send(&mut bus, &Say::Publish { values })?;
    send(&mut bus, &Say::Watch { prefixes: vec!["Device.".into(), BOOT_SAID.into(), CONTROLLER_HEARD.into()] })?;

    let mut agent = Agent::new(controller);
    let mut link: Option<SyncSender<Vec<u8>>> = None;
    let (network, wake) = channel();
    let mut wake = Some(wake);
    for event in inbox {
        let out = match event {
            Event::Bus(hear) => {
                // An address that came is worth another try now, and not at the next one.
                if link.is_none()
                    && let Hear::Changed { values } = &hear
                    && values.iter().any(|(path, value)| path.ends_with(".IPAddress") && value.as_deref() > Some(""))
                {
                    let _ = network.send(());
                }
                agent.heard(hear)
            }
            Event::BusClosed => return Ok(()),
            Event::Link(mqtt::Event::Up(queue)) => {
                link = Some(queue);
                agent.link_up()
            }
            Event::Link(mqtt::Event::Record(bytes)) => agent.record(&bytes),
            Event::Link(mqtt::Event::Down) => {
                link = None;
                Output::default()
            }
        };
        for say in &out.bus {
            send(&mut bus, say)?;
        }
        for record in out.records {
            if link.as_ref().is_some_and(|link| link.try_send(record).is_err()) {
                eprintln!("usp: the broker is not keeping up, a message was dropped");
            }
        }
        // Our name comes from the device manager, whenever it has started.
        if agent.endpoint.is_empty()
            && let Some(endpoint) = endpoint(&agent.model.values)
        {
            agent.endpoint.clone_from(&endpoint);
            let values =
                [("Device.LocalAgent.EndpointID".to_string(), endpoint.clone())].into_iter().gather::<BTreeMap<_, _>>();
            send(&mut bus, &Say::Publish { values })?;
            if let Some(wake) = wake.take().filter(|_| !broker.is_empty()) {
                let settings = mqtt::Settings {
                    broker: broker.clone(),
                    client: endpoint.clone(),
                    username: endpoint.clone(),
                    password: password.clone(),
                    inbox: format!("usp/v1/agent/{endpoint}/#"),
                    outbox: format!("usp/v1/controller/{endpoint}/reply-to=usp%2Fv1%2Fagent%2F{endpoint}"),
                };
                let events = events.clone();
                thread::spawn(move || mqtt::run(settings, events, wake));
            }
        }
    }
    Ok(())
}

fn endpoint(values: &BTreeMap<String, String>) -> Option<String> {
    let oui = values.get("Device.DeviceInfo.ManufacturerOUI")?;
    let serial = values.get("Device.DeviceInfo.SerialNumber")?;
    Some(format!("os::{oui}-{serial}"))
}

object! {
    /// For the gateway itself. No controller can see it.
    pub status struct Said in "usp." { BootSaid: bool, ControllerHeard: bool }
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

/// The parameters this manager answers for.
pub fn defs() -> Vec<Def> {
    [Said::defs(), LocalAgent::defs(), Controller::defs(), Subscription::defs()].concat()
}

/// A new gateway says that it started, so a controller can find it.
fn boot_subscription() -> Op {
    let values =
        [("ID", "default-boot"), ("NotifType", "Event"), ("ReferenceList", "Device.Boot!"), ("Enable", "true")];
    Op::Add {
        table: SUBSCRIPTIONS.into(),
        number: None,
        values: values.map(|(name, value)| (name.to_string(), value.to_string())).into(),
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
