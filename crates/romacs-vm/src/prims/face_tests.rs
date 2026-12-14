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
