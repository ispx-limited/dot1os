//! The LED manager. Discovers `/sys/class/leds` entries into `Device.LEDs.LED.{i}.`
//! and serves TR-181 brightness limits, default triggers, and `CycleElement.{i}.` patterns.

#![forbid(unsafe_code)]

mod engine;
mod hardware;
mod objects;

use dot1os_sdk::{Bus, Next};
use engine::Engine;
use hardware::{Hardware, Sysfs};
use objects::LED_TABLE;
use std::io;
use std::time::{Duration, Instant};

pub use hardware::leds;
pub use objects::defs;

const WATCHED: &[&str] = &[
    "Device.LEDs.",
    "Device.IP.Interface.",
    "Device.Ethernet.Interface.",
    "Device.WiFi.Radio.",
    "Device.WiFi.DataElements.",
    "Device.Services.VoiceService.",
];
const IDLE_WAIT: Duration = Duration::from_secs(30);

pub fn run() -> io::Result<()> {
    let root = std::env::var("DOT1OS_LEDS").unwrap_or_else(|_| "/sys/class/leds".into());
    let mut hw = Sysfs::new(root);
    let discovered = hw.discover();
    let mut engine = Engine::new(discovered);
    let mut bus = Bus::<()>::open(defs(), WATCHED, || {})?;
    let mut rows = Vec::<(String, String)>::new();

    loop {
        for name in engine.names() {
            if let Some(row) = bus.find(LED_TABLE, &name)?
                && !rows.iter().any(|(r, _)| r == &row)
            {
                rows.push((row, name));
            }
        }
        let (picture, next_wake) = engine.reconcile(&mut hw, &bus.values, &rows, Instant::now());
        bus.show(picture)?;

        let wait = next_wake.map(|at| at.saturating_duration_since(Instant::now())).unwrap_or(IDLE_WAIT);
        match bus.next(wait)? {
            Next::Check(id, wanted) => bus.answer(id, engine::check(&wanted))?,
            Next::Run(id, ..) => bus.ran(id, Err("not supported".into()))?,
            Next::Changed | Next::Quiet | Next::Log { .. } | Next::Event { .. } | Next::Own(()) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::{SysLed, parse_active_trigger};
    use dot1os_sdk::Values;
    use std::collections::BTreeMap;
    use std::fs;

    struct FakeHw {
        discovered: Vec<SysLed>,
        brightness: BTreeMap<String, (u32, Option<[u8; 3]>)>,
        triggers: BTreeMap<String, (String, Option<String>)>,
        fail_netdev: bool,
        fail_name: Option<String>,
    }

    impl FakeHw {
        fn new(discovered: Vec<SysLed>) -> Self {
            Self {
                discovered,
                brightness: BTreeMap::new(),
                triggers: BTreeMap::new(),
                fail_netdev: false,
                fail_name: None,
            }
        }
    }

    impl Hardware for FakeHw {
        fn discover(&self) -> Vec<SysLed> {
            self.discovered.clone()
        }

        fn set_brightness(&mut self, name: &str, value: u32, color: Option<[u8; 3]>) -> io::Result<()> {
            if self.fail_name.as_deref() == Some(name) {
                return Err(io::Error::new(io::ErrorKind::PermissionDenied, "denied"));
            }
            self.brightness.insert(name.into(), (value, color));
            Ok(())
        }

        fn set_trigger(&mut self, name: &str, trigger: &str, device: Option<&str>) -> io::Result<()> {
            if self.fail_name.as_deref() == Some(name) {
                return Err(io::Error::new(io::ErrorKind::PermissionDenied, "denied"));
            }
            if self.fail_netdev && trigger == "netdev" {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "unsupported trigger"));
            }
            self.triggers.insert(name.into(), (trigger.into(), device.map(str::to_string)));
            Ok(())
        }
    }

    fn two_leds() -> Vec<SysLed> {
        vec![
            SysLed {
                name: "green:power".into(),
                max_brightness: 255,
                initial_trigger: "default-on".into(),
                initial_brightness: 255,
            },
            SysLed {
                name: "blue:wan".into(),
                max_brightness: 1,
                initial_trigger: "none".into(),
                initial_brightness: 0,
            },
        ]
    }

    fn two_rows() -> Vec<(String, String)> {
        vec![("Device.LEDs.LED.1.".into(), "green:power".into()), ("Device.LEDs.LED.2.".into(), "blue:wan".into())]
    }

    #[test]
    fn sysfs_discovers_multiple_leds_and_parses_triggers() {
        let root = std::env::temp_dir().join(format!("dot1os-led-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let pwr = root.join("green:power");
        let wan = root.join("blue:wan");
        fs::create_dir_all(&pwr).unwrap();
        fs::create_dir_all(&wan).unwrap();
        fs::write(pwr.join("max_brightness"), "255\n").unwrap();
        fs::write(pwr.join("brightness"), "128\n").unwrap();
        fs::write(pwr.join("trigger"), "none [default-on] timer\n").unwrap();
        fs::write(wan.join("max_brightness"), "1\n").unwrap();
        fs::write(wan.join("brightness"), "0\n").unwrap();
        fs::write(wan.join("trigger"), "[none] default-on netdev\n").unwrap();

        let mut hw = Sysfs::new(&root);
        let found = hw.discover();
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].name, "blue:wan");
        assert_eq!(found[0].initial_trigger, "none");
        assert_eq!(found[1].name, "green:power");
        assert_eq!(found[1].max_brightness, 255);
        assert_eq!(found[1].initial_trigger, "default-on");
        assert_eq!(parse_active_trigger("none [heartbeat] timer"), Some("heartbeat"));

        hw.set_brightness("green:power", 64, None).unwrap();
        assert_eq!(fs::read_to_string(pwr.join("trigger")).unwrap(), "none");
        assert_eq!(fs::read_to_string(pwr.join("brightness")).unwrap(), "64");

        fs::write(wan.join("device_name"), "").unwrap();
        fs::write(wan.join("link"), "0").unwrap();
        fs::write(wan.join("tx"), "0").unwrap();
        fs::write(wan.join("rx"), "0").unwrap();
        hw.set_trigger("blue:wan", "netdev", Some("wan")).unwrap();
        assert_eq!(fs::read_to_string(wan.join("trigger")).unwrap(), "netdev");
        assert_eq!(fs::read_to_string(wan.join("device_name")).unwrap(), "wan");
        assert_eq!(fs::read_to_string(wan.join("link")).unwrap(), "1");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn brightness_limiter_scales_pwm_and_binary_leds() {
        assert_eq!(engine::scale_brightness(255, 100, 100, 100), 255);
        assert_eq!(engine::scale_brightness(255, 50, 100, 100), 128);
        assert_eq!(engine::scale_brightness(255, 50, 50, 100), 64);
        assert_eq!(engine::scale_brightness(255, 0, 100, 100), 0);
        assert_eq!(engine::scale_brightness(1, 50, 100, 100), 1);
        assert_eq!(engine::scale_brightness(1, 100, 0, 100), 0);

        let mut hw = FakeHw::new(two_leds());
        let mut eng = Engine::new(two_leds());
        let mut values = Values::new();
        values.insert("Device.LEDs.BrightnessLimiter".into(), "50".into());
        let (pic, _) = eng.reconcile(&mut hw, &values, &two_rows(), Instant::now());
        assert_eq!(hw.brightness["green:power"], (128, None));
        assert_eq!(hw.brightness["blue:wan"], (0, None));
        assert_eq!(pic.get("Device.LEDs.LED.1.Status"), Some("InUse"));
        assert_eq!(pic.get("Device.LEDs.LED.2.Status"), Some("InUse"));
    }

    #[test]
    fn cycle_runs_in_order_and_returns_to_default() {
        let mut hw = FakeHw::new(two_leds());
        let mut eng = Engine::new(two_leds());
        let mut values = Values::new();
        values.insert("Device.LEDs.LED.1.CyclePeriodRepetitions".into(), "1".into());
        // Add step 2 first to verify Order sorting.
        values.insert("Device.LEDs.LED.1.CycleElement.2.Enable".into(), "true".into());
        values.insert("Device.LEDs.LED.1.CycleElement.2.Order".into(), "2".into());
        values.insert("Device.LEDs.LED.1.CycleElement.2.Color".into(), "000000".into());
        values.insert("Device.LEDs.LED.1.CycleElement.2.Duration".into(), "100".into());
        values.insert("Device.LEDs.LED.1.CycleElement.1.Enable".into(), "true".into());
        values.insert("Device.LEDs.LED.1.CycleElement.1.Order".into(), "1".into());
        values.insert("Device.LEDs.LED.1.CycleElement.1.Color".into(), "00ff00".into());
        values.insert("Device.LEDs.LED.1.CycleElement.1.Duration".into(), "100".into());
        values.insert("Device.LEDs.LED.1.CycleElement.1.Brightness".into(), "50".into());

        let t0 = Instant::now();
        let (pic, wake) = eng.reconcile(&mut hw, &values, &two_rows(), t0);
        assert_eq!(pic.get("Device.LEDs.LED.1.Status"), Some("Controlled"));
        assert_eq!(
            pic.get("Device.LEDs.LED.1.CurrentCycleElement.CycleElementReference"),
            Some("Device.LEDs.LED.1.CycleElement.1")
        );
        assert_eq!(hw.brightness["green:power"], (128, Some([0, 255, 0])));
        assert!(wake.is_some());

        let (pic, _) = eng.reconcile(&mut hw, &values, &two_rows(), t0 + Duration::from_millis(120));
        assert_eq!(pic.get("Device.LEDs.LED.1.Status"), Some("Controlled"));
        assert_eq!(pic.get("Device.LEDs.LED.1.CurrentCycleElement.Color"), Some("000000"));
        assert_eq!(hw.brightness["green:power"], (0, Some([0, 0, 0])));

        let (pic, _) = eng.reconcile(&mut hw, &values, &two_rows(), t0 + Duration::from_millis(220));
        assert_eq!(pic.get("Device.LEDs.LED.1.Status"), Some("InUse"));
        assert_eq!(pic.get("Device.LEDs.LED.1.CurrentCycleElement.CycleElementReference"), Some(""));
        assert_eq!(hw.brightness["green:power"], (255, None));
    }

    #[test]
    fn infinite_cycle_loops_and_disable_overrides() {
        let mut hw = FakeHw::new(two_leds());
        let mut eng = Engine::new(two_leds());
        let mut values = Values::new();
        values.insert("Device.LEDs.LED.1.CyclePeriodRepetitions".into(), "-1".into());
        values.insert("Device.LEDs.LED.1.CycleElement.1.Order".into(), "1".into());
        values.insert("Device.LEDs.LED.1.CycleElement.1.Duration".into(), "50".into());
        values.insert("Device.LEDs.LED.1.CycleElement.2.Order".into(), "2".into());
        values.insert("Device.LEDs.LED.1.CycleElement.2.Color".into(), "000000".into());
        values.insert("Device.LEDs.LED.1.CycleElement.2.Duration".into(), "50".into());

        let t0 = Instant::now();
        let (pic, _) = eng.reconcile(&mut hw, &values, &two_rows(), t0);
        assert_eq!(pic.get("Device.LEDs.LED.1.Status"), Some("Controlled"));
        let (pic, _) = eng.reconcile(&mut hw, &values, &two_rows(), t0 + Duration::from_millis(110));
        assert_eq!(pic.get("Device.LEDs.LED.1.Status"), Some("Controlled"));
        assert_eq!(hw.brightness["green:power"], (255, Some([255, 255, 255])));

        values.insert("Device.LEDs.LED.1.Enable".into(), "false".into());
        let (pic, _) = eng.reconcile(&mut hw, &values, &two_rows(), t0 + Duration::from_millis(120));
        assert_eq!(pic.get("Device.LEDs.LED.1.Status"), Some("Disabled"));
        assert_eq!(hw.brightness["green:power"], (0, None));
    }

    #[test]
    fn triggers_fallback_and_errors() {
        let mut hw = FakeHw::new(two_leds());
        hw.fail_netdev = true;
        let mut eng = Engine::new(two_leds());
        let mut values = Values::new();
        values.insert("Device.LEDs.LED.1.X_ISPX-CO_Trigger".into(), "wan".into());
        values.insert("Device.LEDs.LED.2.X_ISPX-CO_Trigger".into(), "netdev:eth0".into());
        values.insert("Device.IP.Interface.1.Alias".into(), "internet".into());
        values.insert("Device.IP.Interface.1.Status".into(), "Up".into());
        values.insert("Device.Ethernet.Interface.1.Name".into(), "eth0".into());
        values.insert("Device.Ethernet.Interface.1.Status".into(), "Up".into());

        let (pic, _) = eng.reconcile(&mut hw, &values, &two_rows(), Instant::now());
        assert_eq!(pic.get("Device.LEDs.LED.1.Status"), Some("InUse"));
        assert_eq!(hw.brightness["green:power"], (255, None));
        assert_eq!(hw.brightness["blue:wan"], (1, None));

        values.insert("Device.LEDs.LED.1.X_ISPX-CO_Trigger".into(), "wifi".into());
        values.insert("Device.WiFi.Radio.1.Status".into(), "Down".into());
        eng.reconcile(&mut hw, &values, &two_rows(), Instant::now());
        assert_eq!(hw.brightness["green:power"], (0, None));

        values.insert("Device.LEDs.LED.1.X_ISPX-CO_Trigger".into(), "heartbeat".into());
        eng.reconcile(&mut hw, &values, &two_rows(), Instant::now());
        assert_eq!(hw.triggers["green:power"], ("heartbeat".into(), None));

        hw.fail_name = Some("blue:wan".into());
        values.insert("Device.LEDs.LED.2.X_ISPX-CO_Trigger".into(), "none".into());
        let (pic, _) = eng.reconcile(&mut hw, &values, &two_rows(), Instant::now());
        assert_eq!(pic.get("Device.LEDs.LED.2.Status"), Some("Error"));
    }

    #[test]
    fn check_rejects_bad_trigger_names() {
        let mut bad = Values::new();
        bad.insert("Device.LEDs.LED.1.X_ISPX-CO_Trigger".into(), "foo bar".into());
        assert!(engine::check(&bad).is_some());
        bad.insert("Device.LEDs.LED.1.X_ISPX-CO_Trigger".into(), "../bad".into());
        assert!(engine::check(&bad).is_some());
        bad.insert("Device.LEDs.LED.1.X_ISPX-CO_Trigger".into(), "netdev:".into());
        assert!(engine::check(&bad).is_some());
        bad.insert("Device.LEDs.LED.1.X_ISPX-CO_Trigger".into(), "netdev:eth0".into());
        assert!(engine::check(&bad).is_none());
        bad.insert("Device.LEDs.LED.1.X_ISPX-CO_Trigger".into(), "heartbeat".into());
        assert!(engine::check(&bad).is_none());
    }

    #[test]
    fn wps_and_mesh_triggers_react_to_dataelements() {
        let mut hw = FakeHw::new(two_leds());
        let mut eng = Engine::new(two_leds());
        let mut values = Values::new();
        values.insert("Device.LEDs.LED.1.X_ISPX-CO_Trigger".into(), "wps".into());
        values.insert("Device.LEDs.LED.2.X_ISPX-CO_Trigger".into(), "mesh".into());

        // Pairing window blinks both wps and single-LED mesh indicators.
        values.insert("Device.WiFi.DataElements.Network.Device.1.WPS.Status".into(), "InProgress".into());
        eng.reconcile(&mut hw, &values, &two_rows(), Instant::now());
        assert_eq!(hw.triggers["green:power"], ("timer".into(), None));
        assert_eq!(hw.triggers["blue:wan"], ("timer".into(), None));

        // Joined confirmation and healthy backhaul turn solid on.
        values.insert("Device.WiFi.DataElements.Network.Device.1.WPS.Status".into(), "Configured".into());
        values.insert("Device.WiFi.DataElements.Network.Device.1.X_ISPX-CO_JoinState".into(), "Joined".into());
        values.insert("Device.WiFi.DataElements.Network.Device.1.X_ISPX-CO_MeshState".into(), "Connected".into());
        eng.reconcile(&mut hw, &values, &two_rows(), Instant::now());
        assert_eq!(hw.brightness["green:power"], (255, None));
        assert_eq!(hw.brightness["blue:wan"], (1, None));

        // Weak backhaul pulses slowly; rejected WPS blinks fault.
        values.insert("Device.WiFi.DataElements.Network.Device.1.WPS.Status".into(), "Error".into());
        values.insert("Device.WiFi.DataElements.Network.Device.1.X_ISPX-CO_MeshState".into(), "Weak".into());
        eng.reconcile(&mut hw, &values, &two_rows(), Instant::now());
        assert_eq!(hw.triggers["green:power"], ("timer".into(), None));
        assert_eq!(hw.triggers["blue:wan"], ("heartbeat".into(), None));
    }

    #[test]
    fn voice_and_voice_fault_triggers_react_to_two_sip_clients() {
        let mut hw = FakeHw::new(two_leds());
        let mut eng = Engine::new(two_leds());
        let mut values = Values::new();
        values.insert("Device.LEDs.LED.1.X_ISPX-CO_Trigger".into(), "voice".into());
        values.insert("Device.LEDs.LED.2.X_ISPX-CO_Trigger".into(), "voice-fault".into());

        // No enabled clients: both off.
        eng.reconcile(&mut hw, &values, &two_rows(), Instant::now());
        assert_eq!(hw.brightness["green:power"], (0, None));
        assert_eq!(hw.brightness["blue:wan"], (0, None));

        // Client 1 registering: voice blinks, fault off.
        values.insert("Device.Services.VoiceService.1.SIP.Client.1.Enable".into(), "true".into());
        values.insert("Device.Services.VoiceService.1.SIP.Client.1.Status".into(), "Registering".into());
        eng.reconcile(&mut hw, &values, &two_rows(), Instant::now());
        assert_eq!(hw.triggers["green:power"], ("timer".into(), None));
        assert_eq!(hw.brightness["blue:wan"], (0, None));

        // Client 1 up, client 2 registration error: both solid on.
        values.insert("Device.Services.VoiceService.1.SIP.Client.1.Status".into(), "Up".into());
        values.insert("Device.Services.VoiceService.1.SIP.Client.2.Enable".into(), "true".into());
        values.insert("Device.Services.VoiceService.1.SIP.Client.2.Status".into(), "Error_Registration".into());
        eng.reconcile(&mut hw, &values, &two_rows(), Instant::now());
        assert_eq!(hw.brightness["green:power"], (255, None));
        assert_eq!(hw.brightness["blue:wan"], (1, None));

        // Client 2 recovers: voice solid on, fault off.
        values.insert("Device.Services.VoiceService.1.SIP.Client.2.Status".into(), "Up".into());
        eng.reconcile(&mut hw, &values, &two_rows(), Instant::now());
        assert_eq!(hw.brightness["green:power"], (255, None));
        assert_eq!(hw.brightness["blue:wan"], (0, None));
    }
}
