//! The GUI's frame on its display against pinned GNU pgtk's, `emacs -Q
//! --font "PlemolJP Console NF-14"` (19 pixels) with that one font file
//! added to the gate's Fontconfig: a face no host lists, which the test
//! registers, so its answers are the fixture's own.
use super::*;
use romacs_vm::Vm;

const FONT: &str = "-TWR-PlemolJP Console NF-regular-normal-normal-*-19-*-*-*-d-0-iso10646-1";

fn displayed() -> Vm {
    assert!(romacs_font::register_font_file(romacs_test_fonts::plemol_jp_console_nf_regular()));
    let mut vm = Vm::new();
    vm.set_frame_geometry(1200, 800, 24, 10).unwrap();
    vm.set_display_host(Some(Box::new(Display::new().unwrap())));
    vm.eval_source("(progn (internal-set-lisp-face-attribute 'default :family \"PlemolJP Console NF\" (selected-frame))
                               (internal-set-lisp-face-attribute 'default :height 140 (selected-frame)))").unwrap();
    vm
}
fn printed(vm: &mut Vm, source: &str) -> String {
    vm.eval_source(source).unwrap_or_else(|e| panic!("{source}: {e}")).display().unwrap()
}

/// An icon resolves to Romacs's icon font (romacs-icon-font,
/// ledger/divergences VM2-MODE-LINE) by the font's own family, which the
/// layout asks first for every icon (`romacs_layout::resolve_icon`): a
/// Nerd Font installed on the host draws the same codepoints, and a
/// fallback for another family may pick that one.
#[test]
fn an_icon_resolves_to_the_icon_font() {
    assert_eq!(register_bundled_fonts(), Vec::<String>::new());
    let icon_font = || icon_font_dirs().into_iter().find_map(|dir| romacs_icon_font::file_in(&dir).ok()).unwrap();
    assert!(icon_font().is_file());
    let mut resolver = FontResolver::new().unwrap();
    let icon = resolver.resolve_char(&FontRequest::new(romacs_icon_font::FAMILY, 15.0), '\u{F0CFB}').unwrap();
    let file = icon.font.identity.file_path.clone().unwrap();
    assert_eq!(std::path::Path::new(&file).canonicalize().unwrap(), icon_font().canonicalize().unwrap());
    assert_ne!(icon.glyph.glyph_id.get(), 0, "the glyph, not .notdef");
}

#[test]
fn a_frame_on_the_display_is_a_pgtk_frame() {
    let mut vm = displayed();
    // Until the session opens the display: the batch chain's initial
    // terminal.
    assert_eq!(printed(&mut vm, "(list (framep (selected-frame)) (window-system) (frame-initial-p) (frame-parameter nil 'font))"),
               r#"(t nil t "tty")"#);
    assert!(vm.open_display());
    assert_eq!(printed(&mut vm, "(list (framep (selected-frame)) (frame-live-p (selected-frame)) (window-system)
                                          (terminal-live-p nil) (frame-initial-p) (frame-parameter nil 'window-system)
                                          (frame-parameter nil 'font-backend) (frame-parameter nil 'font))"),
               format!(r#"(pgtk pgtk pgtk pgtk nil pgtk (ftcrhb) "{FONT}")"#));
}

/// `alpha` and `alpha-background` against pinned GNU's X11 frame, whose
/// setters are pgtk's (frame.c `gui_set_alpha`, `gui_set_alpha_background`):
/// each value is stored, then validated; painting gets the background
/// opacity the last valid setter applied, and every valid `alpha` setter
/// reaches the window, as GNU's `set_frame_alpha_hook`. Without a window
/// `romacs--debug-lose-device` asks the open display to lose its device:
/// t when the display took it, nil before the display opens or when it
/// has no device to lose.
#[test]
fn losing_the_device_is_asked_of_the_open_display() {
    let asked = std::rc::Rc::new(std::cell::Cell::new(0));
    let seen = asked.clone();
    let mut vm = displayed();
    vm.set_display_host(Some(Box::new(Display::new().unwrap().with_lose_device_hook(move || {
        seen.set(seen.get() + 1);
        true
    }))));
    assert_eq!((printed(&mut vm, "(romacs--debug-lose-device)"), asked.get()), ("nil".into(), 0));
    assert!(vm.open_display());
    assert_eq!((printed(&mut vm, "(romacs--debug-lose-device)"), asked.get()), ("t".into(), 1));
    vm.set_display_host(Some(Box::new(Display::new().unwrap())));
    assert!(vm.open_display());
    assert_eq!(printed(&mut vm, "(romacs--debug-lose-device)"), "nil");
}

/// system they are only stored.
#[test]
fn opacity_parameters_validate_as_gnu_and_reach_the_window() {
    let setters = std::rc::Rc::new(std::cell::RefCell::new(vec![]));
    let seen = setters.clone();
    let mut vm = displayed();
    vm.set_display_host(Some(Box::new(Display::new().unwrap().with_alpha_hook(move |frame, alpha, limit| seen.borrow_mut().push((frame, alpha, limit))))));
    let set = |vm: &mut Vm, alist: &str| printed(vm, &format!(
        "(list (condition-case e (modify-frame-parameters nil '{alist}) (error e))
                   (frame-parameter nil 'alpha-background) (frame-parameter nil 'alpha))"));
    let background = |vm: &mut Vm| vm.frame_snapshot(1200, 800).unwrap().background_alpha;
    assert_eq!(set(&mut vm, "((alpha-background . 101) (alpha . 300))"), "(nil 101 300)");
    assert_eq!((background(&mut vm), setters.borrow().len()), (1.0, 0));
    assert!(vm.open_display());
    assert_eq!(printed(&mut vm, "(list frame-alpha-lower-limit (assq 'alpha (frame-parameters))
                                          (assq 'borders-respect-alpha-background (frame-parameters)))"),
               "(20 (alpha . 300) (borders-respect-alpha-background))");
    assert_eq!(set(&mut vm, "((alpha-background . 80))"), "(nil 80 300)");
    assert_eq!(background(&mut vm).to_bits(), 0.8_f32.to_bits());
    assert_eq!(set(&mut vm, "((alpha-background . 101))"), "((args-out-of-range 0 100) 101 300)");
    assert_eq!(set(&mut vm, "((alpha-background . 1.5))"), "((args-out-of-range 0.0 1.0) 1.5 300)");
    assert_eq!(set(&mut vm, "((alpha-background . \"80\"))"), r#"((wrong-type-argument numberp "80") "80" 300)"#);
    assert_eq!(background(&mut vm).to_bits(), 0.8_f32.to_bits(), "a refused value leaves the applied one");
    // Both setters of one call reach the window, the later last.
    assert_eq!(set(&mut vm, "((alpha) (alpha . (50 . 70)))"), "(nil \"80\" nil)");
    assert_eq!(*setters.borrow(), [(1, [0.5, 0.7], 0.2), (1, [-1.0, -1.0], 0.2)]);
    // Stored in reverse order, each before its handler: `alpha' signals
    // and `alpha-background' is never reached.
    assert_eq!(set(&mut vm, "((alpha-background . 40) (alpha . (a . 50)))"),
               "((wrong-type-argument numberp a) \"80\" (a . 50))");
    assert_eq!(setters.borrow().len(), 2);
    assert_eq!(set(&mut vm, "((alpha-background))"), "(nil nil (a . 50))");
    assert_eq!(background(&mut vm).to_bits(), 1.0_f32.to_bits());
}

#[test]
fn fonts_open_and_answer_as_gnu_pgtk_s() {
    let mut vm = displayed();
    vm.open_display();
    // The frame's font, its file by base name.
    assert_eq!(printed(&mut vm, "(let ((info (font-info (frame-parameter nil 'font))))
            (aset info 12 (file-name-nondirectory (aref info 12))) (aset info 13 (car (aref info 13))) info)"),
        format!(r#"["{FONT}" "PlemolJP Console NF:pixelsize=19:foundry=TWR:weight=regular:slant=normal:width=normal:spacing=90:scalable=true" 19 24 0 0 0 10 19 5 10 10 "PlemolJPConsoleNF-Regular-v3.1.0.ttf" opentype]"#));
    assert_eq!(printed(&mut vm, "(let ((info (font-info \"PlemolJP Console NF:pixelsize=30\")) (i 12) items)
            (while (> i 2) (setq i (1- i) items (cons (aref info i) items))) items)"),
               "(30 36 0 0 0 16 29 7 16 16)");
    assert_eq!(printed(&mut vm, "(let ((otf (font-get (car (internal-char-font nil ?a)) :otf))) (list (length (car otf)) (car (car (car otf))) (car (car (cdr otf)))))"),
               "(6 DFLT DFLT)");
    // λ and a: the frame's font and GNU's glyph codes.
    assert_eq!(printed(&mut vm, "(let ((lambda (internal-char-font nil 955)) (a (internal-char-font nil 97)) (font (frame-parameter nil 'font)))
            (list (list (fontp (car lambda) 'font-object) (equal (font-xlfd-name (car lambda)) font) (cdr lambda))
                  (list (fontp (car a) 'font-object) (equal (font-xlfd-name (car a)) font) (cdr a))))"),
               "((t t 439) (t t 68))");
    assert_eq!(printed(&mut vm, "(let ((e (find-font (font-spec :family \"PlemolJP Console NF\"))))
            (list (fontp e 'font-entity) (font-get e :family) (font-get e :weight) (font-get e :slant) (font-get e :foundry)
                  (font-get e :spacing) (font-get e :registry) (font-get e :size)
                  (find-font (font-spec :family \"PlemolJP Console NF\" :weight 'bold))))"),
               "(t PlemolJP Console NF regular normal TWR 90 iso10646-1 0 nil)");
    assert_eq!(printed(&mut vm, "(list (find-font (font-spec :family \"NoSuchFontXYZ\")) (font-info \"NoSuchFontXYZ-12\")
            (and (member \"PlemolJP Console NF\" (font-family-list)) t))"), "(nil nil t)");
    assert_eq!(printed(&mut vm, "(equal (font-xlfd-name (font-at 1 nil \"a\\u03bb\")) (frame-parameter nil 'font))"), "t");
}

/// font.c `font_open_entity`: a font opened again at its size is the
/// object opened first, until `clear-font-cache`. So asking for one
/// is a lookup: `char-displayable-p` (`internal-char-font`) in a header
/// line, evaluated at every redisplay, made a whole font-object each
/// time (its names and OpenType tables), the most garbage an idle
/// session made.
#[test]
fn a_font_opened_again_is_the_same_object() {
    let mut vm = displayed();
    vm.open_display();
    assert_eq!(printed(&mut vm, "(let* ((first (car (internal-char-font nil ?a))) (before (memory-use-counts)))
            (dotimes (_ 50) (internal-char-font nil 955))
            (list (eq first (car (internal-char-font nil 955)))
                  (< (- (car (memory-use-counts)) (car before)) 200)
                  (= (nth 4 (memory-use-counts)) (nth 4 before))
                  (progn (clear-font-cache) (eq first (car (internal-char-font nil ?a))))
                  (equal (font-xlfd-name first) (font-xlfd-name (car (internal-char-font nil ?a))))))"),
               "(t t t nil t)");
}

/// xfaces.c `Fface_font`: on the display every face names the font
/// painting draws it with, from the face's family and pixel size, and
/// that font opens, so `window-font-width` (font.c `font-info` of
/// `face-font`), by which a chat sizes its tables in `fixed-pitch`,
/// measures a face other than `default` instead of signalling. A face
/// the display theme does not hold paints, and so names, the default
/// face's font.
#[test]
fn every_face_names_the_font_it_draws() {
    let mut vm = displayed();
    vm.open_display();
    assert_eq!(printed(&mut vm, "(progn (internal-make-lisp-face 'rt-big) (internal-make-lisp-face 'rt-big (selected-frame))
            (internal-set-lisp-face-attribute 'rt-big :height 280 (selected-frame))
            (internal-set-lisp-face-attribute 'rt-big :weight 'bold t)
            (let ((font (face-font 'rt-big)))
              (list font (aref (font-info font) 2) (aref (font-info font) 11)
                    (equal (face-font \"default\" nil ?a) (frame-parameter nil 'font)) (face-font 'rt-big t)
                    (progn (internal-make-lisp-face 'rt-empty) (equal (face-font 'rt-empty) (frame-parameter nil 'font)))
                    (condition-case e (face-font 'rt-big nil 'x) (error e)) (condition-case e (face-font 'rt-nosuch) (error e)))))"),
               r#"("-TWR-PlemolJP Console NF-regular-normal-normal-*-37-*-*-*-d-0-iso10646-1" 37 20 t (bold) t (wrong-type-argument characterp x) (error "Invalid face" rt-nosuch))"#);
}

/// The init's `initial-frame-alist` and `default-frame-alist` reach the
/// display's frame once, before `window-setup-hook`, on both of
/// startup's paths, so the hook's own setting stays: pinned GNU X11
/// with this init answers (80 90 50) with and without the screen.
#[test]
fn startup_applies_the_inits_frame_alists_once() {
    for screen in ["nil", "t"] {
        let answer = crate::evaluator::on_evaluator(move || {
            let mut vm = displayed();
            let home = crate::test_home::private_home(&mut vm, &format!("fonts-alists-{screen}"));
            let started = crate::startup::initialize_loadup(&mut vm, crate::startup::Launch::Loadup, None).unwrap();
            printed(&mut vm, &format!("(progn (setq inhibit-startup-screen {screen})
                    (setf (alist-get 'alpha-background default-frame-alist) 80)
                    (setq initial-frame-alist '((alpha . 90)))
                    (defvar probe-seen nil)
                    (add-hook 'window-setup-hook
                      (lambda ()
                        (setq probe-seen (list (frame-parameter nil 'alpha-background) (frame-parameter nil 'alpha)))
                        (set-frame-parameter nil 'alpha-background 50)))
                    t)"));
            crate::startup::finish_loadup(&mut vm, &started).unwrap();
            let answer = printed(&mut vm, "(append probe-seen (list (frame-parameter nil 'alpha-background)))");
            let background = vm.frame_snapshot(1200, 800).unwrap().background_alpha;
            let _ = std::fs::remove_dir_all(&home);
            (answer, background)
        });
        assert_eq!(answer, ("(80 90 50)".to_owned(), 0.5), "inhibit-startup-screen {screen}");
    }
}

/// `--loadup` on the GUI's display: the session puts the frame on it, a
/// `pgtk` frame as pinned GNU pgtk's, and a user's init, which turns
/// prettify-symbols on in Lisp modes, lets startup finish: prettify asks
/// `char-displayable-on-frame-p` about λ, which needs `fontp`, when
/// *scratch* takes `initial-major-mode`, and then `emacs-startup-hook`
/// runs; and the mode line's `%z` shows a buffer's coding, as on a
/// window-system frame. Pinned GNU pgtk with this init: (pgtk pgtk pgtk
/// t (lisp-interaction-mode t) (t t t) "UU:") for `%z%Z`; Romacs drops
/// `%Z` (ledger/divergences VM2-G1B), so `%z` alone is checked. Then pgtk-win.el's
/// selection methods keep this session's CLIPBOARD until another
/// program copies, and frame.el and browse-url dispatch to the pgtk
/// primitives: GNU pgtk on Wayland reports an undecorated frame at
/// (0 . 0) and `"GdkWaylandDisplay"`.
#[test]
fn loadup_on_the_display_finishes_startup_with_the_prettify_init() {
    let answer = crate::evaluator::on_evaluator(|| {
        let mut vm = displayed();
        let home = crate::test_home::private_home(&mut vm, "fonts-prettify");
        let started = crate::startup::initialize_loadup(&mut vm, crate::startup::Launch::Loadup, None).unwrap();
        printed(&mut vm, "(progn (add-hook 'emacs-lisp-mode-hook #'prettify-symbols-mode)
                (add-hook 'emacs-startup-hook (lambda () (setq prettify-startup-ran t))) t)");
        crate::startup::finish_loadup(&mut vm, &started).unwrap();
        let answer = printed(&mut vm, "(list window-system initial-window-system (framep (selected-frame)) (bound-and-true-p prettify-startup-ran)
                (with-current-buffer \"*scratch*\" (list major-mode prettify-symbols-mode))
                (list (fontp (char-displayable-p 955)) (char-displayable-on-frame-p 955) (char-displayable-p ?a))
                (with-temp-buffer (setq buffer-file-coding-system 'utf-8-unix) (format-mode-line \"%z\")))");
        // pgtk-win.el's selection methods: this session's CLIPBOARD until
        // another program copies; frame.el's and browse-url's pgtk
        // dispatch on an undecorated Wayland frame.
        let pgtk = printed(&mut vm, "(let ((desktop nil))
                (cl-letf (((symbol-function 'romacs--clipboard-set) (lambda (text) (setq desktop text)))
                          ((symbol-function 'romacs--clipboard-text) (lambda () desktop)))
                  (gui-set-selection 'CLIPBOARD \"A\")
                  (let ((mine (list desktop (gui-get-selection 'CLIPBOARD) (gui-backend-selection-owner-p 'CLIPBOARD))))
                    (setq desktop \"B\")
                    (list mine (gui-get-selection 'CLIPBOARD) (gui-backend-selection-owner-p 'CLIPBOARD)
                          ;; Copied again, then the desktop holds no text.
                          (progn (gui-set-selection 'CLIPBOARD \"C\") (setq desktop nil)
                                 (list (gui-get-selection 'CLIPBOARD) (gui-backend-selection-owner-p 'CLIPBOARD)))
                          (frame-edges nil 'outer-edges) (cdr (assq 'outer-size (frame-geometry)))
                          (mouse-absolute-pixel-position) (let ((romacs-pgtk--display-class \"GdkWaylandDisplay\")) (pgtk-backend-display-class))))))");
        let answer = format!("{answer} {pgtk}");
        let _ = std::fs::remove_dir_all(&home);
        answer
    });
    assert_eq!(answer, r#"(pgtk pgtk pgtk t (lisp-interaction-mode t) (t t t) "U") (("A" "A" t) "B" nil (nil nil) (0 0 1200 800) (1200 . 800) (0 . 0) "GdkWaylandDisplay")"#);
}

/// A queued decode of a multi-frame image flushed before it starts
/// leaves nothing in the decoder's sequence cache: its reservation,
/// taken when it was queued, fences it.
#[test]
fn a_flushed_queued_decode_does_not_refill_the_sequence_cache() {
    let root = std::env::temp_dir().join(format!("romacs-hold-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let hold = root.join("hold");
    std::fs::write(&hold, "").unwrap();
    let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("harness/fixtures/images");
    let mut vm = displayed();
    let mut display = Display::new().unwrap();
    assert!(display.images.start_worker(Some(hold.clone())));
    let decoder = display.images.decoder.clone();
    vm.set_display_host(Some(Box::new(display)));
    assert!(vm.open_display());
    vm.eval_source(&format!(r#"(insert (propertize " " 'display '(image :type gif :file "{}")))"#,
                            fixtures.join("anim.gif").display())).unwrap();
    let shown = vm.frame_snapshot(1200, 800).unwrap().windows[0].snapshot.images[0];
    assert!(shown.width > 0, "laid out from its header while queued");
    printed(&mut vm, "(clear-image-cache)");
    std::fs::remove_file(&hold).unwrap();
    // The worker decodes in order: a later decode waited for means the
    // flushed one ran.
    printed(&mut vm, &format!(r#"(image-size '(image :type png :file "{}") t)"#, fixtures.join("plain.png").display()));
    vm.land_images().unwrap();
    assert_eq!(decoder.cached_size_bytes(), 0);
}

/// `romacs-image-header-size' answers what `image-size' does in pixels
/// for every fixture whose header gives its size, and nil for the rest,
/// without decoding.
#[test]
fn the_header_size_is_the_image_size() {
    let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("harness/fixtures/images");
    let mut vm = displayed();
    assert!(vm.open_display());
    let mut rows = vec![];
    let mut names: Vec<_> = std::fs::read_dir(&fixtures).unwrap().map(|e| e.unwrap().path()).collect();
    names.sort();
    for path in names {
        let (file, kind) = (path.display().to_string(), path.extension().unwrap().to_string_lossy().replace("jpg", "jpeg"));
        let probed = printed(&mut vm, &format!(r#"(romacs-image-header-size "{file}")"#));
        let size = printed(&mut vm, &format!(r#"(image-size '(image :type {kind} :file "{file}") t)"#));
        rows.push(format!("{} {probed} {size}", path.file_name().unwrap().to_string_lossy()));
    }
    assert_eq!(rows, [
        "alpha.png (32 . 20) (32 . 20)", "anim.gif (16 . 12) (16 . 12)", "anim.webp (16 . 12) (16 . 12)",
        "corrupt.png nil (30 . 30)", "current.svg (20 . 20) (20 . 20)", "dot.xpm nil (6 . 4)",
        "photo.jpg (48 . 30) (48 . 30)", "plain.png (40 . 24) (40 . 24)", "sized.svg (60 . 30) (60 . 30)",
        "star.svg (16 . 16) (16 . 16)", "star.xbm nil (8 . 4)", "viewbox.svg (120 . 40) (120 . 40)",
    ]);
    assert_eq!(printed(&mut vm, r#"(romacs-image-header-size "/nonexistent.png")"#), "nil");
}

#[test]
fn headless_arg_detection_skips_font_registration_only_for_headless_modes() {
    let headless = |argv: &[&str]| is_headless_args(argv.iter().map(std::ffi::OsString::from));
    assert!(headless(&["romacs", "-Q", "--batch", "--eval", "(princ 1)"]));
    assert!(headless(&["romacs", "-batch"]));
    assert!(headless(&["romacs", "--world-store", "/w", "--batch"]));
    assert!(headless(&["romacs", "--loadup", "--world-build"]));
    assert!(headless(&["romacs", "--compile-lisp", "foo.el"]));
    assert!(headless(&["romacs", "--isolate", "0"]));
    assert!(!headless(&["romacs", "--loadup"]));
    assert!(!headless(&["romacs", "--loadup", "--", "--batch"]));
    assert!(!headless(&["romacs", "--loadup", "--eval", "--batch"]));
    assert!(!headless(&["romacs", "--world-store", "--batch", "--loadup"]));
    assert!(!headless(&["test-bin", "batch", "--exact"]));
}

#[test]
fn register_icon_font_reuses_warm_cache_and_repairs_same_length_corruption() {
    let dir = std::env::temp_dir().join(format!("romacs-icon-repair-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let path = romacs_icon_font::path_in(&dir);

    // Cold start writes the file and registers it once.
    let mut calls = 0;
    register_icon_font_in(std::slice::from_ref(&dir), |p| {
        calls += 1;
        p == path && std::fs::read(p).is_ok_and(|b| b == romacs_icon_font::TTF)
    }).unwrap();
    assert_eq!(calls, 1);

    // Warm cache reuses the file without rewriting it.
    let mtime = std::fs::metadata(&path).unwrap().modified().unwrap();
    register_icon_font_in(std::slice::from_ref(&dir), |_| true).unwrap();
    assert_eq!(std::fs::metadata(&path).unwrap().modified().unwrap(), mtime);

    // Same-length mid-file corruption is caught and atomically repaired
    // before Fontconfig registration is even attempted.
    let mut damaged = romacs_icon_font::TTF.to_vec();
    let mid = damaged.len() / 2;
    damaged[mid..mid + 4096].fill(0);
    std::fs::write(&path, &damaged).unwrap();
    let mut attempts = 0;
    register_icon_font_in(std::slice::from_ref(&dir), |p| {
        attempts += 1;
        std::fs::read(p).is_ok_and(|b| b == romacs_icon_font::TTF)
    }).unwrap();
    assert_eq!(attempts, 1);
    assert_eq!(std::fs::read(&path).unwrap(), romacs_icon_font::TTF);

    // When the primary directory cannot be written or repaired, falls back
    // to the next directory in DIRS without polluting process-global Fontconfig.
    let blocked = dir.join("not-a-dir");
    let fallback = dir.join("fallback");
    std::fs::write(&blocked, b"file").unwrap();
    let expected_fallback = romacs_icon_font::path_in(&fallback);
    let mut registered = None;
    register_icon_font_in(&[blocked, fallback], |p| {
        registered = Some(p.to_path_buf());
        std::fs::read(p).is_ok_and(|b| b == romacs_icon_font::TTF)
    }).unwrap();
    assert_eq!(registered.as_deref(), Some(expected_fallback.as_path()));
    assert_eq!(std::fs::read(&expected_fallback).unwrap(), romacs_icon_font::TTF);

    let _ = std::fs::remove_dir_all(&dir);
}
