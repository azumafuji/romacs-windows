//! The variation settings a resolved instance is shaped and drawn at.
//!
//! Layout resolves an instance with every axis it set (`wdth`, `opsz`,
//! `slnt`, ...). Shaping, outlines and color sources all read the same list,
//! so the advances layout measured are the ones drawn.

use romacs_display_protocol::font::FontVariationCoord;

use crate::font_materializer::Tag;

pub(super) const WGHT: Tag = Tag::from_bytes(b"wght");

/// COORDS, the instance's resolved axis values, with `wght` at WEIGHT when
/// they do not set it: an instance resolved without coordinates is drawn
/// at the weight layout resolved.
pub(super) fn variation_settings(coords: &[FontVariationCoord], weight: u16) -> Vec<(Tag, f32)> {
    let mut settings: Vec<(Tag, f32)> =
        coords.iter().map(|coord| (Tag(coord.tag()), coord.value())).collect();
    if !settings.iter().any(|(tag, _)| *tag == WGHT) {
        settings.push((WGHT, f32::from(weight)));
    }
    settings
}

#[cfg(test)]
#[path = "variations/tests.rs"]
mod tests;
