//! Evaluator-free font resolution.
//!
//! A display that never links an evaluator must still turn a face — family,
//! weight, slant, width, size — and the characters it draws into the exact
//! fonts the renderer replays. This crate does that from plain data:
//!
//! - [`FontRequest`] is a face's font attributes, already realized;
//! - [`FontsetState`] (romacs-layout-input) is a fontset as Rust data (character ranges to
//!   ordered font specs, plus a fallback list), the shape `set-fontset-font`
//!   edits;
//! - [`FontResolver`] answers both through the platform catalog and publishes
//!   [`romacs_display_protocol::font::ResolvedFont`] records and per-character
//!   [`romacs_display_protocol::font::ResolvedCharGlyph`] bindings.
//!
//! No Lisp value crosses this boundary, and none can: the crate does not
//! depend on any evaluator. Layout and rendering both depend on it, which is
//! why the renderer's font helpers live here too.
//!
//! Foreign calls stay in their safe wrappers, `fc` (Fontconfig) and
//! `probe::variations` (`FreeType`'s variation calls); unsafe code anywhere
//! else fails the build.

#![deny(unsafe_code)]

pub mod cluster;
pub mod entity;
pub mod font_match;
#[cfg(unix)]
#[expect(unsafe_code, reason = "the Fontconfig C API, wrapped once for the catalog")]
mod fc;
#[cfg(unix)]
mod fontconfig_catalog;
#[cfg(windows)]
mod windows_catalog;
/// The platform's font catalog: Fontconfig on Unix, the Windows font folders
/// (through fontdb) on Windows. Both answer the same questions.
#[cfg(unix)]
pub(crate) use fontconfig_catalog as catalog;
#[cfg(windows)]
pub(crate) use windows_catalog as catalog;
mod frame;
pub mod instance;
pub mod probe;
mod resolver;
mod style;
pub mod subpixel;
pub mod system;

pub use romacs_layout_input::{Alternatives, FontDef, Fontset, FontsetMode, FontsetState, FontsetTarget, OpenedDefFont, OtfSpec};
pub use frame::{PublishedFace, publish_face_text};
pub use resolver::{CharResolution, CharResolutionSource, FontResolveError, FontResolver, InkExtents};
pub use style::{FontRequest, StyleScore, style_score};

/// Make a font file visible to this process's platform catalog, the way an
/// application font directory would. Returns whether the catalog accepted it.
///
/// Registration is additive. Resolvers created afterwards observe it; an
/// existing resolver keeps the answers it already cached.
/// Load the platform font catalog (Fontconfig's configuration and cache, or the
/// Windows font folders),
/// which every resolver shares, so a later caller finds it loaded.
pub fn load_catalog() {
    let _ = catalog::handle();
}

pub fn register_font_file(path: &std::path::Path) -> bool {
    catalog::register_font_file(path)
}
