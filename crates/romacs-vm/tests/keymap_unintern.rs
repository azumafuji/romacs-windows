use romacs_vm::Vm;

/// A keymap's head is keymap.c's Qkeymap, the one symbol made at startup:
/// once `keymap' is uninterned, the maps the primitives make still start
/// with it and are keymaps, and a list headed by a newly interned
/// `keymap' is not one, as in pinned GNU.
#[test]
fn keymap_heads_stay_the_startup_symbol_after_an_unintern_as_in_pinned_gnu() {
    let oracle = std::env::var("ROMACS_GNU_ORACLE").expect("pinned GNU oracle");
    let expression = r#"(progn
 (lookup-key (make-sparse-keymap) "x")
 (unintern "keymap" obarray)
 (let ((m (make-sparse-keymap)))
   (define-key m "ab" 'ignore)
   (list (copy-keymap (make-sparse-keymap)) (keymapp (make-keymap)) (lookup-key m "ab")
         (keymapp (lookup-key m "a")) (keymapp (list (intern "keymap")))
         (eq (car (make-sparse-keymap)) (intern "keymap")))))"#;
    let output = std::process::Command::new(oracle)
        .args(["-Q", "--batch", "--eval", &format!("(princ (prin1-to-string {expression}))")])
        .stdin(std::process::Stdio::null())
        .output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let gnu = String::from_utf8(output.stdout).unwrap();
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    let mine = vm.eval_source(&format!("(prin1-to-string {expression})")).unwrap().display().unwrap();
    assert_eq!(mine, format!("{gnu:?}"));
}
