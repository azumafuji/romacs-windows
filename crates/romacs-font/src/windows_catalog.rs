//! The font catalog on Windows, without any evaluator state.
//!
//! Windows has no Fontconfig. The faces are the ones `fontdb` finds in the
//! system's and the user's font folders (`%SYSTEMROOT%\Fonts`, then the
//! per-user `Microsoft\Windows\Fonts` folders), which GDI and DirectWrite
//! read too (not fonts registered from elsewhere), plus the files Romacs
//! registers. It answers the questions `fontconfig_catalog` answers on Unix,
//! with the same signatures, so the resolver and entity list are one code:
//!
//! - a listing (`list_faces`, `list_constrained`, `list_families`) is the
//!   catalog's scalable faces, filtered by family and by the characters each
//!   face's Unicode `cmap` maps;
//! - a generic family (`match_family`) is the first installed family of a
//!   short preference list (Fontconfig's aliases do that on Unix), and an
//!   uninstalled family matches the default sans family (Fontconfig's own
//!   configuration can send a known family to monospace or serif instead);
//! - `sort_faces` orders the faces covering a character: the family's own,
//!   then a preference list for the character's script (CJK, emoji, symbols),
//!   then the rest in catalog order.
//!
//! What it does not answer as Fontconfig would, said where it matters:
//! no face has a foundry, so a spec naming one lists nothing; languages are
//! checked through a sample character of a few scripts' languages
//! (`lang_samples`), not orthographies.
use romacs_display_protocol::font::FontSlantKind;
use rustc_hash::{FxHashMap, FxHashSet};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, OnceLock};

/// One face, projected to what scoring and replay need.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ListedFace {
    pub family: String,
    pub file: String,
    /// The face's index in its collection file. Named instances of a variable
    /// font are not listed separately here (bits 16-30 stay 0).
    pub selector: u32,
    pub postscript_name: Option<String>,
    pub weight: u16,
    pub slant: FontSlantKind,
    pub width: u16,
    pub spacing: Option<i32>,
    /// No foundry is known on Windows; `fc_style` is the face's weight, slant
    /// and width in Fontconfig's numerics, as GNU's ftfont.c reads them for a
    /// font-entity.
    pub foundry: Option<String>,
    pub fc_style: (i32, i32, i32),
}

impl ListedFace {
    pub fn is_monospace(&self) -> bool {
        self.spacing.is_some_and(|spacing| spacing >= 100)
    }
}

/// Every question holds this lock over what the catalog answers from, as
/// `fontconfig_catalog::serialize` does.
pub(crate) fn serialize() -> std::sync::MutexGuard<'static, State> {
    static LOCK: OnceLock<std::sync::Mutex<State>> = OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(State::load()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// What the catalog answers from.
pub(crate) struct State {
    db: fontdb::Database,
    /// The faces in catalog order: the registered files' first, each with the
    /// Unicode coverage of its `cmap`, read when first asked.
    faces: Vec<Entry>,
    /// The files `register_font_file` added.
    registered: Vec<String>,
    /// Counts the changes to what the catalog lists.
    generation: u64,
    /// `sort_faces`' answers in this generation: by family, then by what the
    /// order depends on for the character ([`SortKey`]).
    sorts: BTreeMap<String, HashMap<SortKey, Arc<[ListedFace]>>>,
}

/// What a fallback order depends on besides the family: the families the
/// character's script prefers, and the faces covering the character. Two
/// characters agreeing in both get one order.
type SortKey = (&'static [&'static str], Box<[u64]>);

struct Entry {
    id: fontdb::ID,
    face: ListedFace,
    families: Vec<String>,
    coverage: Option<Coverage>,
}

/// A face's mapped code points, as sorted disjoint inclusive ranges.
struct Coverage(Vec<(u32, u32)>);

impl Coverage {
    fn read(db: &fontdb::Database, id: fontdb::ID) -> Self {
        let mut points = Vec::new();
        db.with_face_data(id, |data, index| {
            let Ok(face) = ttf_parser::Face::parse(data, index) else { return };
            let Some(cmap) = face.tables().cmap else { return };
            for subtable in cmap.subtables.into_iter().filter(ttf_parser::cmap::Subtable::is_unicode) {
                subtable.codepoints(|point| {
                    if subtable.glyph_index(point).is_some_and(|glyph| glyph.0 != 0) {
                        points.push(point);
                    }
                });
            }
        });
        points.sort_unstable();
        points.dedup();
        let mut ranges: Vec<(u32, u32)> = Vec::new();
        for point in points {
            match ranges.last_mut() {
                Some((_, end)) if *end + 1 == point => *end = point,
                _ => ranges.push((point, point)),
            }
        }
        Self(ranges)
    }

