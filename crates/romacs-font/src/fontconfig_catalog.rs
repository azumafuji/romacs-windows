//! Fontconfig enumeration, without any evaluator state.
//!
//! GNU's `ftfont_list` enumerates entities with `FcFontList` and scores them
//! itself; generic families go through `ftfont_resolve_generic_family`'s
//! Fontconfig match. This module answers exactly those two questions and
//! nothing about policy.

use romacs_display_protocol::font::FontSlantKind;
use crate::fc::{self, CharSet, FontSet, LangSet, ObjectSet, Pattern, PatternRef};
use rustc_hash::{FxHashMap, FxHashSet};
use std::collections::{BTreeMap, HashMap};
use std::ffi::{CStr, CString};
use std::sync::{Arc, Mutex, OnceLock};

/// One Fontconfig pattern, projected to what scoring and replay need.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ListedFace {
    pub family: String,
    pub file: String,
    /// Fontconfig `FC_INDEX`: collection face in bits 0-15, FreeType named
    /// instance in bits 16-30.
    pub selector: u32,
    pub postscript_name: Option<String>,
    pub weight: u16,
    pub slant: FontSlantKind,
    pub width: u16,
    pub spacing: Option<i32>,
    /// Fontconfig's `FC_FOUNDRY', and its raw `FC_WEIGHT', `FC_SLANT' and
    /// `FC_WIDTH', as GNU's ftfont.c reads them for a font-entity.
    pub foundry: Option<String>,
    pub fc_style: (i32, i32, i32),
}

impl ListedFace {
    pub fn is_monospace(&self) -> bool {
        self.spacing.is_some_and(|spacing| spacing >= 100)
    }
}

/// Fontconfig's configuration is not safe to extend while another thread
/// queries it (`FcConfigAppFontAddFile` rebuilds the font set in place), so
/// every call this module makes holds this lock, over what the catalog
/// answers from.
pub(crate) fn serialize() -> std::sync::MutexGuard<'static, State> {
    static LOCK: std::sync::Mutex<State> = std::sync::Mutex::new(State {
        files: Vec::new(), config: None, generation: 0, sorts: (0, BTreeMap::new()),
    });
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// What the catalog answers from.
pub(crate) struct State {
    /// The files `register_font_file` added to the application font set,
    /// each with whether `config` has it.
    files: Vec<(CString, bool)>,
    /// The configuration last prepared.
    config: Option<fc::Config>,
    /// Counts the changes to what the catalog lists: each configuration
    /// prepared, and each file added to the one held.
    generation: u64,
    /// `sort_faces`' answers, with the generation they were sorted in.
    sorts: (u64, Sorts),
}

/// `sort_faces`' answers in one generation: by family, then by the faces
/// covering the character (`covering`).
type Sorts = BTreeMap<String, HashMap<Box<[u64]>, Arc<[ListedFace]>>>;

impl State {
    /// The configuration every question asks: Fontconfig's current one once
    /// its own refresh has run (`fc::Config::current`), with the registered
    /// files in it. A reload builds the configuration from its files alone,
    /// so the files are added to each new one, and one that could not be
    /// added is tried again at the next question.
    fn prepare(&mut self) -> Option<&fc::Config> {
        let current = fc::Config::current()?;
        let State { files, config, generation, .. } = self;
        if config.as_ref() != Some(&current) {
            *config = Some(current);
            *generation += 1;
            crate::subpixel::invalidate_cache();
            for (_, added) in files.iter_mut() {
                *added = false;
            }
        }
        let config = config.as_ref()?;
        for (file, added) in files.iter_mut().filter(|(_, added)| !*added) {
            *added = fc::add_app_font_file(config, file);
            *generation += u64::from(*added);
        }
        Some(config)
    }

    /// `sort_faces` in the prepared configuration: its answer for CH's
    /// covering faces, sorted at the first character they cover.
    fn sorted(&mut self, family: &str, ch: char) -> Option<Arc<[ListedFace]>> {
        self.prepare()?;
        let State { config, generation, sorts: (sorted_in, sorts), .. } = self;
        let config = config.as_ref()?;
        if *sorted_in != *generation {
            sorts.clear();
            *sorted_in = *generation;
        }
        let covering = covering(config, ch);
        if let Some(faces) = sorts.get(family).and_then(|by_covering| by_covering.get(&covering)) {
            return Some(Arc::clone(faces));
        }
        let faces: Arc<[ListedFace]> = sort_faces_inner(config, family, ch)?.into();
        sorts.entry(family.to_owned()).or_default().insert(covering, Arc::clone(&faces));
        Some(faces)
    }
}

