//! A font file replaced where it lies moves the font catalog: the frames laid
//! out after it carry the new catalog, which is what makes the renderer read
//! its fonts again, and their font is the one the new bytes hold. The test
//! runs again in a child whose `FONTCONFIG_FILE` names a configuration whose
//! only font directory holds that one file, checked for changes every second.

#![forbid(unsafe_code)]

#[path = "../../romacs-vm/tests/support/own_test.rs"]
mod own_test;
#[path = "../../romacs-font/tests/support/fontconfig_child.rs"]
mod fontconfig_child;

pub mod support;

use romacs_display_protocol::FrameGlyphBuffer;
use romacs_layout::LayoutEngine;
use romacs_layout_input::WindowSnapshot;
use std::path::{Path, PathBuf};
use std::time::Duration;

fn bundled(style: &str) -> PathBuf {
    Path::new(env!("CARGO_WORKSPACE_DIR")).join(format!("assets/fonts/Iosevka-{style}.ttf"))
}

/// "M" in a regular Iosevka face.
fn window() -> WindowSnapshot {
    support::window(200, 100, support::slice("M"), vec![support::face("Iosevka", 20.0)])
}

/// The weights of the fonts FRAME was drawn in.
fn weights(frame: &FrameGlyphBuffer) -> Vec<u16> {
    frame.fonts.values().map(|font| font.weight).collect()
}

/// FONT's bytes put at FILE as a package update puts them: written beside
/// it and renamed over it, a second after the catalog was read (Fontconfig
/// compares whole seconds), then a second for Fontconfig's check.
fn replace_and_wait(font: &Path, file: &Path) {
    std::thread::sleep(Duration::from_millis(1200));
    let staged = file.with_extension("staged");
    std::fs::copy(font, &staged).unwrap();
    std::fs::rename(&staged, file).unwrap();
    std::thread::sleep(Duration::from_millis(1200));
}

#[test]
fn a_font_replaced_in_place_is_read_again_under_a_new_catalog() {
    let Some(root) = fontconfig_child::root() else {
        let root = std::env::temp_dir().join(format!("romacs-layout-catalog-reload-{}", std::process::id()));
        std::fs::create_dir_all(root.join("fonts")).unwrap();
        std::fs::copy(bundled("Regular"), root.join("fonts/Iosevka.ttf")).unwrap();
        let config = root.join("fonts.conf");
        std::fs::write(&config, format!("<?xml version=\"1.0\"?>\n<!DOCTYPE fontconfig SYSTEM \"urn:fontconfig:fonts.dtd\">\n\
            <fontconfig><dir>{}</dir><cachedir>{}</cachedir><config><rescan><int>1</int></rescan></config></fontconfig>\n",
            root.join("fonts").display(), root.join("cache").display())).unwrap();
        let test = own_test::name(module_path!(), "a_font_replaced_in_place_is_read_again_under_a_new_catalog");
        fontconfig_child::run(&test, &root, &config);
        let _ = std::fs::remove_dir_all(&root);
        return;
    };
    let mut engine = LayoutEngine::new().unwrap();
    let before = engine.layout(&window(), 1).unwrap();
    assert_eq!(weights(&before), [400], "the regular face is drawn");
    assert_eq!(engine.layout(&window(), 2).unwrap().font_catalog_generation, before.font_catalog_generation, "no change, no new catalog");

    replace_and_wait(&bundled("Bold"), &root.join("fonts/Iosevka.ttf"));
    let after = engine.layout(&window(), 3).unwrap();
    assert_ne!(after.font_catalog_generation, before.font_catalog_generation, "the replaced file moves the catalog");
    assert_eq!(weights(&after), [700], "the font is read from the file's new bytes");
}
