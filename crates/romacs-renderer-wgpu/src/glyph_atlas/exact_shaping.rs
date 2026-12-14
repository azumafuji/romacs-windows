//! Shaping a cluster in the exact face layout resolved for it.
//!
//! Layout publishes single glyphs and leaves other sequences (ZWJ emoji,
//! combining marks, contextual scripts) for the renderer to shape. The face
//! is already exact, so `HarfRust` shapes in it directly; the output is the
//! same [`ResolvedGlyph`] stream a layout-shaped cluster carries.

use romacs_display_protocol::font::{ResolvedFont, ResolvedGlyph, ResolvedGlyphId};

use super::variations::variation_settings;
use crate::font_materializer::ExactFace;

/// Shape TEXT at `FONT_SIZE` logical pixels in FACE, the exact face of FONT,
/// in DIRECTION, else the direction its script reads in.
///
/// `None` when the face cannot be shaped or lacks a glyph the text needs:
/// a cluster drawn half in `.notdef` is left to the fallback resolver, which can
/// still find a covering font.
pub(super) fn shape_in_exact_face(
    face: &ExactFace,
    font: &ResolvedFont,
    text: &str,
    font_size: f32,
    direction: Option<harfrust::Direction>,
) -> Option<Vec<ResolvedGlyph>> {
    let (font_ref, data) = face.shaper_font()?;
    let settings = variation_settings(font.identity.variation_coords.as_slice(), font.weight);
    let instance = harfrust::ShaperInstance::from_variations(
        &font_ref,
        settings.iter().map(|&(tag, value)| harfrust::Variation { tag: harfrust::Tag::from_u32(tag.0), value }),
    );
    let shaper = data.shaper(&font_ref).instance(Some(&instance)).build();
    let mut buffer = harfrust::UnicodeBuffer::new();
    buffer.push_str(text);
    if let Some(direction) = direction {
        buffer.set_direction(direction);
    }
    buffer.guess_segment_properties();
    let shaped = shaper.shape(buffer, &[]);
    let units_per_em = shaper.units_per_em();
    if units_per_em <= 0 {
        return None;
    }
    #[expect(clippy::cast_precision_loss, reason = "units per em fit an f32 exactly")]
    let scale = font_size / units_per_em as f32;
    let mut pen_x = 0.0;
    let mut glyphs = Vec::with_capacity(shaped.len());
    for (info, position) in shaped.glyph_infos().iter().zip(shaped.glyph_positions()) {
        if info.glyph_id == 0 {
            return None;
        }
        #[expect(clippy::cast_precision_loss, reason = "font-unit positions fit an f32")]
        let (x_offset, y_offset, x_advance) = (
            position.x_offset as f32 * scale,
            position.y_offset as f32 * scale,
            position.x_advance as f32 * scale,
        );
        glyphs.push(ResolvedGlyph {
            resolved_font_id: font.id,
            glyph_id: ResolvedGlyphId::new(info.glyph_id),
            x: pen_x + x_offset,
            y: y_offset,
            x_advance,
            cluster_start: info.cluster,
            cluster_end: info.cluster,
        });
        pen_x += x_advance;
    }
    close_clusters(&mut glyphs, text.len());
    Some(glyphs)
}

/// Give each glyph the byte range its cluster covers: up to the next
/// cluster's start, in logical order whichever way the run reads.
fn close_clusters(glyphs: &mut [ResolvedGlyph], text_len: usize) {
    let text_end = u32::try_from(text_len).unwrap_or(u32::MAX);
    let mut starts: Vec<u32> = glyphs.iter().map(|glyph| glyph.cluster_start).collect();
    starts.sort_unstable();
    starts.dedup();
    for glyph in glyphs {
        let next = starts.partition_point(|&start| start <= glyph.cluster_start);
        glyph.cluster_end = starts.get(next).copied().unwrap_or(text_end);
    }
}

#[cfg(test)]
#[path = "exact_shaping/tests.rs"]
mod tests;
