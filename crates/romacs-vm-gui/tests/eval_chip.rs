//! Evaluation results as a chip after the evaluated sexp
//! (lisp/romacs/ui/romacs-eval-chip.el) on the real --loadup chain with a window
//! system: each evaluation command's printed value or error shows once, in
//! the chip, never also as a toast; the echo area's message and *Messages*
//! stay GNU's; the next command that moves point or edits hides it; and
//! toasts follow the echo area, fading when the next command clears it.
#[path = "support/evaluator.rs"]
mod evaluator;
#[path = "support/window.rs"]
mod window;

use evaluator::on_evaluator;
use window::Window;
use romacs_vm::{CommandEvent, HostEvent, HostFrame, HostInput, Vm};
use std::collections::VecDeque;

struct Keys(VecDeque<HostEvent>);
impl HostInput for Keys {
    fn input_pending(&mut self) -> bool { false }
    fn redisplay(&mut self, _: HostFrame) -> Result<Vec<romacs_vm::WindowEnd>, String> { Ok(vec![]) }
    fn next_event(&mut self, _: Option<std::time::Duration>) -> Result<HostEvent, String> {
        self.0.pop_front().ok_or_else(|| "eval chip host script exhausted".into())
    }
}

/// Attach a keyboard that types TEXT.
fn attach(vm: &mut Vm, text: &str) {
    let keys = text.chars().map(|c| HostEvent::Key(CommandEvent::Character(c as i64))).collect();
    vm.set_host_input(Some(Box::new(Keys(keys))));
}

const META: i64 = 1 << 27;
const CTRL_META_X: i64 = META | 0x18;

