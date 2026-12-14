//! The mark in the existing lower-right busy overlay.

use romacs_display_protocol::px;
use super::geometry::{add_rect, add_rounded_rect};
use super::WgpuRenderer;
use super::svg_mask::{MAX_TEXTURE_EDGE, MaskLayers, mark_vertices, outline};
use super::ui_overlays::{BadgeLine, BadgePiece};
use crate::glyph_atlas::WgpuGlyphAtlas;
use crate::vertex::{RectVertex, RoundedRectVertex};
use romacs_display_protocol::{Color, FaceId, FrameGlyph, FrameGlyphBuffer, GlyphRowRole, Rect};
use std::time::Duration;

const MARK_HEIGHT: f32 = 24.0;
const PLATE_PAD: f32 = 4.0;
const BADGE_PAD_X: f32 = 10.0;
const BADGE_PAD_Y: f32 = 7.0;
const MARK_GAP: f32 = 10.0;
const HAIRLINE_WEIGHT: f32 = 0.24;
const BURST_GLINT_WEIGHT: f32 = 0.85;
/// The text area and fitted mark, in aligned device pixels.
fn placement(
    frame: &FrameGlyphBuffer,
    area: Rect,
    (width, height): (u32, u32),
    scale: f32,
) -> Option<(Rect, Rect)> {
    let (w, h) = outline()?.extent_for(MARK_HEIGHT * scale);
    if w.max(h) > u32::from(MAX_TEXTURE_EDGE) {
        return None;
    }
    let left = (area.x * scale).round().max(0.0);
    let top = (area.y * scale).round().max(0.0);
    let right = (area.right() * scale).round().min(px::of(width));
    let bottom = (area.bottom() * scale).round().min(px::of(height));
    let inset = (frame.char_width * scale).round().max(PLATE_PAD + 1.0);
    let mark = Rect::new(
        right - inset - px::of(w),
        bottom - inset - px::of(h),
        px::of(w),
        px::of(h),
    );
    (mark.x - PLATE_PAD >= left && mark.y - PLATE_PAD >= top)
        .then(|| (Rect::new(left, top, right - left, bottom - top), mark))
}

fn plate_extension(
    glyph: &FrameGlyph,
    ink: Option<Rect>,
    area: Rect,
    plate: Rect,
    scale: f32,
) -> Option<Rect> {
    let FrameGlyph::Char {
        x,
        y,
        width,
        height,
        clip_rect,
        row_role: GlyphRowRole::Text,
        ..
    } = *glyph
    else {
        return None;
    };
    let clip = clip_rect.unwrap_or_else(|| Rect::new(x, y, width, height));
    let cell = Rect::new(
        x.max(clip.x),
        y.max(clip.y),
        (x + width).min(clip.right()) - x.max(clip.x),
        (y + height).min(clip.bottom()) - y.max(clip.y),
    );
    let (left, top, right, bottom) =
        ink.map_or((cell.x, cell.y, cell.right(), cell.bottom()), |ink| {
            (
                ink.x.min(cell.x),
                ink.y.min(cell.y),
                ink.right().max(cell.right()),
                ink.bottom().max(cell.bottom()),
            )
        });
    let (left, right) = (
        (left * scale).max(area.x),
        (right * scale).min(area.right()),
    );
    let (top, bottom) = (
        (top * scale).floor().max(plate.y),
        (bottom * scale).ceil().min(plate.bottom()),
    );
    let crosses = |edge| left < edge && edge < right;
    if top >= bottom || !(crosses(plate.x) || crosses(plate.right())) {
        return None;
    }
    Some(Rect::new(
        left.floor(),
        top,
        right.ceil() - left.floor(),
        bottom - top,
    ))
}

#[derive(Clone, Copy, PartialEq)]
struct PlateKey {
    presentation: romacs_display_protocol::PresentationId,
    layout: u64,
    scale: f32,
    area: Rect,
    bounds: Rect,
    font_ink: bool,
}

/// Snapped plate geometry for one native window's retained presentation.
#[derive(Default)]
pub struct BusyPlateCache {
    entries: Vec<(PlateKey, Vec<Rect>)>,
}

