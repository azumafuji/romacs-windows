//! On-disk cache for compiled adblock engines, filter lists, resources, and metadata.
//!
//! Layout under `cache_dir`:
//! - `engine.dat`: serialized `adblock::Engine` (written atomically)
//! - `resources.json`: uBO scriptlet resource catalogue
//! - `meta.json`: [`EngineMeta`] (`ETag`, `Last-Modified`, rule counts, timestamps, errors)
//! - `lists/<hash>.txt`: raw downloaded filter lists

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use adblock::Engine;
use sha2::{Digest, Sha256};

use super::{EngineMeta, attach_resources_str};

/// Lowercase hex SHA-256 digest of `bytes`.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    data_encoding::HEXLOWER.encode(&Sha256::digest(bytes))
}

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Default cache directory: `$XDG_CACHE_HOME/romacs/browser/adblock` or
/// `$HOME/.cache/romacs/browser/adblock`.
#[must_use]
pub fn default_cache_dir() -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(xdg).join("romacs/browser/adblock");
    }
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(home).join(".cache/romacs/browser/adblock");
    }
    std::env::temp_dir().join("romacs-browser-adblock")
}

/// Deterministic filename for a list URL (`<16-hex-fnv1a64>.txt`).
#[must_use]
pub fn list_filename(url: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in url.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}.txt")
}

/// Current Unix timestamp in seconds.
#[must_use]
pub fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Atomically write `bytes` to `path` via a sibling temp file and rename.
///
/// # Errors
/// Returns an error if directory creation, write, or rename fails.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("mkdir {}: {err}", parent.display()))?;
    }
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("cache");
    let tmp = path.with_file_name(format!(".{name}.tmp.{}.{seq}", std::process::id()));
    if let Err(err) = fs::write(&tmp, bytes) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("write {}: {err}", tmp.display()));
    }
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("rename {} -> {}: {err}", tmp.display(), path.display()));
    }
    Ok(())
}

/// Load `resources.json` from `cache_dir` if present, else from `resources_path`
/// and cache it in `cache_dir/resources.json`.
///
/// # Errors
/// Returns an error if reading or caching the resource file fails.
pub fn load_resources_text(
    cache_dir: &Path,
    resources_path: Option<&Path>,
) -> Result<Option<String>, String> {
    let cached = cache_dir.join("resources.json");
    if cached.is_file() {
        let text = fs::read_to_string(&cached)
            .map_err(|err| format!("read {}: {err}", cached.display()))?;
        return Ok(Some(text));
    }
    let Some(source) = resources_path.filter(|p| p.is_file()) else {
        return Ok(None);
    };
    let text = fs::read_to_string(source)
        .map_err(|err| format!("read {}: {err}", source.display()))?;
    let _ = atomic_write(&cached, text.as_bytes());
    Ok(Some(text))
}

/// Synchronously load `engine.dat`, `meta.json`, and `resources.json` from `cache_dir`.
/// Returns `Ok(None)` when no cached engine exists yet or `engine.dat` does not
/// match `meta.engine_sha256`.
///
/// # Errors
/// Returns an error if cached files exist but cannot be read or deserialized.
pub fn load_cached(
    cache_dir: &Path,
    resources_path: Option<&Path>,
) -> Result<Option<(Engine, EngineMeta)>, String> {
    let engine_path = cache_dir.join("engine.dat");
    let meta_path = cache_dir.join("meta.json");
    if !engine_path.is_file() || !meta_path.is_file() {
        return Ok(None);
    }
    let meta_text = fs::read_to_string(&meta_path)
        .map_err(|err| format!("read {}: {err}", meta_path.display()))?;
    let mut meta: EngineMeta =
        serde_json::from_str(&meta_text).map_err(|err| format!("parse meta.json: {err}"))?;
    let bytes = fs::read(&engine_path)
        .map_err(|err| format!("read {}: {err}", engine_path.display()))?;
    if meta.engine_sha256.as_deref() != Some(sha256_hex(&bytes).as_str()) {
        return Ok(None);
    }
    let mut engine = Engine::default();
    engine.deserialize(&bytes).map_err(|err| format!("deserialize engine: {err:?}"))?;
    if let Some(json) = load_resources_text(cache_dir, resources_path)? {
        meta.resources = attach_resources_str(&mut engine, &json)?;
    }
    meta.ready = true;
    Ok(Some((engine, meta)))
}

