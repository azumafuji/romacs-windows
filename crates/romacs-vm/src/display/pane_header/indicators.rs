//! Read a buffer's position, selection and editing indicators for one header.
use super::mode_line::{percent99, pint2hrstr};
use crate::{Known, Result, Value, Vm, annotations::AnnotatedBuffer, coordinates::{ByteOffset, CharOffset, text_count}};
use std::fmt::Write as _;

pub(super) enum BufferStatus { Clean, Modified, ReadOnly }

pub(super) struct Indicators {
    pub(super) status: BufferStatus,
    pub(super) narrow: bool,
    pub(super) recording: bool,
    pub(super) overwrite: bool,
    pub(super) recursive: usize,
    pub(super) region: Option<(usize, usize)>,
    pub(super) position: String,
}

fn selection(b: &AnnotatedBuffer, point: usize, mark: Option<usize>) -> Result<Option<(usize, usize)>> {
    let Some(mark) = mark.filter(|&mark| point != mark) else { return Ok(None) };
    let byte = |pos: usize| b.byte_of_char(CharOffset(pos.saturating_sub(1).min(b.len_chars())));
    let (from, to) = (byte(point.min(mark))?, byte(point.max(mark))?);
    let partial = to > from && !b.newline_at(to.0 - 1);
    let lines = b.line_of_byte(to)? - b.line_of_byte(from)? + usize::from(partial);
    Ok(Some((lines, point.abs_diff(mark))))
}

impl Vm {
    pub(super) fn bar_indicators(&mut self, owner: Value, buf: Value, text_height: u32,
                                 need_position: bool, need_selection: bool) -> Result<Indicators> {
        let modified = self.buffer_state(buf)?.modified();
        let status = if self.bar_known_on(Known::BufferReadOnly, buf)? { BufferStatus::ReadOnly }
            else if modified { BufferStatus::Modified } else { BufferStatus::Clean };
        let line_numbers = self.bar_known_on(Known::DisplayLineNumbers, buf)?;
        let size = self.bar_known_on(Known::SizeIndicationMode, buf)?;
        let recording = self.bar_known_on(Known::DefiningKbdMacro, buf)?;
        let overwrite = self.bar_known_on(Known::OverwriteMode, buf)?;
        let recursive = self.effective_recursive_depth();
        let start = self.marker_position_value(self.window(owner)?.start)?.index_value().unwrap_or(1);
        let point = if self.window(owner)?.buffer == buf {
            self.window_point_value(owner)?.index_value().unwrap_or(1)
        } else {
            let text = self.text(buf)?;
            text.char_of_byte(text.point())?.0 + 1
        };
        let mark = if need_selection && self.bar_known_on(Known::MarkActive, buf)? && self.bar_known_on(Known::TransientMarkMode, buf)? {
            self.buffer_mark_value(buf).and_then(|marker| self.marker_position_value(marker).ok()?.index_value())
        } else { None };
        self.mirror_shown(buf)?;
        let text = self.shown_text(buf)?;
        let accessible = text.accessible();
        let narrow = accessible.start.0 != 0 || accessible.end.0 < text.len_bytes();
        let region = selection(text, point, mark)?;
        let position = if need_position {
            let (_, displayed) = self.window_rows(text_height);
            self.bar_position(buf, start, point, displayed, line_numbers, size)?
        } else { String::new() };
        Ok(Indicators { status, narrow, recording, overwrite, recursive, region, position })
    }

    /// The position segment omits the line number beside a numbered gutter
    /// and the percentage while either end of the accessible text is visible.
    fn bar_position(&mut self, buf: Value, start: usize, point: usize, displayed: usize,
                    line_numbers: bool, size: bool) -> Result<String> {
        let b = self.shown_text(buf)?;
        let acc = b.accessible();
        let begv = if acc.start.0 == 0 { 1 } else { b.char_of_byte(acc.start)?.0 + 1 };
        let zv = if acc.end.0 == b.len_bytes() { b.len_chars() + 1 } else { b.char_of_byte(acc.end)?.0 + 1 };
        let byte = |n: usize| b.byte_of_char(CharOffset(n.clamp(begv, zv) - 1));
        let at = byte(point)?;
        let line = if line_numbers { None } else {
            let base = if acc.start.0 == 0 { 0 } else { b.line_of_byte(acc.start)? };
            Some(b.line_of_byte(at)? - base + 1)
        };
        let start = start.clamp(begv, zv);
        let percent = if start > begv {
            let from = byte(start)?.0;
            let found = crate::text::Newlines::newlines_after(b.body(), from, acc.end.0, displayed);
            let end = match found.last {
                Some(last) if found.count == displayed => last + 1,
                _ if displayed == 0 => from,
                _ => acc.end.0,
            };
            (end < acc.end.0).then(|| percent99(start - begv, zv - begv))
        } else { None };
        let from = crate::window::line_start(b, acc.start.0, at.0);
        let prefix = b.slice(ByteOffset(from)..at)?;
        let col = if prefix.bytes().all(|x| (0x20..0x7f).contains(&x)) { prefix.len() } else {
            drop(prefix);
            let rule = self.buffer_width_rule(buf)?;
            self.shown_text(buf)?.column_range(from..at.0, &rule, None)?.unwrap_or(0)
        };
        let mut out = match line { Some(n) => format!("{n}:{col} "), None => format!("C{col} ") };
        if let Some(percent) = percent { let _ = write!(out, "{percent:2}%"); }
        if size { out.push(' '); out.push_str(&pint2hrstr(0, text_count(zv - begv))); }
        Ok(out)
    }
}
