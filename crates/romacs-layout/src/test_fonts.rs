//! The fonts layout tests register, as the GUI host does at startup.
//!
//! Registering a font moves the font catalog, and a frame laid out under
//! another catalog is laid out again; so a test that asserts a frame is
//! reused takes its engine from [`engine`], past every registration this
//! test binary makes.

use crate::LayoutEngine;
use romacs_layout_input::{Decor, Face};

pub(crate) fn face(family: &str, size: f32) -> Face {
    Face { decor: Decor::default(), foreground: [220; 3], background: [10; 3], family: family.into(), pixel_size: size, weight: 400, italic: false, width: 5 }
}

/// Romacs Icons, which the GUI host registers (vm-gui fonts.rs).
pub(crate) fn icons() {
    let file = romacs_icon_font::file_in(&std::env::temp_dir().join("romacs-layout-icons")).unwrap();
    assert!(romacs_font::register_font_file(&file));
}

/// The bundled Iosevka Regular.
pub(crate) fn iosevka() {
    assert!(romacs_font::register_font_file(&std::path::Path::new(env!("CARGO_WORKSPACE_DIR")).join("assets/fonts/Iosevka-Regular.ttf")));
}

/// An engine under the catalog every test here leaves: each font they
/// register registered, so the catalog stands still.
pub(crate) fn engine() -> LayoutEngine {
    icons();
    iosevka();
    LayoutEngine::new().unwrap()
}
