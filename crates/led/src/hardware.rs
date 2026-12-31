//! Linux `/sys/class/leds` access behind a trait for host testing.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// One discovered LED entry in sysfs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SysLed {
    pub name: String,
    pub max_brightness: u32,
    pub initial_trigger: String,
    pub initial_brightness: u32,
}

/// Hardware boundary for LED discovery and control.
pub trait Hardware {
    fn discover(&self) -> Vec<SysLed>;
    fn set_brightness(&mut self, name: &str, value: u32, color: Option<[u8; 3]>) -> io::Result<()>;
    fn set_trigger(&mut self, name: &str, trigger: &str, device: Option<&str>) -> io::Result<()>;
}

/// Sysfs-backed LED controller rooted at `/sys/class/leds` (or a test folder).
pub struct Sysfs {
    root: PathBuf,
}

impl Sysfs {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn read_u32(dir: &Path, attr: &str, fallback: u32) -> u32 {
        fs::read_to_string(dir.join(attr)).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(fallback)
    }

    fn active_trigger(dir: &Path) -> String {
        let Ok(text) = fs::read_to_string(dir.join("trigger")) else {
            return "none".into();
        };
        parse_active_trigger(&text).unwrap_or("none").into()
    }

    fn write_attr(dir: &Path, attr: &str, value: &str) -> io::Result<()> {
        fs::write(dir.join(attr), value)
    }
}

/// Extracts the bracketed active trigger from Linux sysfs `trigger` contents.
pub(crate) fn parse_active_trigger(text: &str) -> Option<&str> {
    text.split_whitespace().find_map(|tok| tok.strip_prefix('[').and_then(|s| s.strip_suffix(']')))
}

impl Hardware for Sysfs {
    fn discover(&self) -> Vec<SysLed> {
        let Ok(entries) = fs::read_dir(&self.root) else {
            return Vec::new();
        };
        let mut leds = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            let max_brightness = Self::read_u32(&dir, "max_brightness", 1).max(1);
            let initial_trigger = Self::active_trigger(&dir);
            let initial_brightness = Self::read_u32(&dir, "brightness", 0).min(max_brightness);
            leds.push(SysLed { name: name.to_string(), max_brightness, initial_trigger, initial_brightness });
        }
        leds.sort_by(|a, b| a.name.cmp(&b.name));
        leds
    }

    fn set_brightness(&mut self, name: &str, value: u32, color: Option<[u8; 3]>) -> io::Result<()> {
        let dir = self.root.join(name);
        if dir.join("trigger").exists() && Self::active_trigger(&dir) != "none" {
            Self::write_attr(&dir, "trigger", "none")?;
        }
        if let Some([r, g, b]) = color
            && dir.join("multi_intensity").exists()
        {
            Self::write_attr(&dir, "multi_intensity", &format!("{r} {g} {b}"))?;
        }
        Self::write_attr(&dir, "brightness", &value.to_string())
    }

    fn set_trigger(&mut self, name: &str, trigger: &str, device: Option<&str>) -> io::Result<()> {
        let dir = self.root.join(name);
        Self::write_attr(&dir, "trigger", trigger)?;
        if trigger == "netdev"
            && let Some(dev) = device
        {
            ignore_not_found(Self::write_attr(&dir, "device_name", dev))?;
            for flag in ["link", "tx", "rx"] {
                ignore_not_found(Self::write_attr(&dir, flag, "1"))?;
            }
        }
        Ok(())
    }
}

fn ignore_not_found(res: io::Result<()>) -> io::Result<()> {
    match res {
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// Discovers LEDs under `/sys/class/leds` for `dot1os parts`.
pub fn leds() -> Vec<(String, u32)> {
    Sysfs::new("/sys/class/leds").discover().into_iter().map(|led| (led.name, led.max_brightness)).collect()
}
