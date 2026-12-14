//! Plain layout inputs shared by the integration tests.

use romacs_layout_input::{
    BandStretches, CursorKinds, Decor, Face, FaceHandle, FontAlternativeState, FontSelectionState,
    FrameChrome, FrameSnapshot, Hscroll, LineWrap, MeasureInput, NoFont, PlacedWindowSnapshot,
    TextSlice, UnderlineRules, WindowChrome, WindowSnapshot,
};
use std::sync::Arc;

/// Size the test frame using the default face's line height and column width.
///
/// # Panics
/// If the VM cannot supply the face, layout cannot measure it or the frame cannot be sized.
pub fn set_geometry(vm: &mut romacs_vm::Vm, width: u32, height: u32) -> (u32, u32) {
    let face = vm.display_default_face().unwrap();
    let (line, column) = romacs_layout::frame_metrics(&face).unwrap();
    vm.set_frame_geometry(width, height, line, column).unwrap();
    (line, column)
}

#[must_use]
pub fn face(family: &str, pixel_size: f32) -> Face {
    Face {
        family: family.into(),
        pixel_size,
        foreground: [255; 3],
        background: [0; 3],
        weight: 400,
        italic: false,
        width: 5,
        decor: Decor::default(),
    }
}

#[must_use]
pub fn slice(text: impl Into<String>) -> TextSlice {
    TextSlice {
        utf8: text.into(),
        face_runs: vec![],
        extends: vec![],
        raw: vec![],
    }
}

#[must_use]
pub fn window(width: u32, height: u32, text: TextSlice, faces: Vec<Face>) -> WindowSnapshot {
    WindowSnapshot {
        id: 1,
        width,
        height,
        text,
        faces,
        start_byte: 0,
        point_byte: 0,
        buffer_version: 1,
        mode_line: None,
        mode_line_face: FaceHandle(0),
        header_line: None,
        header_line_face: FaceHandle(0),
        header_line_rule: None,
        vscroll_px: 0,
        hscroll: Hscroll::default(),
        tab_width: 8,
        wrap: LineWrap::default(),
        cursor_off: false,
        cursor: CursorKinds::default(),
        stretches: vec![],
        images: vec![],
        wrap_flips: vec![],
        line_numbers: None,
        chrome: WindowChrome::default(),
        underline_rules: UnderlineRules::default(),
        band_stretches: BandStretches::default(),
    }
}

#[must_use]
pub fn placed(x: u32, y: u32, snapshot: WindowSnapshot) -> PlacedWindowSnapshot {
    PlacedWindowSnapshot {
        buffer_id: None,
        x,
        y,
        snapshot,
    }
}

#[must_use]
pub fn frame(width: u32, height: u32, windows: Vec<PlacedWindowSnapshot>) -> FrameSnapshot {
    FrameSnapshot {
        id: 1,
        width,
        height,
        windows,
        font_selection: FontSelectionState::default(),
        font_alternatives: FontAlternativeState::default(),
        fontsets: Arc::default(),
        no_font: NoFont::default(),
        background_alpha: 1.0,
        children: vec![],
        tab_bar: None,
        chrome: FrameChrome::default(),
        pane_headers: None,
    }
}

#[must_use]
pub fn measure_input(text: TextSlice, faces: Vec<Face>) -> MeasureInput {
    MeasureInput {
        text,
        faces,
        font_selection: FontSelectionState::default(),
        font_alternatives: FontAlternativeState::default(),
        fontsets: Arc::default(),
        no_font: NoFont::default(),
    }
}

/// Fixture dimensions are small enough for an exact conversion to pixels.
///
/// # Panics
/// If the dimension exceeds `u16::MAX`.
#[must_use]
pub fn px(n: u32) -> f32 {
    let Ok(n) = u16::try_from(n) else {
        panic!("fixture dimension out of range: {n}");
    };
    f32::from(n)
}

/// Group glyphs by whole pixel, truncating towards zero even left of the window.
///
/// # Panics
/// If the coordinate is nonfinite or its magnitude exceeds `u16::MAX`.
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    reason = "discard subpixels after checking the fixture's coordinate range"
)]
pub fn coordinate(value: f32) -> i32 {
    assert!(
        value.abs() <= f32::from(u16::MAX),
        "fixture coordinate out of range: {value}"
    );
    value as i32
}

/// The number of complete pixels or cells that fit, zero for negative space.
///
/// # Panics
/// If the available space exceeds `u16::MAX`.
#[must_use]
pub fn whole(value: f32) -> u32 {
    coordinate(value.max(0.0)).cast_unsigned()
}
