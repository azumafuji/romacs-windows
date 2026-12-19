;;; romacs-help-tests.el --- Binding precedence and syntax flags -*- lexical-binding: t; -*-

(require 'ert)
(require 'romacs-help)

(ert-deftest romacs-help-terminal-map-shadows-only-its-bindings ()
  (with-temp-buffer
    (let ((source (current-buffer))
          (overriding-local-map (make-sparse-keymap))
          (overriding-terminal-local-map (make-sparse-keymap)))
      (use-local-map (make-sparse-keymap))
      (define-key (current-local-map) [f12 ?a] 'ignore)
      (define-key (current-local-map) [f12 ?b] 'beginning-of-buffer)
      (define-key overriding-terminal-local-map [f12 ?a] 'end-of-buffer)
      (define-key overriding-local-map [f12 ?c] 'forward-char)
      (with-temp-buffer
        (describe-buffer-bindings source [f12])
        (goto-char (point-min))
        (search-forward "<f12> a")
        (should (eq (get-text-property (1- (point)) 'font-lock-face) 'help-key-binding))
        (search-forward "end-of-buffer")
        (search-forward "beginning-of-buffer")
        (should-not (string-match-p "ignore\\|forward-char" (buffer-string)))
        (erase-buffer)
        (let ((overriding-terminal-local-map nil))
          (describe-buffer-bindings source [f12]))
        (should (string-match-p "forward-char" (buffer-string)))
        (should-not (string-match-p "beginning-of-buffer\\|end-of-buffer" (buffer-string)))))))

(ert-deftest romacs-help-syntax-flag-order-with-match ()
  (with-temp-buffer
    (let ((syntax (cons #xf00004 ?λ)))
      (should (eq syntax (internal-describe-syntax-value syntax)))
      (should (equal-including-properties
               (buffer-string)
               (concat "(λpbcn\twhich means: open, matches λ"
                       " (comment style b) (comment style c) (nestable)"
                       (substitute-command-keys
                        ",\n\t  is a prefix character for `backward-prefix-chars'")))))))

;;; romacs-help-tests.el ends here
