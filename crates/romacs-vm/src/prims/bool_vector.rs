//! Packed GNU bool vectors. A leaf can borrow operands until it stores
//! the result, even if the destination aliases a source.
use super::{Fault, Leaf, Out, Value};
use crate::data::BoolVector;

/// Report the checked operand lengths. Reading them again would copy
/// every packed byte of the vectors just to signal a length error.
fn wrong_length(cx: &mut Leaf<'_>, left: usize, right: usize, dest: Option<usize>) -> Fault {
    let tail = dest.map_or(Value::NIL, |len| cx.cons(Value::expect_fixnum(len), Value::NIL));
    let tail = cx.cons(Value::expect_fixnum(right), tail);
    let data = cx.cons(Value::expect_fixnum(left), tail);
    Fault::Signal(cx.intern("wrong-length-argument"), data)
}

defsubr! { name = "make-bool-vector", gnu = "alloc.c:2202", effect = Pure,
fn make_bool_vector(cx, length: Value, init: Value) {
    let n = length.index_value()
        .ok_or_else(|| Fault::Wrong("wholenump", length))?;
    let bits = BoolVector::new(n, init != Value::NIL).map_err(Fault::Error)?;
    Ok(cx.bool_vector_from(bits))
}}
defsubr! { name = "bool-vector", gnu = "alloc.c:2215", effect = Pure,
fn bool_vector(cx; rest values) {
    let mut bits = BoolVector::new(values.len(), false).map_err(Fault::Error)?;
    for (i, &v) in values.iter().enumerate() { bits.set(i, v != Value::NIL); }
    Ok(cx.bool_vector_from(bits))
}}
defsubr! { name = "bool-vector-p", gnu = "data.c:454", effect = Pure,
fn bool_vector_p(cx, value: Value) -> Value { Value::from_bool(cx.is_bool_vector(value)) }}

fn binary(cx: &mut Leaf<'_>, a: Value, b: Value, dest: Value, combine: impl Fn(u8, u8) -> u8) -> Out {
    let left = cx.bool_vector_ref(a)?;
    let right = cx.bool_vector_ref(b)?;
    let old = if dest == Value::NIL { None } else { Some(cx.bool_vector_ref(dest)?) };
    let (a_len, b_len, dest_len) = (left.len, right.len, old.map(|bits| bits.len));
    if a_len != b_len || dest_len.is_some_and(|len| len != a_len) {
        return Err(wrong_length(cx, a_len, b_len, dest_len));
    }
    let mut result = left.clone();
    for (x, &y) in result.bytes.iter_mut().zip(&right.bytes) {
        *x = combine(*x, y);
    }
    if old == Some(&result) { return Ok(Value::NIL); }
    if dest == Value::NIL { Ok(cx.bool_vector_from(result)) }
    else { cx.bool_vector_store(dest, result)?; Ok(dest) }
}
defsubr! { name = "bool-vector-exclusive-or", gnu = "data.c:3824", effect = MutatesArgs,
fn exclusive_or(cx, a: Value, b: Value; optional dest: Value) { binary(cx, a, b, dest, |x, y| x ^ y) }}
defsubr! { name = "bool-vector-union", gnu = "data.c:3835", effect = MutatesArgs,
fn union(cx, a: Value, b: Value; optional dest: Value) { binary(cx, a, b, dest, |x, y| x | y) }}
defsubr! { name = "bool-vector-intersection", gnu = "data.c:3846", effect = MutatesArgs,
fn intersection(cx, a: Value, b: Value; optional dest: Value) { binary(cx, a, b, dest, |x, y| x & y) }}
defsubr! { name = "bool-vector-set-difference", gnu = "data.c:3857", effect = MutatesArgs,
fn difference(cx, a: Value, b: Value; optional dest: Value) { binary(cx, a, b, dest, |x, y| x & !y) }}
defsubr! { name = "bool-vector-subsetp", gnu = "data.c:3868", effect = Pure,
fn subsetp(cx, a: Value, b: Value) {
    let x = cx.bool_vector_ref(a)?;
    let y = cx.bool_vector_ref(b)?;
    let (left, right) = (x.len, y.len);
    if left != right { return Err(wrong_length(cx, left, right, Some(right))); }
    Ok(Value::from_bool(x.bytes.iter().zip(&y.bytes).all(|(&x, &y)| x & !y == 0)))
}}
defsubr! { name = "bool-vector-not", gnu = "data.c:3877", effect = MutatesArgs,
fn complement(cx, a: Value; optional dest: Value) {
    let source = cx.bool_vector_ref(a)?;
    if dest != Value::NIL {
        let (source_len, dest_len) = (source.len, cx.bool_vector_ref(dest)?.len);
        if source_len != dest_len { return Err(wrong_length(cx, source_len, dest_len, None)); }
    }
    let mut bits = source.clone();
    for b in &mut bits.bytes { *b = !*b; }
    bits.mask_padding();
    if dest == Value::NIL { Ok(cx.bool_vector_from(bits)) }
    else { cx.bool_vector_store(dest, bits)?; Ok(dest) }
}}
defsubr! { name = "bool-vector-count-population", gnu = "data.c:3918", effect = Pure,
fn population(cx, a: Value) {
    let bits = cx.bool_vector_ref(a)?;
    let population = bits.bytes.iter().map(|x| i64::from(x.count_ones())).sum::<i64>();
    Value::integer(population).map_err(Fault::Error)
}}
defsubr! { name = "bool-vector-count-consecutive", gnu = "data.c:3943", effect = Pure,
fn consecutive(cx, a: Value, b: Value, index: Value) {
    let bits = cx.bool_vector_ref(a)?;
    let i = index.index_value()
        .ok_or_else(|| Fault::Wrong("wholenump", index))?;
    if i > bits.len { return Err(Fault::Range(a, index)); }
    let count = (i..bits.len).take_while(|&i| bits.get(i) == Some(b != Value::NIL)).count();
    Value::integer(count).map_err(Fault::Error)
}}

