//! Constructors, faces, cursors and queries of [`FrameGlyphBuffer`]; glyphs
//! are added through [`super::FrameGlyphBuilder`].

use super::{FrameGlyph, FrameGlyphBuffer, FrameRows, FringeBitmapData, MaterializedFaceData, WindowCursor};
use crate::cursor::CursorStyle;
use crate::face::{BoxLineWidth, BoxType, Face, FaceAttributes, UnderlineStyle};
use crate::px;
use crate::types::{Color, DisplayWindowId, FaceId, ImageId, Px};
use rustc_hash::FxHashMap as HashMap;

impl FrameGlyphBuffer {
    /// An empty buffer. It reserves nothing: its glyphs grow as a layout
    /// adds them, so a small child frame never holds a full frame's room.
    #[must_use]
    pub fn new() -> Self {
        Self::unreserved()
    }

    /// A WIDTH by HEIGHT buffer of GLYPHS, moved in as they are: no room
    /// reserved for a layout to fill.
    #[must_use]
    pub fn with_glyphs(width: f32, height: f32, glyphs: Vec<FrameGlyph>) -> Self {
        Self { width, height, rows: glyphs.into(), ..Self::unreserved() }
    }

    /// An empty buffer that has allocated nothing.
    // SMELL(long-function): one line per field of the buffer, which was
    // `new`'s body; `new` and `with_glyphs` build on it.
    fn unreserved() -> Self {
        Self {
            presentation_id: crate::PresentationId::default(),
            frame_placement: crate::presented_frame::PresentedFramePlacement::default(),
            width: 0.0,
            height: 0.0,
            char_width: 8.0,
            char_height: 16.0,
            font_pixel_size: 14.0,
            background: Color::BLACK,
            border_width: 0.0,
            border_color: Color::BLACK,
            background_alpha: 1.0,
            layer: crate::layer::Layer::default(),
            layout_identity: 0,
            rows: FrameRows::default(),
            panes: Vec::new(),
            busy_logo_text_area: None,
            busy_logo_owner_areas: Vec::new(),
            busy_logo_foreground: None,
            busy_caption: None,
            busy_plate: None,
            motion_overlays: Vec::new(),
            rounded_fills: Vec::new(),
            window_cursors: Vec::new(),
            cursor_blinked_off: false,
            faces: HashMap::default(),
            font_catalog_generation: crate::font::FontCatalogGeneration::default(),
            fonts: crate::font::ResolvedFontTable::default(),
            char_fonts: crate::font::CharFontTable::default(),
            shaped_clusters: crate::font::ShapedClusterTable::default(),
            fringe_bitmaps: HashMap::default(),
        }
    }

    /// Create a new buffer with specified dimensions
    #[must_use]
    pub fn with_size(width: f32, height: f32) -> Self {
        Self { width, height, ..Self::new() }
    }

    /// Give face `face_id` a baseline `Face` entry made of these attributes
    /// and font family, for a frame built by hand rather than by layout's
    /// realized faces.
    #[expect(clippy::too_many_arguments, reason = "layout and hand-built frames publish these GNU face attributes together")]
    pub fn set_face_with_font(
        &mut self,
        face_id: FaceId,
        fg: Color,
        bg: Option<Color>,
        font_family: &str,
        font_weight: u16,
        italic: bool,
        font_size: f32,
        underline: u8,
        underline_color: Option<Color>,
        strike_through: u8,
        strike_through_color: Option<Color>,
        overline: u8,
        overline_color: Option<Color>,
    ) {
        let underline_style = UnderlineStyle::from_gnu_code(underline).unwrap_or_default();
        let has_underline = underline_style != UnderlineStyle::None;
        let mut attrs = FaceAttributes::empty();
        attrs.set(FaceAttributes::BOLD, font_weight >= 700);
        attrs.set(FaceAttributes::ITALIC, italic);
        attrs.set(FaceAttributes::UNDERLINE, has_underline);
        attrs.set(FaceAttributes::STRIKE_THROUGH, strike_through > 0);
        attrs.set(FaceAttributes::OVERLINE, overline > 0);

        let face = Face {
            id: face_id,
            foreground: fg,
            background: bg.unwrap_or(Color::TRANSPARENT),
            underline_color: has_underline.then_some(underline_color).flatten(),
            overline_color,
            strike_through_color,
            box_color: None,
            font_family: font_family.to_string(),
            font_size,
            font_weight,
            attributes: attrs,
            underline_style,
            box_type: BoxType::None,
            box_line_width: BoxLineWidth::default(),
            box_vertical_line_width: None,
            font_ascent: 0,
            font_descent: 0,
            underline_thickness: 1,
            lisp_name: None,
            default_resolved_font_id: None,
            underline_placement: crate::face::UnderlinePosition::default(),
        };
        self.faces.insert(face_id, face);
    }

