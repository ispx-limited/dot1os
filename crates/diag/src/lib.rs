//! The `diag` manager: unprivileged (`packets` right only) TR-181 diagnostics
//! and bounded in-memory ring-buffer logs (`Device.DeviceInfo.VendorLogFile.`).

mod dns;
mod http;
mod icmp;
mod logs;
mod objects;

pub use objects::defs;

use dot1os_sdk::{Bus, Next, Picture, Values};
use dot1os_tls::Authorities;
use logs::{LogStore, MAX_BYTES};
use objects::{DOWNLOAD, IP_DIAG, IP_PING, NS_LOOKUP, TRACE_ROUTE, UPLOAD, VENDOR_LOGS, VendorLogFile, capabilities};
use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

const FLUSH_EVERY: Duration = Duration::from_millis(100);

#[derive(Debug, PartialEq)]
enum Done {
    Diag(u64, BTreeMap<String, String>),
    Upload(u64, Result<(), String>),
}

pub fn run() -> io::Result<()> {
    let mut bus =
        Bus::<Done>::open(defs(), &["Device.IP.Interface.", "Device.DNS.Client.", "Device.DNS.Relay."], || {})?;
    let tell = bus.teller();
    let authorities = std::env::var("DOT1OS_USP_AUTHORITY")
        .ok()
        .filter(|s| !s.is_empty())
        .map_or(Authorities::Public, |p| Authorities::File(PathBuf::from(p)));

    bus.say(IP_DIAG, &capabilities())?;

    let mut logs = LogStore::default();
    let mut last_flush = Instant::now();
    let mut active_diag: Option<u64> = None;

    loop {
        let wait =
            if logs.has_dirty() { FLUSH_EVERY.saturating_sub(last_flush.elapsed()) } else { Duration::from_secs(30) };
        match bus.next(wait)? {
            Next::Log { source, time, line } => {
                logs.push(&source, time, &line);
                if logs.has_new() || last_flush.elapsed() >= FLUSH_EVERY {
                    flush_logs(&mut bus, &mut logs)?;
                    last_flush = Instant::now();
                }
            }
            Next::Run(id, path, args) => {
                if let Some(index) = vendor_log_upload_index(&path) {
                    let Some((_alias, content)) = logs.content_by_index(index) else {
                        bus.ran(id, Err("log file not found".into()))?;
                        continue;
                    };
                    let url = arg(&args, "URL");
                    let user = arg(&args, "Username");
                    let pass = arg(&args, "Password");
                    let ca = arg(&args, "CABundle");
                    let auth = authorities.clone();
                    let tell = tell.clone();
                    thread::spawn(move || {
                        let res = http::upload_log(&url, &user, &pass, &ca, &auth, &content);
                        let _ = tell(Done::Upload(id, res));
                    });
                    continue;
                }
                if active_diag.is_some() {
                    bus.ran(id, Err("another diagnostic is already running".into()))?;
                    continue;
                }
                let iface = resolve_interface(&bus.values, &arg(&args, "Interface"));
                let dns_fallbacks = fallback_dns_servers(&bus.values);
                let auth = authorities.clone();
                let tell = tell.clone();
                active_diag = Some(id);
                thread::spawn(move || {
                    let out = match path.as_str() {
                        IP_PING => icmp::run_ping(&icmp::PingRequest {
                            host: arg(&args, "Host"),
                            protocol: arg(&args, "ProtocolVersion"),
                            interface: iface,
                            count: arg_u32(&args, "NumberOfRepetitions", 4),
                            timeout_ms: arg_u32(&args, "Timeout", 1000),
                            block_size: arg_u32(&args, "DataBlockSize", 56),
                            dscp: arg_u32(&args, "DSCP", 0),
                        }),
                        TRACE_ROUTE => icmp::run_traceroute(&icmp::TraceRequest {
                            host: arg(&args, "Host"),
                            protocol: arg(&args, "ProtocolVersion"),
                            interface: iface,
                            tries: arg_u32(&args, "NumberOfTries", 1),
                            timeout_ms: arg_u32(&args, "Timeout", 1000),
                            block_size: arg_u32(&args, "DataBlockSize", 38),
                            dscp: arg_u32(&args, "DSCP", 0),
                            max_hops: arg_u32(&args, "MaxHopCount", 30),
                        }),
                        NS_LOOKUP => dns::run_nslookup(
                            &dns::NsRequest {
                                host_name: arg(&args, "HostName"),
                                dns_server: arg(&args, "DNSServer"),
                                interface: iface,
                                timeout_ms: arg_u32(&args, "Timeout", 2000),
                                repetitions: arg_u32(&args, "NumberOfRepetitions", 1),
                            },
                            &dns_fallbacks,
                        ),
                        DOWNLOAD => http::run_download(&http::SpeedRequest {
                            url: arg(&args, "DownloadURL"),
                            protocol: arg(&args, "ProtocolVersion"),
                            interface: iface,
                            dscp: arg_u32(&args, "DSCP", 0),
                            connections: arg_u32(&args, "NumberOfConnections", 1),
                            duration_secs: arg_u32(&args, "TimeBasedTestDuration", 0),
                            test_file_length: 0,
                            authorities: auth,
                        }),
                        UPLOAD => http::run_upload(&http::SpeedRequest {
                            url: arg(&args, "UploadURL"),
                            protocol: arg(&args, "ProtocolVersion"),
                            interface: iface,
                            dscp: arg_u32(&args, "DSCP", 0),
                            connections: arg_u32(&args, "NumberOfConnections", 1),
                            duration_secs: arg_u32(&args, "TimeBasedTestDuration", 0),
                            test_file_length: arg_u64(&args, "TestFileLength", 1024 * 1024),
                            authorities: auth,
                        }),
                        _ => {
                            let mut err = BTreeMap::new();
                            err.insert("Status".into(), "Error_Internal".into());
                            err
                        }
                    };
                    let _ = tell(Done::Diag(id, out));
                });
            }
            Next::Own(Done::Diag(id, out)) => {
                if active_diag == Some(id) {
                    active_diag = None;
                }
                bus.ran_values(id, out)?;
            }
            Next::Own(Done::Upload(id, res)) => match res {
                Ok(()) => bus.ran(id, Ok(Picture::default()))?,
                Err(why) => bus.ran(id, Err(why))?,
            },
            Next::Quiet => {
                if logs.has_dirty() {
                    flush_logs(&mut bus, &mut logs)?;
                    last_flush = Instant::now();
                }
            }
            Next::Changed | Next::Check(..) | Next::Event { .. } => {}
        }
    }
}

