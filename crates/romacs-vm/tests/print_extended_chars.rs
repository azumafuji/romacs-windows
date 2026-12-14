//! The quoting printer on strings that hold characters beyond Unicode
//! (#x110000 to #x3FFF7F), lone surrogates, raw bytes and ordinary text,
//! through each sink, against pinned GNU (romacs#351).
#[path = "support/gnu_batch.rs"]
mod gnu_batch;
use romacs_vm::Vm;
include!("support/eval_printed.rs");

/// Each string's printed characters through `prin1-to-string`, `format`'s
/// `%S` and `%s`, and `prin1` to a function. Not into a buffer: buffers do
/// not hold five-byte characters yet (romacs#148).
const STRINGS: [&str; 7] = [
    "(char-to-string #x200000)",
    "(string #x110000 ?a #x3FFF7F)",
    "(string ?x #xD800 ?y)",
    "(string #x3FFF80 #x3FFFFF)",
    "(unibyte-string 200 65)",
    "(string ?é ?\\\" ?\\\\ ?λ)",
    "(string #x200000 ?\\n #x10FFFF)",
];

fn sinks(string: &str) -> String {
    format!(
        "(let ((s {string}) out)
           (list (append (prin1-to-string s) nil)
                 (append (format \"%S\" s) nil)
                 (progn (prin1 s (lambda (c) (setq out (cons c out)))) (nreverse out))
                 (append (format \"%s|%S\" s (list s)) nil)))"
    )
}

#[test]
fn extended_characters_print_as_pinned_gnu() {
    let programs: Vec<String> = STRINGS.iter().map(|s| format!("(prin1 {})", sinks(s))).collect();
    let expected = gnu_batch::outputs(&programs);
    let mut vm = Vm::new();
    for (string, expected) in STRINGS.iter().zip(expected) {
        let source = format!("(prin1-to-string {})", sinks(string));
        let actual = eval_printed(&mut vm, &source);
        assert_eq!(actual, Ok(expected), "{string}");
    }
}