    fn has(&self, ch: u32) -> bool {
        let i = self.0.partition_point(|&(_, end)| end < ch);
        self.0.get(i).is_some_and(|&(start, _)| start <= ch)
    }
}

impl State {
    fn load() -> Self {
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        let mut state = State { db, faces: Vec::new(), registered: Vec::new(), generation: 1, sorts: BTreeMap::new() };
        state.index();
        state
    }

    /// The faces again, after the database changed: registered files first.
    fn index(&mut self) {
        let registered: std::collections::HashSet<&str> = self.registered.iter().map(String::as_str).collect();
        let mut faces: Vec<Entry> = self.db.faces().filter_map(entry).collect();
        faces.sort_by_key(|entry| !registered.contains(entry.face.file.as_str()));
        self.faces = faces;
        self.sorts.clear();
    }

    fn covers(&mut self, index: usize, ch: u32) -> bool {
        let State { db, faces, .. } = self;
        let entry = &mut faces[index];
        entry.coverage.get_or_insert_with(|| Coverage::read(db, entry.id)).has(ch)
    }

    fn installed(&self, family: &str) -> Option<String> {
        self.faces.iter().find_map(|entry| entry.families.iter().find(|name| name.eq_ignore_ascii_case(family)).cloned())
    }

    /// The installed family GENERIC names: itself when installed, the first
    /// installed family of a generic's preference list, else the default sans
    /// family (what Fontconfig's match gives a family that is not installed).
    fn concrete(&self, generic: &str) -> Option<String> {
        if let Some(family) = self.installed(generic) {
            return Some(family);
        }
        let preferences = generic_preferences(generic).unwrap_or(SANS);
        preferences.iter().chain(SANS).find_map(|family| self.installed(family))
    }

    fn listed(&mut self, family: Option<&str>, chars: &[u32]) -> Vec<(usize, ListedFace)> {
        let mut out = Vec::new();
        for index in 0..self.faces.len() {
            let entry = &self.faces[index];
            let named = match family {
                Some(wanted) => entry.families.iter().find(|name| name.eq_ignore_ascii_case(wanted)).cloned(),
                None => entry.families.first().cloned(),
            };
            let Some(name) = named else { continue };
            if chars.iter().all(|&ch| self.covers(index, ch)) {
                out.push((index, ListedFace { family: name, ..self.faces[index].face.clone() }));
            }
        }
        out
    }

    fn covering(&mut self, ch: u32) -> Box<[u64]> {
        let mut words = Vec::new();
        for index in 0..self.faces.len() {
            if self.covers(index, ch) {
                words.resize(words.len().max(index / 64 + 1), 0);
                words[index / 64] |= 1 << (index % 64);
            }
        }
        words.into_boxed_slice()
    }

    fn sorted(&mut self, family: &str, ch: char) -> Arc<[ListedFace]> {
        let key: SortKey = (script_preferences(ch), self.covering(u32::from(ch)));
        if let Some(faces) = self.sorts.get(family).and_then(|by| by.get(&key)) {
            return Arc::clone(faces);
        }
        let mut order: Vec<String> = self.concrete(family).into_iter().collect();
        order.extend(key.0.iter().map(|name| (*name).to_owned()));
        let mut faces = Vec::new();
        let mut taken = vec![false; self.faces.len()];
        for name in &order {
            for (index, face) in self.listed(Some(name), &[u32::from(ch)]) {
                if !std::mem::replace(&mut taken[index], true) {
                    faces.push(face);
                }
            }
        }
        for (index, face) in self.listed(None, &[u32::from(ch)]) {
            if !taken[index] {
                faces.push(face);
            }
        }
        let faces: Arc<[ListedFace]> = faces.into();
        self.sorts.entry(family.to_owned()).or_default().insert(key, Arc::clone(&faces));
        faces
    }
}

