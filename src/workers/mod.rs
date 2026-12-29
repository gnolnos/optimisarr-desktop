//! Sharing the encoding between machines.
//!
//! `host` is this computer being in charge: it hands out pairing codes, gives queued films to
//! paired machines and takes the results back. `helper` is this computer doing the work for
//! somebody else. Both speak the original's worker protocol, so either side can also be the
//! original's own server or sidecar.

pub mod helper;
pub mod host;
pub mod measure;
pub mod protocol;
#[cfg(test)]
mod tests;

use std::net::{IpAddr, Ipv4Addr, UdpSocket};

/// This computer's own name, for the other machine's list.
pub fn computer_name() -> String {
    std::env::var("COMPUTERNAME")
        .ok()
        .or_else(sysinfo::System::host_name)
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "This computer".into())
}

/// Addresses other machines on the network can reach, the most likely one first.
pub fn lan_addresses() -> Vec<Ipv4Addr> {
    // Asking the system which address it would use to go out sends nothing anywhere.
    let main = UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| s.connect("192.0.2.1:9").and_then(|_| s.local_addr()))
        .ok()
        .and_then(|a| match a.ip() {
            IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_unspecified() => Some(ip),
            _ => None,
        });
    let mut list: Vec<Ipv4Addr> = main.into_iter().collect();
    for i in if_addrs::get_if_addrs().unwrap_or_default() {
        if let IpAddr::V4(ip) = i.ip() {
            if !ip.is_loopback() && !ip.is_link_local() && !list.contains(&ip) {
                list.push(ip);
            }
        }
    }
    list
}

/// How busy the processor is, 0 to 1. The first reading needs a moment to mean anything.
pub struct CpuMeter(sysinfo::System);

impl CpuMeter {
    pub fn new() -> Self {
        let mut s = sysinfo::System::new();
        s.refresh_cpu_usage();
        Self(s)
    }
    pub fn read(&mut self) -> f64 {
        self.0.refresh_cpu_usage();
        (self.0.global_cpu_usage() as f64 / 100.0).clamp(0.0, 1.0)
    }
}
