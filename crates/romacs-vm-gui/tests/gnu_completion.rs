//! GNU's minibuffer completion in the `--loadup` GUI, through the GUI's
//! keyboard (`romacs_vm::HostInput`) on the real chain: Romacs's completion
//! defaults are the options' standard values (with no window system,
//! fido-vertical, not `romacs-complete-mode'); M-x, C-x C-f and C-x b read
//! with GNU's `execute-extended-command`, `read-file-name` and `read-buffer`;
//! icomplete shows the candidates in the mini-window as an overlay string,
//! the mini-window grows to hold them and shrinks back when the minibuffer
//! exits; GNU's `find-file-noselect' visits. The GUI delivers Return as C-j
//! (ledger/divergences VM2-HOSTIN1).
#[path = "support/output.rs"]
mod output;
use output::printed;
#[path = "support/evaluator.rs"]
mod evaluator;
use evaluator::on_evaluator;
use romacs_vm_gui::{command, fonts, presentation, startup};
use romacs_vm::{CommandEvent, HostEvent, HostFrame, HostInput, Vm};
use std::{cell::RefCell, collections::VecDeque, rc::Rc};
#[path = "support/home.rs"]
mod home;

const LINE: u32 = 20;

/// Each prompt redisplay's mini-window: its text and height.
type Frames = Rc<RefCell<Vec<(String, u32)>>>;

struct Keys {
    pending: VecDeque<HostEvent>,
    frames: Frames,
    /// Keys read so far, and after how many the rest count as typed ahead.
    read: usize,
    ahead_after: usize,
}
impl HostInput for Keys {
    fn input_pending(&mut self) -> bool {
        self.read > self.ahead_after && !self.pending.is_empty()
    }
    fn redisplay(&mut self, frame: HostFrame) -> Result<Vec<romacs_vm::WindowEnd>, String> {
        let mini = &frame.frame.windows.last().unwrap().snapshot;
        self.frames.borrow_mut().push((mini.text.utf8.clone(), mini.height));
        Ok(vec![])
    }
    fn next_event(&mut self, _: Option<std::time::Duration>) -> Result<HostEvent, String> {
        self.read += 1;
        match self.pending.pop_front() {
            Some(key) => Ok(key),
            // A typed-ahead script quits whatever still reads, so a wrong
            // command fails the test instead of waiting forever.
            None if self.ahead_after != usize::MAX => Ok(HostEvent::Key(CommandEvent::Character(7))),
            None => Err("completion host script exhausted".into()),
        }
    }
}

/// Attach a keyboard that types TEXT, Return as the GUI sends it (C-j).
fn attach(vm: &mut Vm, text: &str) -> Frames {
    attach_typing_ahead(vm, text, usize::MAX)
}

/// `attach`, the keys after the first AFTER pending while each is read,
/// as when typing outruns the commands.
fn attach_typing_ahead(vm: &mut Vm, text: &str, after: usize) -> Frames {
    let frames = Frames::default();
    let keys = text.chars().map(|c| HostEvent::Key(CommandEvent::Character(c as i64))).collect();
    vm.set_host_input(Some(Box::new(Keys { pending: keys, frames: frames.clone(), read: 0, ahead_after: after })));
    frames
}

fn quoted(text: &str) -> String {
    serde_json::to_string(text).unwrap()
}

/// Run the command of KEYS as the GUI's outer loop does.
fn keys(vm: &mut Vm, codes: &[i64]) -> Option<romacs_vm::CommandOutcome> {
    let (mut commands, mut presentation) = (command::Commands::default(), presentation::Presentation::default());
    let mut outcome = None;
    for &code in codes {
        outcome = presentation.command(vm, &mut commands, CommandEvent::Character(code)).unwrap();
    }
    outcome
}

/// The tallest mini-window a prompt showed, and the texts it showed.
fn shown(frames: &Frames) -> (u32, Vec<String>) {
    let frames = frames.borrow();
    (frames.iter().map(|f| f.1).max().unwrap_or(0), frames.iter().map(|f| f.0.clone()).collect())
}

fn mini_height(vm: &mut Vm) -> u32 {
    vm.frame_snapshot(1280, 800).unwrap().windows.last().unwrap().snapshot.height
}

