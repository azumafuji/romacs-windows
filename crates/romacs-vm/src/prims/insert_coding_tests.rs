use crate::Vm;
use std::io::Write;

fn temp_file(tag: &str, bytes: &[u8]) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("romacs-ifc-stream-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{tag}.bin"));
    let mut f = std::fs::File::create(&path).unwrap();
    f.write_all(bytes).unwrap();
    path
}

fn eval(form: &str) -> String {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm.eval_source_raw(
        "(progn
           (define-coding-system-internal 'raw-text ?t 'raw-text nil t nil nil nil nil 0 nil nil nil)
           (define-coding-system-internal 'no-conversion ?= 'raw-text nil t nil nil nil nil 0 t nil 'unix)
           (define-coding-system-alias 'binary 'no-conversion)
           (define-coding-system-internal 'utf-8 ?U 'utf-8 nil t nil nil nil nil 0 nil nil nil nil)
           (defun format-decode (_format length &optional _visit) length)
           (defun insert-file-contents-literally (filename &optional visit beg end replace)
             (let ((coding-system-for-read 'no-conversion)
                   (format-alist nil)
                   (after-insert-file-functions nil))
               (insert-file-contents filename visit beg end replace))))",
    )
    .unwrap();
    let v = vm.eval_source_raw(form).unwrap_or_else(|e| panic!("{form}: {e}"));
    vm.display(v).unwrap()
}

/// 2-, 3-, and 4-byte UTF-8 sequences split right across 32 KiB chunk
/// boundaries decode as single characters under both `utf-8-unix` and `utf-8`.
#[test]
fn utf8_sequences_split_across_chunk_boundaries_decode_as_one_char() {
    let mut data = Vec::new();
    // Place a 2-byte char (é = C3 A9) across byte 32768 (starts at 32767).
    data.resize(32 * 1024 - 1, b'a');
    data.extend_from_slice("é".as_bytes());
    // Place a 3-byte char (日 = E6 97 A5) across byte 65536 (starts at 65535).
    data.resize(64 * 1024 - 1, b'b');
    data.extend_from_slice("日".as_bytes());
    // Place a 4-byte char (😀 = F0 9F 98 80) across byte 98304 (starts at 98302).
    data.resize(96 * 1024 - 2, b'c');
    data.extend_from_slice("😀".as_bytes());
    data.extend_from_slice(b"\n");
    let path = temp_file("split-utf8", &data);
    let p = path.to_str().unwrap();
    for coding in ["utf-8-unix", "utf-8"] {
        let form = format!(
            "(with-temp-buffer
               (let ((coding-system-for-read '{coding}))
                 (let ((res (insert-file-contents {p:?})))
                   (list (car (cdr res)) (buffer-size) last-coding-system-used
                         (char-after 32768) (char-after 65535) (char-after 98300)))))"
        );
        // Byte 32767 is char 32768 (é = 233).
        // Before 日 (byte 65535): 32767 'a' + 1 'é' (2 bytes) + 32766 'b' = 65534 chars -> char 65535 is 日 (26085).
        // Before 😀 (byte 98302): 65534 + 1 '日' (3 bytes) + 32764 'c' = 98299 chars -> char 98300 is 😀 (128512).
        // Total chars: 98299 + 1 '😀' + 1 '\n' = 98301.
        assert_eq!(
            eval(&form),
            "(98301 98301 utf-8-unix 233 26085 128512)",
            "coding {coding}"
        );
    }
    let _ = std::fs::remove_file(&path);
}

/// Multi-chunk raw-text, no-conversion, binary and literal reads preserve
/// raw bytes >= 0x80 and EOL rules across 32 KiB boundaries.
#[test]
fn raw_and_literal_streaming_across_chunks_matches_gnu() {
    let mut data = vec![b'x'; 32 * 1024];
    data.extend_from_slice(&[0xff, 0x80, b'\r', b'\n', 0xc3, 0xa9]);
    let path = temp_file("raw-multi", &data);
    let p = path.to_str().unwrap();
    let form = format!(
        "(list
           (with-temp-buffer
             (let ((coding-system-for-read 'raw-text-unix))
               (let ((r (insert-file-contents {p:?})))
                 (list (car (cdr r)) last-coding-system-used (char-after 32769) (char-after 32771)))))
           (with-temp-buffer
             (let ((coding-system-for-read 'no-conversion))
               (let ((r (insert-file-contents {p:?})))
                 (list (car (cdr r)) last-coding-system-used (char-after 32769) enable-multibyte-characters))))
           (with-temp-buffer
             (set-buffer-multibyte nil)
             (let ((r (insert-file-contents-literally {p:?})))
               (list (car (cdr r)) last-coding-system-used (char-after 32769) enable-multibyte-characters)))
           (with-temp-buffer
             (let ((coding-system-for-read 'raw-text))
               (let ((r (insert-file-contents {p:?})))
                 (list (car (cdr r)) last-coding-system-used (char-after 32771))))))"
    );
    // 32768 + 6 = 32774 bytes; CRLF under raw-text -> raw-text-dos strips \r -> 32773 chars, char 32771 is \n (10).
    // Under raw-text-unix, char 32769 is #x3fffff (4194303), char 32771 is \r (13).
    assert_eq!(
        eval(&form),
        "((32774 raw-text-unix 4194303 13) (32774 no-conversion 4194303 t) (32774 no-conversion 255 nil) (32773 raw-text-dos 10))"
    );
    let _ = std::fs::remove_file(&path);
}

/// `after-insert-file-functions` and `format-decode` run on streamed text
/// in GNU's order, and Emacs-extended UTF-8 (> U+10FFFF) falls back cleanly.
#[test]
fn streamed_insert_runs_hooks_and_extended_utf8_fallback() {
    let mut data = vec![b'a'; 32 * 1024 + 5];
    data.push(b'\n');
    let path = temp_file("hooks", &data);
    let p = path.to_str().unwrap();
    let form = format!(
        "(let ((seen nil))
           (with-temp-buffer
             (let ((coding-system-for-read 'utf-8-unix)
                   (after-insert-file-functions
                     (list (lambda (n)
                             (setq seen (cons (list n (buffer-size)) seen))
                             (save-excursion (goto-char (point-max)) (insert \"!\"))
                             (+ n 1)))))
               (let ((r (insert-file-contents {p:?})))
                 (list (car (cdr r)) (buffer-size) (char-before (point-max)) seen)))))"
    );
    assert_eq!(eval(&form), "(32775 32775 33 ((32774 32774)))");
    let _ = std::fs::remove_file(&path);

    // Emacs extended UTF-8 (> U+10FFFF: F4 90 80 80 = #x110000) falls back to decode_bytes.
    let ext = temp_file("ext-utf8", b"a\xf4\x90\x80\x80\n");
    let ep = ext.to_str().unwrap();
    let ext_form = format!(
        "(with-temp-buffer
           (let ((coding-system-for-read 'utf-8-unix))
             (insert-file-contents {ep:?})
             (list (buffer-size) (char-after 2) last-coding-system-used)))"
    );
    assert_eq!(eval(&ext_form), "(3 1114112 utf-8-unix)");
    let _ = std::fs::remove_file(&ext);
}

/// Repeated `insert-file-contents` and `write-region` calls reuse the
/// cached wrapper closures instead of calling `read-from-string` and `eval`.
#[test]
fn cached_closures_are_built_once_per_vm() {
    let path = temp_file("cached-closures", b"reaped");
    let p = path.to_str().unwrap();
    let form = format!(
        "(progn
           (with-temp-buffer (insert-file-contents {p:?}))
           (with-temp-buffer (insert \"hello\") (write-region nil nil {p:?} nil 'silent))
           (let ((f1 (symbol-function 'romacs--insert-file-contents-decide-empty))
                 (f2 (symbol-function 'romacs--insert-file-contents-format-wrap))
                 (f3 (symbol-function 'romacs--write-region-wrap-widen)))
             (with-temp-buffer (insert-file-contents {p:?}))
             (with-temp-buffer (insert \"reaped\") (write-region nil nil {p:?} nil 'silent))
             (list (functionp f1) (functionp f2) (functionp f3)
                   (eq f1 (symbol-function 'romacs--insert-file-contents-decide-empty))
                   (eq f2 (symbol-function 'romacs--insert-file-contents-format-wrap))
                   (eq f3 (symbol-function 'romacs--write-region-wrap-widen))
                   (with-temp-buffer (insert-file-contents {p:?}) (buffer-string)))))"
    );
    assert_eq!(eval(&form), "(t t t t t t \"reaped\")");
    let _ = std::fs::remove_file(&path);
}

/// GNU uses a double even for integer positions. At the end of 100 chars
/// scaled to 29 the product rounds down. Adding a prefix can round it back up.
#[test]
fn replace_rounds_after_adding_the_common_prefix() {
    for (prefix, expected) in [("", "29"), ("xxx", "33")] {
        let text = format!("{prefix}{}", "b".repeat(29));
        let path = temp_file("replace-point", text.as_bytes());
        let form = format!(
            "(with-temp-buffer
               (insert {prefix:?} (make-string 100 ?a))
               (goto-char (point-max))
               (let ((coding-system-for-read 'utf-8))
                 (insert-file-contents {path:?} nil nil nil t))
               (point))"
        );
        assert_eq!(eval(&form), expected, "prefix {prefix:?}");
        std::fs::remove_file(path).unwrap();
    }
}

/// `raw-text` as mule-conf.el defines it, :for-unibyte t: its decoding
/// stays unibyte, the case a multibyte buffer must convert.
const HOST_RAW_TEXT: &str = "(define-coding-system-internal 'raw-text ?t 'raw-text nil t nil nil nil nil 0 t nil nil)";

/// A REPLACE read by raw-text inserts each raw byte of the changed middle
/// once, in multibyte and unibyte buffers, at either end and next to
/// raw bytes whose stored forms share a lead byte, also when the old text
/// held a decoded character and with a partial read.
#[test]
fn replace_inserts_raw_bytes_of_the_middle_once() {
    let cases: [(&[u8], &[u8]); 6] = [
        (b"good\n\xff\xfe bad\n", b"good\n\xfe\xff\xc3\xa9 bad\n"),
        (b"good\n\xff\xfe bad\n", b"good\n\xff\xfe bad\nmore\x80\n"),
        (b"start\n\xff\n", b"start\n\xff\nnext \xc3\xa9 line\n"),
        (b"\xff\xfeX", b"\xff\xfdX"),
        (b"a\x80", b"\x80a"),
        (b"\xc3\xa9", b"\xc3\xa9\xc3"),
    ];
    for (i, (old, new)) in cases.iter().enumerate() {
        let path = temp_file(&format!("replace-raw-{i}"), old);
        let want = new.iter().map(u8::to_string).collect::<Vec<_>>().join(" ");
        let text = escaped(new);
        for multibyte in ["t", "nil"] {
            let form = format!(
                "(with-temp-buffer
                   {HOST_RAW_TEXT}
                   (set-buffer-multibyte {multibyte})
                   (let ((coding-system-for-read 'raw-text)) (insert-file-contents {path:?}))
                   (let ((coding-system-for-write 'no-conversion)) (write-region {text} nil {path:?} nil 'silent))
                   (let ((coding-system-for-read 'raw-text)) (insert-file-contents {path:?} nil nil nil t))
                   (mapcar (lambda (c) (if (> c 255) (- c #x3fff00) c)) (buffer-string)))"
            );
            assert_eq!(eval(&form), format!("({want})"), "case {i} multibyte {multibyte}");
            std::fs::write(&path, old).unwrap();
        }
        std::fs::remove_file(path).unwrap();
    }
}

/// An old decoded character, replaced by its own bytes read as raw text,
/// becomes those raw bytes; a partial REPLACE keeps just the range read.
#[test]
fn replace_by_raw_text_changes_width_and_honours_the_range() {
    let path = temp_file("replace-width", b"caf\xc3\xa9 \xff ok\n");
    let form = format!(
        "(with-temp-buffer
           {HOST_RAW_TEXT}
           (insert \"caf\\u00e9 \")
           (let ((coding-system-for-read 'raw-text)) (insert-file-contents {path:?} nil nil nil t))
           (let ((whole (mapcar (lambda (c) (if (> c 255) (- c #x3fff00) c)) (buffer-string))))
             (let ((coding-system-for-read 'raw-text)) (insert-file-contents {path:?} nil 0 7 t))
             (list whole (mapcar (lambda (c) (if (> c 255) (- c #x3fff00) c)) (buffer-string)))))"
    );
    assert_eq!(eval(&form), "((99 97 102 195 169 32 255 32 111 107 10) (99 97 102 195 169 32 255))");
    std::fs::remove_file(path).unwrap();
}

/// A Lisp unibyte string literal for BYTES.
fn escaped(bytes: &[u8]) -> String {
    let body: String = bytes.iter().map(|&b| match b {
        b'"' | b'\\' => format!("\\{}", b as char),
        0x20..=0x7e => (b as char).to_string(),
        _ => format!("\\{b:o}\\ "),
    }).collect();
    format!("\"{body}\"")
}
