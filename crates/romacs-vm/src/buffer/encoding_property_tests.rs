use crate::properties::Key;
use super::*;
use crate::{Form, data};
fn form(v: serde_json::Value) -> Form {
    Form::from_json(v).unwrap()
}
#[test]
fn multibyte_variable_reports_real_buffer_type_and_is_read_only() {
    let mut vm = Vm::new();
    let f = vm
        .compile(&form(serde_json::json!([
            "with-temp-buffer",
            [
                "vector",
                "enable-multibyte-characters",
                [
                    "progn",
                    ["set-buffer-multibyte", "nil"],
                    "enable-multibyte-characters"
                ],
                [
                    "progn",
                    ["set-buffer-multibyte", "t"],
                    "enable-multibyte-characters"
                ],
                [
                    "condition-case",
                    "err",
                    ["let", [["enable-multibyte-characters", "nil"]], 0],
                    ["setting-constant", 7]
                ],
                [
                    "condition-case",
                    "err",
                    ["setq", "enable-multibyte-characters", "nil"],
                    ["setting-constant", 9]
                ]
            ]
        ])))
        .unwrap();
    let result = vm.execute_raw(f);
    assert!(result.is_ok(), "buffer representation variable: {result:?}");
    assert_eq!(vm.display(result.unwrap()).unwrap(), "[t nil t 7 9]");
}
#[test]
fn casetab_four_disconnected_roots_survive_conversion_and_gc() {
    let mut vm = Vm::new();
    vm.set_gc_moving(true);
    vm.eval_source_raw("(set-buffer-multibyte t)").unwrap();
    let index = vm.buffer_index().unwrap();
    vm.allocate_object(Object::Bytes(vec![0; 37]));
    let mut roots = [Value::NIL; 4];
    for (i, root) in roots.iter_mut().enumerate() {
        let mut table = crate::char_table::CharTable::new(Value::NIL);
        table.set(65, Value::integer(i + 100).unwrap()).unwrap();
        *root = vm.allocate_object(Object::CharTable(Box::new(table)));
    }
    let Object::Buffer(buffer) = vm.objects.entry_mut(index) else { panic!() };
    buffer.case_tables = roots;
    vm.collect(&mut []);
    let index = vm.buffer_index().unwrap();
    let Object::Buffer(buffer) = &vm.objects[index] else { panic!() };
    for (i, (&root, &table)) in roots.iter().zip(&buffer.case_tables).enumerate() {
        assert_ne!(root, table);
        assert_eq!(vm.char_table_get(table, 65).unwrap(), Value::expect_fixnum(i + 100));
    }
    for multibyte in [false, true, false] {
        vm.eval_source_raw(if multibyte { "(set-buffer-multibyte t)" } else { "(set-buffer-multibyte nil)" }).unwrap();
        vm.collect(&mut []);
        let index = vm.buffer_index().unwrap();
        let roots = match &vm.objects[index] {
            Object::Buffer(b) => b.case_tables,
            Object::ByteBuffer(b) => b.case_tables,
            _ => panic!(),
        };
        for (i, &root) in roots.iter().enumerate() { assert_eq!(vm.char_table_get(root, 65).unwrap(), Value::expect_fixnum(i + 100)); }
    }
}
/// The raw bytes shrink and lambda keeps both its bytes. Each anchor
/// counts exactly the raw bytes preceding it, including across a round trip.
#[test]
fn unibyte_conversion_moves_markers_and_overlays_with_point() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    let value = vm.eval_source(r"
        (with-temp-buffer
          (set-buffer-multibyte nil)
          (insert (unibyte-string 65 206 187 233 66 255 67))
          (set-buffer-multibyte t)
          (let ((m (copy-marker 4)) (ov (make-overlay 3 6)))
            (goto-char 5)
            (set-buffer-multibyte nil)
            (let ((raw (list (buffer-size) (point) (marker-position m)
                             (overlay-start ov) (overlay-end ov)
                             (char-after 4) (char-after 6))))
              (set-buffer-multibyte t)
              (list raw (buffer-size) (point) (marker-position m)
                    (overlay-start ov) (overlay-end ov) (char-after 2)))))").unwrap();
    assert_eq!(value.display().unwrap(), "((7 6 5 4 7 233 255) 6 5 4 3 6 955)");
}

