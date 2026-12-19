;;; edit-loops-tests.el --- Check observable search and edit behavior  -*- lexical-binding: t; -*-

(require 'ert)
(require 'subr-x)

(let ((directory (file-name-directory (or load-file-name buffer-file-name))))
  (load (expand-file-name "edit-loops-gnu-record.el" directory) nil t)
  (defconst edit-loops--gnu-record
    (with-temp-buffer
      (insert-file-contents (expand-file-name "edit-loops-gnu.eld" directory))
      (read (current-buffer)))))

(defconst edit-loops--known-failures
  '((flush-before-hook-protects-span "Undo leaves an explicit nil read-only property from the hook." shared)
    (flush-indirect-undo-from-base "Undo in the base leaves the indirect marker collapsed." shared)
    (flush-indirect-undo-from-view "Undo in the indirect view leaves the base marker collapsed." shared)
    (flush-point-motion-properties "Point motion ignores intangible text and leaves the following line.")
    (keep-unibyte "Match data on a unibyte buffer returns integers in place of markers.")
    (replace-markers-and-undo "Undo restores the text and leaves two markers at the old match end." shared)
    (sort-hook-quits "The quit requested during sort does not signal after the three edits."))
  "Failed cases with a reason and optional `shared' flag for a GNU failure too.")

;; The line commands' native path certifies only patterns that read no
;; syntax, and makes its first deletion as its own change, so a hook that
;; edits or protects text after it gets GNU's outcome. The symbol and
;; word joins run the Lisp loop and are checked against GNU's record; a rewritten next match and a
;; newly protected span get GNU's outcome (`:gnu-outcome').
(defconst edit-loops--transaction-cases
  '((flush-rewrite-next-match :gnu-outcome t)
    (flush-hook-read-only :gnu-outcome t)
    (flush-text-read-only :error text-read-only :unchanged t)
    (keep-text-read-only :error text-read-only :unchanged t)
    (dedup-text-read-only :error text-read-only :unchanged t)
    (flush-quit-during-plan :error quit :unchanged t :needs-plan-quit t)
    (keep-quit-during-plan :error quit :unchanged t :needs-plan-quit t)
    (dedup-quit-during-plan :error quit :unchanged t :needs-plan-quit t)
    (flush-cover-clears-modified :return 3 :text "" :first-change 2)
    (flush-cover-uninhibits :error text-read-only :text "x\n")
    (sort-hook-widens :return nil :text "prefix\na\nb\nsuffix\n"))
  "Contracts whose transaction results deliberately differ from the GNU trace.
A `:gnu-outcome' row ends as GNU's record does, before and after one
undo; its hook edits the buffer while modification hooks are inhibited,
which no change notice reports, so GNU's trace fails the coverage check
too. A hook that clears the modified flag or lifts an inhibition in the
covering notice sends the rest to the Lisp loop, which runs
`first-change-hook' again or meets the protection one edit earlier.")

