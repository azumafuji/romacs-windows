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
