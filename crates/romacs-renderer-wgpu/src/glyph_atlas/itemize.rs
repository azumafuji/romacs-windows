//! Splitting text the renderer shapes itself into the runs it is shaped in.
//!
//! A run is one direction, one script and one font: the text's bidi runs in
//! visual order, each split into whole grapheme clusters, so an emoji
//! sequence or a base and its marks reach the shaper together.

use std::ops::Range;

use romacs_font::cluster::{is_composition_joiner, representative_char_for_cluster};
use unicode_bidi::BidiInfo;
use unicode_script::{Script, UnicodeScript};
use unicode_segmentation::UnicodeSegmentation;

/// One run of text shaped in one font, one direction and one script.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Run<F> {
    pub font: F,
    /// The run's bytes of the text.
    pub range: Range<usize>,
    pub rtl: bool,
    script: Script,
}

impl<F> Run<F> {
    /// The direction the run is shaped in.
    pub(super) fn direction(&self) -> harfrust::Direction {
        if self.rtl { harfrust::Direction::RightToLeft } else { harfrust::Direction::LeftToRight }
    }
}

/// The fonts text can be shaped in.
pub(super) trait Coverage {
    type Font;
    /// The font for a cluster CH represents.
    fn font_for(&mut self, ch: char) -> Option<Self::Font>;
    /// Whether FONT has a glyph for CH.
    fn covers(&mut self, font: &Self::Font, ch: char) -> bool;
}

/// TEXT's runs in visual order, left to right. A cluster joins the run before
/// it while that run's font covers it and its script agrees; else it starts
/// a run in the font FONTS choose for the character that represents it, as
/// layout chooses (`representative_char_for_cluster`). A cluster no font
/// covers is left out.
pub(super) fn visual_runs<C: Coverage>(text: &str, fonts: &mut C) -> Vec<Run<C::Font>> {
    let bidi = BidiInfo::new(text, None);
    let mut runs = Vec::new();
    for paragraph in &bidi.paragraphs {
        let (levels, bidi_runs) = bidi.visual_runs(paragraph, paragraph.range.clone());
        for range in bidi_runs {
            let rtl = levels[range.start].is_rtl();
            let mut logical = logical_runs(text, range, rtl, fonts);
            if rtl {
                logical.reverse();
            }
            runs.extend(logical);
        }
    }
    runs
}

/// The runs of RANGE, one bidi run, in logical order.
fn logical_runs<C: Coverage>(text: &str, range: Range<usize>, rtl: bool, fonts: &mut C) -> Vec<Run<C::Font>> {
    let mut runs: Vec<Run<C::Font>> = Vec::new();
    for (offset, cluster) in text[range.clone()].grapheme_indices(true) {
        let start = range.start + offset;
        let end = start + cluster.len();
        let script = cluster_script(cluster);
        let keys = coverage_keys(cluster);
        if let Some(run) = runs.last_mut()
            && run.range.end == start
            && let Some(script) = joined_script(run.script, script)
            && keys.iter().all(|&ch| fonts.covers(&run.font, ch))
        {
            run.range.end = end;
            run.script = script;
            continue;
        }
        let Some(probe) = representative_char_for_cluster(cluster).or_else(|| keys.first().copied()) else {
            continue;
        };
        if let Some(font) = fonts.font_for(probe) {
            runs.push(Run { font, range: start..end, rtl, script });
        } else {
            tracing::debug!(target: "font_boundary", cluster, "fallback found no font for a cluster");
        }
    }
    runs
}

/// The characters a font must cover to draw CLUSTER: for an emoji
/// presentation sequence, the emoji that represents it (a keycap's digit
/// alone is in every text font); else its characters but the joiners and
/// selectors, which need no glyph of their own.
fn coverage_keys(cluster: &str) -> Vec<char> {
    if cluster.contains('\u{FE0F}') {
        return representative_char_for_cluster(cluster).into_iter().collect();
    }
    let keys: Vec<char> = cluster.chars().filter(|&ch| !is_composition_joiner(ch)).collect();
    if keys.is_empty() { cluster.chars().take(1).collect() } else { keys }
}

/// The script of CLUSTER's first character that has one, else Common.
fn cluster_script(cluster: &str) -> Script {
    cluster
        .chars()
        .map(|ch| ch.script())
        .find(|script| !is_neutral(*script))
        .unwrap_or(Script::Common)
}

/// The script of a run of RUN's script that a cluster of CLUSTER's script
/// extends, or `None` when the two differ.
fn joined_script(run: Script, cluster: Script) -> Option<Script> {
    match (is_neutral(run), is_neutral(cluster)) {
        (_, true) => Some(run),
        (true, false) => Some(cluster),
        (false, false) => (run == cluster).then_some(run),
    }
}

fn is_neutral(script: Script) -> bool {
    matches!(script, Script::Common | Script::Inherited | Script::Unknown)
}

#[cfg(test)]
#[path = "itemize/tests.rs"]
mod tests;
