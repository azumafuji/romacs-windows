//! A buffer's header line shown on the right of its pane header
//! (`HeaderPlacement::EmbedHeaderLine`): its format expanded once while
//! what it reads stands still (`SlowCache::header_line`), then made a
//! compact signal (`normalized`): no blank at either end, no wide gap, no
//! `header-line` face of its own on the pane's canvas.
use super::click::ClickPiece;
use super::mode_line::Band;
use super::render::{PieceOut, Render};
use crate::{Result, Vm};
use std::ops::Range;

/// The key a window's expanded header line is kept under: its window, its
/// buffer, its format's content, what asked its mode lines to update, the
/// collections, its columns, and where its point, region and text are and
/// its buffer's name (`%b`) for a format that reads more than itself
/// (`Vm::header_line_motion`).
pub(super) type LineKey = (u64, u64, (u64, u64), u64, u64, usize, Option<super::headers::Motion>, u64);

/// The index of the header line's band among a header's cached ones
/// (`SlowCache::bands`).
pub(super) const HEADER_LINE_BAND: u8 = 4;

/// The room kept between the left side and the header line, in columns.
const ROOM: usize = 2;

/// The faces a header line's own band shows on, which the pane's canvas
/// replaces.
const BAND_FACES: [&str; 3] = ["header-line", "header-line-active", "header-line-inactive"];

/// Whether a format string's BYTES read nothing but themselves: each `%`
/// in them a literal `%%`.
pub(super) fn literal_format(bytes: &[u8]) -> bool {
    let mut rest = bytes.iter();
    while let Some(&b) = rest.next() { if b == b'%' && rest.next() != Some(&b'%') { return false; } }
    true
}

/// TEXT with no space at either end and each run of three or more spaces
/// two, and where each of its byte offsets (and its end) lands there.
pub(super) fn squeeze(text: &str) -> (String, Vec<usize>) {
    let bytes = text.as_bytes();
    let lead = bytes.iter().take_while(|&&b| b == b' ').count();
    let end = text.trim_end_matches(' ').len().max(lead);
    let (mut out, mut map) = (String::with_capacity(end - lead), Vec::with_capacity(text.len() + 1));
    map.resize(lead, 0);
    let mut at = lead;
    while at < end {
        let run = if bytes[at] == b' ' { bytes[at..end].iter().take_while(|&&b| b == b' ').count() } else { 0 };
        let take = if run > 0 { run } else { text[at..].chars().next().map_or(1, char::len_utf8) };
        let keep = if run >= 3 { 2 } else { take };
        let from = out.len();
        map.extend((0..take).map(|k| from + if run > 0 { k.min(keep) } else { 0 }));
        out.push_str(&text[at..at + keep]);
        at += take;
    }
    map.resize(text.len() + 1, out.len());
    (out, map)
}

/// RANGES moved through MAP (`squeeze`), each emptied one dropped.
fn remap<T: Clone>(ranges: &[(Range<usize>, T)], map: &[usize]) -> Vec<(Range<usize>, T)> {
    ranges.iter().filter_map(|(r, v)| {
        let (start, end) = (*map.get(r.start)?, *map.get(r.end)?);
        (start < end).then(|| (start..end, v.clone()))
    }).collect()
}

/// BAND, an expanded header line, as the pane header shows it: squeezed
/// (`squeeze`), its runs and properties moved with its text, and no run
/// in a header line's own face (`BAND_FACES`). The same band again is
/// itself.
pub(super) fn normalized(band: &Band) -> Band {
    let (text, map) = squeeze(&band.text);
    let runs: Vec<_> = band.runs.iter().filter(|(_, name)| !BAND_FACES.contains(&name.as_str())).cloned().collect();
    let mut out = band.clone();
    out.runs = remap(&runs, &map);
    out.props = remap(&band.props, &map);
    out.element_starts = band.element_starts.iter().filter_map(|&b| map.get(b).copied()).collect();
    out.element_starts.dedup();
    out.text = text;
    out
}

impl Vm {
    /// Add the header line to the right of the pane's other segments,
    /// dim its own colours off the active pane, and keep whole segments
    /// that fit in the remaining columns.
    pub(super) fn push_header_line(&mut self, bar: &mut Render<'_>, plain: Option<romacs_layout_input::FaceHandle>,
                                   out: &mut PieceOut) -> Result<()> {
        let room = bar.columns.saturating_sub(bar.left + ROOM);
        if !bar.embedded || room < 4 { return Ok(()); }
        let format = self.raw_header_line_format(bar.owner)?;
        let motion = self.header_line_motion(bar.owner, format)?;
        let name = if motion.is_some() { super::name_hash(self.buffer_state(bar.buffer)?.name.as_deref()) } else { 0 };
        let key = (bar.window, bar.buffer.0, self.content_key(format), self.mode_line_stamp(bar.buffer),
                   self.gc.stats.collections, bar.columns, motion, name);
        let form = self.mode_line_form(format);
        let band = normalized(&self.cached_band(&mut bar.slow.header_line, key, &mut bar.owner, &mut bar.buffer, bar.columns, move |_, _| Ok(Some(form)))?);
        if let Some((_, kept)) = &mut bar.slow.header_line { kept.clone_from(&band); }
        let first = out.runs.len();
        self.push_cached_band(&band, if bar.right_text { "  " } else { "" }, plain, |n| ClickPiece::Band(HEADER_LINE_BAND, n), bar, out);
        if bar.look.is_some_and(|look| !look.active) {
            for run in out.runs[first..].iter_mut().filter(|r| Some(r.face) != plain) { run.face = bar.palette.dimmed(run.face); }
        }
        let rule = (!out.text.is_ascii() || out.text.len() > room).then(|| self.buffer_width_rule(bar.buffer)).transpose()?;
        out.cap_segments(room, plain, rule.as_ref());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{literal_format, remap, squeeze};

    #[test]
    fn only_a_format_of_its_own_text_is_literal() {
        assert!(literal_format(b"plain"));
        assert!(literal_format(b"39%% done"));
        assert!(!literal_format(b"line %l"));
        assert!(!literal_format(b"trailing %"));
    }

    #[test]
    fn squeeze_trims_and_narrows_gaps() {
        assert_eq!(squeeze("  ✦ gemini · high      bypass  39%   ").0, "✦ gemini · high  bypass  39%");
        assert_eq!(squeeze("a  b").0, "a  b");
        assert_eq!(squeeze("   ").0, "");
        assert_eq!(squeeze("").0, "");
        let (once, _) = squeeze(" x     y ");
        assert_eq!(squeeze(&once).0, once, "idempotent");
    }

    #[test]
    fn runs_follow_the_squeezed_text() {
        let text = "  ab     cd  ";
        let (out, map) = squeeze(text);
        assert_eq!(out, "ab  cd");
        let runs = remap(&[(2..4, 'a'), (4..9, 's'), (9..11, 'c'), (0..2, 'z')], &map);
        assert_eq!(runs, vec![(0..2, 'a'), (2..4, 's'), (4..6, 'c')]);
        assert_eq!(&out[runs[2].0.clone()], "cd");
    }
}
