//! File names whose bytes are what WTF-8 gives Windows names: a lone
//! surrogate's three bytes, a pair's character, a closing dot or space.
//! On Linux bytes are bytes, and the same Lisp strings carry these names on
//! Windows (`file_names.rs`), so each must come back from a listing, an
//! expansion, a read and a write as the same bytes and the same file:
//! Lisp copies each file it lists to its name and `.copy', which must be
//! found under the original bytes.
#![cfg(unix)]
use romacs_vm::Vm;
use std::os::unix::ffi::OsStrExt;

const NAMES: [&[u8]; 7] = [
    b"\xed\xa0\xbd-lone-high", b"\xed\xb8\x80-lone-low", b"\xed\xb8\x80\xed\xa0\xbd-reversed-pair", b"end-\xed\xaf\xbf",
    "\u{1F600} non-BMP".as_bytes(), b"dot.", b"space ",
];

#[test]
fn wtf8_spelled_names_keep_their_bytes_through_lisp() {
    let dir = std::env::temp_dir().join(format!("romacs-wtf8-names-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (i, name) in NAMES.iter().enumerate() {
        std::fs::write(dir.join(std::ffi::OsStr::from_bytes(name)), i.to_string()).unwrap();
    }
    let lisp_dir = dir.to_str().unwrap();
    let source = format!(
        r#"(let ((dir "{lisp_dir}") (buf (get-buffer-create " wtf8")))
             (set-buffer buf)
             (write-region "made" nil (expand-file-name (concat (string #xD83D) "-made-from-a-character") dir))
             (mapcar (lambda (name)
                       (erase-buffer)
                       (insert-file-contents (expand-file-name name dir))
                       (write-region (buffer-string) nil (expand-file-name (concat name ".copy") dir))
                       (list (buffer-string)
                             (string= (expand-file-name name dir) (concat dir "/" name))
                             (multibyte-string-p name)))
                     (directory-files dir nil "\\`[^.]")))"#
    );
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    let shown = vm.eval_source(&source).and_then(|v| v.display()).unwrap();
    for (i, name) in NAMES.iter().enumerate() {
        let want = format!("(\"{i}\" t {})", if name.is_ascii() { "nil" } else { "t" });
        assert!(shown.contains(&want), "{} not as {want} in {shown}", String::from_utf8_lossy(name));
        let copy = dir.join(std::ffi::OsStr::from_bytes(&[*name, &b".copy"[..]].concat()));
        assert_eq!(std::fs::read_to_string(&copy).ok().as_deref(), Some(&i.to_string()[..]), "{}", String::from_utf8_lossy(name));
    }
    // A Lisp character in the surrogate range names the file its three bytes name.
    let made = dir.join(std::ffi::OsStr::from_bytes(b"\xed\xa0\xbd-made-from-a-character"));
    assert_eq!(std::fs::read_to_string(&made).ok().as_deref(), Some("made"), "{shown}");
    std::fs::remove_dir_all(&dir).unwrap();
}
