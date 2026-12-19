//! What a frame costs the renderer, counted where the work is done: the
//! names of the render thread's counts (`romacs_display_protocol::call_count`)
//! this crate adds to. The render thread reads them per drawn frame
//! (romacs-display-runtime `frame_cost`); they are plain adds, always on.
use romacs_display_protocol::call_count;

/// Rows the root glyph pass tessellated: those its row cache missed
/// (`RowCache`), buffer rows and chrome rows.
pub const ROWS_TESSELLATED: &str = "render.rows-tessellated";
/// Rows the root glyph pass drew from its row cache instead.
pub const ROWS_REUSED: &str = "render.rows-reused";
/// Rows whose character under a filled box cursor the root glyph pass
/// painted inverse as it placed them: no row is tessellated for a cursor.
pub const CURSOR_ROWS: &str = "render.cursor-rows";
/// Root glyph passes that drew the frame before again, as it was: no row
/// looked up, nothing tessellated (`RowCache`).
pub const ROOT_REPLAYS: &str = "render.root-replays";
/// The bytes the root rows kept across frames hold, added once per root
/// pass: a frame's count is the cache's size then.
pub const ROWS_CACHE_BYTES: &str = "render.rows-cache-bytes";
/// Root glyph passes over a frame showing a shader surface (a game, a
/// browser): each new picture of one draws the frame again.
pub const SURFACE_REPAINTS: &str = "render.surface-repaints";
/// Glyph records handed to glyph passes, each of which walks them several
/// times: the root frame's, a child frame's, a cursor cell's. A row the
/// root pass knows by its id is read as glyphs, and counted, only when it
/// is tessellated or under the cursor.
pub const GLYPHS_WALKED: &str = "render.glyphs-walked";
/// A glyph's font identity hashed (`WgpuGlyphAtlas::glyph_font_identity_for_char`).
pub const FONT_IDENTITIES: &str = "render.font-identities";
/// Bytes written to the GPU: vertex arenas and glyph atlas pages.
pub const BYTES_UPLOADED: &str = "render.bytes-uploaded";
/// Instructions inside `Queue::submit`: wgpu's own and the driver's.
pub const SUBMIT_INSTRUCTIONS: &str = "render.submit-instructions";

/// Every count above.
pub const COUNTS: [&str; 10] = [
    ROWS_TESSELLATED,
    ROWS_REUSED,
    CURSOR_ROWS,
    ROOT_REPLAYS,
    ROWS_CACHE_BYTES,
    SURFACE_REPAINTS,
    GLYPHS_WALKED,
    FONT_IDENTITIES,
    BYTES_UPLOADED,
    SUBMIT_INSTRUCTIONS,
];

/// Add N to the calling thread's count NAME.
pub(crate) fn add(name: &'static str, n: usize) {
    call_count::add(name, n as u64);
}
