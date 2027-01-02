//! Pure LED state machine: brightness scaling, cycle playback, and default triggers.

use crate::hardware::{Hardware, SysLed};
use crate::objects::{
    CurrentCycle, CycleElement, EthInterface, Global, IpInterface, LEDS, Led, LedState, SipClient, Status, WifiRadio,
};
use dot1os_sdk::{Hex, Object, Picture, Values, Wrong};
use std::time::{Duration, Instant};

const MIN_STEP_MS: u64 = 10;

#[derive(Debug, Clone, PartialEq, Eq)]
struct CycleStep {
    row: String,
    order: i64,
    color: [u8; 3],
    duration_ms: u32,
    brightness: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CycleSig {
    reps: i64,
    global_pct: u32,
    led_pct: u32,
    steps: Vec<CycleStep>,
}

struct CycleRun {
    sig: CycleSig,
    index: usize,
    reps_done: u32,
    step_started: Instant,
    finished: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Applied {
    Brightness { value: u32, color: Option<[u8; 3]> },
    Trigger { trigger: String, device: Option<String> },
}

struct Entry {
    sys: SysLed,
    cycle: Option<CycleRun>,
    applied: Option<Applied>,
    last_error: Option<String>,
}

/// Tracks discovered LEDs, running cycles, and last-written hardware state.
#[derive(Default)]
pub struct Engine {
    leds: Vec<Entry>,
}

#[derive(Debug, Clone, Copy, Default)]
struct VoiceState {
    up: bool,
    registering: bool,
    fault: bool,
}

impl Engine {
    pub fn new(discovered: Vec<SysLed>) -> Self {
        let leds =
            discovered.into_iter().map(|sys| Entry { sys, cycle: None, applied: None, last_error: None }).collect();
        Self { leds }
    }

    pub fn names(&self) -> Vec<String> {
        self.leds.iter().map(|entry| entry.sys.name.clone()).collect()
    }

