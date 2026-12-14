//! Choose a streaming path for `insert-file-contents`. Return to the ordinary
//! decoder when the bytes or coding system require more than a direct insert.
use super::{Fault, Leaf, Value};
use romacs_core::file_encoding::{SPECIAL_CR, SPECIAL_ISO, SPECIAL_NUL};

#[derive(Clone, Copy)]
enum StreamKind {
    Raw,
    Utf8,
}

fn fixnum(n: i64) -> std::result::Result<Value, Fault> {
    Value::integer(n).map_err(Fault::Error)
}

fn inhibit_detect_flag(cx: &mut Leaf<'_>, attrs: Value, index: i64, name: &str) -> std::result::Result<bool, Fault> {
    let flag = cx.vector_get(attrs, fixnum(index)?)?;
    let encoded = if flag == Value::NIL { -1 } else if flag == Value::TRUE { 1 } else { 0 };
    Ok(0 < encoded + i32::from(cx.variable_or_nil(name)? != Value::NIL))
}

fn stream_plan_undecided(
    cx: &mut Leaf<'_>,
    bytes: Value,
    coding: Value,
    attrs: Value,
    eols: Value,
    inhibit_eol: bool,
) -> std::result::Result<Option<(StreamKind, Value)>, Fault> {
    let Some((is_ascii, has_lf)) = cx.file_piece_summary(bytes) else { return Ok(None) };
    let inhibit_nbd = inhibit_detect_flag(cx, attrs, 27, "inhibit-null-byte-detection")?;
    let inhibit_ied = inhibit_detect_flag(cx, attrs, 28, "inhibit-iso-escape-detection")?;
    let forbid = (if inhibit_nbd { 0 } else { SPECIAL_NUL })
        | (if inhibit_ied { 0 } else { SPECIAL_ISO })
        | (if inhibit_eol { 0 } else { SPECIAL_CR });
    if is_ascii {
        if cx.vector_get(attrs, fixnum(5)?)? == Value::NIL { return Ok(None); }
        if cx.quittable(|cx| cx.file_piece_without_special(bytes, forbid))? != Some(true) {
            return Ok(None);
        }
        let scan_eol = !inhibit_eol && cx.variable_or_nil("disable-ascii-optimization")? == Value::NIL;
        let final_coding = if cx.kind(eols) == crate::prim::leaf::Kind::Vector && scan_eol && has_lf {
            cx.vector_get(eols, fixnum(0)?)?
        } else {
            coding
        };
        return Ok(Some((StreamKind::Raw, final_coding)));
    }
    let prefer_utf_8 = cx.vector_get(attrs, fixnum(29)?)? != Value::NIL;
    let Some(target) = cx.undecided_utf8_target(prefer_utf_8)? else { return Ok(None) };
    if cx.quittable(|cx| cx.file_piece_valid_utf8(bytes, forbid))? != Some(true) {
        return Ok(None);
    }
    let target_spec = cx.coding_spec(target)?;
    let target_eols = cx.vector_get(target_spec, fixnum(2)?)?;
    let final_coding = if cx.kind(target_eols) != crate::prim::leaf::Kind::Vector {
        target
    } else if cx.kind(eols) != crate::prim::leaf::Kind::Vector {
        let idx = ["unix", "dos", "mac"].iter().position(|e| eols == cx.intern(e)).unwrap_or(0);
        cx.vector_get(target_eols, fixnum(idx as i64)?)?
    } else if !inhibit_eol && has_lf {
        cx.vector_get(target_eols, fixnum(0)?)?
    } else {
        target
    };
    Ok(Some((StreamKind::Utf8, final_coding)))
}

fn stream_plan(cx: &mut Leaf<'_>, bytes: Value, coding: Value) -> std::result::Result<Option<(StreamKind, Value)>, Fault> {
    if bytes == Value::NIL || !cx.is_file_chunks(bytes) {
        return Ok(None);
    }
    let spec = cx.coding_spec(coding)?;
    let attrs = cx.vector_get(spec, fixnum(0)?)?;
    if cx.vector_get(attrs, fixnum(9)?)? != Value::NIL {
        return Err(Fault::unsupported("insert-file-contents with a post-read-conversion coding system"));
    }
    if cx.vector_get(attrs, fixnum(6)?)? != Value::NIL {
        return Err(Fault::unsupported("insert-file-contents with a decoding translation table"));
    }
    if cx.vector_get(attrs, fixnum(7)?)? != Value::NIL
        || cx.vector_get(attrs, fixnum(10)?)? != Value::NIL
        || cx.vector_get(attrs, fixnum(24)?)? != Value::NIL
    {
        return Ok(None);
    }
    let eols = cx.vector_get(spec, fixnum(2)?)?;
    let inhibit_eol = cx.variable_or_nil("inhibit-eol-conversion")? != Value::NIL;
    let kind = cx.vector_get(attrs, fixnum(3)?)?;
    if kind == cx.intern("undecided") {
        return stream_plan_undecided(cx, bytes, coding, attrs, eols, inhibit_eol);
    }
    let stream_kind = if kind == cx.intern("raw-text") {
        StreamKind::Raw
    } else if kind == cx.intern("utf-8") {
        StreamKind::Utf8
    } else {
        return Ok(None);
    };
    if inhibit_eol || eols == cx.intern("unix") {
        return Ok(Some((stream_kind, coding)));
    }
    if cx.kind(eols) == crate::prim::leaf::Kind::Vector {
        let Some((is_ascii, has_lf)) = cx.file_piece_summary(bytes) else { return Ok(None) };
        if is_ascii && cx.variable_or_nil("disable-ascii-optimization")? != Value::NIL {
            return Ok(None);
        }
        if cx.quittable(|cx| cx.file_piece_without_special(bytes, SPECIAL_CR))? != Some(true) {
            return Ok(None);
        }
        let final_coding = if has_lf { cx.vector_get(eols, fixnum(0)?)? } else { coding };
        return Ok(Some((stream_kind, final_coding)));
    }
    Ok(None)
}

