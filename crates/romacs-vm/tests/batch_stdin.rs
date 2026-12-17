//! A batch session's stdin for the minibuffer (`src/batch_input.rs`,
//! `prims/batch_input.rs`): minibuf.c `read_minibuf_noninteractive`.
//!
//! Every expected value was taken from the pinned GNU 32.0.50 as
//! `printf INPUT | emacs -Q --batch --eval FORM`, the prompts included.
use romacs_vm::{BatchInput, Vm};
use std::cell::RefCell;
use std::io::Write;
use std::rc::Rc;
include!("support/eval_signal.rs");

/// What the prompts wrote, shared with the test.
#[derive(Clone, Default)]
struct Shown(Rc<RefCell<Vec<u8>>>);

impl Write for Shown {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
}

/// FORM's printed value, or its error, and what it prompted, over INPUT.
fn batch(input: &[u8], form: &str) -> (String, String) {
    let mut vm = Vm::new();
    let shown = Shown::default();
    let source = Box::new(std::io::Cursor::new(input.to_vec()));
    vm.set_batch_input(Some(BatchInput::new(source, Box::new(shown.clone()))));
    let value = eval_signal(&mut vm, form, "VM-ERROR");
    let prompts = String::from_utf8_lossy(&shown.0.borrow()).into_owned();
    (value, prompts)
}

#[test]
fn piped_lines_answer_prompts_as_gnu() {
    for (input, form, gnu, prompts) in [
        (&b"hi\n"[..], "(read-string \"p:\")", "\"hi\"", "p:"),
        (b"a\nb\nc", "(list (read-string \"1:\") (read-from-minibuffer \"2:\") (read-string \"3:\"))",
         "(\"a\" \"b\" \"c\")", "1:2:3:"),
        (b"x\r\ny\n", "(list (read-string \"\") (read-string \"\"))", "(\"x\" \"\")", ""),
        (b"\n", "(read-string \"p:\" nil nil \"dflt\")", "\"dflt\"", "p:"),
        (b"\n", "(read-from-minibuffer \"\" nil nil t nil \"7\")", "7", ""),
        (b"(1 2)\n", "(read-from-minibuffer \"e:\" nil nil t)", "(1 2)", "e:"),
        (b"abc", "(list (read-string \"\") (condition-case e (read-string \"\") (error e)))",
         "(\"abc\" (end-of-file \"Error reading from stdin\"))", ""),
        (b"", "(condition-case e (read-string \"p:\") (error e))", "(end-of-file \"Error reading from stdin\")", "p:"),
        (b"hi\n", "(let ((read-hide-char ?*)) (read-string \"pw:\"))", "\"hi\"", "pw:**\n"),
    ] {
        assert_eq!(batch(input, form), (gnu.to_owned(), prompts.to_owned()), "{form}");
    }
}

/// GNU `make_string`: multibyte for UTF-8 text, unibyte for ASCII or bytes
/// that are not.
#[test]
fn line_bytes_become_strings_as_gnu() {
    let form = "(let ((s (read-string \"\"))) (list s (multibyte-string-p s) (length s)))";
    assert_eq!(batch("α β\n".as_bytes(), form).0, "(\"α β\" t 3)");
    assert_eq!(batch(b"hi\n", form).0, "(\"hi\" nil 2)");
    let form = "(let ((s (read-string \"\"))) (list (multibyte-string-p s) (length s)))";
    assert_eq!(batch(b"\xff\xfe\n", form).0, "(nil 2)");
}

/// lread.c:2473: `read` from t reads one line through `read-minibuffer`
/// (simple.el's, defined here as GNU defines it).
#[test]
fn read_from_t_takes_a_line_as_gnu() {
    let define = "(defun read-minibuffer (prompt &optional initial) (read-from-minibuffer prompt initial nil t))";
    let (value, prompts) = batch(b"(1 2)\n", &format!("(progn {define} (read))"));
    assert_eq!((value.as_str(), prompts.as_str()), ("(1 2)", "Lisp expression: "));
    let (value, prompts) = batch(b"77\n", &format!("(progn {define} (read 'read-char))"));
    assert_eq!((value.as_str(), prompts.as_str()), ("77", "Lisp expression: "));
    let (value, _) = batch(b"foo\n", &format!("(progn {define} (symbol-with-pos-p (read-positioning-symbols)))"));
    assert_eq!(value, "nil");
    let (value, _) = batch(b"(+ 1 2) junk\n", &format!("(progn {define} (condition-case e (read) (error e)))"));
    assert_eq!(value, "(invalid-read-syntax \"Trailing garbage following expression\")");
}

/// A VM with no batch input attached (a worker, an isolate, a live session)
/// never reads the process's stdin: a prompt ends at once.
#[test]
fn an_unattached_vm_reads_nothing() {
    let mut vm = Vm::new();
    assert_eq!(eval_signal(&mut vm, "(condition-case e (read-string \"p:\") (error e))", "VM-ERROR"),
               "(end-of-file \"Error reading from stdin\")");
    assert_eq!(eval_signal(&mut vm, "(condition-case e (read) (error e))", "VM-ERROR"),
               "(error \"Reader interactive stdin is not wired\")");
}
