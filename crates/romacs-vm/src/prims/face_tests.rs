//! Face attribute continuations as called by Lisp.
#[test]
fn height_callback_preserves_absolute_inputs_and_relative_results() -> crate::Result<()> {
    let mut vm = crate::Vm::new();
    vm.set_collection_floor(1);
    let value = vm.eval_source_raw(
        "(let ((relative (lambda (_height) 0.75)))
             (list (eq relative (merge-face-attribute :height relative 100))
                   (merge-face-attribute :height relative 1.5)
                   (merge-face-attribute :height (lambda (_height) 200) 100)
                   (merge-face-attribute :height 1.25 101)))",
    )?;
    assert_eq!(vm.display(value)?, "(t 0.75 200 126)");
    Ok(())
}

#[test]
fn face_spec_keeps_last_defaults_and_matches_the_first_display() {
    assert_eq!(super::printed(r#"(romacs--face-spec-choose
        '((default :height 70) (default (:weight light))
          (((min-colors 16777217)) :weight bold)
          (((type graphic) (class color) (background dark)) (:family "Mono"))
          (t :family "Fallback")))"#),
        r#"(:weight light :family "Mono")"#);
}

#[test]
fn face_defaults_keep_bold_and_italic_separate_from_local_writes() {
    assert_eq!(super::printed("(progn
        (internal-make-lisp-face 'sample)
        (internal-set-lisp-face-attribute 'sample :bold t t)
        (internal-set-lisp-face-attribute 'sample :italic t t)
        (internal-set-lisp-face-attribute 'sample :bold nil (selected-frame))
        (list (face-font 'sample t) (internal-get-lisp-face-attribute 'sample :weight)))"),
        "((italic bold) normal)");
}
