//! Zero-copy streaming file read/write and coding helpers for `prim::leaf::fileio`.
use super::super::{Fault, Leaf, Value, data};
use crate::coordinates::{ByteOffset, CharOffset};
use crate::text_access::TextRef;
use std::ops::Range;
use romacs_core::file_encoding::{EolMode, Utf8StreamScan, encode_eol_slice, encode_internal_slice, scan_ascii_special};

mod cursor;
pub(crate) use cursor::WriteCursor;

const UTF8_BOM: &[u8] = b"\xef\xbb\xbf";
pub(in crate::prim) const STALL_LIMIT: std::time::Duration = std::time::Duration::from_secs(1);
const OUTPUT_BATCH: usize = 64 * 1024;

/// Validated write-region payload prepared before opening or truncating the output file.
pub(crate) enum PreparedWrite {
    PlainString { string: Value, eol: EolMode, bom: bool },
    PlainBuffer { from: usize, to: usize, eol: EolMode, bom: bool },
    Encoded(Vec<u8>),
}

enum WriteRegionError {
    Io(std::io::Error),
    Fault(Fault),
}

impl From<std::io::Error> for WriteRegionError {
    fn from(e: std::io::Error) -> Self { Self::Io(e) }
}

impl From<Fault> for WriteRegionError {
    fn from(f: Fault) -> Self { Self::Fault(f) }
}

#[derive(Clone, Copy)]
struct PlainWritePlan {
    eol: EolMode,
    bom: bool,
}

fn slice_gnu_len(slice: romacs_store::Slice<'_>, multibyte: bool) -> usize {
    match slice {
        romacs_store::Slice::Utf8(s) => s.len(),
        romacs_store::Slice::Verbatim(b) => b.len(),
        romacs_store::Slice::Raw(b) if !multibyte => b.len(),
        romacs_store::Slice::Raw(b) => b.len() + b.iter().filter(|&&x| x >= 0x80).count(),
    }
}

