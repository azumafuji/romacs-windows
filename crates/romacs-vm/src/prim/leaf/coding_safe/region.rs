//! Encoding safety for strings and buffer regions. Hold text only while
//! decoding a chunk. A charset lookup may need to load a map.
use super::{BufferRange, Fault, HashSet, Kind, Leaf, Value, coding, substring_range, visit_slice};
use crate::prim::Out;
use crate::quit::Steps;
use romacs_store::Slice;
use std::ops::Range;

/// Internal bytes and their first Lisp character position. A missing string
/// means the current buffer, whose positions start at one.
struct Region {
    string: Option<Value>,
    bytes: Range<usize>,
    position: usize,
    skip_ascii: bool,
}

impl BufferRange<'_> {
    fn into_region(self, skip_ascii: bool) -> Option<Region> {
        (self.text.multibyte() && !(skip_ascii && self.ascii())).then_some(Region {
            string: None,
            bytes: self.bytes.start.0..self.bytes.end.0,
            position: self.chars.start + 1,
            skip_ascii,
        })
    }
}

struct Encoding {
    charsets: Vec<usize>,
    tables: Vec<Value>,
}

struct Report {
    name: Value,
    encoding: Encoding,
    positions: Vec<Value>,
}

impl Leaf<'_> {
    /// Both coding-system searches ignore END for a string, check the
    /// absolute buffer bounds otherwise, and ignore ASCII even for UTF-7.
    fn coding_region(&mut self, start: Value, end: Value) -> Result<Option<Region>, Fault> {
        if self.is_readable_string(start) {
            return self.coding_substring(start, Value::NIL, Value::NIL, true);
        }
        Ok(self.buffer_byte_range(start, end, false)?.into_region(true))
    }

    fn coding_substring(&self, string: Value, start: Value, end: Value, skip_ascii: bool) -> Result<Option<Region>, Fault> {
        let view = self.string_ref(string).ok_or_else(|| Fault::Wrong("stringp", string))?;
        let chars = substring_range(string, start, end, view.chars)?;
        if !view.multibyte { return Ok(None); }
        let offset = |pos| self.string_view_from(string, pos).map(|rest| view.bytes.len() - rest.bytes.len());
        let bytes = offset(chars.start)?..offset(chars.end)?;
        Ok((!skip_ascii || chars.len() != bytes.len()).then_some(Region {
            string: Some(string), bytes, position: chars.start, skip_ascii,
        }))
    }

    fn coding_slice(&mut self, region: &Region) -> Result<Option<Slice<'_>>, Fault> {
        if let Some(string) = region.string {
            let view = self.string_ref(string).ok_or_else(|| Fault::Wrong("stringp", string))?;
            let bytes = &view.bytes[region.bytes.clone()];
            return Ok(crate::lstring::byte_parts(bytes, true, coding::CHUNK).next().map(Slice::Verbatim));
        }
        let text = self.vm.current_text().map_err(Fault::Error)?;
        let mut chunks = text.store_text().chunks(region.bytes.clone()).map_err(|e| Fault::Error(format!("{e:?}")))?;
        Ok(chunks.next().map(|(slice, _)| slice))
    }

    fn scan_coding_chars(
        &mut self, mut region: Region, mut visit: impl FnMut(&mut Self, usize, u32) -> Result<bool, Fault>,
    ) -> Result<(), Fault> {
        let mut codes = Vec::new();
        while !region.bytes.is_empty() {
            let Some(slice) = self.coding_slice(&region)? else { break };
            codes.clear();
            let width = visit_slice(slice, region.skip_ascii, |c| codes.push(c));
            for (offset, &c) in codes.iter().enumerate() {
                if region.skip_ascii && c < 0x80 { continue; }
                if !visit(self, region.position + offset, c)? { return self.native_poll(); }
            }
            // A skipped ASCII slice has one character per byte.
            region.position += if codes.is_empty() { width } else { codes.len() };
            region.bytes.start += width;
            self.native_poll()?;
        }
        Ok(())
    }

    fn encoding_check(&mut self, attrs: Value) -> Result<Encoding, Fault> {
        Ok(Encoding { charsets: self.coding_charset_ids(attrs)?, tables: self.coding_encode_translation(attrs)? })
    }

    fn coding_encodable(&mut self, encoding: &Encoding, c: u32) -> Result<bool, Fault> {
        let c = encoding.tables.iter().try_fold(c, |c, &table| self.translate_one_table(table, c))?;
        Ok(self.charset_code_in_list(&encoding.charsets, c)?.is_some())
    }

    fn scan_unencodable(&mut self, region: Region, reports: &mut [Report], limit: Option<usize>) -> Result<(), Fault> {
        let mut steps = Steps::default();
        self.scan_coding_chars(region, |cx, position, c| {
            for report in reports.iter_mut().rev() {
                if steps.tick() { cx.native_poll()?; }
                if !cx.coding_encodable(&report.encoding, c)? {
                    report.positions.push(Value::integer(position).map_err(Fault::Error)?);
                    if Some(report.positions.len()) == limit { return Ok(false); }
                }
            }
            Ok(true)
        })
    }

    fn position_list(&mut self, positions: Vec<Value>) -> Out {
        let mut result = Value::NIL;
        let mut steps = Steps::default();
        for position in positions.into_iter().rev() {
            if steps.tick() { self.native_poll()?; }
            result = self.cons(position, result);
        }
        Ok(result)
    }

    /// The single-system search realizes lazy definitions first. Raw text
    /// needs no validation and a trivial span ignores even a bad COUNT.
    pub(crate) fn unencodable_char_position(&mut self, start: Value, end: Value, coding: Value, count: Value, string: Value) -> Out {
        self.coding_check(coding)?;
        let name = if coding == Value::NIL { self.intern("undecided") } else { coding };
        let spec = self.coding_spec(name)?;
        let attrs = self.vector_get(spec, Value::expect_fixnum(0))?;
        if self.vector_get(attrs, Value::expect_fixnum(3))? == self.intern("raw-text") { return Ok(Value::NIL); }
        let skip_ascii = self.vector_get(attrs, Value::expect_fixnum(5))? != Value::NIL;
        let mut report = Report { name, encoding: self.encoding_check(attrs)?, positions: Vec::new() };
        let region = if string == Value::NIL {
            self.buffer_byte_range(start, end, true)?.into_region(skip_ascii)
        } else {
            self.coding_substring(string, start, end, skip_ascii)?
        };
        let Some(region) = region else { return Ok(Value::NIL) };
        self.scan_unencodable(region, std::slice::from_mut(&mut report), unencodable_count(count)?)?;
        if count == Value::NIL { return Ok(report.positions.first().copied().unwrap_or(Value::NIL)); }
        self.position_list(report.positions)
    }

    /// Check only the cons prefix and the exact names supplied. A lazy
    /// coding is not a defined system here, even if it has a define form.
    fn region_reports(&mut self, systems: Value) -> Result<Vec<Report>, Fault> {
        let mut reports = Vec::new();
        let mut tail = systems;
        let mut seen = HashSet::default();
        let mut steps = Steps::default();
        while let Some((name, rest)) = self.pair(tail) {
            if steps.tick() { self.native_poll()?; }
            if !seen.insert(tail.0) { return Err(Fault::Circular(systems)); }
            let spec = self.coding_spec(name)?;
            if self.kind(spec) != Kind::Vector {
                return Err(Fault::Signal(self.intern("coding-system-error"), self.cons(name, Value::NIL)));
            }
            let attrs = self.vector_get(spec, Value::expect_fixnum(0))?;
            reports.push(Report { name, encoding: self.encoding_check(attrs)?, positions: Vec::new() });
            tail = rest;
        }
        Ok(reports)
    }

    pub(crate) fn check_coding_systems_region(&mut self, start: Value, end: Value, systems: Value) -> Out {
        let Some(region) = self.coding_region(start, end)? else { return Ok(Value::NIL) };
        let mut reports = self.region_reports(systems)?;
        if reports.is_empty() { return Ok(Value::NIL); }
        self.scan_unencodable(region, &mut reports, None)?;
        let mut result = Value::NIL;
        let mut steps = Steps::default();
        for report in reports.into_iter().rev() {
            if steps.tick() { self.native_poll()?; }
            if report.positions.is_empty() { continue; }
            let positions = self.position_list(report.positions)?;
            let entry = self.cons(report.name, positions);
            result = self.cons(entry, result);
        }
        Ok(result)
    }

    fn base_encodings(&mut self, exclude: Value) -> Result<Vec<(Value, Encoding)>, Fault> {
        let list = self.intern("coding-system-list");
        let names = self.variable_value(list)?.unwrap_or(Value::NIL);
        let excluded = self.coding_items(exclude)?;
        let mut candidates = Vec::new();
        let mut steps = Steps::default();
        for name in self.coding_items(names)? {
            if steps.tick() { self.native_poll()?; }
            if excluded.contains(&name) { continue; }
            let spec = self.coding_spec(name)?;
            if spec == Value::NIL { continue; }
            let attrs = self.vector_get(spec, Value::expect_fixnum(0))?;
            if self.vector_get(attrs, Value::expect_fixnum(0))? == name {
                candidates.push((name, self.encoding_check(attrs)?));
            }
        }
        Ok(candidates)
    }

    /// Filter the base systems once per distinct character in encounter
    /// order, then append the two raw fallbacks.
    pub(crate) fn find_coding_systems_region(&mut self, start: Value, end: Value, exclude: Value) -> Out {
        let Some(region) = self.coding_region(start, end)? else { return Ok(Value::TRUE) };
        let mut seen = HashSet::default();
        let mut distinct = Vec::new();
        self.scan_coding_chars(region, |_, _, c| {
            if seen.insert(c) { distinct.push(c); }
            Ok(true)
        })?;
        if distinct.is_empty() { return Ok(Value::TRUE); }
        let mut candidates = self.base_encodings(exclude)?;
        let mut kept = Vec::with_capacity(candidates.len());
        for c in distinct {
            for (name, encoding) in candidates.drain(..) {
                if self.coding_encodable(&encoding, c)? { kept.push((name, encoding)); }
            }
            std::mem::swap(&mut candidates, &mut kept);
            self.native_poll()?;
        }
        let mut result: Vec<_> = candidates.into_iter().map(|(name, _)| name).collect();
        result.push(self.intern("raw-text"));
        result.push(self.intern("no-conversion"));
        Ok(self.list(&result))
    }
}

/// Parse `unencodable-char-position` COUNT: nil -> Some(1), 0 -> None (all), n > 0 -> Some(n).
fn unencodable_count(count: Value) -> std::result::Result<Option<usize>, Fault> {
    if count == Value::NIL { return Ok(Some(1)); }
    match count.integer_value().filter(|&n| n >= 0) {
        Some(0) => Ok(None),
        Some(n) => Ok(usize::try_from(n).ok()),
        None => Err(Fault::Wrong("wholenump", count)),
    }
}