/// A catalog face, when it is a file face (registered or found) whose name
/// `FreeType` can open ([`openable`]).
fn entry(info: &fontdb::FaceInfo) -> Option<Entry> {
    let path = match &info.source {
        fontdb::Source::File(path) | fontdb::Source::SharedFile(path, _) => path,
        fontdb::Source::Binary(_) => return None,
    };
    let file = openable(path)?;
    let families: Vec<String> = info.families.iter().map(|(name, _)| name.clone()).collect();
    let family = families.first()?.clone();
    let weight = info.weight.0;
    let slant = match info.style {
        fontdb::Style::Italic => FontSlantKind::Italic,
        fontdb::Style::Oblique => FontSlantKind::Oblique,
        fontdb::Style::Normal => FontSlantKind::Normal,
    };
    let width = info.stretch.to_number();
    let face = ListedFace {
        family,
        file,
        selector: info.index,
        postscript_name: (!info.post_script_name.is_empty()).then(|| info.post_script_name.clone()),
        weight,
        slant,
        width,
        spacing: info.monospaced.then_some(100),
        foundry: None,
        fc_style: (fontconfig_weight(weight), fontconfig_slant(slant), fontconfig_width(width)),
    };
    Some(Entry { id: info.id, face, families, coverage: None })
}

/// Fontconfig's `FC_WEIGHT` for a CSS weight (the inverse of
/// `style::css_weight_from_fontconfig` on its buckets).
fn fontconfig_weight(css: u16) -> i32 {
    match css {
        0..=149 => 0,
        150..=249 => 40,
        250..=349 => 50,
        350..=449 => 80,
        450..=549 => 100,
        550..=649 => 180,
        650..=749 => 200,
        750..=849 => 205,
        _ => 210,
    }
}

fn fontconfig_slant(slant: FontSlantKind) -> i32 {
    match slant {
        FontSlantKind::Normal => 0,
        FontSlantKind::Italic => 100,
        FontSlantKind::Oblique => 110,
    }
}

/// Fontconfig's `FC_WIDTH` for an OS/2 width class (the inverse of
/// `style::width_class_from_fontconfig`).
fn fontconfig_width(class: u16) -> i32 {
    match class {
        1 => 50,
        2 => 63,
        3 => 75,
        4 => 87,
        6 => 113,
        7 => 125,
        8 => 150,
        9 => 200,
        _ => 100,
    }
}

const SANS: &[&str] = &["Segoe UI", "Arial", "Tahoma"];

/// The installed families tried, in order, for a generic family name.
fn generic_preferences(generic: &str) -> Option<&'static [&'static str]> {
    Some(match generic.to_ascii_lowercase().as_str() {
        "monospace" | "mono" => &["Cascadia Mono", "Consolas", "Lucida Console", "Courier New"],
        "sans-serif" | "sans" => SANS,
        "serif" => &["Times New Roman", "Cambria", "Georgia"],
        "emoji" => &["Segoe UI Emoji"],
        "symbol" => &["Segoe UI Symbol"],
        _ => return None,
    })
}

/// PATH as the catalog names it, when `FreeType` can open it by that name.
/// `FreeType` (built with its stdio streams) opens a face by a narrow file name,
/// which Windows reads in the ANSI code page, while the name it is given is
/// UTF-8: only an ASCII name means the same file to both. Another face could
/// not be opened (or could open another file), so it is not listed and cannot
/// be registered. A name that is not Unicode could not be named in a
/// font-entity without loss either.
fn openable(path: &std::path::Path) -> Option<String> {
    path.to_str().filter(|file| file.is_ascii()).map(str::to_owned)
}

/// The families preferred for CH's script before the rest of the catalog:
/// Windows's own fonts for the CJK ideographs, kana and hangul, emoji and
/// symbols.
fn script_preferences(ch: char) -> &'static [&'static str] {
    match u32::from(ch) {
        0x1100..=0x11FF | 0x3130..=0x318F | 0xAC00..=0xD7AF => &["Malgun Gothic", "Microsoft YaHei"],
        0x3040..=0x30FF | 0x31F0..=0x31FF | 0xFF66..=0xFF9F => &["Yu Gothic", "Meiryo", "MS Gothic", "Microsoft YaHei"],
        0x2E80..=0x2FFF | 0x3000..=0x303F | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0xFF00..=0xFF65
        | 0x20000..=0x3FFFF => &["Microsoft YaHei", "Microsoft JhengHei", "SimSun", "Yu Gothic", "Malgun Gothic"],
        0x1F000..=0x1FAFF | 0x2600..=0x27BF => &["Segoe UI Emoji", "Segoe UI Symbol"],
        0x2000..=0x25FF | 0x27C0..=0x2BFF => &["Segoe UI Symbol", "Cambria Math"],
        _ => &[],
    }
}

