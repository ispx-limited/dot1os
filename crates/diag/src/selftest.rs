//! Read-only TR-181 `Device.SelfTestDiagnostics()` implementation.

use dot1os_sdk::Values;
use std::collections::BTreeMap;
use std::fs;
use std::net::{TcpListener, UdpSocket};

const MIN_AVAIL_KIB: u64 = 4096;
const MAX_RESULTS_BYTES: usize = 2048;

fn parse_mem_kib(meminfo: &str, key: &str) -> Option<u64> {
    meminfo.lines().find_map(|line| line.strip_prefix(key))?.split_whitespace().next()?.parse().ok()
}

fn build_checks(values: &Values, meminfo: &str, uptime_secs: u64, wall_secs: u64, sockets_ok: bool) -> (bool, String) {
    let mem_total = parse_mem_kib(meminfo, "MemTotal:").unwrap_or(0);
    let mem_avail = parse_mem_kib(meminfo, "MemAvailable:").or_else(|| parse_mem_kib(meminfo, "MemFree:")).unwrap_or(0);
    let mem_ok = mem_total == 0 || mem_avail >= MIN_AVAIL_KIB;

    let clock_ok = uptime_secs > 0;
    let wall_synced = wall_secs >= 1_700_000_000;

    let mut if_enabled = 0u32;
    let mut if_up = 0u32;
    let mut if_down = 0u32;
    for (k, v) in values {
        if let Some(rest) = k.strip_prefix("Device.IP.Interface.")
            && let Some((num, field)) = rest.split_once('.')
            && field == "Enable"
            && v == "true"
        {
            if_enabled += 1;
            if values.get(&format!("Device.IP.Interface.{num}.Status")).map(String::as_str) == Some("Up") {
                if_up += 1;
            } else {
                if_down += 1;
            }
        }
    }

    let dns_count = values
        .iter()
        .filter(|(k, v)| k.starts_with("Device.DNS.Client.Server.") && k.ends_with(".DNSServer") && !v.is_empty())
        .count() as u32;

    let bus_ok = !values.is_empty();
    let overall_ok = bus_ok && mem_ok && clock_ok && sockets_ok;

    let mut json = format!(
        r#"{{"bus":{{"ok":{bus_ok},"params":{}}},"memory":{{"ok":{mem_ok},"total_kib":{mem_total},"avail_kib":{mem_avail}}},"clock":{{"ok":{clock_ok},"uptime_s":{uptime_secs},"wall_synced":{wall_synced}}},"interfaces":{{"ok":true,"enabled":{if_enabled},"up":{if_up},"down":{if_down}}},"dns":{{"ok":true,"servers":{dns_count}}},"sockets":{{"ok":{sockets_ok}}}}}"#,
        values.len()
    );
    if json.len() > MAX_RESULTS_BYTES {
        json.truncate(MAX_RESULTS_BYTES);
    }
    (overall_ok, json)
}

/// Runs fast, read-only self-tests and returns TR-181 `SelfTestDiagnostics()` outputs.
pub fn run_selftest(values: &Values) -> BTreeMap<String, String> {
    let meminfo = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let uptime_secs = dot1os_clock::running().as_secs();
    let wall_secs = dot1os_clock::read().as_secs();
    let sockets_ok = UdpSocket::bind("127.0.0.1:0").is_ok() && TcpListener::bind("127.0.0.1:0").is_ok();
    let (_ok, results) = build_checks(values, &meminfo, uptime_secs, wall_secs, sockets_ok);
    let mut out = BTreeMap::new();
    out.insert("Status".into(), "Complete".into());
    out.insert("Results".into(), results);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selftest_reports_healthy_and_low_memory_states() {
        let mut values = Values::new();
        values.insert("Device.IP.Interface.1.Enable".into(), "true".into());
        values.insert("Device.IP.Interface.1.Status".into(), "Up".into());
        values.insert("Device.IP.Interface.2.Enable".into(), "true".into());
        values.insert("Device.IP.Interface.2.Status".into(), "Down".into());
        values.insert("Device.DNS.Client.Server.1.DNSServer".into(), "192.0.2.2".into());

        let (ok, json) =
            build_checks(&values, "MemTotal: 131072 kB\nMemAvailable: 65536 kB\n", 42, 1_750_000_000, true);
        assert!(ok, "{json}");
        assert!(json.contains(r#""enabled":2,"up":1,"down":1"#), "{json}");
        assert!(json.contains(r#""servers":1"#), "{json}");
        assert!(json.contains(r#""wall_synced":true"#), "{json}");

        let (low_ok, low_json) = build_checks(&values, "MemTotal: 131072 kB\nMemAvailable: 1024 kB\n", 42, 100, true);
        assert!(!low_ok, "{low_json}");
        assert!(low_json.contains(r#""memory":{"ok":false"#), "{low_json}");
        assert!(low_json.contains(r#""wall_synced":false"#), "{low_json}");
    }
}
