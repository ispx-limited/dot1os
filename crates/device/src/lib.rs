//! The device manager: who the gateway is and how it is doing.
//!
//! Who made it and which model it is are in the file of its model, and come as
//! settings. So does the serial number, until it is read from the router.

use dot1os_sdk::{Bus, Def, Number, Object, Picture, Text, Time, choice, object};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;
use std::time::Duration;

const EVERY: Duration = Duration::from_secs(10);
const INFO: &str = "Device.DeviceInfo.";
const MEMORY: &str = "Device.DeviceInfo.MemoryStatus.";
const PROCESS: &str = "Device.DeviceInfo.ProcessStatus.";
const SENSORS: &str = "Device.DeviceInfo.TemperatureStatus.TemperatureSensor.";

object! {
    /// What it is. This does not change while it runs.
    pub status struct Identity in "Device.DeviceInfo." {
        Manufacturer: Text<64>,
        ManufacturerOUI: Text<6>,
        ModelName: Text<64>,
        ProductClass: Text<64>,
        SerialNumber: Text<64>,
        HardwareVersion: Text<64>,
        SoftwareVersion: Text<64>,
    }
}
object! {
    pub status struct Running in "Device.DeviceInfo." { UpTime: u32 }
}
object! {
    /// In kilobytes.
    pub status struct Memory in "Device.DeviceInfo.MemoryStatus." {
        Total: Option<u32>,
        Free: Option<u32>,
    }
}
object! {
    pub status struct ProcessStatus in "Device.DeviceInfo.ProcessStatus." {
        CPUUsage: Option<Number<0, 100>>,
    }
}
choice!(SensorStatus { Disabled, Enabled, Error });
object! {
    /// Temperature reading in degrees Celsius from thermal zones or hwmon sensors.
    pub status struct TemperatureSensor in "Device.DeviceInfo.TemperatureStatus.TemperatureSensor.{i}." by Name {
        Enable: bool,
        Status: SensorStatus,
        Name: Text<64>,
        Value: Option<Number<-274, 1000>>,
        LastUpdate: Time,
        MinValue: Option<Number<-274, 1000>>,
        MinTime: Time,
        MaxValue: Option<Number<-274, 1000>>,
        MaxTime: Time,
    }
}
object! {
    /// What the provider calls it.
    pub config struct Names in "Device.DeviceInfo." {
        FriendlyName: Text<32> = "",
        ProvisioningCode: Text<64> = "",
    }
}