/// A sample character a face must have for a language, for the languages of
/// the scripts above and a few more; an unknown language constrains nothing.
fn lang_samples(lang: &str) -> &'static [u32] {
    let primary = lang.split(['-', '_']).next().unwrap_or(lang).to_ascii_lowercase();
    match primary.as_str() {
        "zh" => &[0x4E2D, 0x6587],
        "ja" => &[0x3042, 0x30A2, 0x6F22],
        "ko" => &[0xD55C, 0xAE00],
        "ru" | "uk" | "bg" | "sr" => &[0x0416],
        "el" => &[0x03A9],
        "he" => &[0x05D0],
        "ar" | "fa" | "ur" => &[0x0639],
        "th" => &[0x0E01],
        "hi" | "mr" | "ne" => &[0x0905],
        _ => &[],
    }
}

/// The catalog, loaded: always present on Windows (an empty font folder gives
/// an empty catalog, not a missing one).
#[expect(clippy::unnecessary_wraps, reason = "the signature it shares with fontconfig_catalog's, where the catalog can be missing")]
pub(crate) fn handle() -> Option<()> {
    drop(serialize());
    Some(())
}

pub(crate) fn register_font_file(path: &std::path::Path) -> bool {
    // HOST(std::path::absolute, pure): reads the working directory for a relative PATH
    let Ok(path) = std::path::absolute(path) else {
        return false;
    };
    let Some(file) = openable(&path) else {
        return false;
    };
    let mut state = serialize();
    let before = state.db.len();
    // HOST(fontdb::Database::load_font_file, pure): reads and maps the font file
    if state.db.load_font_file(&path).is_err() || state.db.len() == before {
        return false;
    }
    state.registered.push(file);
    state.generation += 1;
    state.index();
    true
}

/// The generation of what the catalog lists.
#[expect(clippy::unnecessary_wraps, reason = "the signature it shares with fontconfig_catalog's, where the catalog can be missing")]
pub(crate) fn generation() -> Option<u64> {
    Some(serialize().generation)
}

/// What the catalog's answers depend on: the font folders it read and the
/// files registered.
pub(crate) fn configuration_inputs() -> Vec<String> {
    let state = serialize();
    let mut inputs: Vec<String> = Vec::new();
    // HOST(std::env::var_os, pure): the folders fontdb::Database::load_system_fonts reads
    if let Some(root) = std::env::var_os("SYSTEMROOT").and_then(|root| root.into_string().ok()) {
        inputs.push(format!("{root}\\Fonts"));
    }
    // HOST(std::env::var_os, pure): the folders fontdb::Database::load_system_fonts reads
    if let Some(home) = std::env::var_os("USERPROFILE").and_then(|home| home.into_string().ok()) {
        inputs.push(format!("{home}\\AppData\\Local\\Microsoft\\Windows\\Fonts"));
        inputs.push(format!("{home}\\AppData\\Roaming\\Microsoft\\Windows\\Fonts"));
    }
    inputs.extend(state.registered.iter().cloned());
    inputs
}

/// The concrete installed family GENERIC gives.
pub(crate) fn match_family(generic: &str) -> Option<String> {
    serialize().concrete(generic)
}

/// The catalog's scalable faces of FAMILY (any family when `None`), restricted
/// to faces whose `cmap` maps REQUIRED when given, registered files first.
pub(crate) fn list_faces(family: Option<&str>, required: Option<char>) -> Vec<ListedFace> {
    let chars: Vec<u32> = required.map(u32::from).into_iter().collect();
    serialize().listed(family, &chars).into_iter().map(|(_, face)| face).collect()
}

/// What `ftfont_spec_pattern` asks of a listing for a font-spec.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct ListSpec {
    pub family: Option<String>,
    pub foundry: Option<String>,
    /// Characters every face must have, and languages it must cover.
    pub chars: Vec<u32>,
    pub langs: Vec<String>,
}

type StyleOrderKey = (u16, FontSlantKind, u16, [u8; 4]);