(defvar edit-loops--transaction-commands
  (when (fboundp 'romacs--line-events)
    '(keep-lines flush-lines delete-duplicate-lines))
  "Commands whose native transaction implementation is available to test.")

(defconst edit-loops--native-planners
  '(romacs--line-events romacs--duplicate-line-events)
  "The natives that plan the line commands' deletions.")

(defun edit-loops--native-plan-quit (run)
  "Call RUN with a quit requested as each native line plan starts."
  (let ((request (lambda (&rest _) (setq quit-flag t))))
    (dolist (planner edit-loops--native-planners)
      (advice-add planner :before request))
    (unwind-protect (funcall run)
      (dolist (planner edit-loops--native-planners)
        (advice-remove planner request)))))

(when (fboundp 'romacs--line-events)
  (setq edit-loops--plan-quit-driver #'edit-loops--native-plan-quit))

(defun edit-loops--project (state)
  (let* ((result (plist-get state :result))
         (error (plist-get result :error)))
    (list :result (if error (list :error (car error)) result)
          :buffer (plist-get state :buffer)
          :markers (plist-get state :markers)
          :overlays (plist-get state :overlays)
          :match (plist-get state :match)
          :match-markers (plist-get state :match-markers))))

(defun edit-loops--text-part (text beg end)
  (pcase-let ((`(,multibyte ,chars ,runs) text))
    (list multibyte (cl-subseq chars beg end)
          (cl-loop for (from to props) in runs
                   when (and (< from end) (> to beg) (< beg end))
                   collect (list (- (max from beg) beg) (- (min to end) beg) props)))))

(defun edit-loops--length (text)
  (length (nth 1 text)))

(defun edit-loops--check-change (before after)
  (pcase-let ((`(before ,beg ,old-end ,old-text) before)
               (`(after ,new-beg ,new-end ,old-length ,new-text) after))
    (should (= beg new-beg))
    (should (= old-length (- old-end beg)))
    (should (<= 1 beg old-end (1+ (edit-loops--length old-text))))
    (should (<= beg new-end (1+ (edit-loops--length new-text))))
    (should (equal (edit-loops--text-part old-text 0 (1- beg))
                   (edit-loops--text-part new-text 0 (1- beg))))
    (should (equal (edit-loops--text-part old-text (1- old-end)
                                         (edit-loops--length old-text))
                   (edit-loops--text-part new-text (1- new-end)
                                         (edit-loops--length new-text))))))

(defun edit-loops--state-text (state)
  (plist-get (plist-get state :buffer) :text))

(defun edit-loops--check-coverage (state)
  (let ((text (edit-loops--state-text (plist-get state :initial)))
        before)
    (dolist (change (plist-get state :changes))
      (ert-info ((format "Change notification: %S" change))
        (pcase (car change)
          ('before
           (should (null before))
           (should (equal (nth 3 change) text))
           (setq before change))
          ('after
           (should before)
           (edit-loops--check-change before change)
           (setq before nil text (nth 4 change))))))
    (should (equal text (edit-loops--state-text state)))
    (when before (should (plist-get (plist-get state :result) :error)))))

(defun edit-loops--check-undo (state)
  (let ((initial (plist-get state :initial)))
    (should (equal (plist-get (plist-get state :after-undo) :text)
                   (edit-loops--state-text initial)))
    (should (equal (plist-get state :undo-markers) (plist-get initial :markers)))
    (when (assq 'after (plist-get state :changes))
      (should (null (plist-get state :undo-error))))))

(defun edit-loops--check-gnu (case recorded)
  (let ((state (edit-loops--run case)))
    (should (equal (edit-loops--project state) (edit-loops--project recorded)))
    (edit-loops--check-coverage state)
    (edit-loops--check-undo state)))

(defun edit-loops--check-transaction (case contract)
  (unless (memq (nth 1 case) edit-loops--transaction-commands)
    (ert-skip "Native transaction command is pending"))
  (when (and (plist-get contract :needs-plan-quit) (not edit-loops--plan-quit-driver))
    (ert-skip "Native plan cancellation driver is pending"))
  (if (plist-get contract :gnu-outcome)
      (edit-loops--check-gnu-outcome case (cdr (assq (car case) edit-loops--gnu-record)))
    (edit-loops--check-contract case contract)))

(defun edit-loops--check-gnu-outcome (case recorded)
  "Check that CASE ends as RECORDED, GNU's run of it, and after one undo."
  (let ((state (edit-loops--run case)))
    (should (equal (edit-loops--project state) (edit-loops--project recorded)))
    (dolist (key '(:after-undo :undo-markers :undo-error))
      (should (equal (plist-get state key) (plist-get recorded key))))))

(defun edit-loops--check-contract (case contract)
  "Check CASE against CONTRACT, its change notices and one undo."
  (let ((state (edit-loops--run case))
        (error (plist-get contract :error))
        (first-change (plist-get contract :first-change)))
    (if error
        (should (eq (car (plist-get (plist-get state :result) :error)) error))
      (should (equal (plist-get state :result) (list :return (plist-get contract :return)))))
    (when-let* ((text (plist-get contract :text)))
      (should (equal (nth 1 (edit-loops--state-text state)) (append text nil))))
    (when first-change
      (should (= first-change (cl-count '(first-change) (plist-get state :hooks)
                                        :test #'equal))))
    (when (plist-get contract :unchanged)
      (dolist (key '(:buffer :markers :overlays))
        (should (equal (plist-get state key)
                       (plist-get (plist-get state :initial) key))))
      (should-not (assq 'after (plist-get state :changes))))
    (edit-loops--check-coverage state)
    (edit-loops--check-undo state)))

(defmacro edit-loops--gnu-case (case)
  (let* ((name (car case))
         (failure (assq name edit-loops--known-failures))
         (reason (when (or (nth 2 failure) (fboundp 'romacs--line-events))
                   (nth 1 failure)))
         (transaction (cdr (assq name edit-loops--transaction-cases))))
    (if transaction
        `(ert-deftest ,(intern (format "edit-loops-transaction-%s" name)) ()
           :tags '(:edit-loops-transaction)
           (edit-loops--check-transaction ',case ',transaction))
      `(ert-deftest ,(intern (format "edit-loops-gnu-%s" name)) ()
         ,@(when reason (list reason :expected-result :failed))
         (edit-loops--check-gnu ',case (cdr (assq ',name edit-loops--gnu-record)))))))

(ert-deftest edit-loops-gnu-record-covers-all-cases ()
  (should (equal (mapcar #'car (edit-loops--rows))
                 (mapcar #'car edit-loops--gnu-record)))
  (dolist (case edit-loops--transaction-cases)
    (should (assq (car case) edit-loops--gnu-record))))

(dolist (case (edit-loops--rows))
  (eval (list 'edit-loops--gnu-case case) t))

;; Pinned GNU 45b0f7699df3. The copied Lisp implementations keep their
;; command bodies, including the sort assembly and application paths.
(defun edit-loops--gnu-keep-lines
    (regexp &optional rstart rend interactive)
  "Run pinned GNU's Lisp implementation of `keep-lines'."
  (if rstart
      (progn
	(goto-char (min rstart rend))
	(setq rend
	      (progn
		(save-excursion
		  (goto-char (max rstart rend))
		  (unless (or (bolp) (eobp)) (forward-line 0))
		  (point-marker)))))
    (if (and interactive (use-region-p))
	(setq rstart (region-beginning) rend
	      (progn
		(goto-char (region-end))
		(unless (or (bolp) (eobp)) (forward-line 0))
		(point-marker)))
      (setq rstart (point) rend (point-max-marker)))
    (goto-char rstart))
  (save-excursion
    (or (bolp) (forward-line 1))
    (let
	((start (point))
	 (case-fold-search
	  (if (and case-fold-search search-upper-case)
	      (isearch-no-upper-case-p regexp t)
	    case-fold-search)))
      (while (< (point) rend)
	(if (not (re-search-forward regexp rend 'move))
	    (delete-region start rend)
	  (let
	      ((end
		(save-excursion
		  (goto-char (match-beginning 0)) (forward-line 0)
		  (point))))
	    (if (< start end) (delete-region start end))))
	(setq start (save-excursion (forward-line 1) (point)))
	(and (< (point) rend) (= (match-beginning 0) (match-end 0))
	     (forward-char 1)))))
  (set-marker rend nil) nil)

(defun edit-loops--gnu-flush-lines
    (regexp &optional rstart rend interactive)
  "Run pinned GNU's Lisp implementation of `flush-lines'."
  (if rstart
      (progn
	(goto-char (min rstart rend))
	(setq rend (copy-marker (max rstart rend))))
    (if (and interactive (use-region-p))
	(setq rstart (region-beginning) rend
	      (copy-marker (region-end)))
      (setq rstart (point) rend (point-max-marker)))
    (goto-char rstart))
  (let
      ((count 0)
       (case-fold-search
	(if (and case-fold-search search-upper-case)
	    (isearch-no-upper-case-p regexp t)
	  case-fold-search)))
    (save-excursion
      (while (and (< (point) rend) (re-search-forward regexp rend t))
	(delete-region
	 (save-excursion
	   (goto-char (match-beginning 0)) (forward-line 0) (point))
	 (progn (forward-line 1) (point)))
	(setq count (1+ count))))
    (set-marker rend nil)
    (when interactive
      (message
       (ngettext "Deleted %d matching line"
		 "Deleted %d matching lines" count)
       count))
    count))

(defun edit-loops--gnu-how-many
    (regexp &optional rstart rend interactive)
  "Run pinned GNU's Lisp implementation of `how-many'."
  (save-excursion
    (if rstart
	(if rend
	    (progn
	      (goto-char (min rstart rend))
	      (setq rend (max rstart rend)))
	  (goto-char rstart) (setq rend (point-max)))
      (if (and interactive (use-region-p))
	  (setq rstart (region-beginning) rend (region-end))
	(setq rstart (point) rend (point-max)))
      (goto-char rstart))
    (let
	((count 0)
	 (case-fold-search
	  (if (and case-fold-search search-upper-case)
	      (isearch-no-upper-case-p regexp t)
	    case-fold-search)))
      (while (and (< (point) rend) (re-search-forward regexp rend t))
	(when (and (= (match-beginning 0) (match-end 0)) (not (eobp)))
	  (forward-char 1))
	(setq count (1+ count)))
      (when interactive
	(message (ngettext "%d occurrence" "%d occurrences" count)
		 count))
      count)))

(defun edit-loops--gnu-region-modifiable-p (start end)
  "Run pinned GNU's Lisp implementation of `region-modifiable-p'."
  (and (not (get-text-property start 'read-only))
       (eq end (next-single-property-change start 'read-only nil end))))

(defun edit-loops--gnu-delete-trailing-whitespace
    (&optional start end)
  "Run pinned GNU's Lisp implementation of `delete-trailing-whitespace'."
  (save-match-data
    (save-excursion
      (let ((end-marker (and end (copy-marker end))))
	(goto-char (or start (point-min)))
	(with-syntax-table (make-syntax-table (syntax-table))
	  (modify-syntax-entry 12 "_")
	  (while (re-search-forward "\\s-$" end-marker t)
	    (skip-syntax-backward "-" (line-beginning-position))
	    (let ((b (point)) (e (match-end 0)))
	      (if (edit-loops--gnu-region-modifiable-p b e)
		  (delete-region b e)
		(goto-char e)))))
	(if end (set-marker end-marker nil)
	  (and delete-trailing-lines
	       (= (goto-char (point-max)) (1+ (buffer-size)))
	       (<= (skip-chars-backward "\n") -2)
	       (edit-loops--gnu-region-modifiable-p (1+ (point))
						    (point-max))
	       (delete-region (1+ (point)) (point-max)))))))
  nil)

(defun edit-loops--gnu-delete-duplicate-lines
    (beg end &optional reverse adjacent keep-blanks interactive)
  "Run pinned GNU's Lisp implementation of `delete-duplicate-lines'."
  (let
      ((lines (unless adjacent (make-hash-table :test 'equal))) line
       prev-line first-line (count 0) (beg (copy-marker beg))
       (end (copy-marker end)))
    (save-excursion
      (goto-char (if reverse end beg))
      (if (and reverse (bolp)) (forward-char -1))
      (while
	  (if reverse (not first-line)
	    (and (< (point) end) (not (eobp))))
	(setq first-line (and reverse (or (<= (point) beg) (bobp))))
	(setq line
	      (buffer-substring-no-properties
	       (line-beginning-position) (line-end-position)))
	(if (and keep-blanks (string= "" line)) (forward-line 1)
	  (if
	      (if adjacent (equal line prev-line)
		(gethash line lines))
	      (progn
		(delete-region (progn (forward-line 0) (point))
			       (progn (forward-line 1) (point)))
		(if reverse (forward-line -1)) (setq count (1+ count)))
	    (if adjacent (setq prev-line line) (puthash line t lines))
	    (forward-line (if reverse -1 1))))))
    (set-marker beg nil) (set-marker end nil)
    (when interactive
      (message "Deleted %d %sduplicate line%s%s" count
	       (if adjacent "adjacent " "") (if (= count 1) "" "s")
	       (if reverse " backward" "")))
    count))

(defun edit-loops--gnu-sort-lines (reverse beg end)
  "Run pinned GNU's Lisp implementation of `sort-lines'."
  (save-excursion
    (save-restriction
      (narrow-to-region beg end) (goto-char (point-min))
      (let ((inhibit-field-text-motion t))
	(edit-loops--gnu-sort-subr reverse 'forward-line 'end-of-line)))))

(defun edit-loops--gnu-sort-subr
    (reverse nextrecfun endrecfun &optional startkeyfun endkeyfun
	     predicate)
  "Run pinned GNU's Lisp implementation of `sort-subr'."
  (let ((messages (> (- (point-max) (point-min)) 50000)))
    (save-excursion
      (if messages (message "Finding sort keys..."))
      (let*
	  ((sort-lists
	    (edit-loops--gnu-sort-build-lists nextrecfun endrecfun
					      startkeyfun endkeyfun))
	   (old (reverse sort-lists))
	   (case-fold-search sort-fold-case))
	(if (null sort-lists) nil
	  (or reverse (setq sort-lists (nreverse sort-lists)))
	  (if messages (message "Sorting records..."))
	  (setq sort-lists
		(sort sort-lists
		      (cond
		       (predicate
			`(lambda (a b) (,predicate (car a) (car b))))
		       ((numberp (car (car sort-lists)))
			'car-less-than-car)
		       ((consp (car (car sort-lists)))
			(lambda (a b)
			  (> 0
			     (compare-buffer-substrings nil
							(car (car a))
							(cdr (car a))
							nil
							(car (car b))
							(cdr (car b))))))
		       (t (lambda (a b) (string< (car a) (car b)))))))
	  (if reverse (setq sort-lists (nreverse sort-lists)))
	  (if messages (message "Reordering buffer..."))
	  (with-buffer-unmodified-if-unchanged
	   (edit-loops--gnu-sort-reorder-buffer sort-lists old))))
      (if messages (message "Reordering buffer... Done"))))
  nil)

(defun edit-loops--gnu-sort-build-lists
    (nextrecfun endrecfun startkeyfun endkeyfun)
  "Run pinned GNU's Lisp implementation of `sort-build-lists'."
  (let ((sort-lists nil) (start-rec nil) done key)
    (while (not (eobp))
      (setq start-rec (point)) (setq done nil)
      (setq key
	    (catch 'key
	      (or (and startkeyfun (funcall startkeyfun))
		  (let ((start (point)))
		    (funcall
		     (or endkeyfun (prog1 endrecfun (setq done t))))
		    (cons start (point))))))
      (cond ((prog1 done (setq done nil)))
	    (endrecfun (funcall endrecfun))
	    (nextrecfun (funcall nextrecfun) (setq done t)))
      (if key
	  (push
	   (if
	       (and (consp key) (equal (car key) start-rec)
		    (equal (cdr key) (point)))
	       (cons key key)
	     (cons key (cons start-rec (point))))
	   sort-lists))
      (and (not done) nextrecfun (funcall nextrecfun)))
    sort-lists))

(defun edit-loops--gnu-sort-reorder-buffer (sort-lists old)
  "Run pinned GNU's Lisp implementation of `sort-reorder-buffer'."
  (let
      ((last (point-min)) (min (point-min)) (max (point-max))
       (old-buffer (current-buffer)) (mb enable-multibyte-characters)
       temp-buffer)
    (with-temp-buffer
      (set-buffer-multibyte mb) (setq temp-buffer (current-buffer))
      (while sort-lists
	(goto-char (point-max))
	(insert-buffer-substring old-buffer last (nth 1 (car old)))
	(goto-char (point-max))
	(insert-buffer-substring old-buffer (nth 1 (car sort-lists))
				 (cdr (cdr (car sort-lists))))
	(setq last (cdr (cdr (car old))) sort-lists (cdr sort-lists)
	      old (cdr old)))
      (goto-char (point-max))
      (insert-buffer-substring old-buffer last max)
      (set-buffer old-buffer)
      (let ((inhibit-quit t))
	(delete-region min (1- max)) (goto-char (point-min))
	(insert-buffer-substring temp-buffer)
	(delete-region max (1+ max))))))

(defun edit-loops--gnu-replace-string-in-region
    (string replacement &optional start end)
  "Run pinned GNU's Lisp implementation of `replace-string-in-region'."
  (if start
      (when (< start (point-min))
	(error "Start before start of buffer"))
    (setq start (point)))
  (if end (when (> end (point-max)) (error "End after end of buffer"))
    (setq end (point-max)))
  (save-excursion
    (goto-char start)
    (save-restriction
      (narrow-to-region start end)
      (let ((matches 0) (case-fold-search nil))
	(while (search-forward string nil t)
	  (replace-region-contents (match-beginning 0) (match-end 0)
				   replacement 0)
	  (setq matches (1+ matches)))
	(and (not (zerop matches)) matches)))))

(defun edit-loops--random-texts ()
  (let ((seed 271828)
        (chunks ["a" "B" "aB" "\n" "\n" "é" "x\n" " \t" "ab\n" "!"]))
    (cl-loop for length from 0 to 16
             collect (mapconcat
                      (lambda (_)
                        (setq seed (% (+ (* seed 48271) 1) 2147483647))
                        (aref chunks (% seed (length chunks))))
                      (make-list (* 2 length) nil)))))

(defun edit-loops--check-oracle (command text args)
  (let* ((case (list 'random command text args :case-fold t))
         (oracle (intern (format "edit-loops--gnu-%s" command))))
    (ert-info ((format "%s on %S with %S" command text args))
      (let ((expected (edit-loops--run case oracle))
            (actual (edit-loops--run case)))
        (should (equal (edit-loops--project actual) (edit-loops--project expected)))
        (edit-loops--check-coverage actual)
        (edit-loops--check-undo actual)))))

(ert-deftest edit-loops-randomized-regexp-loops ()
  (dolist (text (edit-loops--random-texts))
    (dolist (pattern '("a" "B" "^" "$" "a\\|B" "x\n" "[^x]*" "\\`" "\\'"))
      (dolist (command '(keep-lines flush-lines how-many))
        (edit-loops--check-oracle command text (list pattern))))))

(ert-deftest edit-loops-randomized-other-loops ()
  (dolist (text (edit-loops--random-texts))
    (dolist (options '((nil nil nil) (t nil nil) (nil t t)))
      (edit-loops--check-oracle 'delete-duplicate-lines text (append '(:beg :end) options)))
    (edit-loops--check-oracle 'delete-trailing-whitespace text nil)
    (dolist (needle '("a" "aB" "é" "x\n" "missing"))
      (edit-loops--check-oracle 'replace-string-in-region text (list needle "YZ")))
    (dolist (reverse '(nil t))
      (edit-loops--check-oracle 'sort-lines text (list reverse :beg :end)))))

;; The native line plans against the Lisp loops: every position carries a
;; marker of each insertion type and every character its own property.
(defconst edit-loops--certified-patterns
  '("[a-z]" "^[ \t]*$" "\\`a" "\\`" "\\'" "^" "$" "^$" "x*" "a?" "B$"
    "a\\|B" "é" "[^x\n]" "\\(a\\)\\|\\(B\\)" "!\\|\\'")
  "Patterns the native line plan accepts: nothing in them reads syntax
or point, and none can match a newline.")

(defconst edit-loops--uncertified-patterns
  '("x\n" "[^x]*" "\\<a" "\\_<a" "\\ba" "a\\=" "\\(a\\)\\1" "[[:space:]]" "\\sw" "\\ca")
  "Patterns the native line plan declines, which run the Lisp loop.")

(defun edit-loops--annotated-case (command text args &rest options)
  "A case running COMMAND on TEXT with ARGS, case folded, with markers of
both insertion types at every position, a property on every character,
and OPTIONS."
  (let ((end (1+ (length text))))
    (append (list 'differential command text args :case-fold t
          :markers (cl-loop for at from 1 to end
                            append (list (list (intern (format "left-%d" at)) at nil)
                                         (list (intern (format "right-%d" at)) at t)))
          :props (cl-loop for at from 1 below end
                          collect (list at (1+ at) 'origin at)))
            options)))

(defun edit-loops--check-differential (command text args &rest options)
  "Check COMMAND on TEXT with ARGS and OPTIONS against its copied GNU loop.
Without a hook in OPTIONS, check one undo and the change notices too."
  (let* ((case (apply #'edit-loops--annotated-case command text args options))
         (oracle (intern (format "edit-loops--gnu-%s" command))))
    (ert-info ((format "%s on %S with %S %S" command text args options))
      (let ((expected (edit-loops--run case oracle))
            (actual (edit-loops--run case)))
        (should (equal (edit-loops--project actual) (edit-loops--project expected)))
        (unless (plist-get options :hooks)
          (dolist (key '(:after-undo :undo-markers :undo-error))
            (should (equal (plist-get actual key) (plist-get expected key))))
          (edit-loops--check-coverage actual))))))

(defun edit-loops--native-plan (command text pattern)
  "The native plan of COMMAND for PATTERN over all of TEXT, or nil."
  (with-temp-buffer
    (insert text)
    (let ((case-fold-search t))
      (if (eq command 'keep-lines)
          (romacs--line-events pattern 'keep 1 1 (point-max))
        (romacs--line-events pattern 'flush 1 nil (point-max))))))

(ert-deftest edit-loops-native-plan-certifies ()
  (skip-unless (fboundp 'romacs--line-events))
  (dolist (command '(keep-lines flush-lines))
    (dolist (pattern edit-loops--certified-patterns)
      (ert-info ((format "%s %S" command pattern))
        (should (vectorp (edit-loops--native-plan command "ab\n\nx\n" pattern)))))
    (dolist (pattern edit-loops--uncertified-patterns)
      (ert-info ((format "%s %S" command pattern))
        (should-not (edit-loops--native-plan command "ab\n\nx\n" pattern))))))

(ert-deftest edit-loops-native-regexp-differential ()
  (skip-unless (fboundp 'romacs--line-events))
  (dolist (text (edit-loops--random-texts))
    (dolist (pattern edit-loops--certified-patterns)
      (dolist (command '(keep-lines flush-lines))
        (should (vectorp (edit-loops--native-plan command text pattern)))
        (dolist (args (list (list pattern) (list pattern 2 (max 2 (1- (length text))))))
          (edit-loops--check-differential command text args))
        (when (> (length text) 3)
          (edit-loops--check-differential command text (list pattern)
                                          :narrow (list 2 (1- (length text)))))))))

;; The hooks send the rest of the command through the Lisp loop, which
;; goes on from where the first deletion left it.
(defconst edit-loops--resuming-hooks
  '(clear-modified clear-modified-after retouch-cover retouch-after))

(ert-deftest edit-loops-native-resume-differential ()
  (skip-unless (fboundp 'romacs--line-events))
  (dolist (text (edit-loops--random-texts))
    (dolist (hooks edit-loops--resuming-hooks)
      (dolist (pattern '("[a-z]" "^[ \t]*$" "\\`a" "\\`" "\\'" "x*" "a\\|B"))
        (dolist (command '(keep-lines flush-lines))
          (edit-loops--check-differential command text (list pattern) :hooks hooks)))
      (dolist (options edit-loops--dedup-options)
        (edit-loops--check-differential 'delete-duplicate-lines text
                                        (append '(:beg :end) options) :hooks hooks)))))

(defconst edit-loops--dedup-options
  '((nil nil nil) (t nil nil) (nil t nil) (t t nil) (nil nil t) (nil t t))
  "REVERSE, ADJACENT and KEEP-BLANKS: GNU loops forever on blank lines
going backward with KEEP-BLANKS, so that pair is left out.")

(defun edit-loops--single-line-reverse-p (text)
  "Whether a backward dedup of all of TEXT starts on its first line, a
region the native plan leaves to the Lisp loop."
  (let ((last (if (string-suffix-p "\n" text) (1- (length text)) (length text))))
    (not (string-search "\n" (substring text 0 (max 0 (1- last)))))))

(ert-deftest edit-loops-native-dedup-differential ()
  (skip-unless (fboundp 'romacs--line-events))
  (dolist (text (edit-loops--random-texts))
    (dolist (options edit-loops--dedup-options)
      (unless (and (car options) (edit-loops--single-line-reverse-p text))
        (with-temp-buffer
          (insert text)
          (should (vectorp (apply #'romacs--duplicate-line-events 1 (point-max) options)))))
      (edit-loops--check-differential 'delete-duplicate-lines text
                                      (append '(:beg :end) options)))))

;; Hooks that act between a command's deletions. Romacs's own loops go on
;; from where the hook left point, the buffer and the restriction, so a
;; command ends as GNU's loop does, its change notices apart.
(defun edit-loops--hooked (function text args kind hook &optional at)
  "What FUNCTION on TEXT with ARGS leaves when HOOK acts in change hooks.
KIND is `before' or `after'; HOOK takes the hook's call count, then the
hook's arguments. Point starts at AT, or the start. Return the result,
an error's symbol for one, the text, point and the restriction."
  (with-temp-buffer
    (buffer-enable-undo)
    (insert text)
    (set-buffer-modified-p nil)
    (setq buffer-undo-list nil)
    (goto-char (or at (point-min)))
    (let* ((calls 0)
           (case-fold-search nil)
           (args (mapcar (lambda (arg) (pcase arg (:beg (point-min)) (:end (point-max)) (_ arg))) args))
           (run (lambda (&rest change) (apply hook (cl-incf calls) change)))
           (before-change-functions (and (eq kind 'before) (list run)))
           (after-change-functions (and (eq kind 'after) (list run)))
           (result (condition-case err (apply function args) (error (car err)))))
      (list result (buffer-string) (point) (point-min) (point-max)))))

(defun edit-loops--once (n action)
  "A hook that calls ACTION on its Nth call."
  (lambda (calls &rest _) (when (= calls n) (funcall action))))

(defun edit-loops--hook-once (action)
  "A change hook that calls ACTION on its first call."
  (let ((calls 0))
    (lambda (&rest _) (when (= (cl-incf calls) 1) (funcall action)))))

(defun edit-loops--insert-at (where text)
  "An action that inserts TEXT at WHERE, `min' or `max', with point kept."
  (lambda () (save-excursion (goto-char (if (eq where 'min) (point-min) (point-max))) (insert text))))

(defun edit-loops--check-hooked (command text args kind hook &optional at)
  "Check COMMAND on TEXT with ARGS and HOOK of KIND against its copied GNU loop."
  (let ((oracle (intern (format "edit-loops--gnu-%s" command))))
    (ert-info ((format "%s on %S with %S, %s" command text args kind))
      (should (equal (edit-loops--hooked command text args kind hook at)
                     (edit-loops--hooked oracle text args kind hook at))))))

(ert-deftest edit-loops-hook-edits-after-first-deletion ()
  (let ((once (lambda (action) (edit-loops--once 1 action))))
    (dolist (where '(min max))
      (dolist (insert '("w\n" "x\nx\n" "x" "k"))
        (let ((hook (funcall once (edit-loops--insert-at where insert))))
          (dolist (text '("x\nsafe\n" "x\nd\nx\n" "p\nx\np\nx\n" "k\nx\nk\nx\n" "x"))
            (edit-loops--check-hooked 'flush-lines text '("^x") 'after hook)
            (edit-loops--check-hooked 'keep-lines text '("^k") 'after hook)))))
    (edit-loops--check-hooked 'flush-lines "Z\nx\nd\nx\n" '("^x") 'after
                              (funcall once (lambda () (narrow-to-region 1 5))) 3)
    (edit-loops--check-hooked 'keep-lines "Z\nx\nd\nx\nd\n" '("^d") 'after
                              (funcall once (lambda () (narrow-to-region 1 6))) 3)))

(ert-deftest edit-loops-hook-edits-the-cover ()
  (let ((hook (edit-loops--once 2 (lambda () (save-excursion (goto-char (point-min)) (insert "W\n"))))))
    (edit-loops--check-hooked 'flush-lines "x\nd\nx\nx\n" '("^x") 'before hook)
    (edit-loops--check-hooked 'keep-lines "x\nd\nx\nd\nx\n" '("^d") 'before hook)))

(ert-deftest edit-loops-hook-edits-dedup ()
  (dolist (reverse '(nil t))
    (dolist (text '("a\na\nb\nb\nc\nc\n" "c\nd\nc\nd\n"))
      (edit-loops--check-hooked 'delete-duplicate-lines text (list :beg :end reverse) 'after
                                (edit-loops--once 1 (edit-loops--insert-at 'max "z\n"))))))

(ert-deftest edit-loops-hook-moves-point-after-first-deletion ()
  (dolist (where '(min max))
    (let ((hook (edit-loops--once 1 (lambda () (goto-char (if (eq where 'min) (point-min) (point-max)))))))
      (edit-loops--check-hooked 'flush-lines "p\nx\np\nx\n" '("^x") 'after hook)
      (edit-loops--check-hooked 'keep-lines "p\nx\np\nx\n" '("^x") 'after hook))))

(ert-deftest edit-loops-hook-error-after-a-declined-body-is-signalled ()
  (let* ((before (edit-loops--once 2 (lambda ()
                                       (let ((inhibit-modification-hooks t))
                                         (save-excursion (goto-char 3) (delete-char 1) (insert "S"))))))
         (text "x\nx\ns\nx\n")
         (calls 0)
         (after (lambda (&rest _) (when (= (cl-incf calls) 2) (error "Edit-loops hook error"))))
         (outcome (lambda (function)
                    (setq calls 0)
                    (with-temp-buffer
                      (insert text)
                      (goto-char (point-min))
                      (let* ((count 0)
                             (before-change-functions (list (lambda (&rest _) (funcall before (cl-incf count)))))
                             (after-change-functions (list after)))
                        (list (condition-case err (funcall function "^x") (error (error-message-string err)))
                              (buffer-string)))))))
    (should (equal (funcall outcome #'edit-loops--gnu-flush-lines) '("Edit-loops hook error" "S\nx\n")))
    (should (equal (funcall outcome #'flush-lines)
                   (list "Edit-loops hook error"
                         (if (fboundp 'romacs--line-events) "x\nS\nx\n" "S\nx\n"))))))

;; What a hook that edits, moves point or clobbers the match data
;; mid-command leaves, ruled divergences of the native plan (VM2-LINE-PLANS1): each is checked against both loops, so
;; that neither changes unnoticed.
(defun edit-loops--check-divergence (command text args kind hook gnu romacs)
  "Check that HOOK of KIND leaves COMMAND's copied loop as GNU and Romacs's as ROMACS.
Each names the result and the text."
  (let ((oracle (intern (format "edit-loops--gnu-%s" command))))
    (should (equal (seq-take (edit-loops--hooked oracle text args kind hook) 2) gnu))
    (should (equal (seq-take (edit-loops--hooked command text args kind hook) 2)
                   (if (fboundp 'romacs--line-events) romacs gnu)))))

(ert-deftest edit-loops-divergence-dedup-hook-rewrites-a-kept-line ()
  (edit-loops--check-divergence
   'delete-duplicate-lines "a\na\nb\na\nb\n" '(:beg :end) 'after
   (edit-loops--once 1 (lambda () (save-excursion (goto-char (point-min)) (delete-char 1) (insert "q"))))
   '(3 "q\nb\n") '(2 "q\nb\na\n")))

(ert-deftest edit-loops-divergence-dedup-hook-moves-point ()
  (dolist (row '(("a\na\nb\nb\nc\n" nil 1 (1 "a\nb\nb\nc\n") (2 "a\nb\nc\n"))
                 ("c\nb\nb\na\na\n" t -1 (1 "c\nb\nb\na\n") (2 "c\nb\na\n"))))
    (pcase-let ((`(,text ,reverse ,lines ,gnu ,romacs) row))
      (edit-loops--check-divergence
       'delete-duplicate-lines text (list :beg :end reverse) 'after
       (edit-loops--once 1 (lambda () (forward-line lines))) gnu romacs)))
  (edit-loops--check-divergence
   'delete-duplicate-lines "a\na\na\nb\n" '(:beg :end) 'after
   (edit-loops--once 1 (lambda () (goto-char (point-min)))) '(3 "b\n") '(2 "a\nb\n")))

(ert-deftest edit-loops-divergence-keep-hook-clobbers-match-data ()
  (edit-loops--check-divergence
   'keep-lines "x\nkk\nx\n" '("k") 'after
   (edit-loops--once 1 (lambda () (set-match-data nil)))
   '(wrong-type-argument "kk\nx\n") '(nil "kk\n"))
  (let ((final (lambda (function)
                 (with-temp-buffer
                   (insert "x\nkk\nx\n")
                   (goto-char (point-min))
                   (let ((after-change-functions
                          (list (edit-loops--hook-once (lambda () (looking-at "[ \t]*"))))))
                     (funcall function "k"))
                   (list (buffer-string) (match-beginning 0) (match-end 0))))))
    (should (equal (funcall final #'edit-loops--gnu-keep-lines) '("kk\n" 2 2)))
    (should (equal (funcall final #'keep-lines)
                   (if (fboundp 'romacs--line-events) '("kk\n" 2 3) '("kk\n" 2 2))))))

(ert-deftest edit-loops-divergence-cover-hook-reenters ()
  (let ((depth 0))
    (edit-loops--check-divergence
     'flush-lines "x\nd\nx\nx\n" '("^x") 'after
     (lambda (calls &rest _)
       (when (> depth 0) (error "Recursive notification"))
       (unless (= calls 1)
         (setq depth (1+ depth))
         (unwind-protect (save-excursion (goto-char (point-min)) (insert "!"))
           (setq depth (1- depth)))))
     '(3 "!!d\n") '(error "!d\n"))))

(ert-deftest edit-loops-divergence-cover-hook-switches-buffer ()
  (skip-unless (fboundp 'romacs--line-events))
  (let ((run (lambda (function)
               (let ((source (generate-new-buffer " edit-loops-source"))
                     (target (generate-new-buffer " edit-loops-target"))
                     (calls 0))
                 (unwind-protect
                     (progn
                       (dolist (buffer (list source target))
                         (with-current-buffer buffer
                           (insert "x\nd\nx\nx\n")
                           (set-buffer-modified-p nil)
                           (goto-char (point-min))))
                       (with-current-buffer target (delete-region 1 3))
                       (with-current-buffer source
                         (let* ((before-change-functions
                                 (list (lambda (&rest _)
                                         (when (= (cl-incf calls) 2) (set-buffer target)))))
                                (result (condition-case err (funcall function "^x") (error (car err)))))
                           (list result (with-current-buffer source (buffer-string))
                                 (with-current-buffer target (buffer-string))))))
                   (kill-buffer source)
                   (kill-buffer target))))))
    (should (equal (funcall run #'edit-loops--gnu-flush-lines) '(3 "d\nx\nx\n" "d\n")))
    (should (equal (funcall run #'flush-lines) '(error "d\nx\nx\n" "d\n")))))

;; A line longer than a search's window, with a match on most characters.
(ert-deftest edit-loops-dense-long-line ()
  (let ((long (make-string 70000 ?a)))
    (dolist (text (list long (concat long "\n") (concat long "\nb\nb") (concat "b\n" long "\nb\n")
                        (concat "b\nb\n" long) (concat "b\nb\n" long "\n")))
      (dolist (pattern '("a" "a?" "aa$"))
        (dolist (command '(keep-lines flush-lines))
          (edit-loops--check-oracle command text (list pattern)))))))

;;; edit-loops-tests.el ends here
