;;; romacs-ui-tests.el --- The shared in-buffer UI kit  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:

;; lisp/romacs/ui/romacs-ui.el's formatters and lisp/romacs/ui/romacs-ui-faces.el's
;; theme derivation: GPU rule specs, pills, chips, fitting, key-value
;; blocks, headings, callouts, and contrast floors across themes.

;;; Code:

(require 'ert)
(require 'cl-lib)
(require 'romacs-ui)

(defun romacs-ui-tests--display (string &optional pos)
  "The `display' property of STRING at POS (default 0)."
  (get-text-property (or pos 0) 'display string))

(defun romacs-ui-tests--runs (string prop)
  "The values of PROP over STRING's runs, in order, nil runs left out."
  (let ((pos 0) (values nil))
    (while (< pos (length string))
      (let ((value (get-text-property pos prop string)))
        (when value (push value values)))
      (setq pos (next-single-property-change pos prop string (length string))))
    (nreverse values)))

;;;; Rules

(ert-deftest romacs-ui-rule-plain-spans-the-text-area ()
  (let ((rule (romacs-ui-rule)))
    (should (equal (substring-no-properties rule) " "))
    (should (equal (romacs-ui-tests--display rule) '(space :width text :rule hairline)))
    (should (eq (get-text-property 0 'face rule) 'romacs-ui-rule))))

(ert-deftest romacs-ui-rule-of-a-width-keeps-its-characters ()
  (let ((rule (romacs-ui-rule :width 12 :face 'shadow)))
    (should (equal (substring-no-properties rule) (make-string 12 ?─)))
    (should (equal (romacs-ui-tests--display rule) '(space :width 12 :rule hairline)))
    (should (eq (get-text-property 11 'face rule) 'shadow))))

(ert-deftest romacs-ui-rule-styles-pick-character-and-face ()
  (pcase-dolist (`(,style ,char ,face) '((hairline ?─ romacs-ui-rule) (accent ?━ romacs-ui-rule-accent)
                                         (double ?═ romacs-ui-rule) (dashed ?╌ romacs-ui-rule)))
    (let ((rule (romacs-ui-rule :style style :width 3)))
      (should (equal (substring-no-properties rule) (make-string 3 char)))
      (should (eq (plist-get (cdr (romacs-ui-tests--display rule)) :rule) style))
      (should (eq (get-text-property 0 'face rule) face)))))

(ert-deftest romacs-ui-rule-labelled-with-meta ()
  (let* ((rule (romacs-ui-rule :label "Rules" :meta "4 styles"))
         (displays (romacs-ui-tests--runs rule 'display)))
    (should (equal (substring-no-properties rule) "── Rules   4 styles"))
    (should (equal displays '((space :width 2 :rule hairline)
                              (space :align-to (- right 9) :rule hairline))))
    (should (memq 'romacs-ui-rule-label (ensure-list (get-text-property 3 'face rule))))
    (should (memq 'romacs-ui-rule-label (ensure-list (get-text-property (1- (length rule)) 'face rule))))))

(ert-deftest romacs-ui-rule-trailing-aligns-to-an-edge ()
  (should (equal (romacs-ui-tests--display (romacs-ui-rule :align-to 'right))
                 '(space :align-to right :rule hairline)))
  (should (equal (romacs-ui-tests--runs (romacs-ui-rule :label "L" :meta "m" :width 30) 'display)
                 '((space :width 2 :rule hairline) (space :align-to 28 :rule hairline))))
  (should (equal (romacs-ui-tests--display (romacs-ui-rule :align-to 40 :meta "ab"))
                 '(space :align-to (- 40 3) :rule hairline))))

;;;; Pills and chips

(ert-deftest romacs-ui-pill-and-chip-pad-and-face ()
  (let ((pill (romacs-ui-pill "main" :tone 'accent :icon "⎇"))
        (chip (romacs-ui-chip "v1")))
    (should (equal (substring-no-properties pill) " ⎇ main "))
    (should (eq (get-text-property 0 'face pill) 'romacs-ui-pill-accent))
    (should (equal (substring-no-properties chip) " v1 "))
    (should (eq (get-text-property 1 'face chip) 'romacs-ui-chip))
    (should (eq (get-text-property 1 'face (romacs-ui-chip "x" :tone 'error)) 'romacs-ui-chip-error))))

(ert-deftest romacs-ui-pill-keeps-the-text-s-own-face-first ()
  (let ((pill (romacs-ui-pill (propertize "b" 'face 'bold) :face 'romacs-ui-pill-info)))
    (should (equal (get-text-property 1 'face pill) '(bold romacs-ui-pill-info)))))

(ert-deftest romacs-ui-icon-role-without-a-glyph-drops-out ()
  (should (equal (substring-no-properties (romacs-ui-chip "x" :icon 'romacs-ui-tests-no-such-role)) " x ")))

(ert-deftest romacs-ui-fit-chips-collapses-overflow ()
  (let ((chips (list "aaaa " "bbbb " "cccc " "dddd ")))
    (should (equal (romacs-ui-fit-chips chips nil) "aaaa bbbb cccc dddd "))
    (should (equal (romacs-ui-fit-chips chips 20) "aaaa bbbb cccc dddd "))
    (should (equal (substring-no-properties (romacs-ui-fit-chips chips 14)) "aaaa bbbb +2 "))
    (should (equal (romacs-ui-fit-chips nil 3) ""))))

(ert-deftest romacs-ui-hue-face-is-stable-per-key ()
  (should (eq (romacs-ui-hue-face "ada") (romacs-ui-hue-face "ada")))
  (should (seq-contains-p romacs-ui-hue-faces (romacs-ui-hue-face 'anything)))
  (should (= (length romacs-ui-hue-faces) 8))
  (should (cl-every #'facep romacs-ui-hue-faces)))

;;;; Structure

(ert-deftest romacs-ui-kv-block-aligns-and-drops-empty-rows ()
  (let ((block (romacs-ui-kv-block '(("Head" . "main") ("Upstream" . "") ("Tag" . "v1") ("Gone")))))
    (should (equal (substring-no-properties block) "Head  main\nTag   v1\n"))
    (should (eq (get-text-property 0 'face block) 'romacs-ui-kv-label))
    (should (equal (substring-no-properties (romacs-ui-kv-block '(("A" . "x")) :label-width 4)) "A   x\n"))))

(ert-deftest romacs-ui-section-heading-parts ()
  (let ((open (romacs-ui-section-heading "Files" :count 3 :open t :rule t))
        (closed (romacs-ui-section-heading "Files" :icon "◆" :meta "+2")))
    (should (string-prefix-p "▾ Files  3  " (substring-no-properties open)))
    (should (equal (substring-no-properties closed) "▸ ◆ Files  +2"))
    (should (member '(space :align-to right :rule hairline) (romacs-ui-tests--runs open 'display)))
    (should-not (string-search "\n" open))))

(ert-deftest romacs-ui-callout-rails-each-line-on-a-band ()
  (let ((callout (romacs-ui-callout "one\ntwo" :tone 'warning :title "Heads up")))
    (should (equal (substring-no-properties callout) "▌ Heads up\n▌ one\n▌ two\n"))
    (should (equal (get-text-property 0 'face callout) '(romacs-ui-callout-rail-warning romacs-ui-callout-warning)))
    (should (memq 'romacs-ui-callout-warning (ensure-list (get-text-property (string-search "one" callout) 'face callout))))
    (should (memq 'romacs-ui-callout-warning (ensure-list (get-text-property (1- (length callout)) 'face callout))))))

(ert-deftest romacs-ui-callout-rail-is-one-gpu-bar-on-a-graphic-display ()
  ;; Batch keeps the `▌'; a graphic display draws each line's rail as a
  ;; full-height `rail' stretch, so the lines' rails meet with no notch.
  (should-not (get-text-property 0 'display (romacs-ui-callout "x")))
  (cl-letf (((symbol-function 'display-graphic-p) (lambda (&rest _) t)))
    (let ((callout (romacs-ui-callout "one\ntwo" :tone 'error :title "Failed")))
      (should (equal (substring-no-properties callout) "▌ Failed\n▌ one\n▌ two\n"))
      (dolist (start '(0 9 15))
        (should (equal (get-text-property start 'display callout) '(space :width 1 :rule rail)))
        (should (memq 'romacs-ui-callout-rail-error (ensure-list (get-text-property start 'face callout))))))))

(ert-deftest romacs-ui-state-slots-fill-two-columns ()
  (let ((slots (romacs-ui-state-slots (list "●" nil "!"))))
    (should (equal (substring-no-properties slots) " ●   ! "))
    (should (equal (get-text-property 2 'display slots) '(space :align-to 3)))))

;;;; Faces

(defconst romacs-ui-tests--themes
  '((dark :bg "#1e1e2e" :fg "#cdd6f4" :glass "#2a2a3c" :accent "#89b4fa" :success "#a6e3a1"
          :warning "#f9e2af" :error "#f38ba8" :muted "#6c7086" :mark "#ff5f59")
    (light :bg "#ffffff" :fg "#1f1f1f" :glass "#ededed" :accent "#3548cf" :success "#006800"
           :warning "#a0522d" :error "#a60000" :muted "#7f7f7f" :mark "#ff5f59")
    (low-contrast :bg "#3a3a3a" :fg "#8f8f8f" :glass "#444444" :accent "#7f8fa6" :success "#7f9f7f"
                  :warning "#a6977f" :error "#a67f7f" :muted "#5f5f5f" :mark "#ff5f59")
    (high-contrast :bg "#000000" :fg "#ffffff" :glass "#101010" :accent "#00d3d0" :success "#44df44"
                   :warning "#fec43f" :error "#ff5f59" :muted "#989898" :mark "#ff5f59"))
  "Palettes the derivation is held to: dark, light, low and high contrast.")

(defun romacs-ui-tests--attr (specs face key)
  "FACE's KEY in derived SPECS."
  (plist-get (alist-get face specs) key))

(defun romacs-ui-tests--floors (name colours)
  "Check the contrast floors of the faces derived from COLOURS, theme NAME."
  (let* ((specs (romacs-ui-faces-derive colours))
         (bg (plist-get colours :bg)) (glass (plist-get colours :glass))
         (surface (romacs-ui-tests--attr specs 'romacs-ui-pill :background))
         (check (lambda (face on minimum)
                  (let ((fg (romacs-ui-tests--attr specs face :foreground)))
                    (should (stringp fg))
                    (dolist (back on)
                      (ert-info ((format "%s %s on %s" name face back))
                        (should (>= (+ 0.01 (romacs-color-contrast fg back)) minimum))))))))
    (funcall check 'romacs-ui-rule (list bg glass) 1.6)
    (funcall check 'romacs-ui-rule-label (list bg glass) 4.5)
    (funcall check 'romacs-ui-kv-label (list bg glass) 4.5)
    (funcall check 'romacs-ui-section-heading (list bg glass) 7.0)
    (funcall check 'romacs-ui-mark (list bg glass) 3.0)
    (funcall check 'romacs-ui-beacon (list bg glass) 3.0)
    (funcall check 'tabulated-list-sort-indicator (list bg) 4.5)
    (dolist (tone romacs-ui-tones)
      (funcall check (romacs-ui-faces--tone-face 'pill tone) (list surface) 4.5)
      (funcall check (romacs-ui-faces--tone-face 'chip tone) (list bg glass) 4.5))
    ;; A light theme's gamut-starved hue (teal) reads lighter, at 4.5:1.
    (cl-loop for face across romacs-ui-hue-faces
             do (funcall check face (list bg) (if (romacs-ui-faces-light-p bg) 4.5 5.5)))
    (dolist (tone romacs-ui-callout-tones)
      (let ((tint (romacs-ui-tests--attr specs (romacs-ui-faces--tone-face 'callout tone) :background)))
        (funcall check (romacs-ui-faces--tone-face 'callout-rail tone) (list tint) 4.5)
        ;; Text keeps 7:1 on a band, or most of a low-contrast theme's own.
        (should (>= (+ 0.01 (romacs-color-contrast (plist-get colours :fg) tint))
                    (min 7.0 (* 0.85 (romacs-color-contrast (plist-get colours :fg) bg)))))))))

(ert-deftest romacs-ui-faces-part-a-light-themes-teal-and-warning ()
  ;; Catppuccin Latte: teal, starved of chroma, stands off green and blue
  ;; by lightness; an orange amber warning moves to a yellow ochre.
  (let* ((specs (romacs-ui-faces-derive '(:bg "#eff1f5" :fg "#4c4f69" :glass "#dddfe3" :accent "#1e66f5"
                                          :success "#40a02b" :warning "#9b610c" :error "#d20f39")))
         (lightness (lambda (face) (car (romacs-color-oklab (romacs-ui-tests--attr specs face :foreground))))))
    (should (> (funcall lightness 'romacs-ui-hue-4)
               (+ 0.02 (max (funcall lightness 'romacs-ui-hue-3) (funcall lightness 'romacs-ui-hue-5)))))
    (should (<= 72 (romacs-ui-faces--hue (romacs-ui-tests--attr specs 'romacs-ui-warning :foreground)) 100))))

(defconst romacs-ui-tests--row-themes
  '((rum :bg "#000000" :fg "#d4c5a0" :accent "#d48a20" :success "#00b8ad" :warning "#e89e30"
         :error "#c97054" :muted "#756b59" :hl-line "#2a1b06")
    (everforest :bg "#2d353b" :fg "#d3c6aa" :accent "#7fbbb3" :success "#7fbbb3" :warning "#dbbc7f"
                :error "#e67e80" :muted "#778087" :hl-line "#353e44")
    (matte-black :bg "#121212" :fg "#bebebe" :accent "#e68e0d" :success "#e68e0d" :warning "#e0483f"
                 :error "#d35f5f" :muted "#636363" :hl-line "#1e1e1e")
    (latte :bg "#eff1f5" :fg "#4c4f69" :accent "#1e66f5" :success "#1b63f1" :warning "#9b610c"
           :error "#d20f39" :muted "#878b9a" :hl-line "#dde0e7"))
  "Palettes whose current line stands barely off the background, as the
themes Rum, Everforest, Matte Black and Catppuccin Latte realise them.")

(ert-deftest romacs-ui-faces-an-unfocused-row-is-calmer ()
  ;; Between the background and the current line's band, quieter than it,
  ;; yet standing off the background; with no band, not derived, so it
  ;; inherits the focused row's.
  (pcase-dolist (`(,name . ,colours) romacs-ui-tests--row-themes)
    (ert-info ((format "%s" name))
      (let* ((bg (plist-get colours :bg)) (hl-line (plist-get colours :hl-line))
             (derived (romacs-ui-faces-derive colours))
             (active (romacs-ui-tests--attr derived 'romacs-ui-row-active :background))
             (row (romacs-ui-tests--attr derived 'romacs-ui-row-inactive :background))
             (active-lift (romacs-color-contrast active bg))
             (lift (romacs-color-contrast row bg)))
        (should (>= (+ 0.005 active-lift) (if (romacs-ui-faces-light-p bg) 1.22 1.38)))
        (should (< lift active-lift))
        (should (>= (+ 0.005 lift) (if (romacs-ui-faces-light-p bg) 1.11 1.19)))
        ;; Clearly quieter than active row itself.
        (should (< (- lift 1.0) (* 0.60 (- active-lift 1.0))))
        ;; Between bg and active in lightness too.
        (should (< (min (car (romacs-color-oklab bg)) (car (romacs-color-oklab active)))
                   (car (romacs-color-oklab row))
                   (max (car (romacs-color-oklab bg)) (car (romacs-color-oklab active)))))
        ;; Marked-row indicator stays legible on bg, active, marked, and marked-active.
        (should (romacs-ui-tests--attr derived 'romacs-ui-row-marked-indicator :foreground))
        ;; Table muted text steps visibly back from primary text on every theme.
        (let* ((fg (plist-get colours :fg))
               (muted (romacs-ui-tests--attr derived 'romacs-ui-row-muted :foreground))
               (dl (abs (- (car (romacs-color-oklab fg)) (car (romacs-color-oklab muted))))))
          (should (>= (+ 0.005 (romacs-color-contrast muted bg)) 3.5))
          (should (>= dl 0.14))))))
  (let ((colours (cdr (assq 'rum romacs-ui-tests--row-themes))))
    (should (romacs-ui-tests--attr (romacs-ui-faces-derive colours) 'tabulated-list-header-hover :background))
    (should-not (assq 'romacs-ui-row-inactive (romacs-ui-faces-derive (plist-put (copy-sequence colours) :hl-line nil))))))

(ert-deftest romacs-ui-faces-a-marked-row-is-calm-and-apart ()
  ;; A low-chroma band, never an error's red nor a neon purple, in a hue
  ;; apart from the current line's, quieter than the focused cursor row,
  ;; while marked+cursor lifts by a full cursor step above marked alone.
  (pcase-dolist (`(,name . ,colours) romacs-ui-tests--row-themes)
    (ert-info ((format "%s" name))
      (let* ((bg (plist-get colours :bg)) (fg (plist-get colours :fg))
             (derived (romacs-ui-faces-derive colours))
             (active (romacs-ui-tests--attr derived 'romacs-ui-row-active :background))
             (band (romacs-ui-tests--attr derived 'romacs-ui-row-marked :background))
             (band-active (romacs-ui-tests--attr derived 'romacs-ui-row-marked-active :background))
             (active-c (romacs-color-contrast active bg))
             (band-c (romacs-color-contrast band bg))
             (band-active-c (romacs-color-contrast band-active bg))
             (hue (romacs-ui-faces--hue band 0.005))
             (hl-line (romacs-ui-faces--hue (plist-get colours :hl-line) 0.025)))
        (should (>= (+ 0.005 band-c) (if (romacs-ui-faces-light-p bg) 1.07 1.14)))
        ;; Marked alone stays quieter than the active cursor (at most ~55% of its lift).
        (should (<= (- band-c 1.0) (* 0.55 (- active-c 1.0))))
        ;; Marked+cursor adds at least a full cursor step above marked alone.
        (should (>= (- band-active-c band-c) (* 0.85 (- active-c 1.0))))
        (should (> band-active-c active-c))
        (should (>= (romacs-color-contrast fg band-active) 4.5))
        (should (< (nth 1 (romacs-color--lch band)) 0.06))
        (should (romacs-ui-faces--in-band-p hue '(110 . 260)))
        (should (or (null hl-line) (romacs-ui-faces--apart-p hue (list hl-line) 40)))
        (should (>= (romacs-color-contrast fg band) 4.5))))))

(ert-deftest romacs-ui-faces-floor-contrast-on-every-theme ()
  (pcase-dolist (`(,name . ,colours) romacs-ui-tests--themes)
    (romacs-ui-tests--floors name colours)))

(defconst romacs-ui-tests--accent-themes
  '((rum :bg "#000000" :fg "#d4c5a0" :glass "#141414" :accent "#d48a20" :success "#9cbd6f"
         :warning "#e89e30" :error "#ff5f59" :muted "#756b59")
    (nord :bg "#2e3440" :fg "#d8dee9" :glass "#3b4252" :accent "#88c0d0" :success "#a3be8c"
          :warning "#ebcb8b" :error "#bf616a" :muted "#4c566a"))
  "Palettes whose accent sits on a state's hue: Rum's amber on warning,
Nord's frost cyan on info.")

(defconst romacs-ui-tests--collapsing-themes
  '((matte-black :bg "#121212" :fg "#bebebe" :glass "#1e1e1e" :accent "#e68e0d" :success "#e68e0d"
                 :warning "#d35f5f" :error "#d35f5f" :muted "#333333")
    (latte :bg "#eff1f5" :fg "#4c4f69" :glass "#e6e9ef" :accent "#1e66f5" :success "#1e66f5"
           :warning "#df8e1d" :error "#d20f39" :muted "#acb0be"))
  "Palettes whose own states collapse: success in the accent, warning red.")

(defun romacs-ui-tests--hue-of (specs face)
  "The Oklch hue of FACE's derived foreground in SPECS."
  (romacs-ui-faces--hue (romacs-ui-tests--attr specs face :foreground)))

(ert-deftest romacs-ui-faces-keep-states-apart-in-hue ()
  (pcase-dolist (`(,name . ,colours) (append romacs-ui-tests--themes romacs-ui-tests--collapsing-themes
                                             romacs-ui-tests--accent-themes))
    (ert-info ((format "%s" name))
      (let* ((specs (romacs-ui-faces-derive colours))
             (hue (lambda (tone) (romacs-ui-tests--hue-of specs (intern (format "romacs-ui-%s" tone)))))
             (success (funcall hue 'success)) (warning (funcall hue 'warning))
             (error (funcall hue 'error)) (info (funcall hue 'info))
             (accent (romacs-ui-faces--hue (plist-get colours :accent))))
        (should (<= 100 success 190))
        (should (<= 40 warning 105))
        (should (romacs-ui-faces--in-band-p error '(330 . 50)))
        (should (romacs-ui-faces--apart-p success (list warning info error accent) 25))
        (should (romacs-ui-faces--apart-p warning (list error) 25))
        (should (romacs-ui-faces--apart-p info (list accent success) 25))
        ;; The mark is never an alarm's red.
        (should (romacs-ui-faces--apart-p (romacs-ui-tests--hue-of specs 'romacs-ui-mark) (list error) 30))
        (romacs-ui-tests--floors name colours)
        (should (>= (+ 0.01 (romacs-color-contrast (romacs-ui-tests--attr specs 'romacs-ui-muted :foreground)
                                                   (plist-get colours :bg)))
                    3.5))))))

(ert-deftest romacs-ui-faces-keep-warning-and-info-off-the-accent ()
  ;; An amber accent (Rum, Matte Black) moves warning to a yellow gold, a
  ;; frost cyan one (Nord, about 218 degrees) info to cobalt: all six
  ;; tones tell apart at a glance.
  (pcase-dolist (`(,name . ,colours) (append romacs-ui-tests--accent-themes romacs-ui-tests--collapsing-themes))
    (ert-info ((format "%s" name))
      (let* ((specs (romacs-ui-faces-derive colours))
             (accent (romacs-ui-faces--hue (plist-get colours :accent)))
             (hue (lambda (tone) (romacs-ui-tests--hue-of specs (intern (format "romacs-ui-%s" tone))))))
        (should (romacs-ui-faces--apart-p (funcall hue 'warning) (list accent) 30))
        (should (romacs-ui-faces--apart-p (funcall hue 'info) (list accent (funcall hue 'error) (funcall hue 'warning)) 30))))))

(ert-deftest romacs-ui-faces-wheel-spreads-eight-hues ()
  (should (equal romacs-ui-hues (number-sequence 20 335 45)))
  (dolist (colours (list (cdr (assq 'dark romacs-ui-tests--themes)) (cdr (assq 'latte romacs-ui-tests--collapsing-themes))))
    (let* ((specs (romacs-ui-faces-derive colours))
           (hues (mapcar (lambda (face) (romacs-ui-tests--hue-of specs face)) romacs-ui-hue-faces)))
      (should (cl-every #'numberp hues))
      (cl-loop for (h . rest) on hues do (should (romacs-ui-faces--apart-p h rest 35))))))

(ert-deftest romacs-ui-faces-tint-callouts-at-one-weight ()
  ;; One Oklch lightness step off the background (up on a dark theme, at
  ;; least to 0.2 near black; down on a light one), one low chroma, a hue
  ;; of its own per tone.
  (pcase-dolist (`(,name . ,colours) (append (list (assq 'dark romacs-ui-tests--themes))
                                             romacs-ui-tests--accent-themes romacs-ui-tests--collapsing-themes))
    (ert-info ((format "%s" name))
      (let* ((specs (romacs-ui-faces-derive colours))
             (bg (car (romacs-color-oklab (plist-get colours :bg))))
             (tints (mapcar (lambda (tone) (romacs-ui-tests--attr specs (romacs-ui-faces--tone-face 'callout tone) :background))
                            romacs-ui-callout-tones)))
        (should (= (length (delete-dups (copy-sequence tints))) (length tints)))
        (dolist (tint tints)
          (pcase-let ((`(,l ,a ,b) (romacs-color-oklab tint)))
            (should (< (sqrt (+ (* a a) (* b b))) 0.045))
            (if (< bg 0.5)
                (should (< (abs (- l (max (+ bg 0.045) 0.2))) 0.012))
              (should (< (abs (- l (- bg 0.035))) 0.006)))))))))

(ert-deftest romacs-ui-faces-cover-every-face-and-tint-callouts ()
  (let ((specs (romacs-ui-faces-derive (cdr (assq 'dark romacs-ui-tests--themes)))))
    (dolist (spec specs) (should (facep (car spec))))
    (should (= (length specs) (length (delete-dups (mapcar #'car specs)))))
    (should (assq 'romacs-ui-flash specs))
    (should (plist-get (alist-get 'romacs-ui-chip-accent specs) :box))
    (should-not (equal (romacs-ui-tests--attr specs 'romacs-ui-callout-info :background)
                       (romacs-ui-tests--attr specs 'romacs-ui-callout-error :background)))))

(ert-deftest romacs-ui-faces-without-colours-keep-their-defaults ()
  (should-not (romacs-ui-faces-derive '(:bg nil :fg nil)))
  (should-not (romacs-ui-faces-derive '(:bg "#000000"))))

(ert-deftest romacs-ui-faces-refresh-sets-specs-once ()
  (let ((saved (get 'romacs-ui-rule 'face-defface-spec)) (sets 0))
    (unwind-protect
        (cl-letf (((symbol-function 'romacs-ui-faces-colours)
                   (lambda () (cdr (assq 'light romacs-ui-tests--themes))))
                  ((symbol-function 'face-spec-set)
                   (let ((orig (symbol-function 'face-spec-set)))
                     (lambda (face spec &rest args)
                       (when (eq face 'romacs-ui-rule) (cl-incf sets))
                       (apply orig face spec args)))))
          (romacs-ui-faces-refresh)
          (should (stringp (plist-get (cdar (get 'romacs-ui-rule 'face-defface-spec)) :foreground)))
          (romacs-ui-faces-refresh)
          (should (<= sets 1)))
      (face-spec-set 'romacs-ui-rule saved 'face-defface-spec))))

(ert-deftest romacs-ui-faces-follow-the-chrome ()
  (should (memq #'romacs-ui-faces-refresh romacs-chrome-faces-functions)))

(ert-deftest romacs-ui-kit-files-carry-no-raw-colours ()
  (dolist (file '("romacs-ui.el" "romacs-ui-faces.el" "romacs-ui-motion.el" "romacs-ui-showcase.el"))
    (with-temp-buffer
      (insert-file-contents (locate-library file t))
      (goto-char (point-min))
      (should-not (re-search-forward "\"#[[:xdigit:]]\\{3,6\\}\"\\|\"gr[ae]y[0-9]+\"" nil t)))))

(provide 'romacs-ui-tests)
;;; romacs-ui-tests.el ends here