    /// Resolve the face-derived visual attributes for `face_id`.
    ///
    /// Returns what every [`FrameGlyph::Char`] draws with: foreground/background colors, font weight/size,
    /// italic, and the decoration codes/colors, read from this buffer's own
    /// `faces`, `background`, and `font_pixel_size`. The not-found fallback is
    /// white fg, frame background, font weight 400, the frame font pixel size,
    /// and no decorations.
    #[must_use]
    pub fn resolved_face(&self, face_id: FaceId) -> MaterializedFaceData {
        if let Some(face) = self.faces.get(&face_id) {
            MaterializedFaceData {
                fg: face.foreground,
                bg: face.background,
                font_ascent: px::signed(i64::from(face.font_ascent.max(0))),
                font_weight: face.font_weight,
                italic: face.attributes.contains(FaceAttributes::ITALIC),
                font_size: face.font_size,
                underline: face.underline_style,
                underline_color: face.underline_color,
                strike_through: face.attributes.contains(FaceAttributes::STRIKE_THROUGH),
                strike_through_color: face.strike_through_color,
                overline: face.attributes.contains(FaceAttributes::OVERLINE),
                overline_color: face.overline_color,
            }
        } else {
            MaterializedFaceData {
                fg: Color::new(1.0, 1.0, 1.0, 1.0),
                bg: self.background,
                font_ascent: 0.0,
                font_weight: 400,
                italic: false,
                font_size: self.font_pixel_size,
                underline: UnderlineStyle::None,
                underline_color: None,
                strike_through: false,
                strike_through_color: None,
                overline: false,
                overline_color: None,
            }
        }
    }

    /// The grid row of a glyph at Y (`DisplaySlotId::from_pixels`): the
    /// same for every glyph a row adds at its top.
    #[must_use]
    pub fn slot_row(&self, y: f32) -> u32 {
        Px(y).cells_rounded(Px(self.char_height)).get()
    }

    /// Register a resolved fringe bitmap for this frame, keyed by registry
    /// index. Idempotent: the same index may be registered once per row that
    /// references it; we keep a single copy.
    pub fn register_fringe_bitmap(&mut self, bitmap_index: u16, data: FringeBitmapData) {
        self.fringe_bitmaps.entry(bitmap_index).or_insert(data);
    }

    /// Add a decorative cursor at the exact rect layout gives it.
    #[expect(clippy::too_many_arguments, reason = "layout and frame fixtures pass the four cursor coordinates separately")]
    pub fn add_cursor(
        &mut self,
        window_id: DisplayWindowId,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        style: CursorStyle,
        color: Color,
    ) {
        // A cursor is at least a pixel each way.
        self.window_cursors.push(WindowCursor {
            window_id,
            x,
            y,
            width: width.max(1.0),
            height: height.max(1.0),
            style,
            color,
            cursor_fg: Color::BLACK,
            active: false,
            char_cell: None,
        });
    }

    /// Return the active (selected window's) cursor, if any.
    #[must_use]
    pub fn active_cursor(&self) -> Option<&WindowCursor> {
        self.window_cursors.iter().find(|c| c.active)
    }

    /// Image assets whose lifetime is extended by this immutable frame:
    /// only rows that hold images are looked through.
    pub fn referenced_images(&self) -> impl Iterator<Item = ImageId> + '_ {
        self.rows.rows().filter(|row| row.flags().images).flat_map(crate::display_rows::FrameRow::glyphs).filter_map(|glyph| glyph.image_id())
    }

    /// Every glyph, as layout drew it.
    pub fn glyphs(&self) -> impl Iterator<Item = FrameGlyph> + '_ {
        self.rows.glyphs()
    }

    /// A copy of every glyph, for a test or a dump to read by index.
    #[must_use]
    pub fn glyph_list(&self) -> Vec<FrameGlyph> {
        self.rows.glyphs().collect()
    }

    /// Whether any glyph is an image.
    #[must_use]
    pub fn has_images(&self) -> bool {
        self.rows.flags().images
    }

    /// Whether any glyph is a shader surface.
    #[must_use]
    pub fn has_surfaces(&self) -> bool {
        self.rows.flags().surfaces
    }

    /// Return a mutable reference to the active (selected window's) cursor.
    pub fn active_cursor_mut(&mut self) -> Option<&mut WindowCursor> {
        self.window_cursors.iter_mut().find(|c| c.active)
    }

    /// Get glyph count
    #[must_use]
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// Check if empty
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }
}