    /// Reconciles all known LED rows with the bus state and returns updates plus the next wake time.
    pub fn reconcile(
        &mut self,
        hw: &mut dyn Hardware,
        values: &Values,
        rows: &[(String, String)],
        now: Instant,
    ) -> (Picture, Option<Instant>) {
        let global_pct = Global::read(values, LEDS).BrightnessLimiter.0.clamp(0, 100) as u32;
        let wan_up =
            IpInterface::all(values).iter().any(|(_, iface)| &*iface.Alias == "internet" && &*iface.Status == "Up");
        let wifi_up = WifiRadio::all(values).iter().any(|(_, radio)| &*radio.Status == "Up");
        let mut voice = VoiceState::default();
        for (_, client) in SipClient::all(values) {
            if !client.Enable {
                continue;
            }
            match &*client.Status {
                "Up" => voice.up = true,
                "Registering" | "Initializing" => voice.registering = true,
                s if s.starts_with("Error_") => voice.fault = true,
                _ => {}
            }
        }
        let eth_ifaces = EthInterface::all(values);
        let wps_status =
            values.get("Device.WiFi.DataElements.Network.Device.1.WPS.Status").map(String::as_str).unwrap_or("");
        let join_state = values
            .get("Device.WiFi.DataElements.Network.Device.1.X_ISPX-CO_JoinState")
            .map(String::as_str)
            .unwrap_or("");
        let mesh_state = values
            .get("Device.WiFi.DataElements.Network.Device.1.X_ISPX-CO_MeshState")
            .map(String::as_str)
            .unwrap_or("");
        let mut picture = Picture::default();
        let mut next_wake: Option<Instant> = None;

        for (row, sys_name) in rows {
            let Some(entry) = self.leds.iter_mut().find(|e| e.sys.name == *sys_name) else { continue };
            let led = Led::read(values, row);
            let led_pct = led.BrightnessLimiter.0.clamp(0, 100) as u32;
            let max = entry.sys.max_brightness;

            let mut state = LedState {
                Status: Status::InUse,
                Reason: "System default".into(),
                ControllingPeripheral: sys_name.as_str().into(),
                Location: None,
                RelativeXPosition: 0,
                RelativeYPosition: 0,
                MaxBrightness: max,
            };
            let mut current = CurrentCycle { CycleElementReference: "".into(), Color: Hex(vec![0, 0, 0]), Duration: 0 };

            let outcome = if !led.Enable {
                entry.cycle = None;
                state.Status = Status::Disabled;
                state.Reason = "Disabled".into();
                apply_cmd(entry, hw, Applied::Brightness { value: 0, color: None })
            } else {
                let steps = enabled_steps(values, row);
                let reps = led.CyclePeriodRepetitions.0;
                if reps != 0 && !steps.is_empty() {
                    let sig = CycleSig { reps, global_pct, led_pct, steps };
                    let (step, wake) = advance_cycle(entry, sig, now);
                    if let Some(step) = step {
                        let is_black = step.color == [0, 0, 0];
                        let value =
                            if is_black { 0 } else { scale_brightness(max, global_pct, led_pct, step.brightness) };
                        state.Status = Status::Controlled;
                        state.Reason = "Controlled".into();
                        current = CurrentCycle {
                            CycleElementReference: step.row.trim_end_matches('.').into(),
                            Color: Hex(step.color.to_vec()),
                            Duration: step.duration_ms,
                        };
                        if let Some(wake) = wake {
                            next_wake = Some(next_wake.map_or(wake, |cur| cur.min(wake)));
                        }
                        apply_cmd(entry, hw, Applied::Brightness { value, color: Some(step.color) })
                    } else {
                        apply_default(
                            entry,
                            hw,
                            &led.DefaultTrigger,
                            global_pct,
                            led_pct,
                            wan_up,
                            wifi_up,
                            wps_status,
                            join_state,
                            mesh_state,
                            voice,
                            &eth_ifaces,
                        )
                    }
                } else {
                    entry.cycle = None;
                    apply_default(
                        entry,
                        hw,
                        &led.DefaultTrigger,
                        global_pct,
                        led_pct,
                        wan_up,
                        wifi_up,
                        wps_status,
                        join_state,
                        mesh_state,
                        voice,
                        &eth_ifaces,
                    )
                }
            };

            if let Err(err) = outcome {
                let msg = err.to_string();
                if entry.last_error.as_deref() != Some(msg.as_str()) {
                    eprintln!("led: {sys_name}: {msg}");
                    entry.last_error = Some(msg.clone());
                }
                state.Status = Status::Error;
                state.Reason = msg.into();
            } else {
                entry.last_error = None;
            }

            picture.say(row, &state);
            picture.say(&format!("{row}CurrentCycleElement."), &current);
        }

        (picture, next_wake)
    }
}

/// Scales brightness through global, per-LED, and cycle-element percentages.
pub fn scale_brightness(max: u32, global_pct: u32, led_pct: u32, elem_pct: u32) -> u32 {
    if max == 0 || global_pct == 0 || led_pct == 0 || elem_pct == 0 {
        return 0;
    }
    let scaled =
        (u64::from(max) * u64::from(global_pct) * u64::from(led_pct) * u64::from(elem_pct) + 500_000) / 1_000_000;
    (scaled as u32).clamp(1, max)
}

/// Validates proposed writable `Device.LEDs.` values.
pub fn check(wanted: &Values) -> Option<Wrong> {
    for (path, value) in wanted {
        if path.ends_with(".X_ISPX-CO_Trigger") && !valid_trigger(value) {
            return Some((path.clone(), "trigger must be a kernel trigger name or netdev:<iface>".into()));
        }
    }
    None
}

fn valid_trigger(trigger: &str) -> bool {
    if trigger.is_empty() {
        return true;
    }
    if let Some(iface) = trigger.strip_prefix("netdev:") {
        return !iface.is_empty()
            && iface.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    }
    trigger.bytes().all(|b| b.is_ascii_graphic() && !matches!(b, b'/' | b':'))
}

fn enabled_steps(values: &Values, led_row: &str) -> Vec<CycleStep> {
    let mut steps = Vec::new();
    for (row, elem) in CycleElement::inside(values, led_row) {
        if !elem.Enable {
            continue;
        }
        let color = [
            elem.Color.0.first().copied().unwrap_or(0),
            elem.Color.0.get(1).copied().unwrap_or(0),
            elem.Color.0.get(2).copied().unwrap_or(0),
        ];
        steps.push(CycleStep {
            row,
            order: elem.Order.0,
            color,
            duration_ms: elem.Duration,
            brightness: elem.Brightness.0.clamp(0, 100) as u32,
        });
    }
    steps.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.row.cmp(&b.row)));
    steps
}

