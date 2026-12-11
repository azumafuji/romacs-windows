//! Tailscale peer discovery and `~/.ssh/config` host listing.
use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

#[cfg(unix)]
pub use super::endpoints::{CachedEndpoint, EndpointState, load_endpoint_state, mark_endpoint_unreachable, save_cached_endpoint};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TailscalePeer {
    pub name: String,
    pub dns_name: String,
    pub ip: String,
    pub os: String,
    pub online: bool,
    pub relay: String,
}

/// Discover live and offline peers from `tailscale status --json`.
pub fn discover_tailscale_peers() -> Vec<TailscalePeer> {
    let Ok(out) = Command::new("tailscale").args(["status", "--json"]).output() else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(&out.stdout) else {
        return Vec::new();
    };
    let Some(peers) = val.get("Peer").and_then(|v| v.as_object()) else {
        return Vec::new();
    };
    let mut list = Vec::new();
    for (_key, peer) in peers {
        let name = peer.get("HostName").and_then(|v| v.as_str()).unwrap_or("").to_owned();
        if name.is_empty() {
            continue;
        }
        let dns_name = peer
            .get("DNSName")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim_end_matches('.')
            .to_owned();
        let ip = peer
            .get("TailscaleIPs")
            .and_then(|v| v.as_array())
            .and_then(|arr| arr.first())
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_owned();
        let os = peer.get("OS").and_then(|v| v.as_str()).unwrap_or("").to_owned();
        let online = peer.get("Online").and_then(serde_json::Value::as_bool).unwrap_or(false);
        let relay = peer.get("Relay").and_then(|v| v.as_str()).unwrap_or("").to_owned();
        list.push(TailscalePeer { name, dns_name, ip, os, online, relay });
    }
    list.sort_by(|a, b| b.online.cmp(&a.online).then_with(|| a.name.cmp(&b.name)));
    list
}

/// Resolve a Tailscale peer's IPv4 address by short name or DNS name.
pub fn resolve_tailscale_ip(host: &str) -> Option<String> {
    let needle = host.trim_end_matches('.');
    discover_tailscale_peers()
        .into_iter()
        .find(|p| p.name.eq_ignore_ascii_case(needle) || p.dns_name.eq_ignore_ascii_case(needle) || p.ip == needle)
        .map(|p| p.ip)
}

/// Extract concrete `Host` aliases from `~/.ssh/config` (skipping wildcards).
pub fn discover_ssh_config_hosts() -> Vec<String> {
    let Some(home) = std::env::var_os("HOME") else { return Vec::new() };
    let path = PathBuf::from(home).join(".ssh/config");
    let Ok(text) = fs::read_to_string(path) else { return Vec::new() };
    let mut hosts = BTreeSet::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(kw) = parts.next() else { continue };
        if !kw.eq_ignore_ascii_case("host") {
            continue;
        }
        for alias in parts {
            if !alias.contains('*') && !alias.contains('?') && !alias.starts_with('!') {
                hosts.insert(alias.to_owned());
            }
        }
    }
    hosts.into_iter().collect()
}