#[cfg(test)]
mod tests {
    use super::*;
    fn printed(source: &str) -> String {
        let mut vm = crate::Vm::new();
        vm.set_collection_floor(1);
        let value = vm.eval_source_raw(source).unwrap();
        vm.display(value).unwrap()
    }

    #[test]
    fn binary_destinations_can_alias_either_source() {
        let source = "(let ((a (bool-vector t nil t)) (b (bool-vector nil t t)))
                        (list (eq b (bool-vector-exclusive-or a b b))
                              (append b nil)
                              (eq a (bool-vector-union a b a))
                              (bool-vector-union a b a)
                              (bool-vector-subsetp b a)
                              (eq a (bool-vector-not a a))
                              (bool-vector-count-population a)))";
        assert_eq!(printed(source), "(t (t t nil) t nil t t 0)");
    }

    #[test]
    fn mismatches_report_the_operand_lengths_without_storing() {
        let source = "(let ((a (bool-vector t)) (b (bool-vector nil t)) (dest (make-bool-vector 3 nil)))
                        (list (condition-case err (bool-vector-union a b dest) (wrong-length-argument err))
                              (condition-case err (bool-vector-subsetp a b) (wrong-length-argument err))
                              (condition-case err (bool-vector-not a b) (wrong-length-argument err))
                              (bool-vector-count-population dest)))";
        assert_eq!(printed(source), "((wrong-length-argument 1 2 3) (wrong-length-argument 1 2 2) (wrong-length-argument 1 2) 0)");
    }

    #[test]
    fn integration_append_copies_bits_and_preserves_final_tail() {
        assert_eq!(printed("(let* ((b (bool-vector t nil t)) (tail (list 'end)) (out (append b tail))) (aset b 0 nil) (list out (eq (cdr (cdr (cdr out))) tail)))"), "((t nil t end) t)");
        assert_eq!(printed("(let ((b (bool-vector t nil))) (list (eq (append b) b) (eq (cdr (append '(x) b)) b) (eq (append (bool-vector) b) b) (append (bool-vector) nil)))"), "(t t t nil)");
        for len in [0, 1, 7, 8, 9, 63, 64, 65] {
            let source = format!("(let ((b (make-bool-vector {len} nil))) (dotimes (i {len}) (aset b i (= (% i 3) 1))) (append b nil))");
            let expected = if len == 0 { "nil".to_owned() } else {
                format!("({})", (0..len).map(|i| if i % 3 == 1 { "t" } else { "nil" }).collect::<Vec<_>>().join(" "))
            };
            assert_eq!(printed(&source), expected, "length {len}");
        }
    }

    #[test]
    fn integration_nreverse_mutates_alias_and_masks_boundaries() {
        for len in [0, 1, 7, 8, 9, 63, 64, 65] {
            let mut vm = crate::Vm::new();
            vm.set_collection_floor(1);
            let source = format!("(let* ((b (make-bool-vector {len} nil)) (alias b)) (dotimes (i {len}) (aset b i (= (% i 3) 1))) (if (eq (nreverse b) alias) alias nil))");
            let value = vm.eval_source_raw(&source).unwrap();
            let bits = Leaf::new(&mut vm).bool_vector(value).unwrap_or_else(|_| panic!("expected bool-vector"));
            assert_eq!(bits.len, len);
            for i in 0..len { assert_eq!(bits.get(i), Some((len - 1 - i) % 3 == 1), "length {len}, bit {i}"); }
            let mut masked = bits.clone();
            masked.mask_padding();
            assert_eq!(bits, masked, "length {len}: padding");
        }
    }

    #[test]
    fn integration_fillarray_mutates_alias_with_truthiness_and_masked_tail() {
        for len in [0, 1, 7, 8, 9, 63, 64, 65] {
            for (item, truth) in [("nil", false), ("t", true), ("0", true), ("'symbol", true), ("'(nil)", true)] {
                let mut vm = crate::Vm::new();
                vm.set_collection_floor(1);
                let source = format!("(let* ((b (make-bool-vector {len} {})) (alias b)) (if (eq (fillarray b {item}) alias) alias nil))", if truth { "nil" } else { "t" });
                let value = vm.eval_source_raw(&source).unwrap();
                let bits = Leaf::new(&mut vm).bool_vector(value).unwrap_or_else(|_| panic!("expected bool-vector"));
                assert_eq!(bits, BoolVector::new(len, truth).unwrap(), "length {len}, item {item}");
            }
        }
    }

    #[test]
    fn bool_vector_moving_gc() {
        let mut vm = crate::Vm::new();
        vm.eval_source_raw("(setq bv (bool-vector t nil t))").unwrap();
        for _ in 0..3 {
            vm.collect(&mut []);
            let result = vm.eval_source_raw("(list (aref bv 0) (aref bv 1) (aref bv 2) (bool-vector-count-population bv))").unwrap();
            assert_eq!(vm.display(result).unwrap(), "(t nil t 2)");
        }
    }
}