pub(crate) fn handle() -> Option<&'static fontconfig::Fontconfig> {
    static HANDLE: OnceLock<Option<fontconfig::Fontconfig>> = OnceLock::new();
    HANDLE.get_or_init(fontconfig::Fontconfig::new).as_ref()
}

pub(crate) fn register_font_file(path: &std::path::Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    if handle().is_none() {
        return false;
    }
    // A reload adds the file again, maybe after the working directory moved,
    // so it is kept by its absolute name, as Fontconfig names its faces.
    // HOST(std::path::absolute, pure): reads the working directory for a relative PATH
    let Ok(path) = std::path::absolute(path) else {
        return false;
    };
    let Ok(file) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    let mut state = serialize();
    if state.prepare().is_none() {
        return false;
    }
    // A file the configuration holds already lists nothing new.
    if state.files.iter().any(|(held, added)| *added && *held == file) {
        return true;
    }
    let added = state.config.as_ref().is_some_and(|config| fc::add_app_font_file(config, &file));
    if added {
        state.files.push((file, true));
        state.generation += 1;
        crate::subpixel::invalidate_cache();
    }
    added
}

/// The generation of what the catalog lists (`State::generation`), once
/// prepared; None without Fontconfig.
pub(crate) fn generation() -> Option<u64> {
    handle()?;
    let mut state = serialize();
    state.prepare()?;
    Some(state.generation)
}

/// What Fontconfig's answers depend on: its configuration files and
/// directories and the font directories it scans, as it names them.
pub(crate) fn configuration_inputs() -> Vec<String> {
    if handle().is_none() {
        return vec![];
    }
    let _serial = serialize();
    fc::configuration_inputs()
}

/// The concrete family Fontconfig's match gives GENERIC (an alias such as
/// `monospace`, or a family that is not installed), if any.
pub(crate) fn match_family(generic: &str) -> Option<String> {
    let fc = handle()?;
    let mut state = serialize();
    // The match asks the current configuration, which is the one prepared:
    // only `prepare' runs Fontconfig's refresh, as the catalog's listings
    // name their configuration.
    state.prepare()?;
    let mut pattern = fontconfig::Pattern::new(fc).ok()?;
    let value = CString::new(generic).ok()?;
    pattern.add_string(fontconfig::FC_FAMILY, &value).ok()?;
    let matched = pattern.font_match().ok()?;
    let family = matched.get_string(fontconfig::FC_FAMILY).ok()?.trim();
    (!family.is_empty()).then(|| family.to_owned())
}

/// The properties a listed face carries.
const LISTED: [&CStr; 11] = [
    fontconfig::FC_FAMILY,
    fontconfig::FC_FILE,
    fontconfig::FC_INDEX,
    fontconfig::FC_WEIGHT,
    fontconfig::FC_SLANT,
    fontconfig::FC_WIDTH,
    fontconfig::FC_SPACING,
    fontconfig::FC_SCALABLE,
    fontconfig::FC_VARIABLE,
    fontconfig::FC_POSTSCRIPT_NAME,
    fontconfig::FC_FOUNDRY,
];

/// A pattern naming FAMILY when given.
fn family_pattern(family: Option<&str>) -> Option<Pattern> {
    let mut pattern = Pattern::new()?;
    if let Some(family) = family {
        let value = CString::new(family).ok()?;
        pattern.add_string(fontconfig::FC_FAMILY, &value).then_some(())?;
    }
    Some(pattern)
}

/// A charset of CHARS.
fn charset_of(chars: impl IntoIterator<Item = u32>) -> Option<CharSet> {
    let mut charset = CharSet::new()?;
    for ch in chars {
        charset.add(ch).then_some(())?;
    }
    Some(charset)
}

