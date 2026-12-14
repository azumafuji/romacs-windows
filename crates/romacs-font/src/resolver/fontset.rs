//! Fontset registry and OpenType constraints, and alternative ordering.

use super::{FontDef, FontsetState, ListedFace, ResolvedFont};
use romacs_display_protocol::{Px, px};

pub(super) fn slant_kind(slant: u8) -> romacs_display_protocol::font::FontSlantKind {
    use romacs_display_protocol::font::FontSlantKind;
    match slant {
        1 => FontSlantKind::Italic,
        2 => FontSlantKind::Oblique,
        _ => FontSlantKind::Normal,
    }
}

/// ftfont.c's `fc_charset_table`: a registry's uniquifying characters and
/// language.
const REGISTRY_CHARSETS: &[(&str, &[u32], Option<&str>)] = &[
    ("iso8859-1", &[0x00A0, 0x00A1, 0x00B4, 0x00BC, 0x00D0], None),
    ("iso8859-2", &[0x00A0, 0x010E], None),
    ("iso8859-3", &[0x00A0, 0x0108], None),
    ("iso8859-4", &[0x00A0, 0x00AF, 0x0128, 0x0156, 0x02C7], None),
    ("iso8859-5", &[0x00A0, 0x0401], None),
    ("iso8859-6", &[0x00A0, 0x060C], None),
    ("iso8859-7", &[0x00A0, 0x0384], None),
    ("iso8859-8", &[0x00A0, 0x05D0], None),
    ("iso8859-9", &[0x00A0, 0x00A1, 0x00BC, 0x011E], None),
    ("iso8859-10", &[0x00A0, 0x00D0, 0x0128, 0x2015], None),
    ("iso8859-11", &[0x00A0, 0x0E01], None),
    ("iso8859-13", &[0x00A0, 0x201C], None),
    ("iso8859-14", &[0x00A0, 0x0174], None),
    ("iso8859-15", &[0x00A0, 0x00A1, 0x00D0, 0x0152], None),
    ("iso8859-16", &[0x00A0, 0x0218], None),
    ("gb2312.1980-0", &[0x4E13], Some("zh-cn")),
    ("big5-0", &[0x9C21], Some("zh-tw")),
    ("jisx0208.1983-0", &[0x4E55], Some("ja")),
    ("ksc5601.1985-0", &[0xAC00], Some("ko")),
    ("cns11643.1992-1", &[0xFE32], Some("zh-tw")),
    ("cns11643.1992-2", &[0x4E33, 0x7934], None),
    ("cns11643.1992-3", &[0x201A9], None),
    ("cns11643.1992-4", &[0x20057], None),
    ("cns11643.1992-5", &[0x20000], None),
    ("cns11643.1992-6", &[0x20003], None),
    ("cns11643.1992-7", &[0x20055], None),
    ("gbk-0", &[0x4E06], Some("zh-cn")),
    ("jisx0212.1990-0", &[0x4E44], None),
    ("jisx0213.2000-1", &[0xFA10], Some("ja")),
    ("jisx0213.2000-2", &[0xFA49], None),
    ("jisx0213.2004-1", &[0x20B9F], None),
    ("viscii1.1-1", &[0x1EA0, 0x1EAE, 0x1ED2], Some("vi")),
    ("tis620.2529-1", &[0x0E01], Some("th")),
    ("microsoft-cp1251", &[0x0401, 0x0490], Some("ru")),
    ("koi8-r", &[0x0401, 0x2219], Some("ru")),
    ("mulelao-1", &[0x0E81], Some("lo")),
    ("unicode-sip", &[0x20000], None),
];

/// Whether PATTERN, with `*` any run and `?` any one character, occurs in
/// TEXT, ignoring case: `ftfont_get_charset`'s regexp.
fn registry_matches(pattern: &[u8], text: &[u8]) -> bool {
    fn at(pattern: &[u8], text: &[u8]) -> bool {
        match pattern.split_first() {
            None => true,
            Some((b'*', rest)) => (0..=text.len()).any(|skip| at(rest, &text[skip..])),
            Some((&p, rest)) => text.split_first().is_some_and(|(&t, tail)| {
                (p == b'?' || p.eq_ignore_ascii_case(&t)) && at(rest, tail)
            }),
        }
    }
    (0..=text.len()).any(|start| at(pattern, &text[start..]))
}