impl BusyPlateCache {
    fn snapped(
        &mut self,
        key: PlateKey,
        visible_areas: usize,
        build: impl FnOnce() -> Vec<Rect>,
    ) -> &[Rect] {
        if self.entries.first().is_some_and(|(prev, _)| {
            (prev.presentation, prev.layout, prev.scale) != (key.presentation, key.layout, key.scale)
        }) {
            self.entries.clear();
        }
        if let Some(index) = self.entries.iter().position(|(prev, _)| prev.area == key.area) {
            let (prev, snapped) = &mut self.entries[index];
            if *prev != key {
                *prev = key;
                *snapped = build();
            }
            return snapped;
        }
        if self.entries.len() >= visible_areas.max(1) {
            self.entries.swap_remove(0);
        }
        self.entries.push((key, build()));
        self.entries.last().map_or(&[], |(_, rects)| rects)
    }
}

fn blend_srgb(base: Color, tint: Color, weight: f32) -> Color {
    let (a, b) = (base.linear_to_srgb(), tint.linear_to_srgb());
    Color::rgb(
        a.r + (b.r - a.r) * weight,
        a.g + (b.g - a.g) * weight,
        a.b + (b.b - a.b) * weight,
    )
    .srgb_to_linear()
}

fn format_elapsed(elapsed: Duration) -> (String, &'static str) {
    let secs = elapsed.as_secs();
    if secs < 60 {
        (format!("{secs}s"), "88s")
    } else if secs < 3600 {
        (format!("{}m{:02}s", secs / 60, secs % 60), "88m88s")
    } else {
        (format!("{}h{:02}m", secs / 3600, (secs % 3600) / 60), "88h88m")
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Hairline {
    base: Rect,
    glint: Option<Rect>,
}

fn badge_hairline(plate: Rect, radius: f32, scale: f32, glitch: Option<u64>) -> Option<Hairline> {
    let pad_x = (BADGE_PAD_X * scale).round().max(PLATE_PAD);
    let inset_x = (radius * 0.85).ceil().max(pad_x);
    let x0 = (plate.x + inset_x).round();
    let x1 = (plate.right() - inset_x).round();
    let width = x1 - x0;
    let thickness = scale.round().max(1.0);
    if width < 8.0 * scale {
        return None;
    }
    let y = (plate.bottom() - thickness - thickness).round();
    if y < plate.y {
        return None;
    }
    let glint = glitch.map(|seed| {
        let phase = f32::from(u8::try_from(seed % 11).unwrap_or(8).min(8)) / 8.0;
        let glint_w = (width * 0.28).max(12.0 * scale).min(width).round();
        let gx = (x0 + (width - glint_w) * phase).round();
        Rect::new(gx, y, glint_w.min(x1 - gx), thickness)
    });
    Some(Hairline { base: Rect::new(x0, y, width, thickness), glint })
}

fn caption_contrast(ink: Color, plate: Color) -> f32 {
    let luminance = |color: Color| {
        let channel = Color::linear_component_to_srgb_u8;
        let color = Color::from_pixel(u32::from_be_bytes([
            255,
            channel(color.r),
            channel(color.g),
            channel(color.b),
        ]));
        0.2126 * color.r + 0.7152 * color.g + 0.0722 * color.b + 0.05
    };
    let (ink, plate) = (luminance(ink), luminance(plate));
    ink.max(plate) / ink.min(plate)
}

fn contrasting_ink(dim: Color, foreground: Color, plate: Color) -> Color {
    if caption_contrast(dim, plate) >= 4.5 {
        return dim;
    }
    let end = if caption_contrast(foreground, plate) >= 4.5 {
        foreground
    } else if caption_contrast(Color::BLACK, plate) > caption_contrast(Color::WHITE, plate) {
        Color::BLACK
    } else {
        Color::WHITE
    };
    let mix = |n: u8| {
        let t = f32::from(n) / 255.0;
        Color::rgb(
            dim.r + (end.r - dim.r) * t,
            dim.g + (end.g - dim.g) * t,
            dim.b + (end.b - dim.b) * t,
        )
    };
    let (mut lo, mut hi) = (0, 255);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if caption_contrast(mix(mid), plate) >= 4.5 {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    mix(lo)
}

struct BadgeGeometry {
    mark: Rect,
    plate: Rect,
    /// The caption's left edge and baseline, in device pixels.
    text: Option<[f32; 2]>,
}

impl BadgeGeometry {
    fn logo_only(mark: Rect) -> Self {
        let pad = PLATE_PAD;
        Self {
            mark,
            plate: Rect::new(
                mark.x - pad,
                mark.y - pad,
                mark.width + 2.0 * pad,
                mark.height + 2.0 * pad,
            ),
            text: None,
        }
    }

    fn with_caption(mark: Rect, area: Rect, line: &BadgeLine, scale: f32) -> Option<Self> {
        let pad_x = (BADGE_PAD_X * scale).round().max(PLATE_PAD);
        let pad_y = (BADGE_PAD_Y * scale).round().max(PLATE_PAD + 1.0);
        let mark_gap = (MARK_GAP * scale).round().max(PLATE_PAD);
        let corner_gap = (area.right() - mark.right() - PLATE_PAD).max(0.0);
        let plate_right = (area.right() - corner_gap).floor();
        let plate_bottom = (area.bottom() - corner_gap).floor();
        let content_h = mark.height.max(line.height()).ceil();
        let plate_h = content_h + 2.0 * pad_y;
        let plate_top = (plate_bottom - plate_h).floor();
        let mark_x = (plate_right - pad_x - mark.width).round();
        let text_x = (mark_x - mark_gap - line.width).floor();
        let plate_left = (text_x - pad_x).floor();
        if plate_left < area.x || plate_top < area.y {
            return None;
        }
        let center_y = plate_top + plate_h * 0.5;
        let mark_y = (center_y - mark.height * 0.5).round();
        let baseline_y = (center_y - line.center_from_baseline()).round();
        Some(Self {
            mark: Rect::new(mark_x, mark_y, mark.width, mark.height),
            plate: Rect::new(plate_left, plate_top, plate_right - plate_left, plate_bottom - plate_top),
            text: Some([text_x, baseline_y]),
        })
    }
}

impl WgpuRenderer {
    /// Whether this presentation has room for the entire busy mark and plate.
    #[must_use]
    pub fn busy_logo_fits(frame: &FrameGlyphBuffer, size: (u32, u32), scale: f32, owners: &[u64]) -> bool {
        frame.busy_logo_areas(owners).any(|area| placement(frame, area, size, scale).is_some())
    }

    fn snap_plate(
        &self,
        frame: &FrameGlyphBuffer,
        atlas: Option<&mut WgpuGlyphAtlas>,
        key: PlateKey,
    ) -> Vec<Rect> {
        let area = key.area;
        let bounds = key.bounds;
        let scale = key.scale;
        let region = Rect::new(
            area.x / scale,
            bounds.y / scale,
            area.width / scale,
            bounds.height / scale,
        );
        let inks = atlas.map_or_else(Vec::new, |atlas| self.busy_text_ink(frame, atlas, region));
        frame
            .glyphs()
            .enumerate()
            .filter_map(|(index, glyph)| {
                plate_extension(
                    &glyph,
                    inks.get(index).copied().flatten(),
                    area,
                    bounds,
                    scale,
                )
            })
            .collect()
    }

    /// Draw the busy mark and its optional badge text on the pane backing.
    pub fn render_busy_logo(
        &mut self,
        view: &wgpu::TextureView,
        target: (&FrameGlyphBuffer, Rect),
        size: (u32, u32),
        glitch: Option<u64>,
        caption: Option<(&str, Duration, &mut WgpuGlyphAtlas)>,
        cache: &mut BusyPlateCache,
    ) {
        let (frame, area) = target;
        let scale = self.scale_factor;
        let Some((area, mark)) = placement(frame, area, size, scale) else {
            return;
        };
        let Some(texture) = self.mark_mask((px::extent(mark.width), px::extent(mark.height))) else {
            return;
        };
        let screen = [px::of(size.0), px::of(size.1)];
        let foreground = frame.resolved_face(FaceId::of_default()).fg;
        let (mut color, radius) = frame.busy_plate.unwrap_or((frame.background, 0.0));
        color.a = 1.0;
        let accent = contrasting_ink(frame.busy_logo_foreground.unwrap_or(foreground), foreground, color);
        let (label, elapsed, mut atlas) =
            caption.map_or(("", Duration::ZERO, None), |(label, elapsed, atlas)| (label, elapsed, Some(atlas)));
        let (badge, line) =
            self.fit_busy_badge(frame, (area, mark), (label, elapsed), atlas.as_deref_mut(), (accent, color));
        let key = PlateKey {
            presentation: frame.presentation_id,
            layout: frame.layout_identity,
            scale,
            area,
            bounds: badge.plate,
            font_ink: atlas.is_some(),
        };
        let visible_areas = frame.busy_logo_owner_areas.len().max(1);
        let snapped = cache.snapped(key, visible_areas, || self.snap_plate(frame, atlas.as_deref_mut(), key));
        let clamped_radius = (radius * scale).min(0.5 * badge.plate.width.min(badge.plate.height));
        let (rounded, mut rects) = Self::plate_vertices(badge.plate, snapped, color, radius * scale);
        if badge.text.is_some() {
            self.append_hairline(&mut rects, badge.plate, clamped_radius, (color, accent), glitch);
        }
        let mark = mark_vertices(badge.mark, Color { a: 1.0, ..accent }, glitch);
        let layers = MaskLayers { rounded, rects, mark };
        self.draw_mask_layers(view, (screen, 1.0), &layers, Some(&texture), None);
        if let (Some(atlas), Some(line), Some(origin)) = (atlas, line, badge.text) {
            self.draw_badge_line(view, atlas, line, origin, screen);
        }
    }

    fn fit_busy_badge(
        &self,
        frame: &FrameGlyphBuffer,
        (area, mark): (Rect, Rect),
        (label, elapsed): (&str, Duration),
        atlas: Option<&mut WgpuGlyphAtlas>,
        (accent, plate): (Color, Color),
    ) -> (BadgeGeometry, Option<BadgeLine>) {
        let Some(atlas) = atlas else {
            return (BadgeGeometry::logo_only(mark), None);
        };
        let Some((ink, face_id)) = frame.busy_caption else {
            return (BadgeGeometry::logo_only(mark), None);
        };
        let Some(face) = frame.faces.get(&face_id) else {
            return (BadgeGeometry::logo_only(mark), None);
        };
        let foreground = frame.resolved_face(FaceId::of_default()).fg;
        let label_ink = contrasting_ink(ink, foreground, plate);
        let (elapsed_text, elapsed_slot) = format_elapsed(elapsed);
        let gap = (face.font_size * self.scale_factor * 0.5).round().max(5.0 * self.scale_factor);
        let elapsed_piece = BadgePiece { text: &elapsed_text, ink: accent, slot: Some(elapsed_slot) };
        let trimmed = label.trim();
        if !trimmed.is_empty() {
            let full = [BadgePiece { text: trimmed, ink: label_ink, slot: None }, elapsed_piece];
            if let Some(line) = self.shape_badge_line(atlas, face, &full, gap)
                && let Some(badge) = BadgeGeometry::with_caption(mark, area, &line, self.scale_factor)
            {
                return (badge, Some(line));
            }
        }
        let compact = [BadgePiece { text: &elapsed_text, ink: accent, slot: Some(elapsed_slot) }];
        if let Some(line) = self.shape_badge_line(atlas, face, &compact, gap)
            && let Some(badge) = BadgeGeometry::with_caption(mark, area, &line, self.scale_factor)
        {
            return (badge, Some(line));
        }
        (BadgeGeometry::logo_only(mark), None)
    }

    fn append_hairline(
        &self,
        rects: &mut Vec<RectVertex>,
        plate: Rect,
        radius: f32,
        (plate_color, accent): (Color, Color),
        glitch: Option<u64>,
    ) {
        let Some(hairline) = badge_hairline(plate, radius, self.scale_factor, glitch) else {
            return;
        };
        let rest = blend_srgb(plate_color, accent, HAIRLINE_WEIGHT);
        add_rect(rects, hairline.base.x, hairline.base.y, hairline.base.width, hairline.base.height, &rest);
        if let Some(glint) = hairline.glint {
            let highlight = blend_srgb(plate_color, accent, BURST_GLINT_WEIGHT);
            add_rect(rects, glint.x, glint.y, glint.width, glint.height, &highlight);
        }
    }

    fn plate_vertices(
        plate: Rect,
        snapped: &[Rect],
        color: Color,
        radius: f32,
    ) -> (Vec<RoundedRectVertex>, Vec<RectVertex>) {
        let mut rounded = Vec::new();
        let mut rects = Vec::new();
        let radius = radius.min(0.5 * plate.width.min(plate.height));
        if radius > 0.0 {
            add_rounded_rect(
                &mut rounded,
                plate.x,
                plate.y,
                plate.width,
                plate.height,
                0.0,
                radius,
                &color,
            );
        } else {
            add_rect(
                &mut rects,
                plate.x,
                plate.y,
                plate.width,
                plate.height,
                &color,
            );
        }
        for r in snapped {
            add_rect(&mut rects, r.x, r.y, r.width, r.height, &color);
        }
        (rounded, rects)
    }

}

#[cfg(test)]
mod tests {
    use romacs_display_protocol::types::Px;
    use super::*;

    fn test_frame(width: f32, height: f32, plate_bg: u32, fg: u32, comment: u32, accent: u32, radius: f32) -> FrameGlyphBuffer {
        let mut frame = FrameGlyphBuffer::with_size(width, height);
        frame.char_width = 11.0;
        frame.background = Color::from_pixel(plate_bg);
        frame.set_face_with_font(
            FaceId::of_default(), Color::from_pixel(fg), Some(Color::from_pixel(plate_bg)),
            "monospace", 400, false, 16.0, 0, None, 0, None, 0, None,
        );
        frame.busy_plate = Some((Color::from_pixel(plate_bg), radius));
        frame.busy_caption = Some((Color::from_pixel(comment), FaceId::of_default()));
        frame.busy_logo_foreground = Some(Color::from_pixel(accent));
        frame
    }

    #[test]
    fn busy_logo_plate_clamps_the_radius_to_fit_either_dimension() {
        for (width, height) in [(56.0, 32.0), (12.0, 32.0)] {
            let plate = Rect::new(0.0, 0.0, width, height);
            let (rounded, _) = crate::WgpuRenderer::plate_vertices(plate, &[], Color::BLACK, 128.0);
            assert!(!rounded.is_empty());
            assert!(rounded.iter().all(|v| Px(v.params[1]) == Px(width.min(height) / 2.0)));
        }
    }

    #[test]
    fn busy_logo_plate_reuses_even_empty_geometry_until_its_inputs_change() {
        let mut cache = BusyPlateCache::default();
        let key = PlateKey {
            presentation: romacs_display_protocol::PresentationId::new(1),
            layout: 1,
            scale: 1.0,
            area: Rect::new(0.0, 0.0, 100.0, 50.0),
            bounds: Rect::new(30.0, 10.0, 50.0, 30.0),
            font_ink: true,
        };
        assert!(cache.snapped(key, 1, Vec::new).is_empty());
        assert!(cache.snapped(key, 1, || panic!("still cached")).is_empty());
        for changed in [
            PlateKey { scale: 1.25, ..key },
            PlateKey {
                bounds: Rect::new(10.0, 10.0, 70.0, 30.0),
                ..key
            },
            PlateKey {
                presentation: romacs_display_protocol::PresentationId::new(2),
                ..key
            },
        ] {
            assert_eq!(cache.snapped(changed, 1, || vec![key.bounds]), &[key.bounds]);
        }
    }

    #[test]
    fn busy_logo_plate_cache_holds_multiple_visible_areas_without_thrash() {
        let mut cache = BusyPlateCache::default();
        let make = |x: f32, pres: u64, bounds_w: f32| PlateKey {
            presentation: romacs_display_protocol::PresentationId::new(pres),
            layout: 1,
            scale: 1.0,
            area: Rect::new(x, 0.0, 200.0, 100.0),
            bounds: Rect::new(x + 20.0, 50.0, bounds_w, 38.0),
            font_ink: true,
        };
        let a = make(0.0, 1, 160.0);
        let b = make(200.0, 1, 160.0);
        let c = make(400.0, 1, 160.0);
        assert_eq!(cache.snapped(a, 2, || vec![a.bounds]), &[a.bounds]);
        assert_eq!(cache.snapped(b, 2, || vec![b.bounds]), &[b.bounds]);
        assert_eq!(cache.snapped(a, 2, || panic!("area a still cached")), &[a.bounds]);
        assert_eq!(cache.snapped(b, 2, || panic!("area b still cached")), &[b.bounds]);
        let a_wider = make(0.0, 1, 180.0);
        assert_eq!(cache.snapped(a_wider, 2, || vec![a_wider.bounds]), &[a_wider.bounds]);
        assert_eq!(cache.entries.len(), 2, "same area replaced in place");
        assert_eq!(cache.snapped(b, 2, || panic!("area b preserved")), &[b.bounds]);
        assert_eq!(cache.snapped(c, 2, || vec![c.bounds]), &[c.bounds]);
        assert_eq!(cache.entries.len(), 2, "capped to visible areas");
        let next_pres = make(0.0, 2, 160.0);
        assert_eq!(cache.snapped(next_pres, 2, || vec![next_pres.bounds]), &[next_pres.bounds]);
        assert_eq!(cache.entries.len(), 1, "presentation change clears prior entries");
    }

    #[test]
    fn busy_logo_snap_includes_ink_past_the_cell() {
        let mut frame = FrameGlyphBuffer::with_size(100.0, 50.0);
        let mut frame_b = romacs_display_protocol::FrameGlyphBuilder::new(&mut frame);
        frame_b.add_char('f', (55.0, 15.0, frame_b.slot_row(15.0)), (8.0, 14.0, 11.0), romacs_display_protocol::FaceId::new(0), romacs_display_protocol::BoxVerticalEdges::Both);
        let glyph = &frame.rows.last().unwrap();
        let area = Rect::new(0.0, 0.0, 100.0, 50.0);
        let plate = Rect::new(30.0, 10.0, 35.0, 30.0);
        assert_eq!(plate_extension(glyph, None, area, plate, 1.0), None);
        let ink = Rect::new(55.0, 16.0, 13.0, 13.0);
        assert_eq!(
            plate_extension(glyph, Some(ink), area, plate, 1.0),
            Some(Rect::new(55.0, 15.0, 13.0, 14.0))
        );
    }

    #[test]
    fn busy_logo_ink_meets_the_contrast_floor_on_light_and_dark_plates() {
        for (ink, fg, plate) in [
            (0x56_5f_89, 0xc0_ca_f5, 0x24_28_3b),
            (0x8c_8f_a1, 0x4c_4f_69, 0xe6_e9_ef),
            (0xff_99_40, 0x57_5f_66, 0xfa_fa_fa),
            (0xc4_c7_c9, 0x57_5f_66, 0xfa_fa_fa),
        ] {
            let [ink, fg, plate] = [ink, fg, plate].map(Color::from_pixel);
            assert!(caption_contrast(ink, plate) < 4.5);
            assert!(caption_contrast(contrasting_ink(ink, fg, plate), plate) >= 4.5);
        }
    }

    #[test]
    fn busy_logo_formats_whole_second_elapsed_with_stable_slots() {
        for (dur, expected_text, expected_slot) in [
            (Duration::ZERO, "0s", "88s"),
            (Duration::from_millis(350), "0s", "88s"),
            (Duration::from_millis(999), "0s", "88s"),
            (Duration::from_secs(1), "1s", "88s"),
            (Duration::from_secs(9), "9s", "88s"),
            (Duration::from_secs(10), "10s", "88s"),
            (Duration::from_secs(59), "59s", "88s"),
            (Duration::from_mins(1), "1m00s", "88m88s"),
            (Duration::from_secs(65), "1m05s", "88m88s"),
            (Duration::from_secs(3599), "59m59s", "88m88s"),
            (Duration::from_hours(1), "1h00m", "88h88m"),
            (Duration::from_hours(100), "100h00m", "88h88m"),
        ] {
            assert_eq!(format_elapsed(dur), (expected_text.to_string(), expected_slot));
        }
    }

    #[test]
    fn busy_logo_hairline_stays_inside_plate_and_glints_only_during_bursts() {
        let plate = Rect::new(40.0, 20.0, 200.0, 38.0);
        for (radius, scale) in [(0.0, 1.0), (8.0, 1.0), (19.0, 1.0), (16.0, 2.0)] {
            let rest = badge_hairline(plate, radius, scale, None).expect("fits normal plate");
            assert!(rest.glint.is_none());
            assert!(rest.base.x > plate.x && rest.base.right() < plate.right());
            assert!(rest.base.y > plate.y && rest.base.bottom() < plate.bottom());
            let mut prev_x = None;
            for step in 0..9u64 {
                let burst = badge_hairline(plate, radius, scale, Some(11 + step)).unwrap();
                assert_eq!(burst.base, rest.base);
                let glint = burst.glint.expect("glint active during burst");
                assert!(glint.x >= rest.base.x && glint.right() <= rest.base.right());
                assert_eq!((glint.y, glint.height), (rest.base.y, rest.base.height));
                if let Some(prev) = prev_x {
                    assert!(glint.x >= prev, "glint sweeps smoothly left to right");
                }
                prev_x = Some(glint.x);
            }
        }
        assert!(badge_hairline(Rect::new(0.0, 0.0, 24.0, 24.0), 8.0, 1.0, None).is_none());
        // Narrow hairline width in [8, 12)*scale must never panic and stays within base.
        let narrow = badge_hairline(Rect::new(0.0, 0.0, 30.0, 24.0), 0.0, 1.0, Some(11)).expect("10px hairline fits");
        assert_eq!(narrow.base.width.to_bits(), 10.0_f32.to_bits());
        assert_eq!(narrow.glint.unwrap(), narrow.base);
    }

    #[test]
    fn busy_logo_badge_has_no_width_jitter_and_falls_back_cleanly() {
        let renderer = crate::gpu_policy::test_gpu::renderer(400, 120).expect("GPU required");
        let mut atlas = WgpuGlyphAtlas::new(renderer.device());
        let frame = test_frame(400.0, 120.0, 0x24_20_22, 0xe8_e1_d5, 0x8f_86_7b, 0xe5_a0_45, 8.0);
        let full_area = Rect::new(0.0, 0.0, 400.0, 120.0);
        let (area, mark) = placement(&frame, full_area, (400, 120), 1.0).unwrap();
        let colors = (Color::from_pixel(0xe5_a0_45), Color::from_pixel(0x24_20_22));
        let mut first_plate = None;
        for secs in [0, 1, 2, 4, 8, 9, 10, 12, 59] {
            let (badge, line) = renderer.fit_busy_badge(
                &frame, (area, mark), ("Evaluating", Duration::from_secs(secs)), Some(&mut atlas), colors,
            );
            assert!(line.is_some() && badge.text.is_some());
            assert!(badge.plate.x >= area.x && badge.plate.right() <= area.right());
            assert!(badge.plate.y >= area.y && badge.plate.bottom() <= area.bottom());
            assert_eq!(badge.plate, *first_plate.get_or_insert(badge.plate), "zero jitter at {secs}s");
        }
        let full_plate = first_plate.unwrap();
        let narrow_w = (full_plate.width - 20.0).max(110.0);
        let narrow_area = Rect::new(0.0, 0.0, narrow_w, 80.0);
        let (n_area, n_mark) = placement(&frame, narrow_area, (400, 120), 1.0).unwrap();
        let (compact, compact_line) = renderer.fit_busy_badge(
            &frame, (n_area, n_mark), ("Evaluating", Duration::from_secs(12)), Some(&mut atlas), colors,
        );
        assert!(compact_line.is_some() && compact.plate.width < full_plate.width);
        assert!(compact.plate.x >= n_area.x && compact.plate.right() <= n_area.right());
        let (empty_label, empty_line) = renderer.fit_busy_badge(
            &frame, (area, mark), ("   ", Duration::from_secs(5)), Some(&mut atlas), colors,
        );
        assert!(empty_line.is_some() && empty_label.plate.width.to_bits() == compact.plate.width.to_bits());
        let tiny_area = Rect::new(0.0, 0.0, 56.0, 56.0);
        let (t_area, t_mark) = placement(&frame, tiny_area, (56, 56), 1.0).unwrap();
        let (logo_only, logo_line) = renderer.fit_busy_badge(
            &frame, (t_area, t_mark), ("Evaluating", Duration::from_secs(12)), Some(&mut atlas), colors,
        );
        assert!(logo_line.is_none() && logo_only.text.is_none());
        assert_eq!(logo_only.plate, BadgeGeometry::logo_only(t_mark).plate);
    }
}