/// Stream file chunks directly into the current buffer's `romacs-store`
/// without flattening when the decided coding is identity or valid UTF-8.
pub(super) fn try_stream_insert(
    cx: &mut Leaf<'_>,
    bytes: &mut Value,
    coding: &mut Value,
    count: i64,
    switch_unibyte: bool,
) -> std::result::Result<Option<usize>, Fault> {
    if count == 0 {
        return Ok(None);
    }
    let Some((kind, final_coding)) = stream_plan(cx, *bytes, *coding)? else { return Ok(None) };
    let Some(piece) = cx.take_file_chunks(*bytes) else { return Ok(None) };
    let target_multibyte = !cx.buffer_shape()?.unibyte && !switch_unibyte;
    let piece = match kind {
        StreamKind::Raw => piece.retag_raw(target_multibyte),
        StreamKind::Utf8 if target_multibyte && piece.has_raw() => {
            let orig = piece.clone();
            let decoded = piece.decode_utf8_mixed(true);
            if decoded.has_raw() && decoded.has_extended_utf8_raw() {
                *bytes = cx.make_file_chunks(orig);
                return Ok(None);
            }
            decoded
        }
        StreamKind::Utf8 => piece.decode_utf8_mixed(target_multibyte),
    };
    if switch_unibyte {
        cx.fileio_commit_unibyte()?;
    }
    let inserted = cx.insert_piece_before_point(piece)?;
    *coding = final_coding;
    *bytes = Value::NIL;
    Ok(Some(inserted))
}

#[cfg(test)]
mod tests {
    #[test]
    fn streaming_write_region_and_undecided_round_trip_multi_chunk() {
        let dir = std::env::temp_dir().join(format!("romacs-stream-rw-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("src.txt");
        let out_unix = dir.join("out-unix.txt");
        let out_dos = dir.join("out-dos.txt");
        let out_bom = dir.join("out-bom.txt");
        let out_raw = dir.join("out-raw.bin");

        // > 96 KiB UTF-8 file spanning 3+ chunks with split multi-byte chars.
        let mut payload = vec![b'a'; 32 * 1024 - 1];
        payload.extend_from_slice("é\n".as_bytes());
        payload.resize(64 * 1024 - 1, b'b');
        payload.extend_from_slice("日\n".as_bytes());
        payload.resize(96 * 1024 - 2, b'c');
        payload.extend_from_slice("😀\n".as_bytes());
        std::fs::write(&src, &payload).unwrap();

        let mut vm = crate::Vm::new();
        vm.install_lisp_prelude().unwrap();
        vm.eval_source_raw(
            "(progn
               (define-coding-system-internal 'raw-text ?t 'raw-text nil t nil nil nil nil 0 nil nil nil)
               (define-coding-system-internal 'no-conversion ?= 'raw-text nil t nil nil nil nil 0 t nil 'unix)
               (define-coding-system-internal 'utf-8 ?U 'utf-8 nil t nil nil nil nil 0 nil nil nil nil)
               (define-coding-system-internal 'utf-8-with-signature ?U 'utf-8 nil t nil nil nil nil 0 nil nil nil t)
               (set-coding-system-priority 'utf-8 'raw-text)
               (defun format-decode (_format length &optional _visit) length))",
        )
        .unwrap();

        let form = format!(
            "(with-temp-buffer
               (insert-file-contents {src:?} t)
               (let ((read-cs last-coding-system-used))
                 (let ((coding-system-for-write 'utf-8-unix))
                   (write-region nil nil {out_unix:?} nil 'silent))
                 (let ((coding-system-for-write 'utf-8-dos))
                   (write-region nil nil {out_dos:?} nil 'silent))
                 (let ((coding-system-for-write 'utf-8-with-signature-unix))
                   (write-region nil nil {out_bom:?} nil 'silent))
                 (with-temp-buffer
                   (set-buffer-multibyte nil)
                   (let ((coding-system-for-read 'no-conversion))
                     (insert-file-contents {src:?}))
                   (let ((coding-system-for-write 'no-conversion))
                     (write-region nil nil {out_raw:?} nil 'silent)))
                 (list read-cs (buffer-size))))"
        );
        let res = vm.eval_source_raw(&form).unwrap();
        assert_eq!(vm.display(res).unwrap(), "(utf-8-unix 98301)");
        assert_eq!(std::fs::read(&out_unix).unwrap(), payload);
        assert_eq!(std::fs::read(&out_raw).unwrap(), payload);
        let mut expected_bom = vec![0xEF, 0xBB, 0xBF];
        expected_bom.extend_from_slice(&payload);
        assert_eq!(std::fs::read(&out_bom).unwrap(), expected_bom);
        let expected_dos: Vec<u8> = payload
            .iter()
            .flat_map(|&b| if b == b'\n' { vec![b'\r', b'\n'] } else { vec![b] })
            .collect();
        assert_eq!(std::fs::read(&out_dos).unwrap(), expected_dos);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