/// `FcFontList` over FAMILY (any family when `None`), restricted to faces
/// whose charset contains REQUIRED when given. Variable-font default
/// patterns without a weight are skipped, as layout's adapter does; their
/// named instances are listed individually. Only scalable faces are returned
/// (bitmap strikes are out of this slice's scope).
pub(crate) fn list_faces(family: Option<&str>, required: Option<char>) -> Vec<ListedFace> {
    if handle().is_none() {
        return Vec::new();
    }
    let mut state = serialize();
    state.prepare().and_then(|config| list_faces_inner(config, family, required)).unwrap_or_default()
}

fn list_faces_inner(config: &fc::Config, family: Option<&str>, required: Option<char>) -> Option<Vec<ListedFace>> {
    let mut pattern = family_pattern(family)?;
    if let Some(ch) = required {
        let charset = charset_of([u32::from(ch)])?;
        pattern.add_charset(fontconfig::FC_CHARSET, &charset).then_some(())?;
    }
    let set = FontSet::list(config, &pattern, &ObjectSet::of(&LISTED)?)?;
    let mut out: Vec<_> = set.patterns().filter_map(|face| listed_face(face, family)).collect();
    registered_first(config, &mut out, |face| &face.file);
    Some(out)
}

/// LISTED with the faces of fonts Romacs registered first, each group in
/// Fontconfig's order, so a font Romacs ships wins a tie with a system
/// face of the same family and style (`best_face' keeps the first best):
/// the bundled Iosevka, not a system copy of another version.
fn registered_first<T>(config: &fc::Config, listed: &mut [T], file: impl Fn(&T) -> &str) {
    let registered: std::collections::HashSet<String> = fc::application_files(config).into_iter().collect();
    if !registered.is_empty() {
        listed.sort_by_key(|face| !registered.contains(file(face)));
    }
}

/// What ftfont_spec_pattern asks of a listing for a font-spec.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct ListSpec {
    pub family: Option<String>,
    pub foundry: Option<String>,
    /// Characters every face must have, and languages it must cover.
    pub chars: Vec<u32>,
    pub langs: Vec<String>,
}

/// Key for a cached style-ranked face permutation inside [`FaceList`].
type StyleOrderKey = (u16, FontSlantKind, u16, [u8; 4]);

/// `FcFontList' for a [`ListSpec`], with each face's charset, so one listing
/// answers for any character, as GNU caches font_list_entities and tests
/// has_char.
pub(crate) struct FaceList {
    set: FontSet,
    faces: Vec<(usize, ListedFace)>,
    /// Compact charset-group id per face (variable-font named instances sharing
    /// `(file, selector & 0xffff)` share the same OpenType `cmap` / charset).
    charset_group: Box<[u32]>,
    group_count: usize,
    /// Style-ranked index orders cached per `(weight, slant, width, shifts)`.
    orders: Mutex<FxHashMap<StyleOrderKey, Arc<[usize]>>>,
    /// Characters already proven to have no covering face in this list.
    empty_chars: Mutex<FxHashSet<char>>,
}

impl FaceList {
    fn new(set: FontSet, faces: Vec<(usize, ListedFace)>) -> Self {
        let mut groups: FxHashMap<(&str, u32), u32> = FxHashMap::default();
        let mut charset_group = Vec::with_capacity(faces.len());
        for (_, face) in &faces {
            let next = u32::try_from(groups.len()).unwrap_or(u32::MAX);
            let id = *groups.entry((face.file.as_str(), face.selector & 0xffff)).or_insert(next);
            charset_group.push(id);
        }
        let group_count = groups.len();
        Self {
            set,
            faces,
            charset_group: charset_group.into_boxed_slice(),
            group_count,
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
                ).ordered(selection_order);
                (score, index)
            })
            .collect();
        ranked.sort_unstable();
        let order: Arc<[usize]> = ranked.into_iter().map(|(_, index)| index).collect();
        orders.insert(key, Arc::clone(&order));
        order
    }

    /// The first position `>= start` in `order` whose face covers `ch`,
    /// borrowing the [`ListedFace`] without cloning and skipping sibling
    /// variable-font instances whose shared charset already missed `ch`.
    pub fn next_covering(&self, order: &[usize], start: usize, ch: char) -> Option<(usize, &ListedFace)> {
        if start >= order.len() {
            return None;
        }
        if start == 0 && self.empty_chars.lock().unwrap_or_else(std::sync::PoisonError::into_inner).contains(&ch) {
            return None;
        }
        let mut missed = vec![0u64; self.group_count.div_ceil(64)];
        let serial = serialize();
        for (pos, &face_idx) in order.iter().enumerate().skip(start) {
            let group = self.charset_group[face_idx] as usize;
            let (word, bit) = (group / 64, 1u64 << (group % 64));
            if missed[word] & bit != 0 {
                continue;
            }
            let (set_idx, face) = &self.faces[face_idx];
            if self.set.get(*set_idx).is_some_and(|pattern| pattern.has_char(ch)) {
                return Some((pos, face));
            }
            missed[word] |= bit;
        }
        drop(serial);
        if start == 0 {
            self.empty_chars.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(ch);
        }
        None
    }

    /// The listed faces having CH.
    #[cfg(test)]
    pub fn covering(&self, ch: char) -> Vec<ListedFace> {
        let _serial = serialize();
        self.faces
            .iter()
            .filter(|(index, _)| self.set.get(*index).is_some_and(|face| face.has_char(ch)))
            .map(|(_, face)| face.clone())
            .collect()
    }
}

