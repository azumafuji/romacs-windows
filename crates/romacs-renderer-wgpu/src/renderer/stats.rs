use std::cell::RefCell;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Default)]
pub struct GlyphRenderStats {
    pub total_frame_glyphs: usize,
    pub text_glyphs: usize,
    pub composed_glyphs: usize,
    pub unique_single_glyph_keys: usize,
    pub unique_composed_glyph_keys: usize,
    pub glyph_texture_uploads: usize,
    pub glyph_draw_calls: usize,
    pub glyph_bind_group_changes: usize,
    pub glyph_vertex_buffer_creations: usize,
    pub composed_glyph_draw_calls: usize,
    pub cache_hits: usize,
    pub cache_misses: usize,
    pub page_evictions: usize,
    /// GPU buffers created since the previous frame: vertex-arena growth
    /// and draw-parameter snapshots. Zero in steady state; nonzero only
    /// while arenas grow to high water or the target's size changes.
    pub buffers_created: usize,
    /// Text rows tessellated this frame.
    pub rows_tessellated: usize,
}

struct GlyphStatsWindow {
    start: Instant,
    frames: usize,
    totals: GlyphRenderStats,
}

thread_local! {
    static GLYPH_STATS_WINDOW: RefCell<GlyphStatsWindow> = RefCell::new(GlyphStatsWindow {
        start: Instant::now(),
        frames: 0,
        totals: GlyphRenderStats::default(),
    });
}

impl GlyphRenderStats {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn log_if_enabled(&self) {
        if !stats_enabled() {
            return;
        }
        GLYPH_STATS_WINDOW.with_borrow_mut(|window| {
            window.frames = window.frames.saturating_add(1);
            window.totals.accumulate(self);
            let elapsed = window.start.elapsed();
            if elapsed >= Duration::from_secs(1) {
                window.totals.log_aggregate(window.frames, elapsed);
                window.start = Instant::now();
                window.frames = 0;
                window.totals = Self::default();
            }
        });
    }

    fn accumulate(&mut self, frame: &Self) {
        self.total_frame_glyphs = self
            .total_frame_glyphs
            .saturating_add(frame.total_frame_glyphs);
        self.text_glyphs = self.text_glyphs.saturating_add(frame.text_glyphs);
        self.composed_glyphs = self.composed_glyphs.saturating_add(frame.composed_glyphs);
        self.unique_single_glyph_keys = self
            .unique_single_glyph_keys
            .saturating_add(frame.unique_single_glyph_keys);
        self.unique_composed_glyph_keys = self
            .unique_composed_glyph_keys
            .saturating_add(frame.unique_composed_glyph_keys);
        self.glyph_texture_uploads = self
            .glyph_texture_uploads
            .saturating_add(frame.glyph_texture_uploads);
        self.glyph_draw_calls = self.glyph_draw_calls.saturating_add(frame.glyph_draw_calls);
        self.glyph_bind_group_changes = self
            .glyph_bind_group_changes
            .saturating_add(frame.glyph_bind_group_changes);
        self.glyph_vertex_buffer_creations = self
            .glyph_vertex_buffer_creations
            .saturating_add(frame.glyph_vertex_buffer_creations);
        self.composed_glyph_draw_calls = self
            .composed_glyph_draw_calls
            .saturating_add(frame.composed_glyph_draw_calls);
        self.cache_hits = self.cache_hits.saturating_add(frame.cache_hits);
        self.cache_misses = self.cache_misses.saturating_add(frame.cache_misses);
        self.page_evictions = self.page_evictions.saturating_add(frame.page_evictions);
        self.buffers_created = self.buffers_created.saturating_add(frame.buffers_created);
        self.rows_tessellated = self.rows_tessellated.saturating_add(frame.rows_tessellated);
    }

    fn log_aggregate(&self, frames: usize, elapsed: Duration) {
        tracing::info!(
            "glyph-stats: total={} text={} composed={} unique_single_sum={} unique_composed_sum={} \
             uploads={} draws={} bind_changes={} vertex_bufs={} composed_draws={} hits={} misses={} evictions={} bufs_created={} rows_tess={} frames={} interval_ms={}",
            self.total_frame_glyphs,
            self.text_glyphs,
            self.composed_glyphs,
            self.unique_single_glyph_keys,
            self.unique_composed_glyph_keys,
            self.glyph_texture_uploads,
            self.glyph_draw_calls,
            self.glyph_bind_group_changes,
            self.glyph_vertex_buffer_creations,
            self.composed_glyph_draw_calls,
            self.cache_hits,
            self.cache_misses,
            self.page_evictions,
            self.buffers_created,
            self.rows_tessellated,
            frames,
            elapsed.as_millis(),
        );
    }
}

pub(crate) fn stats_enabled() -> bool {
    static ENABLED: LazyLock<bool> = LazyLock::new(|| {
        std::env::var("ROMACS_RENDER_STATS").is_ok_and(|v| v != "0" && !v.is_empty())
    });
    *ENABLED
}
