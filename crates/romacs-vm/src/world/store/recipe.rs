//! Explain a world miss by comparing the published recipes of the same family.
use super::names::world_file;
use super::{Json, World, hex, host, json};

impl World {
    /// REASON, why this world is not usable, with the store's nearest world
    /// when its manifest is missing (`nearest`): a miss says which recipe
    /// line differed.
    pub(super) fn explained(&self, mut reason: Json) -> Json {
        if reason.get("missing").is_some() && let Some(nearest) = self.nearest() {
            reason["nearest"] = nearest;
        }
        reason
    }

    /// For a world this store lacks: of the `NEAREST_LOOKED` worlds it
    /// published last, the latest of this one's family whose recipe differs
    /// from this one's in the fewest lines, with its key and those lines
    /// (`recipe_differences`); when none differ, the executable or the
    /// libraries it loaded did. None when the store holds no such world.
    fn nearest(&self) -> Option<Json> {
        use std::os::unix::fs::MetadataExt;
        let own = hex(&self.key);
        let mut published: Vec<(i64, String)> = host::read_dir(&self.store).ok()?.flatten().filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let (key, suffix) = world_file(&name)?;
            let meta = host::symlink_metadata(entry.path()).ok().filter(|m| m.file_type().is_file())?;
            (suffix == "json" && key != own).then(|| (meta.mtime(), key.to_owned()))
        }).collect();
        published.sort_unstable_by(|a, b| b.cmp(a));
        let now: Vec<&str> = self.recipe.iter().map(String::as_str).collect();
        let mine = family(now.iter().copied());
        let (lines, key) = published.into_iter().take(NEAREST_LOOKED).filter_map(|(_, key)| {
            let manifest: Json = serde_json::from_str(&host::read_store_file(self.store.join(format!("{key}.json"))).ok()?).ok()?;
            let was: Vec<&str> = manifest["recipe"].as_array()?.iter().filter_map(Json::as_str).collect();
            (family(was.iter().copied()) == mine).then(|| (recipe_differences(&was, &now), key))
        }).min_by_key(|(lines, _)| lines.len())?;
        let differs = if lines.is_empty() { json!("the executable or the libraries it loaded") } else { json!(lines) };
        Some(json!({"key": key, "differs": differs}))
    }
}

/// How many of the worlds a store published last a miss looks at
/// (`World::nearest`): each manifest is read whole.
const NEAREST_LOOKED: usize = 8;

/// The lines in which recipe WAS and recipe NOW differ, each paired with
/// the other's line of its name (its first word) when there is one:
/// `{"was": LINE, "now": LINE}`, null for the side that lacks it.
pub(super) fn recipe_differences(was: &[&str], now: &[&str]) -> Vec<Json> {
    fn name(line: &str) -> &str {
        line.split(' ').next().unwrap_or_default()
    }
    let gone: Vec<&str> = was.iter().copied().filter(|line| !now.contains(line)).collect();
    let added: Vec<&str> = now.iter().copied().filter(|line| !was.contains(line)).collect();
    let paired = gone.iter().map(|line| json!({"was": line, "now": added.iter().find(|new| name(new) == name(line))}));
    let alone = added.iter().filter(|new| !gone.iter().any(|line| name(line) == name(new))).map(|new| json!({"was": null, "now": new}));
    paired.chain(alone).collect()
}

/// The lines of RECIPE that say which consumer, launch and executable a
/// world is for: its family.
fn family<'a>(recipe: impl Iterator<Item = &'a str>) -> String {
    recipe.filter(|line| ["consumer ", "launch ", "exe "].iter().any(|p| line.starts_with(p))).collect::<Vec<_>>().join("\n")
}

impl World {
    /// The family of the world KEY names in this store: this world's own,
    /// whose manifest a build may not have published yet, or its manifest
    /// recipe's (none without a manifest). A GUI's worlds and a batch
    /// session's, one per locale or HOME it ran under, are pruned apart, so
    /// neither evicts the other's.
    pub(super) fn family(&self, key: &str) -> String {
        if key == hex(&self.key) { return family(self.recipe.iter().map(String::as_str)); }
        let Ok(text) = host::read_store_file(self.store.join(format!("{key}.json"))) else { return String::new() };
        let manifest: Json = serde_json::from_str(&text).unwrap_or_default();
        family(manifest["recipe"].as_array().map(Vec::as_slice).unwrap_or_default().iter().filter_map(Json::as_str))
    }
}