/// Atomically persist `engine.dat` first, then `meta.json` carrying `engine_sha256`.
///
/// # Errors
/// Returns an error if serialization or atomic file writes fail.
pub fn save_cached(cache_dir: &Path, engine: &Engine, meta: &mut EngineMeta) -> Result<(), String> {
    let bytes = engine.serialize();
    meta.engine_sha256 = Some(sha256_hex(&bytes));
    atomic_write(&cache_dir.join("engine.dat"), &bytes)?;
    let meta_bytes =
        serde_json::to_vec_pretty(meta).map_err(|err| format!("serialize meta.json: {err}"))?;
    atomic_write(&cache_dir.join("meta.json"), &meta_bytes)?;
    Ok(())
}

/// Persist raw list text under `cache_dir/lists/<filename>`.
///
/// # Errors
/// Returns an error if the atomic write fails.
pub fn save_list(cache_dir: &Path, filename: &str, text: &str) -> Result<(), String> {
    atomic_write(&cache_dir.join("lists").join(filename), text.as_bytes())
}

/// Read raw list text from `cache_dir/lists/<filename>`.
///
/// # Errors
/// Returns an error if the file cannot be read.
pub fn load_list(cache_dir: &Path, filename: &str) -> Result<String, String> {
    let path = cache_dir.join("lists").join(filename);
    fs::read_to_string(&path).map_err(|err| format!("read {}: {err}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adblock::build_engine;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir()
            .join(format!("romacs-adblock-cache-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn serialize_and_reattach_resources_round_trip() {
        let dir = temp_dir("roundtrip");
        let res_src = dir.join("src-resources.json");
        let resources = serde_json::json!([{
            "name": "probe.js",
            "aliases": [],
            "kind": {"mime": "application/javascript"},
            "content": "ZnVuY3Rpb24gcHJvYmUoKSB7IHNlbGYuX19wcm9iZSA9IDE7IH0=",
            "dependencies": [],
            "permission": 0
        }])
        .to_string();
        fs::write(&res_src, &resources).expect("write resources");
        let cache = dir.join("cache");
        let (engine, net, cos, count) = build_engine(
            &[("||ads.example^$script\nexample.com##.ad\nexample.com##+js(probe)\n", false)],
            Some(&resources),
        )
        .expect("build");
        let mut meta = EngineMeta {
            network_rules: net,
            cosmetic_rules: cos,
            resources: count,
            last_updated: 123,
            ready: true,
            ..EngineMeta::default()
        };
        save_cached(&cache, &engine, &mut meta).expect("save");
        assert!(meta.engine_sha256.is_some());
        let (restored, restored_meta) =
            load_cached(&cache, Some(&res_src)).expect("load").expect("present");
        assert_eq!(restored_meta.network_rules, net);
        assert_eq!(restored_meta.resources, 1);
        assert!(cache.join("resources.json").is_file());
        let cos_res = restored.url_cosmetic_resources("https://example.com/");
        assert!(cos_res.hide_selectors.contains(".ad"));
        assert!(cos_res.injected_script.contains("probe"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mismatched_engine_hash_ignores_cache() {
        let dir = temp_dir("mismatch");
        let cache = dir.join("cache");
        let (engine, net, cos, _) = build_engine(&[("||ads.example^$script\n", false)], None).expect("build");
        let mut meta = EngineMeta {
            network_rules: net,
            cosmetic_rules: cos,
            last_updated: 100,
            ready: true,
            ..EngineMeta::default()
        };
        save_cached(&cache, &engine, &mut meta).expect("save");
        let mut tampered = fs::read(cache.join("engine.dat")).expect("read engine.dat");
        if let Some(first) = tampered.first_mut() {
            *first ^= 0xff;
        }
        fs::write(cache.join("engine.dat"), tampered).expect("write tampered");
        assert!(load_cached(&cache, None).expect("load").is_none());
        let _ = fs::remove_dir_all(&dir);
    }
}
