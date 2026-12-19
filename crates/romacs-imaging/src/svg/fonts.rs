//! The fonts an SVG document's text draws in.
//!
//! Listing the system fonts reads every installed font file, so only a
//! document with a text element pays for it; shapes and paths draw with
//! none.

use resvg::usvg::fontdb::Database;
use std::sync::{Arc, OnceLock};

/// The font database for the SVG document DATA: the system fonts when it
/// has a text element, else an empty one.
pub(super) fn font_database(data: &[u8]) -> Arc<Database> {
    static EMPTY: OnceLock<Arc<Database>> = OnceLock::new();
    if has_text_element(data) {
        system_fonts()
    } else {
        Arc::clone(EMPTY.get_or_init(|| Arc::new(Database::new())))
    }
}

fn system_fonts() -> Arc<Database> {
    static SYSTEM: OnceLock<Arc<Database>> = OnceLock::new();
    Arc::clone(SYSTEM.get_or_init(|| {
        let mut database = Database::new();
        database.load_system_fonts();
        Arc::new(database)
    }))
}

/// Whether DATA may hold a `text` element, prefixed (`svg:text`) or not,
/// or text this scan cannot see: an entity, whose value may spell one, or a
/// `data:` URI, which may embed an SVG document drawn with these fonts.
/// `tspan` and `textPath` live inside a `text`.  A false positive only costs
/// the font listing, once a process.
fn has_text_element(data: &[u8]) -> bool {
    let at = |index: usize, word: &[u8]| data.get(index..index + word.len()).is_some_and(|bytes| bytes.eq_ignore_ascii_case(word));
    (0..data.len()).any(|index| {
        (matches!(data[index], b'<' | b':') && at(index + 1, b"text")) || at(index, b"<!entity") || at(index, b"data:")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_document_with_text_lists_the_system_fonts() {
        let path = br#"<svg xmlns="http://www.w3.org/2000/svg"><path d="M0 0h4v4z"/></svg>"#;
        assert!(!has_text_element(path));
        assert_eq!(font_database(path).len(), 0, "a path-only icon loads no fonts");
        assert!(Arc::ptr_eq(&font_database(path), &font_database(b"<svg/>")));
        assert!(has_text_element(br#"<svg><text x="1">a</text></svg>"#));
        assert!(has_text_element(br#"<s:svg xmlns:s="http://www.w3.org/2000/svg"><s:text>a</s:text></s:svg>"#));
        assert!(has_text_element(b"<svg><TEXT>a</TEXT></svg>"));
        assert!(has_text_element(b"<!DOCTYPE svg [<!ENTITY t \"&#60;text\">]><svg>&t;</svg>"));
        assert!(has_text_element(br#"<svg><image href="data:image/svg+xml;base64,PHN2Zz4="/></svg>"#));
        assert!(!Arc::ptr_eq(&font_database(b"<svg><text>a</text></svg>"), &font_database(path)));
    }
}