/// What shows after a command: the chip's text and face (nil when hidden),
/// the toasts' texts, and the echo area's message.
const STATE: &str = "(list (and (frame-visible-p (romacs-layer--frame (romacs-eval-chip--buffer)))
                         (with-current-buffer (romacs-eval-chip--buffer)
                           (list (buffer-substring-no-properties (point-min) (point-max)) (get-text-property (point-min) 'face))))
                    (mapcar (lambda (toast) (nth 1 toast)) romacs-layer--toasts)
                    (and (current-message) (substring-no-properties (current-message))))";

fn evaluate_last_sexp(window: &mut Window) {
    window.record("(list romacs-complete-mode romacs-eval-chip-mode
            (eval (car (get 'romacs-eval-chip-mode 'standard-value)) t))");
    window.eval("(progn (switch-to-buffer (get-buffer-create \"chip.el\")) (emacs-lisp-mode)
            (insert \"(+ 1 2)\") (local-set-key (kbd \"C-c p\") 'pp-eval-last-sexp))");
    // C-x C-e: the value as GNU prints it, in the chip, after the sexp; no
    // toast; the echo area's message and *Messages* are GNU's.
    window.keys(&[24, 5]);
    window.record(STATE);
    window.record("(let* ((f (romacs-layer--frame (romacs-eval-chip--buffer)))
                 (xy (posn-x-y (posn-at-point (point))))
                 (edges (window-edges nil t nil t)))
            (list (> (car (frame-position f)) (+ (nth 0 edges) (car xy)))
                  (with-current-buffer \"*Messages*\" (save-excursion (goto-char (point-max)) (forward-line -1)
                    (buffer-substring-no-properties (point) (line-end-position))))))");
    // A command that moves point hides it, and clears the echo area.
    window.keys(&[2]);
    window.record(STATE);
    // An error: a tinted chip, the command loop's report claimed. (With
    // GNU's `eval-expression-debug-on-error' t the debugger takes it
    // first, as in GNU.)
    window.eval("(progn (setq eval-expression-debug-on-error nil) (goto-char (point-max)) (insert \"\n(car 1)\"))");
    window.keys(&[24, 5]);
    window.record(STATE);
    // An edit hides it.
    window.keys(&[' ' as i64]);
    window.record(STATE);
    // C-u C-x C-e inserts the value: no chip.
    window.eval("(progn (goto-char (point-max)) (insert \"\n(* 2 3)\"))");
    window.keys(&[21, 24, 5]);
    window.record(&format!("(list (buffer-substring-no-properties (line-beginning-position) (point)) {STATE})"));
    // M-- C-x C-e prints, as GNU reads the argument.
    window.eval("(progn (goto-char (point-max)) (insert \"\n(* 3 3)\"))");
    window.keys(&[META | '-' as i64, 24, 5]);
    window.record(STATE);
    window.keys(&[2]);
}

fn anchor_and_message(window: &mut Window) {
    // A raw byte in an error (its escape in the buffer, so the window
    // holds no raw byte): the chip claims the echo area's printable form.
    window.eval("(progn (goto-char (point-max)) (insert \"\n(error \\\"raw \\\\377\\\")\"))");
    window.keys(&[24, 5]);
    window.record("(list (and (frame-visible-p (romacs-layer--frame (romacs-eval-chip--buffer))) t) (length romacs-layer--toasts))");
    window.keys(&[2]);
    // An evaluation that inserts before its sexp: the chip follows the sexp.
    window.eval("(progn (goto-char (point-max)) (insert \"\n(progn (save-excursion (goto-char (point-min)) (insert \\\";; moved\\n\\\")) 5)\"))");
    window.keys(&[24, 5]);
    window.record("(let* ((f (romacs-layer--frame (romacs-eval-chip--buffer)))
                 (xy (posn-x-y (posn-at-point (point)))) (edges (window-edges nil t nil t)))
            (list (and (frame-visible-p f) t)
                  (= (+ (cdr (frame-position f)) (frame-parameter f 'child-frame-border-width)) (+ (nth 1 edges) (cdr xy)))))");
    window.keys(&[2]);
    // A message during the evaluation is its own toast; the value is the chip.
    window.eval("(progn (goto-char (point-max)) (insert \"\n(progn (message \\\"working\\\") (sit-for 0) 42)\"))");
    window.keys(&[24, 5]);
    window.record(STATE);
    window.keys(&[2]);
    // C-M-x: the defun's value after the defun.
    window.eval("(progn (goto-char (point-max)) (insert \"\n(defun chip-probe () 1)\") (beginning-of-defun))");
    window.keys(&[CTRL_META_X]);
    window.record(STATE);
    window.keys(&[6]);
    // M-:, the value after point in the selected window.
    attach(&mut window.vm, "(* 6 7)\r");
    window.keys(&[META | ':' as i64]);
    window.record(STATE);
    window.keys(&[2]);
}

fn pretty_print(window: &mut Window) {
    // pp: a short value in the chip; a long one in its buffer, no chip.
    window.eval("(progn (goto-char (point-max)) (insert \"\n'(1 2)\"))");
    window.keys(&[3, 'p' as i64]);
    window.record(STATE);
    window.keys(&[2]);
    window.eval("(progn (goto-char (point-max)) (insert \"\n(number-sequence 1 400)\"))");
    window.keys(&[3, 'p' as i64]);
    window.record("(list (car (list (and (frame-visible-p (romacs-layer--frame (romacs-eval-chip--buffer))) t)))
            (and (get-buffer-window \"*Pp Eval Output*\") t))");
    window.eval("(progn (delete-other-windows) (switch-to-buffer \"chip.el\"))");
    // pp: an inner buffer display in the form does not decide; the last does.
    window.eval("(progn (goto-char (point-max)) (insert \"\n(progn (pp-display-expression (number-sequence 1 400) \\\"*inner*\\\") 42)\"))");
    window.keys(&[3, 'p' as i64]);
    window.record(STATE);
    window.eval("(progn (delete-other-windows) (switch-to-buffer \"chip.el\"))");
    window.keys(&[2]);
    // pp's buffer branch whose `temp-buffer-show-hook' leaves a message: no chip.
    window.eval("(progn (add-hook 'temp-buffer-show-hook (lambda () (message \"q to quit\")))
            (goto-char (point-max)) (insert \"\n(number-sequence 1 400)\"))");
    window.keys(&[3, 'p' as i64]);
    window.record("(list (and (frame-visible-p (romacs-layer--frame (romacs-eval-chip--buffer))) t)
            (mapcar (lambda (toast) (nth 1 toast)) romacs-layer--toasts))");
    window.eval("(progn (setq temp-buffer-show-hook nil) (delete-other-windows) (switch-to-buffer \"chip.el\"))");
}

fn instrument_and_truncate(window: &mut Window) {
    // With `edebug-all-defs' a prefix evaluates without instrumenting: a chip.
    window.eval("(progn (require 'edebug) (setq edebug-all-defs t) (goto-char (point-max)) (insert \"\n(defun chip-edebug () 2)\") (beginning-of-defun))");
    window.keys(&[21, CTRL_META_X]);
    window.record(STATE);
    window.keys(&[6]);
    // Without a prefix it instruments: \"Edebug: NAME\" is a toast.
    window.eval("(beginning-of-defun)");
    window.keys(&[CTRL_META_X]);
    window.record(STATE);
    window.eval("(setq edebug-all-defs nil)");
    window.keys(&[6]);
    // A long value is cut to the chip's width.
    window.eval("(progn (goto-char (point-max)) (insert \"\n(make-string 200 ?x)\"))");
    window.keys(&[24, 5]);
    window.record("(with-current-buffer (romacs-eval-chip--buffer) (list (string-width (buffer-string)) (string-suffix-p \"…\" (buffer-string))))");
    window.keys(&[2]);
}

fn echo_claims(window: &mut Window) {
    // The claim is the chip's own text, once: another message (a timer's,
    // one synced during the evaluation) is a toast, and the value's
    // display after it is still claimed; a second display is a toast.
    window.record("(let ((romacs-layer-toast-max 3))
            (romacs-eval-chip--show \"7\" (cons (selected-window) (copy-marker (point))) nil)
            (romacs-eval-chip--arm \"7\" 'value)
            (dolist (m '(\"other\" \"7\" \"7\")) (romacs-complete--message m))
            (prog1 (mapcar (lambda (toast) (nth 1 toast)) romacs-layer--toasts) (romacs-complete--message nil) (romacs-eval-chip-hide)))");
    // A nested command selected another window while the evaluation ran.
    // The outer post-command hook hides the chip before it can claim the echo.
    window.record("(let* ((a (selected-window)) (b (split-window-right)))
            (unwind-protect
                (progn (romacs-eval-chip--show \"finished\" (cons a (copy-marker (point))) nil)
                       (romacs-eval-chip--arm \"finished\" 'value)
                       (select-window b)
                       (romacs-eval-chip--watch)
                       (romacs-complete--message \"finished\")
                       (mapcar (lambda (toast) (nth 1 toast)) romacs-layer--toasts))
              (delete-window b) (select-window a) (romacs-complete--message nil)))");
}

fn command_errors(window: &mut Window) {
    // The error reaches `command-error-function' and *Messages* as without
    // the chip: the same data, context and signalling function.
    window.eval("(progn (defvar chip-errors nil)
            (let ((orig command-error-function))
              (setq command-error-function (lambda (data context signal) (push (list data context signal) chip-errors)
                                             (funcall orig data context signal))))
            (goto-char (point-max)) (insert \"\n(car 2)\"))");
    window.keys(&[24, 5]);
    window.eval("(romacs-eval-chip-mode -1)");
    window.keys(&[24, 5]);
    window.eval("(romacs-eval-chip-mode 1)");
    window.record("(list (length chip-errors) (equal (nth 0 chip-errors) (nth 1 chip-errors))
            (with-current-buffer \"*Messages*\" (save-excursion (goto-char (point-max)) (forward-line -1)
              (buffer-substring-no-properties (point) (line-end-position)))))");
    // A report suppressed: no chip, no toast, and the next command
    // releases the pending claim.
    window.eval("(setq chip-saved-cef command-error-function command-error-function #'ignore)");
    window.keys(&[24, 5]);
    window.record(&format!("(list {STATE} (and romacs-eval-chip--claim (nth 2 romacs-eval-chip--claim)))"));
    window.keys(&[2]);
    window.record("(prog1 (list (romacs-eval-chip--live-claim) nil) (setq command-error-function chip-saved-cef))");
    window.keys(&[6]);
    // An error an outer handler catches: GNU reports nothing; neither
    // does the chip, and the debugger is not entered.
    window.eval("(progn (defvar chip-debugged nil)
            (defun chip-caught () (interactive)
              (let ((debug-on-error t) (debugger (lambda (&rest _) (setq chip-debugged t))))
                (condition-case nil (eval-last-sexp nil) (error 'caught))))
            (local-set-key (kbd \"C-c c\") 'chip-caught))");
    window.keys(&[3, 'c' as i64]);
    window.record(&format!("(list {STATE} chip-debugged)"));
    window.keys(&[2]);
}

fn scroll_and_minibuffer(window: &mut Window) {
    // A scroll hides the chip; its timer is the fallback.
    window.eval("(progn (goto-char (point-max)) (insert \"\n(+ 4 4)\")
            (local-set-key (kbd \"C-c w\") (lambda () (interactive) (set-window-start nil 2))))");
    window.keys(&[24, 5]);
    window.record("(let ((timer (nth 5 romacs-eval-chip--shown))) (list (timerp timer) (timer--function timer)))");
    window.keys(&[3, 'w' as i64]);
    window.record(STATE);
    window.eval("(set-window-start nil 1)");
    // A minibuffer read inside the evaluation: the value's chip once it returns.
    window.eval("(progn (goto-char (point-max)) (insert \"\n(read-string \\\"Say: \\\")\"))");
    attach(&mut window.vm, "hi\r");
    window.keys(&[24, 5]);
    window.record(STATE);
    window.keys(&[2]);
}

fn layer_and_toast_lifetime(window: &mut Window) {
    // A layer shown, then asked for a position not shown, hides.
    window.record("(let ((b (get-buffer-create \" chip-layer\")))
            (with-current-buffer b (insert \"layer\"))
            (romacs-layer-show b :position 'center)
            (prog1 (list (frame-visible-p (romacs-layer--frame-of b))
                         (progn (set-window-start nil (save-excursion (goto-char (point-min)) (forward-line 1) (point)))
                                (romacs-layer-show b :position (list 'at (selected-window) (point-min))))
                         (frame-visible-p (romacs-layer--frame-of b)))
              (set-window-start nil (point-min)) (kill-buffer b)))");
    // Toasts follow the echo area: the next command clears them.
    window.eval("(defun chip-say () (interactive) (message \"hello\"))");
    window.eval("(local-set-key (kbd \"C-c s\") 'chip-say)");
    window.keys(&[3, 's' as i64]);
    window.record(STATE);
    window.keys(&[6]);
    window.record(STATE);
}

#[test]
fn eval_results_show_once_in_a_chip_after_the_sexp() {
    let report = on_evaluator(|| {
        Window::exercise("eval-chip", &[
            evaluate_last_sexp,
            anchor_and_message,
            pretty_print,
            instrument_and_truncate,
            echo_claims,
            command_errors,
            scroll_and_minibuffer,
            layer_and_toast_lifetime,
        ])
    });
    for line in &report { println!("{line}"); }
    assert_eq!(report, [
        "(t t t)",
        "((\"⇒ 3 (#o3, #x3, ?\\\\C-c)\" romacs-eval-chip) nil \"3 (#o3, #x3, ?\\\\C-c)\")",
        "(t \"3 (#o3, #x3, ?\\\\C-c)\")",
        "(nil nil nil)",
        "((\"⇒ Wrong type argument: listp, 1\" romacs-eval-chip-error) nil \"Wrong type argument: listp, 1\")",
        "(nil nil nil)",
        "(\"(* 2 3)6\" (nil nil nil))",
        "((\"⇒ 9 (#o11, #x9, ?\\\\C-i)\" romacs-eval-chip) nil \"9 (#o11, #x9, ?\\\\C-i)\")",
        "(t 0)",
        "(t t)",
        "((\"⇒ 42 (#o52, #x2a, ?*)\" romacs-eval-chip) nil \"42 (#o52, #x2a, ?*)\")",
        "((\"⇒ chip-probe\" romacs-eval-chip) nil \"chip-probe\")",
        "((\"⇒ 42 (#o52, #x2a, ?*)\" romacs-eval-chip) nil \"42 (#o52, #x2a, ?*)\")",
        "((\"⇒ (1 2)\" romacs-eval-chip) nil \"(1 2)\")",
        "(nil t)",
        "((\"⇒ 42\" romacs-eval-chip) nil \"42\")",
        "(nil (\"q to quit\"))",
        "((\"⇒ chip-edebug\" romacs-eval-chip) nil \"chip-edebug\")",
        "(nil (\"Edebug: chip-edebug\") \"Edebug: chip-edebug\")",
        "(62 t)",
        "(\"7\" \"other\")",
        "(\"finished\")",
        "(2 t \"eval: Wrong type argument: listp, 2 [2 times]\")",
        "((nil nil nil) error)",
        "(nil nil)",
        "((nil nil nil) nil)",
        "(t romacs-eval-chip-hide)",
        "(nil nil nil)",
        "((\"⇒ \\\"hi\\\"\" romacs-eval-chip) nil \"\\\"hi\\\"\")",
        "(t nil nil)",
        "(nil (\"hello\") \"hello\")",
        "(nil nil nil)",
    ]);
}
