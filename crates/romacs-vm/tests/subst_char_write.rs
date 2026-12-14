use romacs_vm::Vm;

/// editfns.c `Fsubst_char_in_region`, as the pinned GNU does it: characters
/// of other widths and a raw byte between the hits, a unibyte buffer's
/// bytes above 127 and its FROMCHAR and TOCHAR cut to their low octet,
/// the undo records, NOUNDO, and a narrowed
/// buffer. Romacs writes the hits as one overwrite from the first to the
/// last, after their undo records.
#[test]
fn subst_char_in_region_matches_gnu() {
    let oracle = std::env::var("ROMACS_GNU_ORACLE").expect("pinned GNU oracle");
    let expression = r#"(let ((r nil))
  (with-temp-buffer
    (buffer-enable-undo)
    (insert "xa" (string-to-multibyte "\377") "éx€x😀x" (string-to-multibyte "\200") "x")
    (setq buffer-undo-list nil)
    (subst-char-in-region 1 (point-max) ?x ?y)
    (push (list (buffer-string) (buffer-modified-p) buffer-undo-list) r)
    (set-buffer-modified-p nil)
    (subst-char-in-region 1 (point-max) ?é ?è t)
    (push (list (buffer-string) (buffer-modified-p)) r)
    (narrow-to-region 4 9)
    (subst-char-in-region (point-min) (point-max) ?x ?z)
    (widen)
    (push (buffer-string) r))
  (with-temp-buffer
    (set-buffer-multibyte nil)
    (insert "x\377x\200x\377")
    (subst-char-in-region 1 (point-max) ?x ?q)
    (push (buffer-string) r)
    (subst-char-in-region 1 (point-max) 255 254)
    (push (buffer-string) r)
    (erase-buffer)
    (insert "A\376")
    (subst-char-in-region 1 2 321 66)
    (push (buffer-string) r)
    (subst-char-in-region 1 (point-max) 4194302 322)
    (push (buffer-string) r))
  (nreverse r))"#;
    let output = std::process::Command::new(oracle)
        .args(["-Q", "--batch", "--eval", &format!("(princ (prin1-to-string {expression}))")])
        .stdin(std::process::Stdio::null())
        .output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let gnu = String::from_utf8_lossy(&output.stdout).into_owned();
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    let mine = vm.eval_source(&format!("(prin1-to-string {expression})")).unwrap().display().unwrap();
    assert_eq!(mine, format!("{gnu:?}"));
}