fn advance_cycle(entry: &mut Entry, sig: CycleSig, now: Instant) -> (Option<CycleStep>, Option<Instant>) {
    let needs_reset = entry.cycle.as_ref().is_none_or(|run| run.sig != sig);
    if needs_reset {
        entry.cycle = Some(CycleRun { sig, index: 0, reps_done: 0, step_started: now, finished: false });
    }
    let Some(run) = entry.cycle.as_mut() else { return (None, None) };
    if run.finished {
        return (None, None);
    }

    let len = run.sig.steps.len();
    let infinite = run.sig.reps < 0;
    if len == 1 && infinite && run.sig.steps[0].duration_ms == 0 {
        return (Some(run.sig.steps[0].clone()), None);
    }

    loop {
        let dur_ms = u64::from(run.sig.steps[run.index].duration_ms).max(MIN_STEP_MS);
        let dur = Duration::from_millis(dur_ms);
        let elapsed = now.saturating_duration_since(run.step_started);
        if elapsed < dur {
            return (Some(run.sig.steps[run.index].clone()), Some(run.step_started + dur));
        }
        run.step_started += dur;
        run.index += 1;
        if run.index >= len {
            run.index = 0;
            if !infinite {
                run.reps_done += 1;
                if run.reps_done >= run.sig.reps as u32 {
                    run.finished = true;
                    return (None, None);
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_default(
    entry: &mut Entry,
    hw: &mut dyn Hardware,
    trigger: &str,
    global_pct: u32,
    led_pct: u32,
    wan_up: bool,
    wifi_up: bool,
    wps_status: &str,
    join_state: &str,
    mesh_state: &str,
    voice: VoiceState,
    eth_ifaces: &[(String, EthInterface)],
) -> std::io::Result<()> {
    let max = entry.sys.max_brightness;
    match trigger {
        "" => {
            if entry.applied.is_none() && global_pct == 100 && led_pct == 100 {
                return Ok(());
            }
            let init_trig = entry.sys.initial_trigger.clone();
            if init_trig == "none" {
                let init_pct = if entry.sys.initial_brightness == 0 {
                    0
                } else {
                    ((u64::from(entry.sys.initial_brightness) * 100) / u64::from(max)).clamp(1, 100) as u32
                };
                let value = scale_brightness(max, global_pct, led_pct, init_pct);
                apply_cmd(entry, hw, Applied::Brightness { value, color: None })
            } else if init_trig == "default-on" {
                let value = scale_brightness(max, global_pct, led_pct, 100);
                apply_cmd(entry, hw, Applied::Brightness { value, color: None })
            } else {
                apply_cmd(entry, hw, Applied::Trigger { trigger: init_trig, device: None })
            }
        }
        "none" => apply_cmd(entry, hw, Applied::Brightness { value: 0, color: None }),
        "default-on" => {
            let value = scale_brightness(max, global_pct, led_pct, 100);
            apply_cmd(entry, hw, Applied::Brightness { value, color: None })
        }
        "wan" => {
            let value = if wan_up { scale_brightness(max, global_pct, led_pct, 100) } else { 0 };
            apply_cmd(entry, hw, Applied::Brightness { value, color: None })
        }
        "wifi" => {
            let value = if wifi_up { scale_brightness(max, global_pct, led_pct, 100) } else { 0 };
            apply_cmd(entry, hw, Applied::Brightness { value, color: None })
        }
        "voice" => {
            if voice.up {
                let value = scale_brightness(max, global_pct, led_pct, 100);
                apply_cmd(entry, hw, Applied::Brightness { value, color: None })
            } else if voice.registering {
                apply_cmd(entry, hw, Applied::Trigger { trigger: "timer".into(), device: None })
            } else {
                apply_cmd(entry, hw, Applied::Brightness { value: 0, color: None })
            }
        }
        "voice-fault" => {
            let value = if voice.fault { scale_brightness(max, global_pct, led_pct, 100) } else { 0 };
            apply_cmd(entry, hw, Applied::Brightness { value, color: None })
        }
        "wps" => match wps_status {
            "InProgress" | "Error" => apply_cmd(entry, hw, Applied::Trigger { trigger: "timer".into(), device: None }),
            _ if matches!(join_state, "Rejected" | "Timeout") => {
                apply_cmd(entry, hw, Applied::Trigger { trigger: "timer".into(), device: None })
            }
            _ if join_state == "Joined" => {
                let value = scale_brightness(max, global_pct, led_pct, 100);
                apply_cmd(entry, hw, Applied::Brightness { value, color: None })
            }
            _ => apply_cmd(entry, hw, Applied::Brightness { value: 0, color: None }),
        },
        "mesh" => {
            if wps_status == "InProgress" {
                apply_cmd(entry, hw, Applied::Trigger { trigger: "timer".into(), device: None })
            } else {
                match mesh_state {
                    "Connected" => {
                        let value = scale_brightness(max, global_pct, led_pct, 100);
                        apply_cmd(entry, hw, Applied::Brightness { value, color: None })
                    }
                    "Searching" | "Onboarding" | "Weak" => {
                        apply_cmd(entry, hw, Applied::Trigger { trigger: "heartbeat".into(), device: None })
                    }
                    "Down" => apply_cmd(entry, hw, Applied::Trigger { trigger: "timer".into(), device: None }),
                    _ => apply_cmd(entry, hw, Applied::Brightness { value: 0, color: None }),
                }
            }
        }
        other => {
            if let Some(iface) = other.strip_prefix("netdev:") {
                let cmd = Applied::Trigger { trigger: "netdev".into(), device: Some(iface.into()) };
                if entry.applied.as_ref() == Some(&cmd) && entry.last_error.is_none() {
                    return Ok(());
                }
                match hw.set_trigger(&entry.sys.name, "netdev", Some(iface)) {
                    Ok(()) => {
                        entry.applied = Some(cmd);
                        Ok(())
                    }
                    Err(_) => {
                        let up = eth_ifaces.iter().any(|(_, eth)| &*eth.Name == iface && &*eth.Status == "Up");
                        let value = if up { scale_brightness(max, global_pct, led_pct, 100) } else { 0 };
                        apply_cmd(entry, hw, Applied::Brightness { value, color: None })
                    }
                }
            } else {
                apply_cmd(entry, hw, Applied::Trigger { trigger: other.into(), device: None })
            }
        }
    }
}

fn apply_cmd(entry: &mut Entry, hw: &mut dyn Hardware, cmd: Applied) -> std::io::Result<()> {
    if entry.applied.as_ref() == Some(&cmd) && entry.last_error.is_none() {
        return Ok(());
    }
    let res = match &cmd {
        Applied::Brightness { value, color } => hw.set_brightness(&entry.sys.name, *value, *color),
        Applied::Trigger { trigger, device } => hw.set_trigger(&entry.sys.name, trigger, device.as_deref()),
    };
    if res.is_ok() {
        entry.applied = Some(cmd);
    }
    res
}
