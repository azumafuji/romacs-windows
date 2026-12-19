//! Shared box-span tessellation for top-level and child-frame render paths.
//!
//! Layout owns box-run topology.  This module is the single renderer seam that
//! turns that topology into sharp/3D geometry, so child frames cannot
//! drift from the primary frame when a new edge policy is added.

use super::geometry::add_rect;
use romacs_display_protocol::DeviceScale;
use romacs_display_protocol::face::{BoxType, Face};
use romacs_display_protocol::types::{Color, Rect};

use super::super::vertex::RectInstance;
use super::WgpuRenderer;
use super::frame_pass::BoxSpan;

fn offset_clip(clip: Option<Rect>, offset_x: f32, offset_y: f32) -> Option<Rect> {
    clip.map(|clip| Rect {
        x: clip.x + offset_x,
        y: clip.y + offset_y,
        width: clip.width,
        height: clip.height,
    })
}

/// The top-left and bottom-right colours of a sharp box, as pgtkterm.c
/// draws them: a line in `BOX_COLOR`; a raised or pressed button's relief
/// (`pgtk_setup_relief_colors`) from the box colour given (`:color`) else
/// the face's background, lightened by 1.2 and darkened by 0.6.
fn sharp_edge_colors(face: &Face, box_color: Color) -> (Color, Color) {
    let base = face.box_color.unwrap_or(face.background);
    match face.box_type {
        BoxType::Raised3D => base.relief(),
        BoxType::Sunken3D => {
            let (light, dark) = base.relief();
            (dark, light)
        }
        _ => (box_color, box_color),
    }
}

impl WgpuRenderer {
    pub(super) fn append_required_box_background_fill_geometry(
        vertices: &mut Vec<RectInstance>,
        span: &BoxSpan,
        offset_x: f32,
        offset_y: f32,
    ) {
        if !span.requires_background_fill {
            return;
        }
        let Some(background) = span.bg.as_ref() else {
            return;
        };
        let start = vertices.len();
        add_rect(
            vertices,
            span.x + offset_x,
            span.y + offset_y,
            span.width,
            span.height,
            background,
        );
        super::clip::clip_new_rects(
            vertices,
            start,
            offset_clip(span.clip, offset_x, offset_y).as_ref(),
        );
    }

    /// Append one span's border.
    pub(super) fn append_box_border_geometry(
        sharp: &mut Vec<RectInstance>,
        span: &BoxSpan,
        face: &Face,
        device_scale: DeviceScale,
        offset_x: f32,
        offset_y: f32,
    ) {
        let box_color = *face.box_color.as_ref().unwrap_or(&face.foreground);
        let border_width = face
            .box_line_width
            .logical_geometry(device_scale)
            .paint_thickness()
            .get();
        // `:line-width (VWIDTH . HWIDTH)': the left and right edges' own width.
        let side_width = face
            .box_vertical_line_width
            .map_or(border_width, |width| width.logical_geometry(device_scale).paint_thickness().get());
        let clip = offset_clip(span.clip, offset_x, offset_y);
        let x = span.x + offset_x;
        let y = span.y + offset_y;

        let start = sharp.len();
        let (top_left, bottom_right) = sharp_edge_colors(face, box_color);
        add_rect(sharp, x, y, span.width, border_width, &top_left);
        add_rect(
            sharp,
            x,
            y + span.height - border_width,
            span.width,
            border_width,
            &bottom_right,
        );
        if span.box_vertical_edges.owns_left() {
            add_rect(sharp, x, y, side_width, span.height, &top_left);
        }
        if span.box_vertical_edges.owns_right() {
            add_rect(
                sharp,
                x + span.width - side_width,
                y,
                side_width,
                span.height,
                &bottom_right,
            );
        }
        super::clip::clip_new_rects(sharp, start, clip.as_ref());
    }
}

#[cfg(test)]
mod relief_tests {
    use super::{BoxType, Face, sharp_edge_colors};
    use romacs_display_protocol::Color;

    /// `pgtk_compute_lighter_color`'s answers: black's relief is #4c4c4c
    /// above (the dark boost) and #404040 below (unchanged, so DELTA is
    /// added); a mid grey #808080 lightens to #b2b2b2 and darkens to #474747.
    #[test]
    fn relief_colours_are_gnu_s() {
        let srgb = |c: Color| [c.r, c.g, c.b].map(Color::linear_component_to_srgb_u8);
        let mut face = Face { box_type: BoxType::Raised3D, background: Color::BLACK, ..Face::default() };
        let (top, bottom) = sharp_edge_colors(&face, Color::WHITE);
        assert_eq!(srgb(top), [0x4c; 3]);
        assert_eq!(srgb(bottom), [0x40; 3]);

        face.box_color = Some(Color { a: 0.25, ..Color::from_pixel(0x80_80_80) });
        let (light, dark) = sharp_edge_colors(&face, Color::WHITE);
        assert_eq!(srgb(light), [0xb2; 3]);
        assert_eq!(srgb(dark), [0x47; 3]);
        assert_eq!((light.a, dark.a), (0.25, 0.25));
        face.box_type = BoxType::Sunken3D;
        assert_eq!(sharp_edge_colors(&face, Color::WHITE), (dark, light));
        face.box_type = BoxType::Line;
        assert_eq!(sharp_edge_colors(&face, Color::WHITE), (Color::WHITE, Color::WHITE));
    }
}