/// The characters and language DEF requires of a font, as
/// `ftfont_spec_pattern` finds them; None for a registry no font can have.
pub(super) fn registry_constraints(def: &FontDef) -> Option<(Vec<u32>, Option<&'static str>)> {
    match def.registry.as_deref() {
        None | Some("ascii-0" | "iso10646-1" | "unicode-bmp") => {
            Some((def.script_chars.clone(), None))
        }
        Some(registry) => REGISTRY_CHARSETS
            .iter()
            .find(|(name, ..)| registry_matches(registry.as_bytes(), name.as_bytes()))
            .map(|&(_, chars, lang)| (chars.to_vec(), lang)),
    }
}

/// `ftfont_check_otf`: FACE's tables have OTF's script and language system,
/// with each wanted feature and no unwanted one.
pub(super) fn otf_matches(otf: &romacs_layout_input::OtfSpec, face: &ListedFace) -> bool {
    let Some(capability) = crate::probe::otf_capability(&face.file, face.selector & 0xffff) else {
        return false;
    };
    let table_has = |table: &[crate::probe::OtfScript], wanted: &[(String, bool)]| {
        let Some(script) = table.iter().find(|script| script.tag == otf.script) else {
            return wanted.is_empty();
        };
        let features = |lang: &crate::probe::OtfLangSys| {
            wanted
                .iter()
                .all(|(tag, present)| lang.features.contains(tag) == *present)
        };
        script
            .lang_syses
            .iter()
            .filter(|lang| otf.langsys.is_none() || lang.tag == otf.langsys)
            .any(features)
    };
    let scripted = capability
        .gsub
        .iter()
        .chain(&capability.gpos)
        .any(|script| script.tag == otf.script);
    scripted && table_has(&capability.gsub, &otf.gsub) && table_has(&capability.gpos, &otf.gpos)
}

/// `reorder_font_vector`: ALTERNATIVES in listing order, those matching the
/// face's ASCII font or naming `:otf` first and the rest by where their
/// encoding stands in the charset order. A nil at the end stays there; nil
/// elsewhere sorts first once anything moved, as `fontset_compare_rfontdef`.
pub(super) fn reordered(
    alternatives: Vec<romacs_layout_input::Alternative>,
    ascii: Option<&ResolvedFont>,
    state: &FontsetState,
    mut has_all: impl FnMut(&ResolvedFont, &[u32]) -> bool,
) -> Vec<romacs_layout_input::Alternative> {
    if alternatives.len() < 2 {
        return alternatives;
    }
    let trailing = alternatives.last().is_some_and(Option::is_none);
    let scored = alternatives.len() - usize::from(trailing);
    let rank = |def: &FontDef| {
        state
            .charset_order
            .get(&def.encoding)
            .copied()
            .unwrap_or(state.preferred_charsets)
    };
    let mut keyed: Vec<(i64, romacs_layout_input::Alternative)> = alternatives
        .into_iter()
        .enumerate()
        .map(|(index, alternative)| {
            let position = i64::try_from(index).unwrap_or(i64::MAX);
            let score = match &alternative {
                _ if index >= scored => i64::MAX,
                None => i64::MIN,
                Some(def)
                    if def.otf.is_some()
                        || ascii.is_some_and(|font| def_matches(def, font, &mut has_all)) =>
                {
                    position
                }
                Some(def) => position.saturating_add(0x100 * i64::from(rank(def))),
            };
            (score, alternative)
        })
        .collect();
    if keyed
        .iter()
        .any(|(score, _)| (0x100..i64::MAX).contains(score))
    {
        keyed.sort_by_key(|(score, _)| *score);
    }
    keyed
        .into_iter()
        .map(|(_, alternative)| alternative)
        .collect()
}

/// `font_match_p` of DEF against the face's ASCII font: every property the
/// def names is the font's. Listed fonts are all Unicode-encoded.
fn def_matches(
    def: &FontDef,
    font: &ResolvedFont,
    has_all: &mut impl FnMut(&ResolvedFont, &[u32]) -> bool,
) -> bool {
    def.family
        .as_ref()
        .is_none_or(|family| family.eq_ignore_ascii_case(&font.family))
        && def
            .registry
            .as_ref()
            .is_none_or(|registry| registry.eq_ignore_ascii_case("iso10646-1"))
        && def.weight.is_none_or(|weight| weight == font.weight)
        && def
            .slant
            .is_none_or(|slant| slant_kind(slant) == font.slant)
        && def.width.is_none_or(|width| width == font.width)
        && def
            .pixel_size
            .is_none_or(|size| Px(px::of(size)) == Px(font.pixel_size.round()))
        && def.lang.is_empty()
        && has_all(font, &def.script_chars)
}
