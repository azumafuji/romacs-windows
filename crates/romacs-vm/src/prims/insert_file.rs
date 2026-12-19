//! Read `insert-file-contents` bytes before `insert_coding` chooses a decoder.
use super::{Fault, Leaf, Next, Step, Value, insert_coding};
use super::file_error::file_errno;
use super::fileio::{file_offset, find_file_name_handler, metadata_missing, open_for_reading};
use crate::forwarded::VisitedModtime;
use crate::prim::leaf::metadata_modtime;
use std::ops::Range;

/// fileio.c:4160-4167: a handler for the expanded ORIG inserts, and GNU's
/// tail from `handled:' follows (insert_coding.rs `handled').
pub(super) fn insert_expanded(cx: &mut Leaf<'_>, orig: Value, saved: &[Value]) -> Next {
    let [visit, beg, end, replace, empty_undo] = saved[..5] else { unreachable!() };
    let operation = cx.intern("insert-file-contents");
    let f = find_file_name_handler(cx, orig, operation)?;
    if f != Value::NIL {
        let args = vec![operation, orig, visit, beg, end, replace];
        return Ok(Step::Call { f, args, then: insert_coding::handled, saved: vec![orig, visit, beg, end, replace, empty_undo, f] });
    }
    let path = super::fileio::file_name_path(cx, orig)?;
    let shape = cx.buffer_shape()?;
    let empty_undo = empty_undo != Value::NIL;
    let visiting = visit != Value::NIL;
    let args = [visit, beg, end, replace];
    let range = input_range(cx, args, shape.empty)?;
    let modifying = !visiting && !range.is_empty();
    let read = |bytes, modtime, errno, tail| insert_coding::Read {
        orig, args, bytes, modtime, errno, empty_undo,
        had_text: !shape.empty, modifying, tail,
    };
    let mut file = match open_for_reading(&path) {
        Ok(file) => file,
        Err(error) => {
            if !visiting {
                return Err(file_errno(cx, "Opening input file", orig, &error));
            }
            if replace != Value::NIL && !shape.empty {
                return Err(Fault::unsupported("insert-file-contents REPLACE"));
            }
            // notfound (fileio.c:5016): visiting completes, then the error.
            let modtime = if metadata_missing(&error) {
                VisitedModtime::Missing
            } else { VisitedModtime::Unknown };
            return insert_coding::start(cx, read(None, modtime, crate::host::c_number(&error).unwrap_or(libc::EIO), None));
        }
    };
    let meta = checked_input(cx, &file, orig, modifying && replace == Value::NIL)?;
    // BEG..END through the boundary, which sees the bytes consumed; a seek
    // or read error discards what was read.
    let chunks = file.read_range_chunks(range.start, range.end - range.start, romacs_store::CHUNK_BYTES)
        .map_err(|e| file_errno(cx, "Read error", orig, &e))?;
    let bytes = romacs_store::Piece::from_raw_chunks(chunks, false);
    let tail = auto_coding_tail(bytes.len(), meta.len(), range.start, range.end);
    insert_coding::start(cx, read(Some(bytes), metadata_modtime(&meta), 0, tail))
}

fn input_range(cx: &Leaf<'_>, [visit, beg, end, replace]: [Value; 4], empty: bool)
    -> std::result::Result<Range<u64>, Fault> {
    if visit != Value::NIL {
        if beg != Value::NIL || end != Value::NIL {
            return Err(Fault::Error("Attempt to visit less than an entire file".into()));
        }
        if !empty && replace == Value::NIL {
            return Err(Fault::Error("Cannot do file visiting in a non-empty buffer".into()));
        }
    }
    let beg_offset = if beg == Value::NIL { 0 } else { file_offset(cx, beg)? };
    let end_offset = if end == Value::NIL { u64::MAX } else { file_offset(cx, end)? }.max(beg_offset);
    Ok(beg_offset..end_offset)
}

fn checked_input(cx: &mut Leaf<'_>, file: &crate::host::Input, orig: Value, inserting: bool)
    -> std::result::Result<std::fs::Metadata, Fault> {
    let meta = file.stat().map_err(|e| file_errno(cx, "Input file status", orig, &e))?;
    if meta.file_type().is_dir() {
        let error = crate::host::c_error(libc::EISDIR); // fileio.c:4234
        return Err(file_errno(cx, "Read error", orig, &error));
    }
    if !meta.file_type().is_file() {
        return Err(Fault::unsupported("insert-file-contents of a non-regular file"));
    }
    // REPLACE checks just the ranges it changes.
    let inhibit = cx.variable_or_nil("inhibit-read-only")?;
    if inserting { cx.fileio_check_insertion(inhibit)?; }
    Ok(meta)
}

/// fileio.c:4344-4373: when the first 4 KiB read stops short of END,
/// set-auto-coding-function sees 1 KiB of head and the tail from 3 KiB
/// before the end of the file (or of END), never overlapping that read;
/// a file ending at exactly 4 KiB gives an empty tail.
fn auto_coding_tail(read_len: usize, size: u64, beg_offset: u64, end_offset: u64) -> Option<usize> {
    (read_len >= 4 * 1024 && beg_offset + 4 * 1024 < end_offset).then(|| {
        let start = if size.saturating_sub(3 * 1024) <= beg_offset + 4 * 1024 {
            4 * 1024
        } else {
            size.saturating_sub(3 * 1024).min(end_offset.saturating_sub(3 * 1024)).saturating_sub(beg_offset)
        };
        usize::try_from(start).unwrap_or(usize::MAX)
    })
}
