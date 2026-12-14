//! GNU character.c `char-width` and `string-width` (`prim/leaf/width.rs`).
//! Automatic compositions (composition-function-table) are not applied:
//! ledger/divergences VM2-WIDTH1.
use super::Value;

defsubr! { name = "char-width", gnu = "character.c:262", effect = Reads,
fn char_width(cx, ch: Value) {
    cx.char_width(super::str::character(ch)?)
}}

defsubr! { name = "string-width", gnu = "character.c:466", effect = Reads,
fn string_width(cx, string: Value; optional from: Value, to: Value) {
    // CHECK_STRING, then validate_subarray (fns.c).
    let size = cx.string_shape(string)?.0;
    let range = crate::prim::leaf::substring_range(string, from, to, size)?;
    cx.quittable(|cx| cx.string_width(string, range.start, range.end))
}}

#[test]
fn widths_reject_invalid_characters_and_check_both_bounds() {
    let source = r#"(list (condition-case e (char-width -1) (error e))
                          (condition-case e (char-width 4194304) (error e))
                          (condition-case e (char-width 1.0) (error e))
                          (condition-case e (char-width 'bad) (error e))
                          (char-width 65)
                          (string-width "abc" -2 -1)
                          (condition-case e (string-width "abc" -5 'x) (error e)))"#;
    let actual = crate::Vm::new().eval_source(source).and_then(crate::Local::display);
    let expected = concat!(
        "((wrong-type-argument characterp -1) (wrong-type-argument characterp 4194304) ",
        "(wrong-type-argument characterp 1.0) (wrong-type-argument characterp bad) ",
        "1 1 (wrong-type-argument integerp x))"
    );
    assert_eq!(actual.as_deref(), Ok(expected));
}