pub(crate) fn list_constrained(spec: &ListSpec) -> Option<FaceList> {
    handle()?;
    let mut state = serialize();
    let config = state.prepare()?;
    let mut pattern = family_pattern(spec.family.as_deref())?;
    if let Some(foundry) = &spec.foundry {
        let value = CString::new(foundry.as_str()).ok()?;
        pattern.add_string(fontconfig::FC_FOUNDRY, &value).then_some(())?;
    }
    if !spec.chars.is_empty() {
        let charset = charset_of(spec.chars.iter().copied())?;
        pattern.add_charset(fontconfig::FC_CHARSET, &charset).then_some(())?;
    }
    if !spec.langs.is_empty() {
        let mut langs = LangSet::new()?;
        for lang in &spec.langs {
            langs.add(&CString::new(lang.as_str()).ok()?).then_some(())?;
        }
        pattern.add_langset(fontconfig::FC_LANG, &langs).then_some(())?;
    }
    let mut objects = LISTED.to_vec();
    objects.push(fontconfig::FC_CHARSET);
    let set = FontSet::list(config, &pattern, &ObjectSet::of(&objects)?)?;
    let mut faces: Vec<_> = set
        .patterns()
        .enumerate()
        .filter_map(|(index, face)| Some((index, listed_face(face, spec.family.as_deref())?)))
        .collect();
    registered_first(config, &mut faces, |(_, face)| &face.file);
    Some(FaceList::new(set, faces))
}

/// Every family Fontconfig lists, as GNU's ftfont_list_family asks: one
/// `FcFontList' pattern per distinct family set, its first name each,
/// scalable or not.
pub(crate) fn list_families() -> Vec<String> {
    if handle().is_none() {
        return Vec::new();
    }
    let mut state = serialize();
    state.prepare().and_then(list_families_inner).unwrap_or_default()
}

fn list_families_inner(config: &fc::Config) -> Option<Vec<String>> {
    let set = FontSet::list(config, &Pattern::new()?, &ObjectSet::of(&[fontconfig::FC_FAMILY])?)?;
    Some(set.patterns().filter_map(|face| face.string(fontconfig::FC_FAMILY)).collect())
}

/// Fontconfig's own preference order for FAMILY's pattern with CH required
/// (`FcConfigSubstitute` + `FcDefaultSubstitute` + `FcFontSort`), keeping only
/// scalable faces whose charset has CH. This is the order the platform's
/// alias and preference rules (for example "emoji prefers a colour font")
/// produce; enumeration order carries no such preference.
///
/// A face's charset scores 0 or 1 against CH, so the order is a function of
/// FAMILY and the faces covering CH: one sort answers every character with
/// the same covering faces (all of braille, say) until the catalog's
/// generation moves.
pub(crate) fn sort_faces(family: &str, ch: char) -> Arc<[ListedFace]> {
    if handle().is_none() {
        return Arc::new([]);
    }
    let mut state = serialize();
    state.sorted(family, ch).unwrap_or_else(|| Arc::new([]))
}

/// The faces of CONFIG having CH, as a bitmap over `fc::config_faces`.
fn covering(config: &fc::Config, ch: char) -> Box<[u64]> {
    let mut words = Vec::new();
    for (index, face) in fc::config_faces(config).enumerate() {
        if face.has_char(ch) {
            words.resize(words.len().max(index / 64 + 1), 0);
            words[index / 64] |= 1 << (index % 64);
        }
    }
    words.into_boxed_slice()
}

