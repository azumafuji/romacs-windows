//! `loaddefs-generate` writes what pinned GNU's writes for the same
//! files (romacs#204, which stopped on "Invalid coding system: raw-text"):
//! sources whose coding is raw-text, Latin-1 or UTF-8, and autoloads whose
//! forms print with backquotes. The tree's generator names Romacs in the
//! licence notice it writes, where GNU's names GNU Emacs.
use std::path::Path;
#[path = "support/gnu_ert_vm.rs"]
mod gnu_ert_vm;

const FILES: [(&str, &[u8]); 3] = [
    ("foo.el", ";;; foo.el --- fixture  -*- lexical-binding: t -*-\n\
                ;;;###autoload\n(defun foo-command () \"Foo, caf\u{e9}.\" (interactive) 1)\n\
                ;;;###autoload\n(defmacro foo-with (&rest body) \"Run BODY.\" (declare (indent 0)) `(progn ,@body (foo-command)))\n\
                ;;;###autoload\n(defvar foo-alist `((a . ,(+ 1 2))) \"Foo alist.\")\n\
                ;;;###autoload\n(define-minor-mode foo-mode \"Foo mode.\" :global t)\n(provide 'foo)\n".as_bytes()),
    ("latin.el", b";;; latin.el --- fixture  -*- coding: latin-1; lexical-binding: t -*-\n\
                   ;;;###autoload\n(defun latin-command () \"Caf\xe9.\" (interactive))\n(provide 'latin)\n"),
    ("raw.el", b";;; raw.el --- fixture  -*- coding: raw-text; lexical-binding: t -*-\n\
                 ;;;###autoload\n(defun raw-command () \"Raw.\" (interactive))\n(provide 'raw)\n"),
];

/// `loaddefs-generate` over a copy of FILES in DIR, into DIR's x-loaddefs.el.
fn form(dir: &Path) -> String {
    for (name, bytes) in FILES {
        std::fs::write(dir.join(name), bytes).unwrap();
    }
    format!("(loaddefs-generate {:?} {:?})", dir.to_str().unwrap(), dir.join("x-loaddefs.el").to_str().unwrap())
}

#[test]
fn loaddefs_generate_writes_what_gnu_writes() {
    let base = std::env::temp_dir().join(format!("romacs-loaddefs-generate-{}", std::process::id()));
    let (gnu, ours) = (base.join("gnu"), base.join("romacs"));
    std::fs::create_dir_all(&gnu).unwrap();
    std::fs::create_dir_all(&ours).unwrap();
    let oracle = std::env::var("ROMACS_GNU_ORACLE").expect("pinned GNU oracle");
    let output = std::process::Command::new(&oracle).args(["-Q", "--batch", "--eval", &form(&gnu)])
        .env("LANG", "C.UTF-8").output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let mut vm = gnu_ert_vm::bootstrapped();
    let ran = vm.eval_source(&form(&ours)).map(|_| ());
    let read = |dir: &Path| std::fs::read(dir.join("x-loaddefs.el"));
    let (expected, actual) = (read(&gnu).unwrap(), read(&ours));
    let _ = std::fs::remove_dir_all(&base);
    ran.unwrap();
    let (theirs, ours): (&[u8], &[u8]) = (b";; This file is part of GNU Emacs.", b";; This file is part of Romacs.");
    let at = expected.windows(theirs.len()).position(|w| w == theirs).expect("GNU's licence line");
    let expected = [&expected[..at], ours, &expected[at + theirs.len()..]].concat();
    let actual = actual.unwrap();
    assert!(actual == expected, "romacs:\n{}\ngnu:\n{}", actual.escape_ascii(), expected.escape_ascii());
}
