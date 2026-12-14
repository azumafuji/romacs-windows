use crate::data::Object;
use crate::{Form, Value, Vm};
fn run(vm: &mut Vm, v: serde_json::Value) -> Value {
    let f = vm.compile(&Form::from_json(v).unwrap()).unwrap();
    vm.execute_raw(f).unwrap()
}
#[test]
fn yank_part_splits_only_when_the_resolved_handler_changes() {
    let mut vm = Vm::new();
    let value = run(&mut vm, serde_json::json!([
        "let", [["s", {"string":"λ🙂ê!"}], ["handler", ["list", ["quote", "insert"]]]],
        ["put", ["quote", "category-a"], ["quote", "yank-handler"], "handler"],
        ["put-text-property", 0, 1, ["quote", "yank-handler"], "handler", "s"],
        ["put-text-property", 1, 3, ["quote", "category"], ["quote", "category-a"], "s"],
        ["put-text-property", 2, 3, ["quote", "face"], ["quote", "bold"], "s"],
        ["let", [["part", ["#:vm2-yank-part", "s"]]],
         ["vector", ["eq", ["aref", "part", 0], "handler"],
          ["length", ["aref", "part", 1]],
          ["get-text-property", 2, ["quote", "face"], ["aref", "part", 1]],
          ["aref", "part", 2], ["aref", "part", 3]]]
    ]));
    assert_eq!(vm.display(value).unwrap(), "[t 3 bold insert 3]");
}

/// With no buffer current (nil, index 0) a property lookup reads the
/// variable's default: there are no buffer-local values to read.
#[test]
fn a_property_variable_reads_its_default_when_no_buffer_is_current() {
    let mut vm = Vm::new();
    run(&mut vm, serde_json::json!(["set-default", ["quote", "char-property-alias-alist"], ["quote", [["p", "q"]]]]));
    let current = vm.replace_buffer_cell(Value::NIL);
    let read = vm.annotation_variable("char-property-alias-alist");
    vm.set_buffer_cell(current);
    assert_eq!(vm.display(read).unwrap(), "((p q))");
}
#[test]
fn category_alias_default_order_and_explicit_nil_match_gnu() {
    let mut vm = Vm::new();
    let value = run(
        &mut vm,
        serde_json::json!(["let", [["default-text-properties",["quote",["p",99]]],["char-property-alias-alist",["quote",[["p","q","r"],["q","r"]]]]],
      ["put",["quote","cat"],["quote","p"],11],
      ["let",[["s",{"string":"abcd"}]],
        ["put-text-property",0,1,["quote","category"],["quote","cat"],"s"],
        ["put-text-property",1,2,["quote","q"],22,"s"],
        ["put-text-property",1,2,["quote","r"],33,"s"],
        ["put-text-property",2,3,["quote","p"],"nil","s"],
        ["vector",["get-text-property",0,["quote","p"],"s"],["get-char-property",1,["quote","p"],"s"],["get-text-property",2,["quote","p"],"s"],["get-text-property",3,["quote","p"],"s"],["get-text-property",4,["quote","p"],"s"]]]]),
    );
    assert_eq!(vm.display(value).unwrap(), "[11 22 nil 99 99]");
    let value = run(
        &mut vm,
        serde_json::json!(["let", [["char-property-alias-alist",["quote",[["p","q","r"]]]],["s",{"string":"x"}]], ["put-text-property",0,1,["quote","q"],"nil","s"],["put-text-property",0,1,["quote","r"],33,"s"],["get-text-property",0,["quote","p"],"s"]]),
    );
    assert_eq!(value, Value::integer(33).unwrap());
}
#[test]
fn inserted_strings_graft_properties_including_nil_and_unicode() {
    let mut vm = Vm::new();
    let value = run(
        &mut vm,
        serde_json::json!(["let", [["s", {"string":"λ🙂"}]],
        ["put-text-property",0,1,["quote","p"],17,"s"],
        ["put-text-property",1,2,["quote","p"],"nil","s"],
        ["with-temp-buffer",["insert","s"],
          ["vector",["get-text-property",1,["quote","p"]],["text-properties-at",2],["buffer-size"]]]]),
    );
    assert_eq!(vm.display(value).unwrap(), "[17 (p nil) 2]");
}
#[test]
fn category_plist_values_are_compacted_roots_and_keep_identity() {
    let mut vm = Vm::new();
    vm.set_gc_moving(true);
    vm.allocate_object(Object::Bytes(vec![0]));
    let before = run(
        &mut vm,
        serde_json::json!(["put", ["quote", "cat"], ["quote", "p"], ["vector", 42]]),
    );
    vm.collect(&mut []);
    let after = run(
        &mut vm,
        serde_json::json!(["get", ["quote", "cat"], ["quote", "p"]]),
    );
    assert_ne!(before, after, "must move heap indices");
    assert_eq!(vm.display(after).unwrap(), "[42]");
}