/// Wait until FILE is writable or `stall_limit` elapses without progress.
/// Unix only: a nonblocking descriptor (a FIFO's) says it would block, and
/// poll(2) waits on it. On Windows rustix's poll takes sockets alone, and a
/// file write never says it would block.
#[cfg(unix)]
fn poll_output_writable(
    file: &std::fs::File,
    stalled_since: &mut Option<std::time::Instant>,
    stall_limit: std::time::Duration,
) -> std::io::Result<()> {
    let now = crate::host::monotonic();
    let since = *stalled_since.get_or_insert(now);
    let elapsed = now.saturating_duration_since(since);
    if elapsed >= stall_limit {
        return Err(crate::host::c_error(libc::ETIMEDOUT));
    }
    let timeout_ms = stall_limit.saturating_sub(elapsed).as_millis().clamp(1, 100) as i32;
    let mut fds = [rustix::event::PollFd::new(file, rustix::event::PollFlags::OUT)];
    let timeout = rustix::event::Timespec { tv_sec: 0, tv_nsec: i64::from(timeout_ms) * 1_000_000 };
    // HOST(block): waits on a descriptor
    match crate::host::blocking("poll-output", "block", || rustix::event::poll(&mut fds, Some(&timeout))) {
        Ok(_) | Err(rustix::io::Errno::INTR) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// One successful write or an error. The caller decides how to wait on EAGAIN.
fn write_some(file: &mut std::fs::File, bufs: &[std::io::IoSlice<'_>]) -> std::io::Result<usize> {
    use std::io::Write as _;
    loop {
        let written = crate::host::blocking("write-output", "escape", || {
            if bufs.len() == 1 { file.write(&bufs[0]) } else { file.write_vectored(bufs) }
        });
        match written {
            Ok(0) => return Err(std::io::ErrorKind::WriteZero.into()),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            other => return other,
        }
    }
}

/// Write vectored slices BUFS to FILE with 1 s stall timeout on nonblocking
/// descriptors (Unix). On Windows a write that says it would block is
/// returned as it came, after what was written: never waited on, as no poll
/// takes a file there, so it has no stall bound (a write is quit on neither
/// system; Unix's bound is the 1 s without progress).
fn write_output_vectored(file: &mut std::fs::File, mut bufs: &mut [std::io::IoSlice<'_>]) -> std::io::Result<()> {
    #[cfg(unix)]
    let mut stalled_since: Option<std::time::Instant> = None;
    std::io::IoSlice::advance_slices(&mut bufs, 0);
    while !bufs.is_empty() {
        match write_some(file, bufs) {
            Ok(n) => {
                std::io::IoSlice::advance_slices(&mut bufs, n);
                #[cfg(unix)]
                { stalled_since = None; }
            }
            #[cfg(unix)]
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                poll_output_writable(file, &mut stalled_since, STALL_LIMIT)?;
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn write_output_bytes(file: &mut std::fs::File, bytes: &[u8]) -> std::io::Result<()> {
    if bytes.is_empty() { return Ok(()); }
    let mut iov = [std::io::IoSlice::new(bytes)];
    write_output_vectored(file, &mut iov)
}

fn flush_iov(file: &mut std::fs::File, iov: &mut Vec<std::io::IoSlice<'_>>) -> std::io::Result<()> {
    if iov.is_empty() { return Ok(()); }
    write_output_vectored(file, iov)?;
    iov.clear();
    Ok(())
}

fn flush_scratch(file: &mut std::fs::File, scratch: &mut Vec<u8>) -> std::io::Result<()> {
    if scratch.is_empty() { return Ok(()); }
    write_output_bytes(file, scratch)?;
    scratch.clear();
    Ok(())
}

fn encode_buffer_slice(slice: romacs_store::Slice<'_>, eol: EolMode, out: &mut Vec<u8>) {
    match slice {
        romacs_store::Slice::Verbatim(v) => encode_internal_slice(v, eol, out),
        romacs_store::Slice::Utf8(s) => encode_eol_slice(s.as_bytes(), eol, out),
        romacs_store::Slice::Raw(r) => encode_eol_slice(r, eol, out),
    }
}

/// Consume one batch, keeping an internal raw-byte pair together.
fn encode_string_batch(rest: &[u8], multibyte: bool, eol: EolMode, out: &mut Vec<u8>) -> usize {
    let mut cut = rest.len().min(OUTPUT_BATCH);
    if multibyte && cut < rest.len() && matches!(rest[cut - 1], 0xC0 | 0xC1) {
        cut += 1;
    }
    if multibyte {
        encode_internal_slice(&rest[..cut], eol, out);
    } else {
        encode_eol_slice(&rest[..cut], eol, out);
    }
    cut
}

fn write_buffer_batch(
    text: TextRef<'_>,
    at: usize,
    to: usize,
    plan: PlainWritePlan,
    file: &mut std::fs::File,
    scratch: &mut Vec<u8>,
) -> std::result::Result<usize, WriteRegionError> {
    const BATCH: usize = 64;
    let chunks = text.store_text().chunks(at..to).map_err(|e| Fault::Error(format!("{e:?}")))?;
    let mut iov = Vec::with_capacity(BATCH);
    let mut next_at = to;
    for (slice, pos) in chunks {
        next_at = pos + slice_gnu_len(slice, text.multibyte());
        let passthrough = plan.eol == EolMode::Unix && !matches!(slice, romacs_store::Slice::Verbatim(_));
        if passthrough {
            flush_scratch(file, scratch)?;
            iov.push(std::io::IoSlice::new(slice.as_bytes()));
            if iov.len() == BATCH { break; }
        } else {
            flush_iov(file, &mut iov)?;
            if scratch.capacity() < OUTPUT_BATCH { scratch.reserve(OUTPUT_BATCH); }
            encode_buffer_slice(slice, plan.eol, scratch);
            if scratch.len() >= OUTPUT_BATCH { break; }
        }
    }
    flush_iov(file, &mut iov)?;
    flush_scratch(file, scratch)?;
    Ok(next_at)
}

/// Resolve one-based, ordered Lisp endpoints in the current text. Locking
/// can run Lisp, so both write paths repeat the check before opening a file.
fn write_bounds(text: TextRef<'_>, start: Value, end: Value) -> Result<(Range<ByteOffset>, usize), Fault> {
    let position = |v: Value| v.integer_value().ok_or_else(|| Fault::Wrong("fixnump", v));
    let (b, e) = (position(start)?, position(end)?);
    let Some((b, e)) = CharOffset::from_position(b).zip(CharOffset::from_position(e)) else {
        return Err(Fault::Range(start, end));
    };
    if b > e || e.0 > text.len_chars() { return Err(Fault::Range(start, end)); }
    let from = text.byte_of_char(b).map_err(Fault::Error)?;
    let to = text.byte_of_char(e).map_err(Fault::Error)?;
    Ok((from..to, e.0 - b.0))
}

#[test]
fn write_bounds_cover_multibyte_text_and_reject_invalid_endpoints() -> crate::Result<()> {
    let mut vm = crate::Vm::new();
    vm.eval_source(r#"(insert "aλ")"#)?;
    let text = vm.current_text()?;
    let (begin, end) = (Value::integer(2)?, Value::integer(3)?);
    assert!(matches!(write_bounds(text, begin, end), Ok((bytes, 1)) if bytes == (ByteOffset(1)..ByteOffset(3))));
    assert!(matches!(write_bounds(text, end, end), Ok((bytes, 0)) if bytes.is_empty()));
    for (lo, hi) in [(0, 1), (-1, 2), (3, 2), (1, 4), (1, Value::MAX_FIXNUM)] {
        let (lo, hi) = (Value::integer(lo)?, Value::integer(hi)?);
        assert!(matches!(write_bounds(text, lo, hi), Err(Fault::Range(a, b)) if (a, b) == (lo, hi)));
    }
    assert!(matches!(write_bounds(text, Value::NIL, end), Err(Fault::Wrong("fixnump", Value::NIL))));
    Ok(())
}

impl Leaf<'_> {
    /// Scan a `FileChunks` piece for `forbid_mask` special bytes (`NUL`/`CR`/`ISO`),
    /// polling quit between chunks. Returns `Some(true)` if no forbidden byte occurred.
    pub fn file_piece_without_special(&mut self, value: Value, forbid_mask: u8) -> std::result::Result<Option<bool>, Fault> {
        let Some(data::Object::FileChunks(piece)) = self.vm.object_if(value) else {
            return Ok(None);
        };
        if forbid_mask == 0 { return Ok(Some(true)); }
        let piece = (**piece).clone();
        let stop = self.native_stop();
        let (mut hit, mut stopped) = (false, false);
        let _ = piece.for_each_raw_slice(|slice| {
            if (scan_ascii_special(slice, forbid_mask) & forbid_mask) != 0 {
                hit = true;
                return std::ops::ControlFlow::Break(());
            }
            if stop.due() {
                stopped = true;
                return std::ops::ControlFlow::Break(());
            }
            std::ops::ControlFlow::Continue(())
        });
        if stopped {
            self.native_poll()?;
            hit = false;
            let _ = piece.for_each_raw_slice(|slice| {
                if (scan_ascii_special(slice, forbid_mask) & forbid_mask) != 0 {
                    hit = true;
                    return std::ops::ControlFlow::Break(());
                }
                std::ops::ControlFlow::Continue(())
            });
        }
        Ok(Some(!hit))
    }

    /// Validate a `FileChunks` piece as strict non-BOM UTF-8 without any byte in
    /// `forbid_mask`, polling quit between chunks.
    pub fn file_piece_valid_utf8(&mut self, value: Value, forbid_mask: u8) -> std::result::Result<Option<bool>, Fault> {
        let Some(data::Object::FileChunks(piece)) = self.vm.object_if(value) else {
            return Ok(None);
        };
        let piece = (**piece).clone();
        let stop = self.native_stop();
        let mut scan = Utf8StreamScan::new(forbid_mask);
        let (mut ok, mut stopped) = (true, false);
        let _ = piece.for_each_raw_slice(|slice| {
            if !scan.feed(slice) {
                ok = false;
                return std::ops::ControlFlow::Break(());
            }
            if stop.due() {
                stopped = true;
                return std::ops::ControlFlow::Break(());
            }
            std::ops::ControlFlow::Continue(())
        });
        if stopped {
            self.native_poll()?;
            let mut full = Utf8StreamScan::new(forbid_mask);
            let mut valid = true;
            let _ = piece.for_each_raw_slice(|slice| {
                if !full.feed(slice) { valid = false; return std::ops::ControlFlow::Break(()); }
                std::ops::ControlFlow::Continue(())
            });
            return Ok(Some(valid && full.finish()));
        }
        Ok(Some(ok && scan.finish()))
    }

    /// Return the target UTF-8 coding system when `undecided` detection would
    /// choose UTF-8 for valid non-BOM non-ASCII UTF-8 bytes.
    pub fn undecided_utf8_target(&mut self, prefer_utf_8: bool) -> std::result::Result<Option<Value>, Fault> {
        use super::super::coding::{
            CATEGORY_RAW_TEXT, CATEGORY_SYSTEMS, CATEGORY_UTF_8_AUTO, CATEGORY_UTF_8_NOSIG,
            PRIORITIES,
        };
        let systems = self.coding_category_state(CATEGORY_SYSTEMS);
        let priorities = self.coding_category_state(PRIORITIES);
        let mut chosen = None;
        for i in 0..CATEGORY_RAW_TEXT {
            let priority = self.vector_get(priorities, Value::expect_fixnum(i))?.integer_value().unwrap_or(0);
            // A negative priority overflows the unsigned fixnum index.
            let index = Value::integer(priority.cast_unsigned()).map_err(Fault::Error)?;
            let sys = self.vector_get(systems, index)?;
            let cat = index.saved_index();
            if sys == Value::NIL || cat >= CATEGORY_RAW_TEXT { continue; }
            if prefer_utf_8 && !(CATEGORY_UTF_8_AUTO..=CATEGORY_UTF_8_NOSIG).contains(&cat) { continue; }
            chosen = Some((cat, sys));
            break;
        }
        let Some((cat, sys)) = chosen else { return Ok(None) };
        let target = match cat {
            CATEGORY_UTF_8_NOSIG => sys,
            CATEGORY_UTF_8_AUTO => {
                let spec = self.coding_required(sys)?;
                let attrs = self.vector_get(spec, Value::integer(0).map_err(Fault::Error)?)?;
                let bom = self.vector_get(attrs, Value::integer(24).map_err(Fault::Error)?)?;
                self.pair(bom).map_or(sys, |(_, nosig)| nosig)
            }
            _ => return Ok(None),
        };
        let spec = self.coding_required(target)?;
        let attrs = self.vector_get(spec, Value::integer(0).map_err(Fault::Error)?)?;
        for idx in [6i64, 7, 9, 10] {
            if self.vector_get(attrs, Value::integer(idx).map_err(Fault::Error)?)? != Value::NIL {
                return Ok(None);
            }
        }
        let ok = self.vector_get(attrs, Value::integer(3).map_err(Fault::Error)?)? == self.intern("utf-8")
            && self.vector_get(attrs, Value::integer(12).map_err(Fault::Error)?)? == Value::NIL
            && self.vector_get(attrs, Value::integer(24).map_err(Fault::Error)?)? == Value::NIL;
        Ok(ok.then_some(target))
    }

    /// Validate that CODING can encode START..END (or string START) before
    /// locking or opening the output file.
    pub fn fileio_validate_write_coding(&mut self, start: Value, end: Value, coding: Value) -> std::result::Result<(), Fault> {
        let system = self.string_coding(coding, Value::NIL)?;
        let ascii_compat = self.vector_get(system.attrs, Value::integer(5).map_err(Fault::Error)?)? != Value::NIL;
        let is_ascii = if let Some(view) = self.vm.str_view(start) {
            if view.multibyte { view.chars == view.bytes.len() } else { view.bytes.is_ascii() }
        } else {
            let text = self.vm.current_text().map_err(Fault::Error)?;
            if text.multibyte() {
                let (bytes, chars) = write_bounds(text, start, end)?;
                bytes.end.0 - bytes.start.0 == chars
            } else {
                !text.store_text().has_raw()
            }
        };
        if ascii_compat && is_ascii && (system.inhibit_eol || system.eol == self.intern("unix")) {
            return Ok(());
        }
        let kind = self.vector_get(system.attrs, Value::integer(3).map_err(Fault::Error)?)?;
        self.coding_codec(kind)?;
        self.coding_plain_required(system.attrs)
    }

    /// Validate post-lock bounds and prepare a streaming or fallback write
    /// payload BEFORE opening or truncating the destination file.
    pub fn fileio_prepare_write(
        &mut self,
        start: Value,
        end: Value,
        coding: Value,
    ) -> std::result::Result<PreparedWrite, Fault> {
        let lcsu = self.intern("last-coding-system-used");
        self.store_variable(lcsu, coding)?;
        if let Some(plan) = self.plain_write_plan(start, coding)? {
            if self.is_string(start) {
                if self.vm.str_view(start).is_none() {
                    return Err(Fault::Wrong("stringp", start));
                }
                return Ok(PreparedWrite::PlainString { string: start, eol: plan.eol, bom: plan.bom });
            }
            let text = self.vm.current_text().map_err(Fault::Error)?;
            let (bytes, _) = write_bounds(text, start, end)?;
            return Ok(PreparedWrite::PlainBuffer { from: bytes.start.0, to: bytes.end.0, eol: plan.eol, bom: plan.bom });
        }
        let bytes = self.encode_write_fallback(start, end, coding)?;
        self.store_variable(lcsu, coding)?;
        Ok(PreparedWrite::Encoded(bytes))
    }

    /// Emit a [`PreparedWrite`] payload to an opened output FILE.
    pub fn fileio_emit_prepared(
        &mut self,
        file: &mut std::fs::File,
        prepared: PreparedWrite,
    ) -> std::result::Result<std::io::Result<()>, Fault> {
        match self.fileio_emit_prepared_inner(file, prepared) {
            Ok(()) => Ok(Ok(())),
            Err(WriteRegionError::Io(e)) => Ok(Err(e)),
            Err(WriteRegionError::Fault(f)) => Err(f),
        }
    }

    fn fileio_emit_prepared_inner(
        &mut self,
        file: &mut std::fs::File,
        prepared: PreparedWrite,
    ) -> std::result::Result<(), WriteRegionError> {
        match prepared {
            PreparedWrite::PlainString { string, eol, bom } => {
                if bom { write_output_bytes(file, UTF8_BOM)?; }
                self.stream_write_string(file, string, PlainWritePlan { eol, bom })
            }
            PreparedWrite::PlainBuffer { from, to, eol, bom } => {
                if bom { write_output_bytes(file, UTF8_BOM)?; }
                self.stream_write_buffer(file, from, to, PlainWritePlan { eol, bom })
            }
            PreparedWrite::Encoded(bytes) => {
                write_output_bytes(file, &bytes)?;
                Ok(())
            }
        }
    }

    fn plain_write_plan(&mut self, start: Value, coding: Value) -> std::result::Result<Option<PlainWritePlan>, Fault> {
        let system = self.string_coding(coding, Value::NIL)?;
        for idx in [6i64, 7, 9, 10] {
            if self.vector_get(system.attrs, Value::integer(idx).map_err(Fault::Error)?)? != Value::NIL {
                return Ok(None);
            }
        }
        let kind = self.vector_get(system.attrs, Value::integer(3).map_err(Fault::Error)?)?;
        let utf8 = kind == self.intern("utf-8");
        if !utf8 && kind != self.intern("raw-text") && kind != self.intern("undecided") {
            return Ok(None);
        }
        if utf8 {
            let unibyte_non_ascii = if let Some(view) = self.vm.str_view(start) {
                !view.multibyte && !view.bytes.is_ascii()
            } else {
                let text = self.vm.current_text().map_err(Fault::Error)?;
                !text.multibyte() && text.store_text().has_raw()
            };
            if unibyte_non_ascii { return Ok(None); }
        }
        let eol = if system.inhibit_eol { EolMode::Unix }
            else if system.eol == self.intern("dos") { EolMode::Dos }
            else if system.eol == self.intern("mac") { EolMode::Mac }
            else { EolMode::Unix };
        let bom = utf8 && self.vector_get(system.attrs, Value::integer(24).map_err(Fault::Error)?)? != Value::NIL;
        Ok(Some(PlainWritePlan { eol, bom }))
    }

    fn stream_write_string(&mut self, file: &mut std::fs::File, string: Value, plan: PlainWritePlan) -> std::result::Result<(), WriteRegionError> {
        let is_plain_utf8 = matches!(self.vm.object_if(string), Some(data::Object::String(_)));
        let Some(view) = self.vm.str_view(string) else { return Err(Fault::Wrong("stringp", string).into()); };
        if plan.eol == EolMode::Unix && (!view.multibyte || is_plain_utf8) {
            write_output_bytes(file, view.bytes)?;
            return Ok(());
        }
        let mut scratch = Vec::with_capacity(OUTPUT_BATCH);
        let mut rest = view.bytes;
        while !rest.is_empty() {
            let cut = encode_string_batch(rest, view.multibyte, plan.eol, &mut scratch);
            flush_scratch(file, &mut scratch)?;
            rest = &rest[cut..];
        }
        Ok(())
    }

    fn stream_write_buffer(
        &mut self,
        file: &mut std::fs::File,
        from: usize,
        to: usize,
        plan: PlainWritePlan,
    ) -> std::result::Result<(), WriteRegionError> {
        let mut at = from;
        let mut scratch = Vec::new();
        let stop = self.native_stop();
        while at < to {
            let next_at = {
                let text = self.vm.current_text().map_err(Fault::Error)?;
                write_buffer_batch(text, at, to, plan, file, &mut scratch)?
            };
            if next_at <= at { break; }
            at = next_at;
            if at < to && stop.due() { self.native_poll()?; }
        }
        Ok(())
    }

    fn encode_write_fallback(&mut self, start: Value, end: Value, coding: Value) -> std::result::Result<Vec<u8>, Fault> {
        let (bytes, chars, multibyte) = if let Some(view) = self.vm.str_view(start) {
            (view.bytes.to_vec(), view.chars, view.multibyte)
        } else {
            let text = self.vm.current_text().map_err(Fault::Error)?;
            let (bytes, chars) = write_bounds(text, start, end)?;
            let raw = text.internal_bytes(bytes).map_err(Fault::Error)?.into_owned();
            (raw, chars, text.multibyte())
        };
        let system = self.string_coding(coding, Value::NIL)?;
        let ascii_compat = self.vector_get(system.attrs, Value::integer(5).map_err(Fault::Error)?)? != Value::NIL;
        if bytes.is_ascii() && ascii_compat && (system.inhibit_eol || system.eol == self.intern("unix") || !bytes.contains(&b'\n')) {
            return Ok(bytes);
        }
        let source = crate::lstring::StrView { bytes: &bytes, chars, multibyte };
        let stop = if bytes.len() > super::super::coding::CHUNK { self.native_stop() } else { crate::quit::NativeStop::never() };
        let mut pass = super::super::coding::Pass::new(stop);
        loop {
            match self.coding_convert(system, source, true, &mut pass)? {
                super::super::coding::Conversion::Stopped => {
                    self.native_poll()?;
                    pass = super::super::coding::Pass::new(crate::quit::NativeStop::never());
                }
                super::super::coding::Conversion::Complete { bytes, .. } => return Ok(bytes),
                super::super::coding::Conversion::Detected(_) => return Ok(bytes),
            }
        }
    }
}
