//! The endpoints of Tailscale daemons met before, with their access tokens,
//! in a file only its owner may read.
//!
//! Unix alone: the file's protection is its mode, and what protects it on
//! Windows has not been settled.
use std::fs;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

const UNREACHABLE_TTL_SECS: u64 = 600;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedEndpoint {
    pub addr: String,
    pub port: u16,
    pub token_hex: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EndpointState {
    Reachable(CachedEndpoint),
    Unreachable,
    Missing,
}

fn now_epoch_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn endpoint_cache_path() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("XDG_CACHE_HOME") {
        return Some(PathBuf::from(dir).join("romacs/remote-endpoints.json"));
    }
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache/romacs/remote-endpoints.json"))
}

pub fn load_endpoint_state(key: &str) -> EndpointState {
    let Some(path) = endpoint_cache_path() else { return EndpointState::Missing };
    let Ok(text) = fs::read_to_string(path) else { return EndpointState::Missing };
    let Ok(root) = serde_json::from_str::<serde_json::Value>(&text) else { return EndpointState::Missing };
    let Some(entry) = root.get(key) else { return EndpointState::Missing };
    if let Some(until) = entry.get("unreachable_until").and_then(serde_json::Value::as_u64) {
        return if until > now_epoch_secs() { EndpointState::Unreachable } else { EndpointState::Missing };
    }
    let Some(addr) = entry.get("addr").and_then(serde_json::Value::as_str) else { return EndpointState::Missing };
    let Some(port) = entry.get("port").and_then(serde_json::Value::as_u64) else { return EndpointState::Missing };
    let Some(token) = entry.get("token").and_then(serde_json::Value::as_str) else { return EndpointState::Missing };
    EndpointState::Reachable(CachedEndpoint { addr: addr.to_owned(), port: port as u16, token_hex: token.to_owned() })
}

fn write_endpoint_entry(key: &str, value: serde_json::Value) {
    let Some(path) = endpoint_cache_path() else { return };
    if let Some(parent) = path.parent() {
        let _ = fs::DirBuilder::new().recursive(true).mode(0o700).create(parent);
    }
    let mut map = fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&t).ok())
        .unwrap_or_default();
    map.insert(key.to_owned(), value);
    let tmp = path.with_extension("tmp");
    if let Ok(mut f) = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)
        && f.write_all(serde_json::Value::Object(map).to_string().as_bytes()).is_ok()
    {
        let _ = fs::rename(tmp, path);
    }
}

pub fn save_cached_endpoint(key: &str, ep: &CachedEndpoint) {
    write_endpoint_entry(key, serde_json::json!({ "addr": ep.addr, "port": ep.port, "token": ep.token_hex }));
}

pub fn mark_endpoint_unreachable(key: &str) {
    write_endpoint_entry(key, serde_json::json!({ "unreachable_until": now_epoch_secs() + UNREACHABLE_TTL_SECS }));
}
