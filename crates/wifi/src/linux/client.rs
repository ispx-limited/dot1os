//! Manages embedded `wpa_supplicant` processes for 4-address WDS backhaul STAs (`bsta{i}`).

use super::kernel::Found;
use crate::plan::EndPointPlan;
use rustix::process::{Pid, Signal, getuid, kill_process};
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::os::unix::net::UnixDatagram;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// `wpa_supplicant` is linked into the same binary as `dot1os` (ADR 0032).
pub const WPA_SUPPLICANT: &str = "wpa_supplicant";
const FOLDER: &str = "/run/managers/wifi";
const TIDY: Duration = Duration::from_millis(500);

pub struct Client {
    child: Child,
    pub device: String,
    pub ssid_row: String,
    pub radio_place: String,
    pub mac: [u8; 6],
    conf_text: String,
    conf_path: PathBuf,
    pub connected: bool,
    pub failed: Option<String>,
}

impl Client {
    pub fn start(radio: &Found, plan: &EndPointPlan, wake: impl Fn() + Send + 'static) -> io::Result<Client> {
        let conf_text = render_config(plan);
        let conf_path = write_conf(&plan.device, &conf_text)?;
        let mut child = Command::new(std::env::current_exe()?)
            .arg(WPA_SUPPLICANT)
            .arg("-Dnl80211")
            .arg("-i")
            .arg(&plan.device)
            .arg("-c")
            .arg(&conf_path)
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        if let Some(output) = child.stdout.take() {
            thread::spawn(move || {
                for _line in BufReader::new(output).lines().map_while(Result::ok) {
                    wake();
                }
                wake();
            });
        }
        Ok(Client {
            child,
            device: plan.device.clone(),
            ssid_row: plan.ssid_row.clone(),
            radio_place: radio.place.clone(),
            mac: plan.mac,
            conf_text,
            conf_path,
            connected: false,
            failed: None,
        })
    }

    pub fn matches(&self, radio: &Found, plan: &EndPointPlan) -> bool {
        self.radio_place == radio.place
            && self.device == plan.device
            && self.conf_text == render_config(plan)
            && self.failed.is_none()
    }

    pub fn poll_alive(&mut self) {
        if let Ok(Some(status)) = self.child.try_wait() {
            self.connected = false;
            self.failed = Some(format!("wpa_supplicant exited ({status})"));
        }
    }

    pub fn send_cmd(&self, cmd: &str) -> io::Result<()> {
        let own = PathBuf::from(FOLDER).join(format!("ask-{}", self.device));
        let _ = fs::remove_file(&own);
        let socket = UnixDatagram::bind(&own)?;
        socket.set_read_timeout(Some(Duration::from_secs(1)))?;
        let target = PathBuf::from(FOLDER).join(&self.device);
        socket.send_to(cmd.as_bytes(), &target)?;
        let mut answer = vec![0u8; 1024];
        let length = socket.recv(&mut answer)?;
        let _ = fs::remove_file(&own);
        if answer[..length].starts_with(b"OK") {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "wpa_supplicant refused {cmd}: {}",
                String::from_utf8_lossy(&answer[..length]).trim()
            )))
        }
    }

    pub fn stop(mut self) {
        if let Some(pid) = Pid::from_raw(self.child.id() as i32) {
            let _ = kill_process(pid, Signal::TERM);
        }
        let started = Instant::now();
        while started.elapsed() < TIDY {
            if self.child.try_wait().ok().flatten().is_some() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        let _ = fs::remove_file(&self.conf_path);
    }
}

pub fn render_config(plan: &EndPointPlan) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "ctrl_interface={FOLDER}");
    let _ = writeln!(out, "sae_pwe=2");
    if plan.ssid.is_empty() || plan.ssid == "unconfigured" {
        return out;
    }
    let _ = writeln!(out, "network={{");
    let hex_ssid: String = plan.ssid.bytes().map(|b| format!("{b:02x}")).collect();
    let _ = writeln!(out, "    ssid={hex_ssid}");
    let _ = writeln!(out, "    scan_ssid=1");
    let _ = writeln!(out, "    multi_ap_backhaul_sta=1");
    if let Some(bssid) = plan.target_bssid {
        let _ = writeln!(out, "    bssid={bssid}");
    }
    let (key_mgmt, mfp, psk) = match (&plan.wpa3, &plan.wpa2) {
        (Some(p), None) => ("SAE", "2", p.as_str()),
        (Some(p), Some(_)) => ("SAE WPA-PSK", "1", p.as_str()),
        (None, Some(p)) => ("WPA-PSK", "1", p.as_str()),
        (None, None) => ("NONE", "0", ""),
    };
    let _ = writeln!(out, "    key_mgmt={key_mgmt}");
    let _ = writeln!(out, "    ieee80211w={mfp}");
    if !psk.is_empty() {
        let _ = writeln!(out, "    psk=\"{psk}\"");
    }
    let _ = writeln!(out, "}}");
    out
}

fn write_conf(name: &str, text: &str) -> io::Result<PathBuf> {
    fs::create_dir_all(FOLDER)?;
    let path = PathBuf::from(FOLDER).join(format!("{name}.wpas.conf"));
    let mut file = OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&path)?;
    file.write_all(text.as_bytes())?;
    Ok(path)
}

pub fn end_old_clients() {
    let Ok(entries) = fs::read_dir("/proc") else { return };
    let me = getuid().as_raw();
    for entry in entries.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|s| s.parse::<i32>().ok()) else { continue };
        if pid == std::process::id() as i32 {
            continue;
        }
        let path = entry.path();
        if fs::metadata(&path).is_ok_and(|m| m.uid() != me) {
            continue;
        }
        if let Ok(cmd) = fs::read_to_string(path.join("cmdline"))
            && cmd.split('\0').nth(1) == Some(WPA_SUPPLICANT)
            && let Some(p) = Pid::from_raw(pid)
        {
            let _ = kill_process(p, Signal::KILL);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dot1os_sdk::Mac;

    #[test]
    fn renders_multi_ap_backhaul_sta_wpa3_config() {
        let plan = EndPointPlan {
            row: "Device.WiFi.EndPoint.1.".into(),
            ssid_row: "Device.WiFi.SSID.4.".into(),
            device: "bsta1".into(),
            radio_row: "Device.WiFi.Radio.2.".into(),
            mac: [0x02, 0, 0, 0, 2, 0x21],
            ssid: "a1b2c3d4".into(),
            wpa2: None,
            wpa3: Some("secret-backhaul-pass".into()),
            target_bssid: Some(Mac([0x02, 0, 0, 0, 1, 9])),
        };
        let conf = render_config(&plan);
        assert!(conf.contains("multi_ap_backhaul_sta=1"));
        assert!(conf.contains("key_mgmt=SAE"));
        assert!(conf.contains("ieee80211w=2"));
        assert!(conf.contains("scan_ssid=1"));
        assert!(conf.contains("bssid=02:00:00:00:01:09"));
    }
}