fn flush_logs(bus: &mut Bus<Done>, logs: &mut LogStore) -> io::Result<()> {
    let dirty = logs.take_dirty();
    for (index, alias, name, content) in dirty {
        bus.say(
            &format!("{VENDOR_LOGS}{index}."),
            &VendorLogFile {
                Alias: alias.into(),
                Name: name.into(),
                MaximumSize: MAX_BYTES as u32,
                Persistent: false,
                Content: content.into(),
            },
        )?;
    }
    Ok(())
}

fn arg(args: &Values, key: &str) -> String {
    args.get(key).cloned().unwrap_or_default()
}

fn arg_u32(args: &Values, key: &str, default: u32) -> u32 {
    args.get(key).and_then(|v| v.parse::<u32>().ok()).filter(|&v| v > 0).unwrap_or(default)
}

fn arg_u64(args: &Values, key: &str, default: u64) -> u64 {
    args.get(key).and_then(|v| v.parse::<u64>().ok()).filter(|&v| v > 0).unwrap_or(default)
}

fn vendor_log_upload_index(path: &str) -> Option<u32> {
    let rest = path.strip_prefix(VENDOR_LOGS)?;
    let num = rest.strip_suffix(".Upload()")?;
    num.parse::<u32>().ok()
}

fn resolve_interface(values: &Values, raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let row = if raw.ends_with('.') { raw.to_string() } else { format!("{raw}.") };
    if let Some(name) = values.get(&format!("{row}Name")).filter(|s| !s.is_empty()) {
        return Some(name.clone());
    }
    if row.starts_with("Device.IP.Interface.") {
        return None;
    }
    Some(raw.to_string())
}

fn fallback_dns_servers(values: &Values) -> Vec<String> {
    let mut out = Vec::new();
    for (k, v) in values {
        if k.starts_with("Device.DNS.Client.Server.") && k.ends_with(".DNSServer") && !v.is_empty() {
            out.push(v.clone());
        }
    }
    out
}
