//! The bundled fonts' registration, off the main thread: started at
//! launch, and waited for by every font resolver the session builds.

/// Whether the bundled fonts are registered: set once, by whichever of
/// [`register_bundled_fonts_soon`]'s thread and [`bundled_fonts_registered`]
/// comes first; the other waits for it.
static REGISTERED: std::sync::OnceLock<()> = std::sync::OnceLock::new();

/// Start registering the bundled fonts on a thread of its own, so the
/// window, the world and the launch screen's thread start meanwhile; what
/// went wrong is said on stderr.  Each font resolver waits for it first
/// ([`bundled_fonts_registered`]).
pub fn register_bundled_fonts_soon() {
    if std::thread::Builder::new().name("romacs-fonts".into()).spawn(bundled_fonts_registered).is_err() {
        bundled_fonts_registered();
    }
}

/// Register the bundled fonts (`crate::fonts::register_bundled_fonts`),
/// or wait until they are: before any font resolver is built, so none has
/// cached a codepoint or family as missing (ledger/divergences
/// VM2-FONT-BUNDLED).
pub fn bundled_fonts_registered() {
    REGISTERED.get_or_init(|| {
        for problem in crate::fonts::register_bundled_fonts() {
            eprintln!("romacs: {problem}");
        }
    });
}

/// A layout engine, once the bundled fonts are registered.
///
/// # Errors
///
/// Why the engine's font resolver could not start.
pub fn layout_engine() -> Result<romacs_layout::LayoutEngine, String> {
    bundled_fonts_registered();
    romacs_layout::LayoutEngine::new()
}
