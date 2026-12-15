//! Interactive specs for the commands in `callint.rs`.
use crate::Value;

/// A bare `(interactive)` has no argument. Empty codes are a distinct
/// interactive string, and no declaration means the subr is not a command.
pub(super) enum Spec {
    Bare,
    Codes(&'static str),
    Form(&'static str),
}

/// GNU's DEFUN strings, checked through `interactive-form` in
/// `tests/journey_primitives.rs`. For `delete-backward-char` and
/// `emacs-lisp-mode` the specs come from GNU Lisp.
pub(super) fn subr_intspec(subr: Value) -> Option<Spec> {
    Some(match crate::prim::name(subr)? {
        "forward-char" | "backward-char" | "beginning-of-line" | "end-of-line" | "forward-line" | "forward-word" => Spec::Codes("^p"),
        "delete-char" | "delete-backward-char" => Spec::Codes("p\nP"),
        "self-insert-command" => Spec::Form("(list (prefix-numeric-value current-prefix-arg) last-command-event)"),
        "transpose-regions" => Spec::Form("(if (< (length mark-ring) 2) (error \"Other region must be marked before transposing two regions\") (let* ((num (if current-prefix-arg (prefix-numeric-value current-prefix-arg) 0)) (ring-length (length mark-ring)) (eltnum (mod num ring-length)) (eltnum2 (mod (1+ num) ring-length))) (list (point) (mark) (elt mark-ring eltnum) (elt mark-ring eltnum2))))"),
        "goto-char" => Spec::Form("(goto-char--read-natnum-interactive \"Go to char: \")"),
        "replace-region-contents" => Spec::Form("(list (if (use-region-p) (region-beginning) (point-min)) (if (use-region-p) (region-end) (point-max)) (get-buffer (read-buffer-to-switch \"Source buffer: \")))"),
        "delete-region" | "narrow-to-region" | "base64-encode-region" | "base64url-encode-region" | "base64-decode-region" => Spec::Codes("r"),
        "upcase-region" | "downcase-region" | "capitalize-region" | "upcase-initials-region" => Spec::Form("(list (region-beginning) (region-end) (region-noncontiguous-p))"),
        "widen" | "garbage-collect" | "redraw-display" | "unix-sync" | "do-auto-save" | "recursive-edit" | "top-level" | "exit-recursive-edit" | "abort-recursive-edit"
            | "keyboard-quit" | "buffer-enable-undo" | "delete-other-windows-internal" | "iconify-frame" | "lower-frame" | "raise-frame"
            | "make-frame-invisible" | "make-frame-visible" | "delete-frame" => Spec::Codes(""),
        "decode-coding-region" | "encode-coding-region" => Spec::Codes("r\nzCoding system: "),
        "erase-buffer" => Spec::Codes("*"),
        "scroll-up" | "scroll-down" => Spec::Codes("^P"),
        "scroll-left" | "scroll-right" => Spec::Codes("^P\np"),
        "recenter" => Spec::Codes("P\np"),
        "move-to-window-line" | "kill-emacs" | "start-kbd-macro" => Spec::Codes("P"),
        "end-kbd-macro" | "call-last-kbd-macro" | "upcase-word" | "downcase-word" | "capitalize-word" => Spec::Codes("p"),
        "kill-buffer" => Spec::Codes("bKill buffer: "),
        "search-forward" => Spec::Codes("MSearch: "),
        "lossage-size" => Spec::Form("(list (read-number \"Set maximum keystrokes to: \" (lossage-size)))"),
        "re-search-forward" => Spec::Codes("sRE search: "),
        "re-search-backward" => Spec::Codes("sRE search backward: "),
        "modify-syntax-entry" => Spec::Codes("cSet syntax for character: \nsSet syntax for %s to: "),
        "make-variable-buffer-local" => Spec::Codes("vMake Variable Buffer Local: "),
        "make-local-variable" => Spec::Codes("vMake Local Variable: "),
        "kill-local-variable" => Spec::Codes("vKill Local Variable: "),
        // Lisp in GNU (window.el), with a native twin here.
        "other-window" => Spec::Codes("p\ni\np"),
        "search-backward" => Spec::Codes("MSearch backward: "),
        "posix-search-forward" => Spec::Codes("sPosix search: "),
        "posix-search-backward" => Spec::Codes("sPosix search backward: "),
        "indent-to" => Spec::Codes("NIndent to column: "),
        "move-to-column" => Spec::Codes("NMove to column: "),
        "insert-char" => Spec::Form("(list (read-char-by-name \"Insert character (Unicode name or hex): \") (prefix-numeric-value current-prefix-arg) t))"),
        "make-indirect-buffer" => Spec::Codes("bMake indirect buffer (to buffer): \nBName of indirect buffer: "),
        "rename-buffer" => Spec::Form("(list (read-string \"Rename buffer (to new name): \" nil 'buffer-name-history (buffer-name (current-buffer))) current-prefix-arg)"),
        "select-frame" => Spec::Codes("e"),
        "set-frame-width" => Spec::Form("(set-frame-property--interactive \"Frame width: \" (frame-width))"),
        "set-frame-height" => Spec::Form("(set-frame-property--interactive \"Frame height: \" (frame-height))"),
        "copy-file" => Spec::Codes("fCopy file: \nGCopy %s to file: \np\nP"),
        "rename-file" => Spec::Codes("fRename file: \nGRename %s to file: \np"),
        "add-name-to-file" => Spec::Codes("fAdd name to file: \nGName to add to %s: \np"),
        "make-symbolic-link" => Spec::Codes("FMake symbolic link to file: \nGMake symbolic link to file %s: \np"),
        "set-file-modes" => Spec::Form("(let ((file (read-file-name \"File: \"))) (list file (read-file-modes nil file)))"),
        "write-region" => Spec::Codes("r\nFWrite region to file: \ni\ni\ni\np"),
        // Lisp in GNU (elisp-mode.el, subr.el): (interactive) with no spec.
        "emacs-lisp-mode" | "ignore" => Spec::Bare,
        _ => return None,
    })
}