#[test]
fn gnu_completion_reads_commands_files_and_buffers_through_icomplete() {
    let root = std::env::temp_dir().join(format!("romacs-gnu-completion-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("work/sub")).unwrap();
    std::fs::write(root.join("work/sub/notes.txt"), "notes\n").unwrap();
    for dir in ["a", "b"] {
        std::fs::create_dir_all(root.join("work/uq").join(dir)).unwrap();
        std::fs::write(root.join("work/uq").join(dir).join("notes.org"), "* note\n").unwrap();
    }
    std::fs::write(root.join("work/uq/raw.txt"), "raw\n").unwrap();
    for name in ["zq-a-b.txt", "xzqab.txt", "zqab.txt"] {
        std::fs::write(root.join("work").join(name), "zq\n").unwrap();
    }
    let work = format!("{}/", root.join("work").display());
    let report = on_evaluator(move || {
        let mut vm = Vm::new();
        vm.set_frame_geometry(1280, 800, LINE, 10).unwrap();
        home::private_home(&mut vm, "gnu-completion");
        startup::initialize_loadup(&mut vm, startup::Launch::Loadup, None).unwrap();
        let mut report = vec![];
        // Romacs's defaults are standard values, set through their :set.
        report.push(printed(&mut vm, "(list completion-styles completion-ignore-case completions-format completions-sort
            completion-category-overrides completion-category-defaults icomplete-compute-delay
            (equal (eval (car (get 'completions-sort 'standard-value)) t) completions-sort)
            fido-vertical-mode fido-mode icomplete-mode (eval (car (get 'fido-vertical-mode 'standard-value)) t)
            (lookup-key icomplete-fido-mode-map (kbd \"TAB\")) resize-mini-windows)"));
        // The styles are standard values, which Custom returns to.
        report.push(printed(&mut vm, "(let ((completion-styles nil)) (custom-reevaluate-setting 'completion-styles) completion-styles)"));
        // Fido completes with fzf: its first candidate is fzf's best.
        vm.eval_source("(progn (dolist (c '(xzqab zq-alpha-beta zqab-x)) (defalias c (lambda () (interactive) (setq fzf-probe-ran c))))
            (add-hook 'minibuffer-setup-hook (lambda () (add-hook 'post-command-hook
              (lambda () (setq fzf-probe (list (completion--styles (completion--field-metadata (minibuffer-prompt-end))) (let ((l (completion-all-sorted-completions))) (list (nth 0 l) (nth 1 l) (nth 2 l))))))
              90 t))))").unwrap();
        attach(&mut vm, "zqab\n");
        let outcome = keys(&mut vm, &[(1 << 27) | 'x' as i64]);
        report.push(format!("{:?}", outcome.and_then(|o| o.signal).map(|s| s.condition)));
        report.push(printed(&mut vm, "(prin1-to-string (list fzf-probe-ran fzf-probe))"));

        // M-x: the vertical list, TAB takes the selected command, Return runs it.
        vm.eval_source("(defun gc-probe-command () (interactive) (setq gc-probe-ran 'ran))").unwrap();
        let frames = attach(&mut vm, "gc-probe\t\n");
        let outcome = keys(&mut vm, &[(1 << 27) | 'x' as i64]);
        let (tallest, texts) = shown(&frames);
        report.push(format!("{:?}", outcome.and_then(|o| o.signal).map(|s| s.condition)));
        report.push(printed(&mut vm, "(list (bound-and-true-p gc-probe-ran) (car extended-command-history))"));
        report.push(format!("{} {}", tallest > LINE, mini_height(&mut vm) == LINE));
        report.push(texts.iter().any(|t| t.contains("M-x gc-probe \ngc-probe-command")).to_string());
        report.push(texts.iter().any(|t| t.contains("M-x gc-probe-command \n")).to_string());

        // C-x C-f: completion of sub/n to sub/notes.txt, then visit.
        vm.eval_source(&format!("(setq default-directory {})", quoted(&work))).unwrap();
        let frames = attach(&mut vm, "sub/n\t\n");
        let outcome = keys(&mut vm, &[24, 6]);
        let (tallest, texts) = shown(&frames);
        report.push(format!("{:?}", outcome.and_then(|o| o.signal).map(|s| s.condition)));
        report.push(printed(&mut vm, &format!("(list (file-relative-name buffer-file-name {}) (buffer-string))", quoted(&work))));
        report.push(format!("{} {}", tallest > LINE, mini_height(&mut vm) == LINE));
        report.push(texts.iter().any(|t| t.contains(&format!("Find file: {work}sub/n \nnotes.txt"))).to_string());
        // GNU's files.el visits: uniquify names, a visited file is found
        // again, and closing the window asks before losing an edit to it,
        // a literal visit's too.
        report.push(printed(&mut vm, &format!("(let* ((default-directory {}) (a (find-file-noselect \"uq/a/notes.org\")) (b (find-file-noselect \"uq/b/notes.org\")))
            (list (buffer-name a) (buffer-name b) (eq a (find-file-noselect \"uq/b/../a/notes.org\"))
                  (mapcar (lambda (buffer)
                            (with-current-buffer buffer (insert \"edit\"))
                            (setq romacs-gui-quit-requested nil)
                            (with-current-buffer \"*scratch*\" (romacs-gui-quit))
                            (prog1 (list romacs-gui-quit-requested (car romacs-gui-pending))
                              (romacs-gui-answer-no)
                              (with-current-buffer buffer (set-buffer-modified-p nil))))
                          (list a (find-file-noselect \"uq/raw.txt\" nil t)))))", quoted(&work))));

        // C-x C-f: an fzf-only query, an exact term, visits fzf's best match.
        vm.eval_source(&format!("(setq default-directory {})", quoted(&work))).unwrap();
        attach(&mut vm, "'qab\n");
        let outcome = keys(&mut vm, &[24, 6]);
        report.push(format!("{:?}", outcome.and_then(|o| o.signal).map(|s| s.condition)));
        report.push(printed(&mut vm, "(list (buffer-name) (car fzf-probe))"));

        // C-x b: the default in the prompt, completion over the buffers.
        vm.eval_source("(get-buffer-create \"alpha-kt-buffer\")").unwrap();
        let frames = attach(&mut vm, "alpha-kt\t\n");
        let outcome = keys(&mut vm, &[24, 98]);
        let (_, texts) = shown(&frames);
        report.push(format!("{:?}", outcome.and_then(|o| o.signal).map(|s| s.condition)));
        report.push(printed(&mut vm, "(list (buffer-name (window-buffer (selected-window))) (car buffer-name-history))"));
        report.push(texts.iter().any(|t| t.contains("Switch to buffer (default ") && t.contains("alpha-kt-buffer")).to_string());
        report
    });
    let _ = std::fs::remove_dir_all(&root);
    assert_eq!(report, [
        "((fzf) t one-column historical nil nil 0.15 t t t t t icomplete-force-complete grow-only)",
        "(fzf)",
        "None", r#""(zqab-x ((fzf) (\"zqab-x\" \"zq-alpha-beta\" \"xzqab\")))""#,
        "None", "(ran \"gc-probe-command\")", "true true", "true", "true",
        "None", r#"("sub/notes.txt" "notes\n")"#, "true true", "true",
        r#"("notes.org<a>" "notes.org<b>" t ((nil quit) (nil quit)))"#,
        "None", "(\"zqab.txt\" (fzf))",
        "None", "(\"alpha-kt-buffer\" \"alpha-kt-buffer\")", "true",
    ]);
}

fn panel_positions(vm: &mut Vm, report: &mut Vec<String>) {
    // The panel floats centred on the frame, glass: rounded, lit, padded,
    // its own background.
    report.push(printed(vm, "(let ((f romacs-complete--layer))
            (list romacs-complete-position (frame-parameter f 'romacs-layer-radius) (frame-parameter f 'romacs-layer-shadow)
                  (frame-parameter f 'romacs-layer-face) (frame-parameter f 'child-frame-border-width)
                  (stringp (frame-parameter f 'background-color))
                  (pcase-let ((`(,l ,_ ,w ,_) (romacs-complete--placement f 3)))
                    (= (+ l (frame-parameter f 'child-frame-border-width) (/ w 2)) (/ (frame-native-width) 2)))))"));
    // Each position moves the same panel, glass, centred and as wide,
    // and nothing else: `bottom' ends a line above the mode line of the
    // window the minibuffer was entered from, at the panel's tallest.
    report.push(printed(vm, "(let ((f romacs-complete--layer))
            (cl-letf (((symbol-function 'minibuffer-selected-window) #'selected-window))
              (list (romacs-complete--mode-line-top (frame-parent f))
                    (mapcar (lambda (position)
                              (let ((romacs-complete-position position))
                                (romacs-complete--frame)
                                (cons position (append (romacs-complete--placement f 3)
                                                       (list (frame-parameter f 'romacs-layer-radius))))))
                            '(top center bottom)))))"));
    // At `bottom' over a short selected window the panel shows only
    // the rows that fit above its mode line.
    report.push(printed(vm, "(let ((f romacs-complete--layer) (romacs-complete-position 'bottom))
            (cl-letf (((symbol-function 'minibuffer-selected-window) #'selected-window))
              (split-window nil 10)
              (prog1 (list (romacs-complete--mode-line-top (frame-parent f)) (romacs-complete--rows)
                           (cadr (romacs-complete--placement f (romacs-complete--rows))))
                (delete-other-windows))))"));
}

fn wrapping_prompt(vm: &mut Vm, report: &mut Vec<String>) {
    // A prompt that wraps, at `bottom' over a short selected window:
    // the rows, the panel and paging all fit the room above its mode
    // line once the prompt wrapped. The minibuffer wraps at words
    // (VM2-WRAP-WORDS), so the 70 p's move past the count's spaces to
    // rows of their own: three rows, five candidates.
    vm.eval_source("(defun rc-pick () (interactive)
            (minibuffer-with-setup-hook
                (lambda () (add-hook 'post-command-hook
                             (lambda () (let ((f romacs-complete--layer))
                                          (push (list (romacs-complete--rows) romacs-complete--index (window-pixel-height (minibuffer-window))
                                                      (+ (cdr (frame-position f)) (frame-pixel-height f))
                                                      (romacs-complete--mode-line-top (frame-parent f)))
                                                rc-pick-seen)))
                             90 t))
              (setq rc-pick-result (completing-read (make-string 70 ?p) (mapcar (lambda (i) (format \"cand-%02d\" i)) (number-sequence 1 30))))))
            (setq romacs-complete-position 'bottom rc-pick-seen nil) (split-window nil 10)").unwrap();
    attach(vm, "rc-pick\n\u{16}\n");
    keys(vm, &[(1 << 27) | 'x' as i64]);
    report.push(printed(vm, "(prog1 (list rc-pick-result (car rc-pick-seen) (length rc-pick-seen)
                                                  (seq-every-p (lambda (r) (<= (nth 3 r) (- (nth 4 r) 20))) rc-pick-seen))
                                          (delete-other-windows) (setq romacs-complete-position 'top))"));
}

fn toast_stack(vm: &mut Vm, report: &mut Vec<String>) {
    // Messages stack as toasts, newest on top, at most
    // `romacs-layer-toast-max' (here three); the same message again
    // extends the newest. In the frame's top-right corner with
    // `romacs-layer-toast-position' `frame' (the selected window's
    // corner, the default, is tests/menus.rs's).
    report.push(printed(vm, "(let ((romacs-layer-toast-position 'frame) (romacs-layer-toast-max 3)) (dolist (m '(\"one\" \"two\" \"three\" \"four\" \"four\")) (romacs-layer-toast m))
            (list (mapcar (lambda (toast) (nth 1 toast)) romacs-layer--toasts)
                  (let ((tops (mapcar (lambda (toast) (cdr (frame-position (romacs-layer--frame (car toast))))) romacs-layer--toasts)))
                    (equal tops (sort (copy-sequence tops) #'<)))
                  (let ((f (romacs-layer--frame (caar romacs-layer--toasts))))
                    (= (+ (car (frame-position f)) (frame-pixel-width f) 12 (frame-internal-border-width)) (frame-native-width)))
                  (current-message)))"));
}

fn toast_replacement(vm: &mut Vm, report: &mut Vec<String>) {
    // One toast at a time by default: a new message replaces the shown
    // one in its own layer. `Quit' never shows; a command's error and an
    // undefined key's message glow as errors; a long message is at most
    // 420 px wide and two rows, its file names abbreviated.
    report.push(printed(vm, "(progn (romacs-layer-toast-clear)
          (let (r)
            (romacs-layer-toast \"first\")
            (let ((buffer (caar romacs-layer--toasts)))
              (romacs-layer-toast \"second\")
              (push (list (length romacs-layer--toasts) (eq buffer (caar romacs-layer--toasts)) (nth 1 (car romacs-layer--toasts))) r))
            (romacs-layer-toast-clear)
            (romacs-complete--message \"Quit\") (push romacs-layer--toasts r)
            (let ((glow (lambda () (frame-parameter (romacs-layer--frame (caar romacs-layer--toasts)) 'romacs-layer-glow-face))))
              (romacs-layer--note-command-error '(buffer-read-only))
              (romacs-complete--message \"Buffer is read-only: #<buffer x>\") (push (funcall glow) r)
              (cl-letf (((symbol-function 'ding) #'ignore) ((symbol-function 'this-single-command-keys) (lambda () [f9])))
                (undefined))
              (romacs-complete--message (current-message)) (push (funcall glow) r)
              (romacs-layer--note-command-error '(quit))
              (romacs-complete--message \"Saved\") (push (funcall glow) r))
            (romacs-complete--message (concat \"Wrote \" (expand-file-name \"Projects/rust/romacs/lisp/session/romacs-defaults.el\" \"~\") \" \" (make-string 120 ?x)))
            (let* ((f (romacs-layer--frame (caar romacs-layer--toasts))) (text (nth 1 (car romacs-layer--toasts))))
              ;; Its outer width, the glass padding included.
              (push (list (<= (frame-pixel-width f) 420)
                          (<= (frame-text-height f) (* 2 (frame-char-height f)))
                          (and (string-match-p \"\\\\`Wrote\\n~/…/[a-z/]*romacs-defaults\\\\.el …\\\\'\" text) t) (string-suffix-p \"…\" text))
                    r))
            (romacs-layer-toast-clear)
            ;; The minibuffer's layer over the toasts' corner: the toast
            ;; starts below it.
            (let ((host romacs-complete--layer))
              (make-frame-visible host)
              (set-frame-position host (- (frame-native-width) (frame-pixel-width host) 6) 6)
              (cl-letf (((symbol-function 'romacs--minibuffer-host) (lambda () host)))
                (romacs-layer-toast \"below\"))
              (push (>= (cdr (frame-position (romacs-layer--frame (caar romacs-layer--toasts))))
                        (+ 6 (frame-pixel-height host)))
                    r)
              (make-frame-invisible host))
            (romacs-layer-toast-clear)
            (nreverse r)))"));
}

fn toast_text(vm: &mut Vm, report: &mut Vec<String>) {
    // A toast's text as the window shows it: rows wrapped at words, a
    // file name's directories cut (only that name: a URL's path stays),
    // a long basename kept whole at its end, at most two rows, the last
    // ending in `...' where more follow (pinned GNU 32 batch: the same).
    report.push(printed(vm, "(progn
            (mapcar (lambda (c) (string-to-multibyte (romacs-layer--toast-text (car c) (cadr c))))
                    (list (list (concat \"Wrote \" (expand-file-name \"Projects/rust/romacs/lisp/session/romacs-defaults.el\" \"~\")) 36)
                          (list \"Open /tmp/long-directory/test.el or https://example.org/tmp/long-directory/test.el\" 60)
                          (list (concat \"Wrote /tmp/\" (make-string 60 ?a) \".txt\") 40)
                          (list \"abcdefghijk lmnopqrstuv wxyzabcdefg\" 20)
                          (list \"line one\\nline two\\nline three\" 20)
                          ;; A wide-character basename keeps its end within the row; tabs at
                          ;; their stops; an error's glyph in the same budget as its text.
                          (list (concat \"Wrote /tmp/\" (make-string 40 ?界) \".txt\") 37)
                          (list \"aaaaaaa\\tbbbbbbb\\tccccccc\\tddddddd\\nlast row\" 37)
                          (list (concat \"! \" (make-string 35 ?a) \"\\nsecond\") 37))))"));
    // A toast's tab stops are its own, whatever the caller's `tab-width':
    // the line is 39 columns at the toast's 8, so it wraps and the third
    // row is cut with `...'; the toast buffer renders at 8.
    report.push(printed(vm, "(let ((tab-width 4))
            (list (string-to-multibyte (romacs-layer--toast-text (concat \"a\\t\" (make-string 31 ?b) \"\\nlast row\") 37))
                  (with-current-buffer (romacs-layer--toast-buffer) tab-width)))"));
}

fn completion_faces(vm: &mut Vm, report: &mut Vec<String>) {
    // Only the characters fzf matched carry the match face; a file shows
    // its name, then its directory, muted.
    report.push(printed(vm, "(let* ((completion-styles '(fzf)) (completion-lazy-hilit nil)
                (s (romacs-complete--dim-directory
                    (romacs-complete--accent (copy-sequence (car (completion-all-completions \"band\" '(\"docs/band.rs\") nil 4))))))
                (with (lambda (face) (seq-filter (lambda (i) (memq face (ensure-list (get-text-property i 'face s))))
                                                 (number-sequence 0 (1- (length s)))))))
            (list (string-to-multibyte (substring-no-properties s)) (funcall with 'romacs-complete-match) (funcall with 'romacs-complete-directory)))"));
    // A panel made again is glass again; with glass off a toast is square.
    report.push(printed(vm, "(progn (romacs-complete-mode -1) (romacs-complete-mode 1)
            (list (frame-parameter romacs-complete--layer 'romacs-layer-radius)
                  (let ((romacs-layer-glass nil)) (romacs-layer-toast \"square\")
                    (let ((f (romacs-layer--frame (caar romacs-layer--toasts))))
                      (list (frame-parameter f 'romacs-layer-radius) (frame-parameter f 'child-frame-border-width))))))"));
}

fn panel_width(vm: &mut Vm, report: &mut Vec<String>) {
    // The panel is 42% of the room, at least 60 columns, never wider
    // than the room: a narrow frame or a large font is not clipped.
    report.push(printed(vm, "(mapcar (lambda (room-column) (apply #'romacs-complete--panel-width room-column))
            '((1260 10) (2000 10) (480 10) (1260 30)))"));
    // A prompt with no candidates (read-from-minibuffer's menus) wider
    // than the panel widens it to its widest line, two columns spare,
    // centred, up to the room; with candidates, or a narrower prompt,
    // the panel is as before.
    report.push(printed(vm, "(let ((f romacs-complete--layer))
            (let ((romacs-complete--prompt-width 900))
              (pcase-let ((`(,l ,_ ,w ,_) (romacs-complete--placement f 0))
                          (`(,_ ,_ ,w3 ,_) (romacs-complete--placement f 3)))
                (list w (= (+ l (/ (+ w (* 2 (frame-parameter f 'child-frame-border-width))) 2)) (/ (frame-native-width) 2)) w3
                      (let ((romacs-complete--prompt-width 100000))
                        (= (nth 2 (romacs-complete--placement f 0)) (- (frame-text-width) (* 2 (frame-parameter f 'child-frame-border-width)))))
                      (let ((romacs-complete--prompt-width 100))
                        (nth 2 (romacs-complete--placement f 0)))))))"));
    // The measure reads no further than the room: a 16k-character
    // input's line is the room at once, as is a short one past it.
    report.push(printed(vm, "(with-temp-buffer
            (insert (make-string 16000 ?x))
            (list (romacs-complete--measure-prompt (current-buffer) 10 900)
                  (progn (erase-buffer) (insert \"short\") (romacs-complete--measure-prompt (current-buffer) 10 900))
                  ;; Characters past the room's columns in a small face: the
                  ;; room, not the measure of the first of them.
                  (progn (erase-buffer) (insert (propertize (make-string 160 ?s) 'face '(:height 0.5)))
                         (romacs-complete--measure-prompt (current-buffer) 10 900))
                  ;; Lines each measured: the widest of three, then the rest.
                  (progn (erase-buffer) (insert \"ab\\nabcdef\\nabc\")
                         (romacs-complete--measure-prompt (current-buffer) 10 900))))"));
}

fn narrow_panel(vm: &mut Vm, report: &mut Vec<String>) {
    vm.set_frame_geometry(500, 800, LINE, 10).unwrap();
    report.push(printed(vm, "(let ((f romacs-complete--layer))
            (pcase-let ((`(,l ,_ ,w ,_) (romacs-complete--placement f 3)))
              (list l (+ l w (* 2 (frame-parameter f 'child-frame-border-width))) (frame-text-width))))"));
    // Input that wraps at the panel's width grows it before redisplay:
    // at `bottom' the panel rises by the input's new lines and still
    // ends at least a line above the mode line.
    // (This frame's panel is 48 columns, under `truncate-partial-width-windows'.)
    report.push(printed(vm, "(let ((f romacs-complete--layer) (romacs-complete-position 'bottom)
                  (truncate-partial-width-windows nil))
            (cl-letf (((symbol-function 'minibuffer-selected-window) #'selected-window))
              (with-current-buffer (window-buffer (minibuffer-window)) (insert (make-string 300 ?x)))
              (romacs-complete--show (romacs-complete--candidates-buffer) 3)
              (list (window-pixel-height (minibuffer-window)) (frame-text-height f) (cdr (frame-position f))
                    (<= (+ (cdr (frame-position f)) (frame-pixel-height f)) (- (romacs-complete--mode-line-top (frame-parent f)) 20)))))"));
}

/// On a window system the defaults show the minibuffer in romacs-complete's
/// layer (ledger/divergences VM2-COMPLETE-DEFAULT), and Return takes the
/// candidate of the input typed, even when typing outran the candidate
/// updates after its first key: Return, `romacs-complete-directory-enter`,
/// once exited with a candidate computed for that first key.
#[test]
fn romacs_complete_is_the_default_on_a_window_system_and_return_takes_the_typed_input() {
    let report = on_evaluator(move || {
        let mut vm = Vm::new();
        vm.set_frame_geometry(1280, 800, LINE, 10).unwrap();
        vm.set_display_host(Some(Box::new(fonts::Display::new().unwrap())));
        home::private_home(&mut vm, "complete-default");
        startup::initialize_loadup(&mut vm, startup::Launch::Loadup, None).unwrap();
        let mut report = vec![printed(&mut vm, "(list window-system romacs-complete-mode
            (eval (car (get 'romacs-complete-mode 'standard-value)) t) fido-vertical-mode icomplete-mode
            (frame-live-p (romacs--minibuffer-host)))")];
        vm.eval_source("(defun rc-ahead-target () (interactive) (setq rc-ahead-ran 'ran))").unwrap();
        attach_typing_ahead(&mut vm, "rc-ahead-target\r", 1);
        let outcome = keys(&mut vm, &[(1 << 27) | 'x' as i64]);
        report.push(format!("{:?}", outcome.and_then(|o| o.signal).map(|s| s.condition)));
        report.push(printed(&mut vm, "(list (bound-and-true-p rc-ahead-ran) (car extended-command-history))"));
        panel_positions(&mut vm, &mut report);
        wrapping_prompt(&mut vm, &mut report);
        toast_stack(&mut vm, &mut report);
        toast_replacement(&mut vm, &mut report);
        toast_text(&mut vm, &mut report);
        completion_faces(&mut vm, &mut report);
        panel_width(&mut vm, &mut report);
        narrow_panel(&mut vm, &mut report);
        report
    });
    assert_eq!(report, ["(pgtk t t nil nil pgtk)", "None", r#"(ran "rc-ahead-target")"#,
                        "(top t t romacs-layer-glass 10 t t)",
                        // Layers are placed in the frame's native pixels, outside the
                        // 6-pixel internal border of the pane gap (VM2-PANE-CHROME),
                        // centred on the frame; pane headers own the windows' mode
                        // lines, so `bottom' ends a line above the window's own bottom
                        // (VM2-PANE-HEADER).
                        "(788 ((top 330 93 600 80 t) (center 330 260 600 80 t) (bottom 330 668 600 80 t)))",
                        "(200 7 0)", "(\"cand-06\" (5 5 60 180 200) 2 t)",
                        "((\"four\" \"three\" \"two\") t t nil)",
                        "((1 t \"second\") nil romacs-layer-toast-error romacs-layer-toast-error nil (t t t t) t)",
                        "(\"Wrote ~/…/session/romacs-defaults.el\" \"Open /tmp/long-directory/test.el or\\nhttps://example.org/tmp/long-directory/test.el\" \"Wrote\\n/…/aaaaaaaaaaaa…aaaaaaaaaaaaaaaaaaaa.txt\" \"abcdefghijk\\nlmnopqrstuv …\" \"line one\\nline two …\" \"Wrote\\n/…/界界界界界…界界界界界界界界界.txt\" \"aaaaaaa\\tbbbbbbb\\tccccccc\\tddddddd\\nlast row\" \"! aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\\nsecond\")",
                        "(\"a      \\nbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb …\" 8)",
                        "(\"band.rs  docs/\" (0 1 2 3) (9 10 11 12 13))",
                        // 500 pixels less the fringes and the pane gap's internal
                        // border (VM2-PANE-CHROME), centred on the native 500.
                        "(t (nil 1))", "(600 840 480 1260)", "(920 t 600 t 600)", "(900 50 900 60)", "(14 486 472)", "(140 200 548 t)"]);
}

/// Every chrome colour follows the theme (romacs-chrome.el
/// `romacs-chrome-derived-faces'): a theme's own Romacs face wins (the
/// stock theme's, a theme setting `romacs-pane-focus'), the rest are derived from
/// the faces every theme sets, light or dark, and the display paints the
/// root frame's edge and hairline and a shown glass layer's glow and
/// background from them on the next frame, with no parameter changed.
/// With no theme the built-in palette's accent shows.  `tc-light' and
/// `tc-dark' are themes as third parties write them, with no palette of
/// Romacs's; the ported schemes bring their own chrome.
#[test]
fn chrome_colours_follow_the_theme() {
    let report = on_evaluator(move || {
        let mut vm = Vm::new();
        vm.set_frame_geometry(1280, 800, LINE, 10).unwrap();
        vm.set_display_host(Some(Box::new(fonts::Display::new().unwrap())));
        home::private_home(&mut vm, "chrome-colours");
        startup::initialize_loadup(&mut vm, startup::Launch::Loadup, None).unwrap();
        // The default background; the panel's selected row and matches; then
        // as painted, the root frame's focus edge and hairline, and a toast's
        // glow and glass, the same toast each time (the same text extends
        // the toast shown).
        vm.eval_source("(defun tc-probe ()
            (romacs-layer-toast \"toast\")
            (let ((hex (lambda (face background)
                         (romacs-chrome--hex (if background (face-background face nil t) (face-foreground face nil t))))))
              (format \"%S %S %S %S\" custom-enabled-themes (funcall hex 'default t)
                      (funcall hex 'romacs-complete-current t) (funcall hex 'romacs-complete-match nil))))").unwrap();
        let hex = |c: Option<[u8; 3]>| c.map_or("nil".into(), |[r, g, b]| format!("\"#{r:02x}{g:02x}{b:02x}\""));
        let probe = |vm: &mut Vm| {
            let lisp = vm.eval_source("(tc-probe)").unwrap().display().unwrap();
            let lisp = lisp[1..lisp.len() - 1].replace("\\\"", "\"");
            let frame = vm.frame_snapshot(1280, 800).unwrap();
            let toast = frame.children.iter().rev().find(|c| c.radius > 0).expect("a glass toast");
            format!("{lisp} {} {} {} {}", hex(frame.chrome.focus), hex(frame.chrome.border), hex(toast.glow), hex(Some(toast.background)))
        };
        vm.eval_source(THIRD_PARTY_THEMES).unwrap();
        let mut report = vec![probe(&mut vm)];
        for step in ["(enable-theme 'tc-light)",
                     "(progn (disable-theme 'tc-light) (enable-theme 'tc-dark))",
                     "(progn (deftheme tc-focus) (custom-theme-set-faces 'tc-focus '(romacs-pane-focus ((t :foreground \"#ff0000\")))) (enable-theme 'tc-focus))",
                     "(mapc #'disable-theme custom-enabled-themes)",
                     "(enable-theme 'default)",
                     "(load-theme 'catppuccin-latte t)",
                     "(load-theme 'tokyonight-night t)",
                     "(progn (mapc #'disable-theme custom-enabled-themes) (enable-theme 'default))"] {
            vm.eval_source(step).unwrap();
            report.push(probe(&mut vm));
        }
        // An error toast glows and is outlined in `romacs-layer-toast-error''s
        // foreground, leads with the error glyph, and keeps the toast's text
        // colour; the outline is a graphic of at least 3:1 (WCAG) on both
        // the toast and the frame, in the stock theme and a light one.
        for theme in ["(enable-theme 'default)", "(progn (mapc #'disable-theme custom-enabled-themes) (enable-theme 'tc-light))"] {
            vm.eval_source(theme).unwrap();
            vm.eval_source("(progn (romacs-layer-toast-clear) (romacs-layer-toast \"boom\" 'error))").unwrap();
            let frame = vm.frame_snapshot(1280, 800).unwrap();
            let toast = frame.children.iter().rev().find(|c| c.radius > 0).expect("a glass toast");
            let lisp = vm.eval_source("(let* ((hex (lambda (face bg) (romacs-chrome--hex (if bg (face-background face nil t) (face-foreground face nil t)))))
                     (error (funcall hex 'romacs-layer-toast-error nil)) (toast (funcall hex 'romacs-layer-toast t)) (frame (funcall hex 'default t)))
                (format \"%s %s %s %s\" error (>= (romacs-color-contrast error toast) 3.0) (>= (romacs-color-contrast error frame) 3.0)
                        (let ((text (nth 1 (car romacs-layer--toasts))))
                          (list (= (aref text 0) (aref (romacs-icon 'error) 0)) (get-text-property 2 'face text)))))").unwrap().display().unwrap();
            report.push(format!("{} {} {lisp}", hex(toast.glow), hex(toast.outline)));
        }
        vm.eval_source("(progn (romacs-layer-toast-clear) (mapc #'disable-theme custom-enabled-themes) (enable-theme 'default))").unwrap();
        report
    });
    // Themes, default bg, selected row, match; painted edge, hairline, glow, glass.
    assert_eq!(report, [
        // The stock theme, `default': Rum's look, its own chrome colours.
        r##"(default) "#000000" "#362816" "#d48a20" "#d48a20" "#201e18" "#d48a20" "#11100d""##,
        // A colour scheme replaces the stock theme. Light: the cursor is
        // black, so the accent is the link colour; the hairline 15%, glass 8%
        // and selection 20% toward black.
        r##"(tc-light) "#ffffff" "#cccccc" "#3548cf" "#3548cf" "#d9d9d9" "#3548cf" "#ebebeb""##,
        // Dark: the cursor's butter yellow.
        r##"(tc-dark) "#2e3436" "#54595a" "#fce94f" "#fce94f" "#4b5051" "#fce94f" "#3d4345""##,
        // A theme that sets the focus edge alone changes it alone.
        r##"(tc-focus tc-dark) "#2e3436" "#54595a" "#fce94f" "#ff0000" "#4b5051" "#fce94f" "#3d4345""##,
        // No theme: GNU's stock faces, and the built-in accent.
        r##"nil "#ffffff" "#cccccc" "#d48a20" "#d48a20" "#d9d9d9" "#d48a20" "#ebebeb""##,
        r##"(default) "#000000" "#362816" "#d48a20" "#d48a20" "#201e18" "#d48a20" "#11100d""##,
        // Ported schemes: their own accent on the edge, the selected row
        // their glass tinted toward it, the match text at its floor there,
        // the glass their background lifted.
        r##"(catppuccin-latte) "#eff1f5" "#c8bfe9" "#6f04cf" "#8839ef" "#d5d7df" "#8839ef" "#dddfe3""##,
        r##"(tokyonight-night) "#1a1b26" "#38415a" "#8aaffd" "#7aa2f7" "#2f3141" "#7aa2f7" "#272834""##,
        r##"(default) "#000000" "#362816" "#d48a20" "#d48a20" "#201e18" "#d48a20" "#11100d""##,
        // Rum's error colour, then the third party's.
        r##""#c97054" "#c97054" "#c97054 t t (t nil)""##,
        r##""#a60000" "#a60000" "#a60000 t t (t nil)""##]);
}

/// Two themes as third parties write them: faces only, no palette of Romacs's.
const THIRD_PARTY_THEMES: &str = r##"(progn
  (deftheme tc-light)
  (custom-theme-set-faces 'tc-light
    '(default ((t :background "#ffffff" :foreground "#000000")))
    '(cursor ((t :background "#000000")))
    '(link ((t :foreground "#3548cf" :underline t)))
    '(error ((t :foreground "#a60000"))))
  (deftheme tc-dark)
  (custom-theme-set-faces 'tc-dark
    '(default ((t :background "#2e3436" :foreground "#eeeeec")))
    '(cursor ((t :background "#fce94f")))))"##;

/// A theme switch recomputes the frame's background mode as GNU's does
/// (xfaces.c `update_face_from_frame_parameter` -> frame-set-background-mode),
/// so a dark theme after a light one gets the dark defface specs; and a
/// shown layer keeps showing the root frame's faces throughout
/// (VM2-CHILD-FRAME). `shadow`, which neither third-party theme sets, shows
/// its defface branch: `light` "grey50", `dark` "grey70", and with no theme
/// `light` "grey50", as pinned GNU's specs give.
#[test]
fn a_theme_switch_recomputes_the_background_mode() {
    let report = on_evaluator(move || {
        let mut vm = Vm::new();
        vm.set_frame_geometry(1280, 800, LINE, 10).unwrap();
        vm.set_display_host(Some(Box::new(fonts::Display::new().unwrap())));
        home::private_home(&mut vm, "background-mode");
        startup::initialize_loadup(&mut vm, startup::Launch::Loadup, None).unwrap();
        vm.eval_source("(defun bm-probe ()
            (romacs-layer-toast \"toast\")
            (let ((toast (romacs-layer--frame (caar romacs-layer--toasts))))
              (list custom-enabled-themes (frame-parameter nil 'background-mode)
                    (romacs-chrome--hex (face-foreground 'shadow nil t)) (romacs--frame-shares-faces-p toast))))").unwrap();
        let mut report = vec![printed(&mut vm, "(bm-probe)")];
        // A terminal's "unspecified-bg", which an alist read on the initial
        // terminal carries, names no colour: the default face keeps its own.
        report.push(printed(&mut vm, "(progn (modify-frame-parameters nil '((background-color . \"unspecified-bg\") (foreground-color . \"unspecified-fg\")))
            (list (face-background 'default nil t) (face-foreground 'default nil t)))"));
        // A plain child frame shares the root's default colours, asked about
        // by name or as the selected frame.
        report.push(printed(&mut vm, "(let* ((after-make-frame-functions nil) (c (make-frame `((parent-frame . ,(selected-frame)) (visibility . nil)))))
            (prog1 (list (romacs--frame-shares-faces-p c) (equal (frame-parameter c 'background-color) (frame-parameter nil 'background-color))
                         (equal (with-selected-frame c (frame-parameter nil 'background-color)) (frame-parameter nil 'background-color)))
              (delete-frame c)))"));
        vm.eval_source(THIRD_PARTY_THEMES).unwrap();
        for step in ["(enable-theme 'tc-light)",
                     "(progn (disable-theme 'tc-light) (enable-theme 'tc-dark))",
                     "(mapc #'disable-theme custom-enabled-themes)"] {
            report.push(printed(&mut vm, &format!("(progn {step} (bm-probe))")));
        }
        report
    });
    assert_eq!(report, [
        // The stock theme, `default', is dark.
        r##"((default) dark "#a99c84" t)"##,
        r##"("#000000" "#d4c5a0")"##,
        "(t t t)",
        r##"((tc-light) light "#7f7f7f" t)"##,
        r##"((tc-dark) dark "#b3b3b3" t)"##,
        // No theme: GNU's stock faces, light, as pinned GNU's -Q frame.
        r##"(nil light "#7f7f7f" t)"##]);
}

/// lisp/romacs/ui/themes/romacs-theme.el's themes under Custom (tests/romacs-theme-custom-test.el):
/// the session starts in the stock theme `default`;
/// defining a theme changes no face; a colour scheme replaces the stock
/// theme once; disabling it gives GNU's faces.
#[test]
fn romacs_theme_lisp_tests_pass() {
    theme_lisp_tests_pass("crates/romacs-vm-gui/tests/romacs-theme-custom-test.el");
}

/// Saved settings stay out of the init (tests/romacs-saved-settings-test.el), with
/// GNU's cus-edit and novice.el, whose functions it changes.
#[test]
fn romacs_saved_settings_lisp_tests_pass() {
    theme_lisp_tests_pass("crates/romacs-vm-gui/tests/romacs-saved-settings-test.el");
}

/// User options as data (tests/romacs-option-test.el): `:match` verdicts
/// pinned GNU gave, set and save through GNU's own functions, and a search
/// that follows what is declared.
#[test]
fn romacs_option_lisp_tests_pass() {
    theme_lisp_tests_pass("crates/romacs-vm-gui/tests/romacs-option-test.el");
}

/// `rum` is the configured Rum look, face for face
/// (tests/romacs-theme-rum-test.el), in a session of its own: the
/// comparison defines faces and realises them for a graphic display.
#[test]
fn romacs_theme_rum_tests_pass() {
    theme_lisp_tests_pass("crates/romacs-vm-gui/tests/romacs-theme-rum-test.el");
}

/// The native `backquote-process` and the compiler's use of it, against
/// GNU's backquote.el (tests/romacs-backquote-test.el).
#[test]
fn romacs_backquote_lisp_tests_pass() {
    theme_lisp_tests_pass("crates/romacs-vm-gui/tests/romacs-backquote-test.el");
}

/// `load-theme`'s preview (tests/romacs-theme-preview-test.el): what it
/// shows, what it refuses to read, and that it leaves the session as it was.
#[test]
fn romacs_theme_preview_tests_pass() {
    theme_lisp_tests_pass("crates/romacs-vm-gui/tests/romacs-theme-preview-test.el");
}

/// `def-romacs-theme` and the role table (tests/romacs-theme-author-test.el),
/// and the blocks of doc/themes.org.
#[test]
fn romacs_theme_author_tests_pass() {
    theme_lisp_tests_pass("crates/romacs-vm-gui/tests/romacs-theme-author-test.el");
}

/// Romacs's commands declare where they apply and its key hints come from
/// bindings (tests/romacs-idioms-test.el).
#[test]
fn romacs_idioms_tests_pass() {
    theme_lisp_tests_pass("crates/romacs-vm-gui/tests/romacs-idioms-test.el");
}

/// `omarchy-mode` over a fake Omarchy state directory
/// (tests/romacs-omarchy-test.el).
#[test]
fn romacs_omarchy_tests_pass() {
    theme_lisp_tests_pass("crates/romacs-vm-gui/tests/romacs-omarchy-test.el");
}

/// FILE's `romacs-deftest's, in a fresh `--loadup' session.
fn theme_lisp_tests_pass(file: &'static str) {
    let summary = on_evaluator(move || {
        let mut vm = Vm::new();
        vm.set_frame_geometry(1280, 800, LINE, 10).unwrap();
        vm.set_display_host(Some(Box::new(fonts::Display::new().unwrap())));
        home::private_home(&mut vm, std::path::Path::new(file).file_stem().unwrap().to_str().unwrap());
        startup::initialize_loadup(&mut vm, startup::Launch::Loadup, None).unwrap();
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        for file in ["lisp/emacs-lisp/romacs-test.el", file] {
            vm.load_file(&root.join(file)).unwrap_or_else(|e| panic!("{file}: {e}"));
        }
        printed(&mut vm, "(let ((s (romacs-test-run t))) (format \"%S\" s))")
    });
    assert!(summary.contains(":failed 0") && summary.contains(":errors 0"), "{summary}");
}

/// The display paints a face's weight and slant: `bold', `italic', the
/// stock theme's org headings (Rum's ultra-bold and semi-bold) and the
/// buffer's name in its pane header each reach the snapshot with their own
/// weight, and plain text with the normal one.
#[test]
fn faces_paint_their_weight_and_slant() {
    let report = on_evaluator(move || {
        let mut vm = Vm::new();
        vm.set_frame_geometry(1280, 800, LINE, 10).unwrap();
        vm.set_display_host(Some(Box::new(fonts::Display::new().unwrap())));
        home::private_home(&mut vm, "faces-weight");
        startup::initialize_loadup(&mut vm, startup::Launch::Loadup, None).unwrap();
        vm.eval_source("(progn (require 'org-faces) (delete-other-windows)
            (switch-to-buffer (get-buffer-create \"fw\")) (fundamental-mode)
            (insert (propertize \"B\" 'face 'bold) (propertize \"I\" 'face 'italic)
                    (propertize \"H\" 'face 'org-level-1) (propertize \"S\" 'face 'org-level-2) \"r\"))").unwrap();
        let frame = vm.frame_snapshot(1280, 800).unwrap();
        let window = frame.windows.iter().find(|w| w.snapshot.text.utf8.starts_with("BIHSr")).expect("the fw window");
        let face_at = |slice: &romacs_layout_input::TextSlice, faces: &[romacs_layout_input::Face], byte: usize| {
            let handle = slice.face_runs.iter().find(|run| run.bytes.contains(&byte)).map_or(0, |run| run.face.0 as usize);
            (faces[handle].weight, faces[handle].italic)
        };
        let mut report: Vec<(u16, bool)> = (0..5).map(|i| face_at(&window.snapshot.text, &window.snapshot.faces, i)).collect();
        // The pane's header names its buffer in `romacs-pane-header-tab' (VM2-PANE-HEADER).
        let headers = frame.pane_headers.as_ref().expect("pane headers");
        let header = headers.headers.iter().find(|h| h.text.utf8.contains("fw")).expect("the fw header");
        report.push(face_at(&header.text, &headers.faces, header.text.utf8.find("fw").expect("the buffer name")));
        report
    });
    // bold, italic, org-level-1, org-level-2, plain; the header's tab.
    assert_eq!(report, [(700, false), (400, true), (800, false), (600, false), (400, false), (700, false)]);
}