fn sort_faces_inner(config: &fc::Config, family: &str, ch: char) -> Option<Vec<ListedFace>> {
    let mut pattern = family_pattern(Some(family))?;
    let charset = charset_of([u32::from(ch)])?;
    pattern.add_charset(fontconfig::FC_CHARSET, &charset).then_some(())?;
    pattern.substitute(config);
    let set = FontSet::sort(config, &pattern)?;
    Some(
        set.patterns()
            .filter(|face| face.has_char(ch))
            .filter_map(|face| listed_face(face, None))
            .collect(),
    )
}

fn listed_face(pattern: PatternRef<'_>, requested_family: Option<&str>) -> Option<ListedFace> {
    if pattern.bool(fontconfig::FC_SCALABLE) != Some(true) {
        return None;
    }
    let weight = pattern.int(fontconfig::FC_WEIGHT);
    if pattern.bool(fontconfig::FC_VARIABLE) == Some(true) && weight.is_none() {
        return None;
    }
    let families = pattern.strings(fontconfig::FC_FAMILY);
    // A pattern lists every family name it answers to; report the one the
    // caller asked for so policy sees its own spelling.
    let family = requested_family
        .and_then(|wanted| {
            families
                .iter()
                .find(|name| name.eq_ignore_ascii_case(wanted))
        })
        .or_else(|| families.first())?
        .clone();
    Some(ListedFace {
        family,
        file: pattern.string(fontconfig::FC_FILE)?,
        selector: u32::try_from(pattern.int(fontconfig::FC_INDEX)?).ok()?,
        postscript_name: pattern.string(fontconfig::FC_POSTSCRIPT_NAME),
        weight: crate::style::css_weight_from_fontconfig(weight.unwrap_or(80)),
        slant: match pattern.int(fontconfig::FC_SLANT) {
            Some(fontconfig::FC_SLANT_ITALIC) => FontSlantKind::Italic,
            Some(fontconfig::FC_SLANT_OBLIQUE) => FontSlantKind::Oblique,
            _ => FontSlantKind::Normal,
        },
        width: crate::style::width_class_from_fontconfig(
            pattern.int(fontconfig::FC_WIDTH).unwrap_or(100),
        ),
        spacing: pattern.int(fontconfig::FC_SPACING),
        foundry: pattern.string(fontconfig::FC_FOUNDRY),
        fc_style: (weight.unwrap_or(80), pattern.int(fontconfig::FC_SLANT).unwrap_or(0),
                   pattern.int(fontconfig::FC_WIDTH).unwrap_or(100)),
    })
}

#[cfg(test)]
#[path = "fontconfig_catalog/tests/sort_test.rs"]
mod sort_tests;

#[cfg(test)]
mod index_tests {
    use super::*;
    use romacs_layout_input::FontSelectionState;

    #[test]
    fn next_covering_matches_full_covering_and_sort_on_system_catalog() {
        let Some(list) = list_constrained(&ListSpec::default()) else { return };
        let selection = FontSelectionState::default();
        for (weight, slant, width) in [(400, FontSlantKind::Normal, 100), (700, FontSlantKind::Italic, 100)] {
            let order = list.style_order(weight, slant, width, selection);
            for ch in ['A', 'λ', '∑', '─', '😀', '田', '\u{E000}', '\u{10FFFD}'] {
                let mut ref_faces = list.covering(ch);
                let mut ranked: Vec<((u32, u32), usize)> = ref_faces.iter().enumerate()
                    .map(|(i, f)| (crate::style::style_score(0, weight, slant, width, f.weight, f.slant, f.width).ordered(selection), i))
                    .collect();
                ranked.sort_unstable();
                let expected: Vec<ListedFace> = ranked.into_iter().map(|(_, i)| ref_faces[i].clone()).collect();
                let mut got = Vec::new();
                let mut start = 0;
                while let Some((pos, face)) = list.next_covering(&order, start, ch) {
                    got.push(face.clone());
                    start = pos + 1;
                }
                ref_faces.clear();
                assert_eq!(got, expected, "mismatch for U+{:04X} ({weight}/{slant:?}/{width})", ch as u32);
            }
        }
    }
}
