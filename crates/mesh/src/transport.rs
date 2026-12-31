//! Raw Layer 2 `0x893a` transport abstraction (safe Rust via `dot1os-pppox`).

use dot1os_easymesh::ETH_TYPE_1905;
use dot1os_pppox::Wire;
use std::collections::BTreeMap;
use std::io;

/// A Layer 2 Ethernet frame transport for IEEE 1905.1 CMDUs.
pub trait Transport {
    fn sync_ports(&mut self, ports: &[(String, u32, [u8; 6])]);
    fn send_all(&self, frame: &[u8]);
    fn send_on(&self, _ifindex: u32, frame: &[u8]) {
        self.send_all(frame);
    }
    fn recv(&mut self) -> Vec<([u8; 6], Vec<u8>)>;
    fn first_mac(&self) -> Option<[u8; 6]>;
}

/// Linux `AF_PACKET` raw socket transport bound per port (no bridge forwarding needed for `01:80:c2:00:00:13`).
#[derive(Default)]
pub struct LinuxTransport {
    wires: BTreeMap<String, (u32, [u8; 6], Wire)>,
    warned_perm: bool,
}

impl Transport for LinuxTransport {
    fn sync_ports(&mut self, ports: &[(String, u32, [u8; 6])]) {
        let wanted: BTreeMap<&str, (u32, [u8; 6])> =
            ports.iter().map(|(name, idx, mac)| (name.as_str(), (*idx, *mac))).collect();
        self.wires.retain(|name, (idx, _, _)| wanted.get(name.as_str()).is_some_and(|(w, _)| *w == *idx));
        for (name, idx, mac) in ports {
            if *idx == 0 {
                continue;
            }
            if let Some((_, stored_mac, _)) = self.wires.get_mut(name) {
                if *mac != [0; 6] {
                    *stored_mac = *mac;
                }
                continue;
            }
            match Wire::open(*idx, ETH_TYPE_1905) {
                Ok(wire) => {
                    self.wires.insert(name.clone(), (*idx, *mac, wire));
                }
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                    if !self.warned_perm {
                        eprintln!("mesh: raw 0x893a socket denied ({e}); running without Layer 2 transport");
                        self.warned_perm = true;
                    }
                }
                Err(e) => {
                    eprintln!("mesh: cannot open 0x893a socket on {name}: {e}");
                }
            }
        }
    }

    fn send_all(&self, frame: &[u8]) {
        for (_, mac, wire) in self.wires.values() {
            if frame.len() >= 14 {
                let mut out = frame.to_vec();
                out[6..12].copy_from_slice(mac);
                let _ = wire.send(&out);
            }
        }
    }

    fn send_on(&self, ifindex: u32, frame: &[u8]) {
        if ifindex != 0
            && frame.len() >= 14
            && let Ok(wire) = Wire::open(ifindex, ETH_TYPE_1905)
        {
            let _ = wire.send(frame);
            return;
        }
        self.send_all(frame);
    }

    fn recv(&mut self) -> Vec<([u8; 6], Vec<u8>)> {
        let mut out = Vec::new();
        let mut buf = [0u8; 2048];
        for (_, local_mac, wire) in self.wires.values() {
            loop {
                match wire.next(&mut buf) {
                    Ok(n) if n >= 14 => {
                        let src: [u8; 6] = buf[6..12].try_into().unwrap();
                        if src != *local_mac {
                            out.push((src, buf[..n].to_vec()));
                        }
                    }
                    Ok(_) => break,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(_) => break,
                }
            }
        }
        out
    }

    fn first_mac(&self) -> Option<[u8; 6]> {
        self.wires.values().map(|(_, mac, _)| *mac).find(|mac| *mac != [0; 6])
    }
}