/// The parameters this manager answers for.
pub fn defs() -> Vec<Def> {
    [Identity::defs(), Running::defs(), Memory::defs(), ProcessStatus::defs(), TemperatureSensor::defs(), Names::defs()]
        .concat()
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct SensorHistory {
    last_update: Time,
    min: Option<(i64, Time)>,
    max: Option<(i64, Time)>,
}

impl SensorHistory {
    fn record(&mut self, value: i64, now: Time) {
        self.last_update = now;
        if self.min.is_none_or(|(m, _)| value < m) {
            self.min = Some((value, now));
        }
        if self.max.is_none_or(|(m, _)| value > m) {
            self.max = Some((value, now));
        }
    }
}

pub fn run() -> io::Result<()> {
    let mut bus = Bus::<()>::open(defs(), &[], || {})?;
    let setting = |name: &str, or: &str| std::env::var(name).unwrap_or_else(|_| or.into()).into();
    let model = std::env::var("DOT1OS_MODEL").unwrap_or_else(|_| "container".into());
    let identity = Identity {
        Manufacturer: setting("DOT1OS_MANUFACTURER", ""),
        ManufacturerOUI: std::env::var("DOT1OS_OUI").unwrap_or_else(|_| "000000".into()).into(),
        ProductClass: setting("DOT1OS_CLASS", &model),
        ModelName: model.into(),
        SerialNumber: setting("DOT1OS_SERIAL", "0"),
        HardwareVersion: setting("DOT1OS_HARDWARE", ""),
        SoftwareVersion: setting("DOT1OS_VERSION", env!("CARGO_PKG_VERSION")),
    };
    // Not by the time of day, which is set after the start and would add years.
    let now = || dot1os_clock::running().as_secs();
    let started = std::env::var("DOT1OS_STARTED").ok().and_then(|text| text.parse::<u64>().ok()).unwrap_or_else(now);
    let mut prev_cpu = None;
    let mut last_usage = None;
    let mut sensor_hist = BTreeMap::<String, SensorHistory>::new();
    loop {
        let mut said = Picture::default();
        said.say(INFO, &identity);
        said.say(INFO, &Running { UpTime: now().saturating_sub(started) as u32 });
        let meminfo = fs::read_to_string("/proc/meminfo").unwrap_or_default();
        let memory = Memory { Total: kilobytes(&meminfo, "MemTotal:"), Free: kilobytes(&meminfo, "MemFree:") };
        said.say(MEMORY, &memory);
        let stat = fs::read_to_string("/proc/stat").unwrap_or_default();
        (prev_cpu, last_usage) = sample_cpu(prev_cpu, last_usage, &stat);
        said.say(PROCESS, &ProcessStatus { CPUUsage: last_usage.map(|u| Number(i64::from(u))) });
        let wall = Time::now();
        let sensors = read_sensors(Path::new("/sys/class"));
        for (name, reading) in sensors {
            let hist = sensor_hist.entry(name.clone()).or_default();
            let (status, value) = match reading {
                Ok(c) => {
                    let clamped = c.clamp(-274, 1000);
                    hist.record(clamped, wall);
                    (SensorStatus::Enabled, Some(Number(clamped)))
                }
                Err(()) => (SensorStatus::Error, None),
            };
            said.say_in(
                SENSORS,
                &TemperatureSensor {
                    Enable: true,
                    Status: status,
                    Name: name.into(),
                    Value: value,
                    LastUpdate: hist.last_update,
                    MinValue: hist.min.map(|(v, _)| Number(v)),
                    MinTime: hist.min.map(|(_, t)| t).unwrap_or_default(),
                    MaxValue: hist.max.map(|(v, _)| Number(v)),
                    MaxTime: hist.max.map(|(_, t)| t).unwrap_or_default(),
                },
            );
        }
        bus.show(said)?;
        let wait = if last_usage.is_none() && prev_cpu.is_some() { Duration::from_millis(200) } else { EVERY };
        bus.next(wait)?;
    }
}

fn kilobytes(meminfo: &str, label: &str) -> Option<u32> {
    meminfo.lines().find_map(|line| line.strip_prefix(label))?.split_whitespace().next()?.parse().ok()
}

/// Updates CPU sample and keeps the previous usage on zero-delta ticks so `bus.show` never withdraws `CPUUsage`.
fn sample_cpu(prev: Option<(u64, u64)>, last_usage: Option<u32>, stat: &str) -> (Option<(u64, u64)>, Option<u32>) {
    let (next_cpu, usage) = cpu_usage(prev, stat);
    if usage.is_some() {
        (next_cpu, usage)
    } else if prev.is_none() {
        (next_cpu, last_usage)
    } else {
        (prev, last_usage)
    }
}

/// Parses `/proc/stat` aggregate `cpu` line and returns `(next_sample, usage_percent)`.
fn cpu_usage(prev: Option<(u64, u64)>, stat: &str) -> (Option<(u64, u64)>, Option<u32>) {
    let Some(line) = stat.lines().find(|l| l.starts_with("cpu ")) else {
        return (prev, None);
    };
    let mut vals = line.split_whitespace().skip(1).take(8).map(|s| s.parse::<u64>().ok());
    let mut nums = [0u64; 8];
    let mut count = 0usize;
    for slot in &mut nums {
        match vals.next() {
            Some(Some(v)) => {
                *slot = v;
                count += 1;
            }
            Some(None) => return (prev, None),
            None => break,
        }
    }
    if count < 4 {
        return (prev, None);
    }
    let total: u64 = nums[..count].iter().sum();
    let idle = nums[3].saturating_add(nums[4]);
    let usage = match prev {
        Some((p_total, p_idle)) => {
            let dt = total.saturating_sub(p_total);
            let di = idle.saturating_sub(p_idle);
            (dt > 0).then(|| (dt.saturating_sub(di).saturating_mul(100) / dt).min(100) as u32)
        }
        None => (total > 0).then(|| (total.saturating_sub(idle).saturating_mul(100) / total).min(100) as u32),
    };
    (Some((total, idle)), usage)
}

fn read_trimmed(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn millideg_to_c(raw: &str) -> Result<i64, ()> {
    let m = raw.trim().parse::<i64>().map_err(|_| ())?;
    Ok((m + if m >= 0 { 500 } else { -500 }) / 1000)
}

fn push_unique(
    out: &mut Vec<(String, Result<i64, ()>)>,
    counts: &mut BTreeMap<String, u32>,
    base: String,
    val: Result<i64, ()>,
) {
    let n = counts.entry(base.clone()).or_insert(0);
    let name = if *n == 0 { base } else { format!("{base}-{n}") };
    *n += 1;
    out.push((name, val));
}

/// Reads temperature sensors from `thermal/thermal_zone*`, falling back to `hwmon/hwmon*/temp*_input`.
fn read_sensors(sys_class: &Path) -> Vec<(String, Result<i64, ()>)> {
    let mut out = Vec::new();
    let mut seen = BTreeMap::new();
    let mut zones: Vec<_> = fs::read_dir(sys_class.join("thermal"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_str().is_some_and(|n| n.starts_with("thermal_zone")))
        .collect();
    zones.sort_by_key(|e| e.file_name());
    for zone in zones {
        let dir = zone.path();
        let label = read_trimmed(&dir.join("type")).unwrap_or_else(|| zone.file_name().to_string_lossy().into_owned());
        let val = read_trimmed(&dir.join("temp")).ok_or(()).and_then(|s| millideg_to_c(&s));
        push_unique(&mut out, &mut seen, label, val);
    }
    if !out.is_empty() {
        return out;
    }
    let mut hwmons: Vec<_> = fs::read_dir(sys_class.join("hwmon"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_str().is_some_and(|n| n.starts_with("hwmon")))
        .collect();
    hwmons.sort_by_key(|e| e.file_name());
    for hm in hwmons {
        let dir = hm.path();
        let chip = read_trimmed(&dir.join("name")).unwrap_or_else(|| hm.file_name().to_string_lossy().into_owned());
        let mut inputs: Vec<_> = fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let n = e.file_name().to_str()?.to_string();
                let stem = n.strip_suffix("_input")?.to_string();
                stem.starts_with("temp").then_some((n, stem))
            })
            .collect();
        inputs.sort_by(|a, b| a.0.cmp(&b.0));
        for (file, stem) in inputs {
            let label = read_trimmed(&dir.join(format!("{stem}_label"))).unwrap_or_else(|| format!("{chip}-{stem}"));
            let val = read_trimmed(&dir.join(file)).ok_or(()).and_then(|s| millideg_to_c(&s));
            push_unique(&mut out, &mut seen, label, val);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_is_read_in_kilobytes() {
        let text = "MemTotal:         505732 kB\nMemFree:          146124 kB\n";
        assert_eq!(kilobytes(text, "MemFree:"), Some(146124));
        assert_eq!(kilobytes(text, "Missing:"), None);
    }

    #[test]
    fn cpu_usage_computes_first_delta_bounds_and_errors() {
        let (s1, u1) = cpu_usage(None, "cpu  25 0 25 50 0 0 0 0\n");
        assert_eq!((s1, u1), (Some((100, 50)), Some(50)));
        let (s2, u2) = cpu_usage(s1, "cpu  50 0 50 100 0 0 0 0\n");
        assert_eq!((s2, u2), (Some((200, 100)), Some(50)));
        let (s3, u3) = cpu_usage(s2, "cpu  150 0 50 100 0 0 0 0\n");
        assert_eq!((s3, u3), (Some((300, 100)), Some(100)));
        let (s4, u4) = cpu_usage(s3, "cpu  150 0 50 190 10 0 0 0\n");
        assert_eq!((s4, u4), (Some((400, 200)), Some(0)));
        assert_eq!(cpu_usage(s4, "bogus"), (s4, None));
        assert_eq!(cpu_usage(s4, "cpu  1 2 3\n"), (s4, None));

        // Zero-jiffy consecutive reads (such as immediately after Bus::open's queued Changed) keep prior CPUUsage.
        let line = "cpu  25 0 25 50 0 0 0 0\n";
        let (p1, u1) = sample_cpu(None, None, line);
        assert_eq!((p1, u1), (Some((100, 50)), Some(50)));
        let (p2, u2) = sample_cpu(p1, u1, line);
        assert_eq!((p2, u2), (Some((100, 50)), Some(50)));
    }

    #[test]
    fn read_sensors_handles_thermal_duplicates_errors_and_hwmon_fallback() {
        let root = std::env::temp_dir().join(format!("dot1os-device-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let tz0 = root.join("thermal/thermal_zone0");
        let tz1 = root.join("thermal/thermal_zone1");
        let tz2 = root.join("thermal/thermal_zone2");
        fs::create_dir_all(&tz0).unwrap();
        fs::create_dir_all(&tz1).unwrap();
        fs::create_dir_all(&tz2).unwrap();
        fs::write(tz0.join("type"), "cpu-thermal\n").unwrap();
        fs::write(tz0.join("temp"), "54600\n").unwrap();
        fs::write(tz1.join("type"), "cpu-thermal\n").unwrap();
        fs::write(tz1.join("temp"), "61200\n").unwrap();
        fs::write(tz2.join("type"), "broken\n").unwrap();
        fs::write(tz2.join("temp"), "nan\n").unwrap();

        let readings = read_sensors(&root);
        assert_eq!(
            readings,
            vec![("cpu-thermal".into(), Ok(55)), ("cpu-thermal-1".into(), Ok(61)), ("broken".into(), Err(())),]
        );

        let mut hist = SensorHistory::default();
        hist.record(55, Time(Some(10)));
        hist.record(61, Time(Some(20)));
        hist.record(52, Time(Some(30)));
        assert_eq!(hist.min, Some((52, Time(Some(30)))));
        assert_eq!(hist.max, Some((61, Time(Some(20)))));
        assert_eq!(hist.last_update, Time(Some(30)));

        // Hwmon fallback when no thermal zones exist.
        fs::remove_dir_all(root.join("thermal")).unwrap();
        let hm = root.join("hwmon/hwmon0");
        fs::create_dir_all(&hm).unwrap();
        fs::write(hm.join("name"), "coretemp\n").unwrap();
        fs::write(hm.join("temp1_input"), "43100\n").unwrap();
        fs::write(hm.join("temp2_label"), "wifi-phy\n").unwrap();
        fs::write(hm.join("temp2_input"), "48900\n").unwrap();
        assert_eq!(read_sensors(&root), vec![("coretemp-temp1".into(), Ok(43)), ("wifi-phy".into(), Ok(49))]);
        let _ = fs::remove_dir_all(&root);
    }
}