/// A listing for a [`ListSpec`], which answers for any character.
pub(crate) struct FaceList {
    /// Each face by its database ID, which stays its own when the catalog
    /// changes, as a Fontconfig listing keeps its own font set.
    faces: Vec<(fontdb::ID, ListedFace)>,
    orders: Mutex<FxHashMap<StyleOrderKey, Arc<[usize]>>>,
    empty_chars: Mutex<FxHashSet<char>>,
}

impl FaceList {
    fn new(faces: Vec<(fontdb::ID, ListedFace)>) -> Self {
        Self {
            faces,
            orders: Mutex::new(FxHashMap::default()),
            empty_chars: Mutex::new(FxHashSet::default()),
        }
    }

    /// Face indices sorted in GNU style-score order for `(weight, slant, width)`
    /// under `selection_order`, cached once per distinct style key.
    pub fn style_order(
        &self,
        weight: u16,
        slant: FontSlantKind,
        width: u16,
        selection_order: romacs_layout_input::FontSelectionState,
    ) -> Arc<[usize]> {
        let key = (weight, slant, width, selection_order.shifts());
        let mut orders = self.orders.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(order) = orders.get(&key) {
            return Arc::clone(order);
        }
        let mut ranked: Vec<((u32, u32), usize)> = self
            .faces
            .iter()
            .enumerate()
            .map(|(index, (_, face))| {
                let score = crate::style::style_score(
                    0, weight, slant, width, face.weight, face.slant, face.width,
                )
                .ordered(selection_order);
                (score, index)
            })
            .collect();
        ranked.sort_unstable();
        let order: Arc<[usize]> = ranked.into_iter().map(|(_, index)| index).collect();
        orders.insert(key, Arc::clone(&order));
        order
    }

    /// The first position `>= start` in `order` whose face covers `ch`,
    /// borrowing the [`ListedFace`] without cloning.
    pub fn next_covering(&self, order: &[usize], start: usize, ch: char) -> Option<(usize, &ListedFace)> {
        if start >= order.len() {
            return None;
        }
        if start == 0 && self.empty_chars.lock().unwrap_or_else(std::sync::PoisonError::into_inner).contains(&ch) {
            return None;
        }
        let mut state = serialize();
        let index: HashMap<fontdb::ID, usize> = state.faces.iter().enumerate().map(|(i, entry)| (entry.id, i)).collect();
        let ch_u32 = u32::from(ch);
        for (pos, &face_idx) in order.iter().enumerate().skip(start) {
            let (id, face) = &self.faces[face_idx];
            if index.get(id).is_some_and(|&i| state.covers(i, ch_u32)) {
                return Some((pos, face));
            }
        }
        drop(state);
        if start == 0 {
            self.empty_chars.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(ch);
        }
        None
    }
}

#[expect(clippy::unnecessary_wraps, reason = "the signature it shares with fontconfig_catalog's, where Fontconfig can refuse a pattern")]
pub(crate) fn list_constrained(spec: &ListSpec) -> Option<FaceList> {
    let mut state = serialize();
    if spec.foundry.is_some() {
        // No face has a foundry here: a spec that names one lists nothing.
        return Some(FaceList::new(Vec::new()));
    }
    let mut chars = spec.chars.clone();
    for lang in &spec.langs {
        chars.extend_from_slice(lang_samples(lang));
    }
    let listed = state.listed(spec.family.as_deref(), &chars);
    Some(FaceList::new(listed.into_iter().map(|(index, face)| (state.faces[index].id, face)).collect()))
}

/// Every family the catalog lists, each once, in catalog order.
pub(crate) fn list_families() -> Vec<String> {
    let state = serialize();
    let mut seen = std::collections::HashSet::new();
    state
        .faces
        .iter()
        .filter_map(|entry| entry.families.first())
        .filter(|family| seen.insert(family.to_ascii_lowercase()))
        .cloned()
        .collect()
}

/// The faces covering CH, in preference order for FAMILY: the family's own
/// (or its generic's) first, then CH's script's preferred families, then the
/// rest. One answer serves every character with the same covering faces until
/// the catalog's generation moves.
pub(crate) fn sort_faces(family: &str, ch: char) -> Arc<[ListedFace]> {
    serialize().sorted(family, ch)
}

#[cfg(test)]
#[path = "windows_catalog/tests/catalog_test.rs"]
mod tests;