#[test]
fn failed_byte_decoding_is_atomic_and_byte_properties_are_gc_edges() {
    let mut vm = Vm::new();
    vm.allocate_object(Object::Bytes(vec![42]));
    let leaf = vm.allocate_object(Object::String(Box::new(data::LispString::new(
        "retained",
    ))));
    let mut b = bytes::ByteBuffer::from_bytes(bytes::BufferState::default(), crate::forwarded::PerBuffer::default(), &[0xce, 0xbb]);
    b.point = ByteOffset(1);
    let x_key = crate::store_val::store_key(vm.intern_property_key("x"));
    let leaf_sv = vm.intern_store_val(leaf);
    b.store_mut().put_props(1..2, &[(x_key, leaf_sv, romacs_store::Typed::None)]);
    let buffer = vm.allocate_object(Object::ByteBuffer(Box::new(b)));
    vm.set_buffer_cell(buffer);
    let f = vm
        .compile(&form(serde_json::json!(["set-buffer-multibyte", "t"])))
        .unwrap();
    assert!(
        vm.execute_raw(f).is_err(),
        "an interior byte boundary cannot become text"
    );
    let mut roots = [buffer];
    vm.collect(&mut roots);
    let Object::ByteBuffer(b) = vm.object(roots[0]).unwrap() else {
        panic!()
    };
    assert_eq!(b.all_bytes().as_ref(), [0xce, 0xbb]);
    assert_eq!(b.point, ByteOffset(1));
    let leaf = vm.store_pool.resolve(&b.store().props_ref_at(1).unwrap().0.get(x_key).unwrap().value);
    assert_eq!(vm.display(leaf).unwrap(), "\"retained\"");
    let Object::ByteBuffer(b) = vm.objects.entry_mut(roots[0].index(0).unwrap() - 1) else {
        panic!()
    };
    b.point = ByteOffset(0);
    b.store_mut().reset_props();
    assert!(vm.execute_raw(f).is_ok());
    assert!(vm.buffer_text_p());
    assert_eq!(vm.text(roots[0]).unwrap().all_internal_bytes().as_ref(), "λ".as_bytes());
}
#[test]
fn byte_string_shims_keep_encoding_distinct_from_checked_octets() {
    // GNU: string-to-unibyte of "é" signals
    // (error "Cannot convert character at index 0 to unibyte").
    // The old successful-octet expectation was Unicode, not GNU semantics.
    let mut vm = Vm::new();
    let f = vm
        .compile(&form(serde_json::json!(["vector",
            ["string-as-unibyte", {"string":"é"}],
            ["condition-case", "e", ["string-to-unibyte", {"string":"é"}], ["error", "e"]],
            ["string-as-multibyte", ["unibyte-string", 0xce, 0xbb]],
            ["multibyte-string-p", ["unibyte-string", 255]],
            ["multibyte-string-p", {"string":"λ"}]
        ])))
        .unwrap();
    let result = vm.execute_raw(f).unwrap();
    assert_eq!(
        vm.display(result).unwrap(),
        "[#u8(195 169) (error \"Cannot convert character at index 0 to unibyte\") \"λ\" nil t]"
    );
    let bad = vm
        .compile(&form(serde_json::json!([
            "string-as-multibyte",
            ["unibyte-string", 255]
        ])))
        .unwrap();
    // GNU now: (t 1 2 4194303), not the old UTF-8 rejection.
    let raw = vm.execute_raw(bad).unwrap();
    let view = vm.str_view(raw).unwrap();
    assert!(view.is_multibyte());
    assert_eq!(view.len(), 1);
    assert_eq!(view.bytes().len(), 2);
    assert_eq!(view.chars().next(), Some(4_194_303));
}
#[test]
fn explicit_buffer_boundaries_preserve_utf8_and_reject_invalid_octets() {
    let mut vm = Vm::new();
    let f = vm
        .compile(&form(serde_json::json!(["with-temp-buffer",
            ["insert", {"string":"λ🦀"}],
            ["vector", ["buffer-encode-utf8"], ["buffer-string"], "enable-multibyte-characters",
                ["buffer-decode-utf8"], ["buffer-string"], "enable-multibyte-characters"]
        ])))
        .unwrap();
    let v = vm.execute_raw(f).unwrap();
    assert_eq!(
        vm.display(v).unwrap(),
        "[nil #u8(206 187 240 159 166 128) nil t \"λ🦀\" t]"
    );
    // An invalid octet decodes as GNU's raw-byte character.
    let raw = vm
        .compile(&form(serde_json::json!([
            "with-temp-buffer",
            ["buffer-encode-utf8"],
            ["insert", 255],
            ["buffer-decode-utf8"],
            ["char-after", 1]
        ])))
        .unwrap();
    let v = vm.execute_raw(raw).unwrap();
    assert_eq!(vm.display(v).unwrap(), "4194303");
}
#[test]
fn byte_boundary_shim_preserves_non_utf8_through_gc() {
    let mut vm = Vm::new();
    let compiled = vm.compile(&form(serde_json::json!([
        "with-temp-buffer",
        ["set-buffer-multibyte", "nil"],
        ["insert", 255, 128, 0],
        [
            "vector",
            ["buffer-string"],
            ["char-after", 1],
            ["buffer-size"]
        ]
    ])));
    assert!(
        compiled.is_ok(),
        "byte-boundary compatibility shim: {compiled:?}"
    );
    let executed = vm.execute_raw(compiled.unwrap());
    assert!(executed.is_ok(), "byte-boundary execution: {executed:?}");
    let mut roots = [executed.unwrap()];
    vm.collect(&mut roots);
    assert_eq!(vm.display(roots[0]).unwrap(), "[#u8(255 128 0) 255 3]");
}
#[test]
fn unicode_string_replacement_is_not_a_gnu_mode_operation() {
    let mut vm = Vm::new();
    let f = vm.compile(&form(serde_json::json!(["let", [["s", {"string":"aλz"}]], ["aset", "s", 0, 128_578], ["aset", "s", 1, 98], ["vector", ["length", "s"], ["aref", "s", 0], ["aref", "s", 1]]]))).unwrap();
    let result = vm.execute_raw(f);
    assert!(result.is_ok(), "Unicode scalar replacement: {result:?}");
    assert_eq!(vm.display(result.unwrap()).unwrap(), "[3 128578 98]");
}
#[test]
fn annotation_default_resolution_is_not_raw_storage() {
    let mut vm = Vm::new();
    vm.declare_special_raw("default-text-properties", Value::NIL);
    let f = vm.compile(&form(serde_json::json!(["let", [["default-text-properties", ["quote", ["p", 99]]]], ["with-temp-buffer", ["insert", {"string":"x"}], ["get-text-property", 1, ["quote", "p"]]]]))).unwrap();
    let value = vm.execute_raw(f).unwrap();
    assert_eq!(
        value,
        Value::integer(99).unwrap(),
        "absent key must resolve default, not raw nil"
    );
}
#[test]
fn dense_property_write_uses_runs_not_character_maps() {
    let mut vm = Vm::new();
    let f = vm.compile(&form(serde_json::json!(["with-current-buffer", ["get-buffer-create", {"string": "dense-runs"}], ["insert", {"string": "a".repeat(4096)}], ["put-text-property", 1, 4097, ["quote", "face"], "nil"], ["current-buffer"]]))).unwrap();
    let buffer = vm.execute_raw(f).unwrap();
    let Object::Buffer(text) = vm.object(buffer).unwrap() else {
        panic!()
    };
    assert_eq!(
        text.store().props().count(),
        1,
        "dense equal properties should collapse to one run: {}",
        text.store().props().count()
    );
}
#[test]
fn string_property_identity_edges_move_with_compaction_and_width_changes() {
    let mut vm = Vm::new();
    vm.set_gc_moving(true);
    vm.allocate_object(Object::Bytes(vec![0]));
    let f = vm.compile(&form(serde_json::json!(["let", [["s", {"string":"aλz"}]], ["put-text-property",1,2,["quote","x"],["vector",7],"s"], ["aset","s",1,128_578], "s"]))).unwrap();
    let string = vm.execute_raw(f).unwrap();
    let Object::String(s) = vm.object(string).unwrap() else {
        panic!()
    };
    assert_eq!(s.as_str(), "a🙂z");
    let x = crate::store_val::store_key(vm.property_key("x").unwrap());
    let get_x = |vm: &Vm, s: &data::LispString, at: usize| {
        s.properties.runs().at(at).and_then(|(set, _)| set.get(x)).map(|p| vm.store_pool.resolve(&p.value))
    };
    let before = get_x(&vm, s, 1).unwrap();
    assert_eq!(get_x(&vm, s, 4), Some(before));
    assert_eq!(get_x(&vm, s, 5), None);
    let mut roots = [string];
    vm.collect(&mut roots);
    let Object::String(s) = vm.object(roots[0]).unwrap() else {
        panic!()
    };
    let after = get_x(&vm, s, 1).unwrap();
    assert_ne!(before, after, "test must exercise moving Value indices");
    assert!(
        matches!(vm.object(after), Ok(Object::Vector(v)) if v == &vec![Value::integer(7).unwrap()])
    );
    // This form's literal string is also rooted by compiled code. Retire
    // those legitimate roots before asserting unreachable graph reclamation.
    vm.functions.clear();
    vm.mutator_rest.execution = crate::threaded::Program::default();
    vm.collect(&mut []);
    assert_eq!(vm.heap_objects(), 0);
}
#[test]
fn equal_but_not_eq_values_are_not_interned_together() {
    let mut vm = Vm::new();
    let a = vm.allocate_object(Object::String(Box::new(data::LispString::new("same"))));
    let b = vm.allocate_object(Object::String(Box::new(data::LispString::new("same"))));
    assert_ne!(a, b);
    let mut text = Text::new(b"ab").unwrap();
    let sv_a = vm.intern_store_val(a);
    let sv_b = vm.intern_store_val(b);
    let fk = crate::store_val::store_key(Key::FACE);
    text.prop_put(0..1, &[(fk, sv_a, romacs_store::Typed::None)], false);
    text.prop_put(1..2, &[(fk, sv_b, romacs_store::Typed::None)], false);
    let get = |t: &Text, at: usize| vm.store_pool.resolve(&t.store().props_ref_at(at).unwrap().0.get(fk).unwrap().value);
    assert_eq!(get(&text, 0), a);
    assert_eq!(get(&text, 1), b);
    let copy = text.clone();
    assert_eq!(get(&copy, 1), b);
}
#[test]
fn buffer_properties_are_strong_rewritten_edges_and_cycles_reclaim() {
    let mut vm = Vm::new();
    vm.allocate_object(Object::String(Box::new(data::LispString::new("d"))));
    let leaf = vm.allocate_object(Object::String(Box::new(data::LispString::new("λ"))));
    let vector = vm.allocate_object(Object::Vector(vec![leaf]));
    let mut text = Text::new("aλЖ🙂z".as_bytes()).unwrap();
    let probe = vm.intern_property_key("probe");
    let sv = vm.intern_store_val(vector);
    text.prop_put(1..3, &[(crate::store_val::store_key(probe), sv, romacs_store::Typed::None)], false);
    let buffer = vm.allocate_object(Object::Buffer(Box::new(text.into())));
    if let Object::Vector(v) = vm.objects.entry_mut(2) {
        v.push(buffer);
    }
    let mut roots = [buffer];
    vm.collect(&mut roots);
    assert_eq!(vm.heap_objects(), 3);
    let Object::Buffer(t) = vm.object(roots[0]).unwrap() else {
        panic!()
    };
    assert_eq!(t.byte_of_char(CharOffset(4)), Ok(ByteOffset(9)));
    let property = vm.store_pool.resolve(&t.store().props_ref_at(1).unwrap().0.get(crate::store_val::store_key(probe)).unwrap().value);
    let Object::Vector(v) = vm.object(property).unwrap() else {
        panic!()
    };
    assert_eq!(v[1], roots[0]);
    assert!(matches!(vm.object(v[0]).unwrap(),Object::String(s) if s.as_str()=="λ"));
    vm.collect(&mut []);
    assert_eq!(vm.heap_objects(), 0);
    assert_eq!(vm.heap_stats().reclaimed, 4);
}
#[test]
fn buffers_and_property_graphs_survive_execute_rooted_and_nested_unwind() {
    let mut vm = Vm::new();
    vm.set_collection_floor(1);
    let f = vm.compile(&form(serde_json::json!(["with-current-buffer",["get-buffer-create",{"string":"rooted-live"},"t"],["insert",{"string":"aλЖ🙂z"}], ["put-text-property",2,4,["quote","x"],["vector",{"string":"λ"},7]], ["current-buffer"]]))).unwrap();
    let mut roots = [vm.execute_raw(f).unwrap()];
    // Keep the GC assertion about external roots, not the name registry.
    let registry = vm.slot("#:vm2-buffer:rooted-live");
    vm.set_var(registry, Value::UNBOUND);
    let churn = vm.compile(&form(serde_json::json!(["let",[["i",0]],["while",["<","i",100_000],["with-temp-buffer",["insert",{"string":"🙂"}]],["setq","i",["1+","i"]]],7]))).unwrap();
    assert_eq!(
        vm.execute_rooted(churn, &mut roots)
            .unwrap()
            .as_integer()
            .unwrap(),
        7
    );
    assert!(vm.heap_stats().collections > 0);
    vm.collect(&mut roots);
    let Object::Buffer(t) = vm.object(roots[0]).unwrap() else {
        panic!()
    };
    assert_eq!(t.slice(ByteOffset(1)..ByteOffset(9)).unwrap(), "λЖ🙂");
    let xk = crate::store_val::store_key(vm.property_key("x").unwrap());
    let val = vm.store_pool.resolve(&t.store().props_ref_at(1).unwrap().0.get(xk).unwrap().value);
    let Object::Vector(v) = vm.object(val).unwrap() else {
        panic!()
    };
    assert!(matches!(vm.object(v[0]).unwrap(),Object::String(s) if s.as_str()=="λ"));
}
#[test]
fn lazy_suffix_property_edges_are_rewritten_and_cycles_reclaimed() {
    use crate::{
        Vm,
        data::{Object, LispString},
        text::Text,
    };
    let mut vm = Vm::new();
    vm.allocate_object(Object::Bytes(vec![0]));
    let leaf = vm.allocate_object(Object::String(Box::new(LispString::new("λ"))));
    let vector = vm.allocate_object(Object::Vector(vec![leaf]));
    let mut text = Text::new(&vec![b'a'; 8192]).unwrap();
    let x = vm.intern_property_key("x");
    let sv = vm.intern_store_val(vector);
    let xk = crate::store_val::store_key(x);
    for at in (0..8192).step_by(8) {
        text.prop_put(at..at + 1, &[(xk, sv.clone(), romacs_store::Typed::None)], false);
    }
    drop(sv);
    text.replace(ByteOffset(0)..ByteOffset(0), "λ🙂".as_bytes())
        .unwrap();
    let buffer = vm.allocate_object(Object::Buffer(Box::new(text.into())));
    if let Object::Vector(v) = vm.objects.entry_mut(2) {
        v.push(buffer);
    }
    let mut roots = [buffer];
    vm.collect(&mut roots);
    let Object::Buffer(t) = vm.object(roots[0]).unwrap() else {
        panic!()
    };
    let xk = crate::store_val::store_key(x);
    for at in (0..8192).step_by(8) {
        let property = vm.store_pool.resolve(&t.store().props_ref_at(at + 6).unwrap().0.get(xk).unwrap().value);
        let Object::Vector(v) = vm.object(property).unwrap() else {
            panic!()
        };
        assert_eq!(v[1], roots[0]);
        assert!(matches!(vm.object(v[0]).unwrap(), Object::String(s) if s.as_str()=="λ"));
    }
    vm.collect(&mut []);
    assert_eq!(vm.heap_objects(), 0);
    assert_eq!(vm.heap_stats().reclaimed, 4);
}

#[test]
fn multibyte_conversion_records_only_the_inverse_and_preserves_history_on_failure() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    let value = vm.eval_source(r#"
        (with-temp-buffer
          (insert "é")
          (setq buffer-undo-list '(nil))
          (narrow-to-region 1 1)
          (let ((failed (condition-case nil (set-buffer-multibyte nil) (error t))))
            (widen)
            (set-buffer-multibyte nil)
            (set-buffer-multibyte 'to)
            (list failed (char-after 1) (char-after 2) buffer-undo-list)))"#).unwrap();
    assert_eq!(value.display().unwrap(), "(t 4194243 4194217 ((apply set-buffer-multibyte nil) (apply set-buffer-multibyte t) nil))");
}