#[test]
fn directional_search_resolves_aliases_categories_and_explicit_nil_at_run_edges() {
    let mut vm = Vm::new();
    let value = vm.eval_source_raw(r#"
        (let ((s "αβγδεζη")
              (char-property-alias-alist '((p q)))
              (default-text-properties '(p 9)))
          (put 'same 'p 1)
          (put-text-property 0 2 'q 1 s)
          (put-text-property 2 3 'category 'same s)
          (put-text-property 3 4 'p nil s)
          (put-text-property 4 5 'q 9 s)
          (put-text-property 6 7 'face 'bold s)
          (list (next-single-property-change 0 'p s)
                (previous-single-property-change 7 'p s)
                (next-single-property-change 4 'p s)
                (previous-single-property-change 3 'p s)
                (text-property-any 7 0 'p nil s)
                (text-property-not-all 0 7 'p 1 s)
                (next-property-change 1 s 1)
                (previous-property-change 5 s 6)))"#).unwrap();
    assert_eq!(vm.display(value).unwrap(), "(3 4 nil nil 3 3 1 6)");
}

#[test]
fn narrowed_char_walks_cross_mirrored_octets_and_skip_hidden_changes() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    let value = vm.eval_source_raw(r#"
        (mapcar (lambda (multi)
          (with-temp-buffer
            (set-buffer-multibyte multi)
            (insert (if multi "αβγδεζη" (unibyte-string 128 129 130 131 132 133 134)))
            (put-text-property 2 5 'p 'yes)
            (put-text-property 3 4 'face 'bold)
            (overlay-put (make-overlay 4 6) 'p 'yes)
            (narrow-to-region 2 7)
            (list (next-single-char-property-change 2 'p)
                  (previous-single-char-property-change 7 'p)
                  (previous-single-char-property-change 6 'p)
                  (previous-single-property-change 6 'p)
                  (next-single-property-change 2 'p)
                  (previous-single-char-property-change 6 'p nil 3))))
          '(t nil))"#).unwrap();
    assert_eq!(vm.display(value).unwrap(), "((6 6 2 5 5 3) (6 6 2 5 5 3))");
}

#[test]
fn sticky_inheritance_keeps_a_left_nil_unless_the_right_supplies_the_key() {
    let mut vm = Vm::new();
    let value = vm.eval_source_raw(r#"
        (with-temp-buffer
          (insert "αβ")
          (set-text-properties 1 2 '(p nil q nil r left rear-nonsticky (r)))
          (set-text-properties 2 3 '(p right r right front-sticky (p q r)))
          (goto-char 2)
          (insert-and-inherit "λ")
          (list (get-text-property 2 'p)
                (get-text-property 2 'r)
                (text-properties-at 2)))"#).unwrap();
    assert_eq!(vm.display(value).unwrap(), "(right right (front-sticky (p r) p right r right q nil))");
}

#[test]
fn motion_filters_other_windows_and_returns_the_buffers_own_octet_offset() {
    use crate::coordinates::ByteOffset;
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    let window = vm.eval_source_raw(r#"
        (progn
          (set-buffer (get-buffer-create "motion-test"))
          (set-buffer-multibyte nil)
          (insert (unibyte-string 128 129 130 131 132))
          (put-text-property 1 5 'invisible t)
          (let ((other (make-overlay 2 3)))
            (overlay-put other 'invisible 'other)
            (overlay-put other 'window (minibuffer-window)))
          (selected-window))"#).unwrap();
    let query = (vm.buffer_cell(), vm.intern("invisible"), Value::TRUE);
    let interrupted = vm.next_value_change_with(
        query, (ByteOffset(0), ByteOffset(5)), Some(window), |_| Err("quit"), |_| "lookup",
    );
    assert_eq!(interrupted, Err("quit"));
    for (filter, end) in [(None, 1), (Some(window), 4)] {
        let next = vm.next_value_change_with(
            query, (ByteOffset(0), ByteOffset(5)), filter, Vm::native_poll_text, std::convert::identity,
        ).unwrap();
        assert_eq!(next, Some(ByteOffset(end)));
    }
}
