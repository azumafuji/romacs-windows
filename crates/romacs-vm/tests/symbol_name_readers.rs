//! `generate-new-buffer-name`, `get-truename-buffer`, `single-key-description`
//! and `json-serialize` read a symbol's name as `symbol-name` gives it, not its
//! escaped key (`symkey`: a U+FDD0, a raw byte, a code above U+10FFFF, a
//! unibyte name), for interned and uninterned symbols alike (romacs#347), and
//! give `symbol-name`'s own string where GNU does: a description without
//! angles, the data of `json-serialize`'s error. Each form's value is compared
//! with what pinned GNU (`ROMACS_GNU_ORACLE`) prints.
use romacs_vm::Vm;

/// Names whose keys escape them, as Lisp expressions.
const NAMES: &[&str] = &[
    "(char-to-string #xfdd0)",
    "(string ?a #x3fffff ?b)",
    "(string ?x #x3fff80)",
    "(char-to-string #x110000)",
    "\"\\377\"",
];

/// Forms over N, a name, and SYM, a symbol of that name.
const FORMS: &[&str] = &[
    "(with-current-buffer (get-buffer-create n) (equal (generate-new-buffer-name n sym) n))",
    "(let ((b (get-buffer-create \" truename\"))) (with-current-buffer b (setq buffer-file-truename n)) (eq (get-truename-buffer sym) b))",
    "(let ((d (single-key-description sym))) (list (append d nil) (multibyte-string-p d)))",
    "(let ((d (single-key-description sym t))) (list (append d nil) (multibyte-string-p d) (eq d (symbol-name sym))))",
    "(let ((d (single-key-description (intern (concat \"C-\" n \"z\"))))) (list (append d nil) (multibyte-string-p d)))",
    "(let ((d (single-key-description (list 'control sym)))) (list (append d nil) (multibyte-string-p d)))",
    "(let ((d (single-key-description (list 'control (intern (concat n \"z\"))) t))) (list (append d nil) (multibyte-string-p d)))",
    "(let ((d (key-description (vector sym (list 'meta sym))))) (list (append d nil) (multibyte-string-p d)))",
    "(condition-case e (append (json-serialize (list (cons sym 1))) nil) (error (list (car e) (nth 1 e) (stringp (nth 2 e)) (eq (nth 2 e) (symbol-name sym)))))",
    "(condition-case e (append (json-serialize (list sym 1)) nil) (error (list (car e) (nth 1 e) (stringp (nth 2 e)) (eq (nth 2 e) (symbol-name sym)))))",
    "(condition-case e (append (json-serialize (list (intern (concat \":\" n)) 1)) nil) (error (list (car e) (nth 1 e) (stringp (nth 2 e)) (eq (nth 2 e) (symbol-name sym)))))",
];

/// Each of FORMS printed by pinned GNU, one run for them all.
fn gnu(forms: &[String]) -> Vec<String> {
    let oracle = std::env::var("ROMACS_GNU_ORACLE").expect("pinned GNU oracle");
    let source = format!("(dolist (form '({})) (prin1 (eval form t)) (terpri))", forms.join("\n"));
    let output = std::process::Command::new(oracle).args(["-Q", "--batch", "--eval", &source]).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap().lines().map(str::to_owned).collect()
}

#[test]
fn symbol_name_readers_match_pinned_gnu() {
    let mut forms: Vec<String> = NAMES.iter().flat_map(|name| ["intern", "make-symbol"].into_iter().flat_map(move |make| {
        FORMS.iter().map(move |form| format!("(let* ((n {name}) (sym ({make} n))) {form})"))
    })).collect();
    forms.push("(let ((d (single-key-description 'f1 t))) (list d (eq d (symbol-name 'f1))))".to_owned());
    let expected = gnu(&forms);
    assert_eq!(expected.len(), forms.len(), "one line per form");
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    let differ: Vec<String> = forms.iter().zip(&expected).filter_map(|(form, expected)| {
        let actual = vm.eval_source(form).and_then(romacs_vm::Local::display).unwrap_or_else(|e| format!("ERROR {e}"));
        (actual != *expected).then(|| format!("{form}\n  Romacs {actual}\n  GNU    {expected}"))
    }).collect();
    assert!(differ.is_empty(), "{} of {} forms differ:\n{}", differ.len(), forms.len(), differ.join("\n"));
}
