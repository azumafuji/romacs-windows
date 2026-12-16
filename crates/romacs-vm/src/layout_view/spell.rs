//! Compare the faces the host reads with actual row conversion, including
//! a range starting and ending inside misspellings after multibyte text.
use super::{BufferView, FaceHandle, FaceRun, Range, TextView, ViewFaces, Vm};

fn compare(vm: &mut Vm, range: Range<usize>) -> bool {
    let window = vm.selected_window_value().unwrap();
    let buffer = vm.window(window).unwrap().buffer;
    assert!(vm.is_plain_for_query(window, buffer).unwrap());
    let table = vm.window_faces(window).unwrap();
    for _ in 0..2 {
        let (keys, spell) = vm.query_face_inputs(buffer).unwrap();
        let text = vm.shown_text(buffer).unwrap();
        let mut view = BufferView::new(text);
        view.faces = Some(ViewFaces::new(vm, text, vm.face_table(&table), window, buffer, keys, spell).unwrap());
        let plain = view.plain_ascii(range.clone()).unwrap();
        let mut runs = Vec::new();
        view.face_runs(range.clone(), &mut runs);
        let (missing, _) = view.face_queries().unwrap();
        if !missing.is_empty() {
            for layers in missing { vm.realize_face(vm.face_table(&table), &layers); }
            continue;
        }
        let shown = vm.window_text_kept(window, 600, Some(range.clone()), false, None).unwrap();
        let painted = shown.published_faces(vm);
        let face = |runs: &[FaceRun], at| runs.iter().find(|r| r.bytes.contains(&at)).map_or(FaceHandle(0), |r| r.face);
        for at in range.clone() {
            let expected = face(&shown.text.face_runs, at - range.start);
            assert_eq!(vm.face_table(&table).face(face(&runs, at)), painted[expected.0 as usize], "byte {at}");
        }
        return plain;
    }
    panic!("query still missing a face after realizing every layer");
}

#[test]
fn spelling_tracks_bare_faces_remapping_filters_and_overlays() {
    let mut vm = Vm::new();
    vm.set_frame_geometry(800, 600, 20, 10).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let (aff, dic) = (dir.path().join("t.aff"), dir.path().join("t.dic"));
    std::fs::write(&aff, "SET UTF-8\n").unwrap();
    std::fs::write(&dic, "1\nhello\n").unwrap();
    let (aff, dic) = (aff.display().to_string(), dic.display().to_string());
    vm.eval_source(&format!(r##"(progn (insert "é hello qwzx qwzx")
        (setq nobreak-char-display nil char-property-alias-alist nil)
        (defface flyspell-incorrect '((t :foreground "#ff0000")) "")
        (defface comment '((t :foreground "#008800")) "")
        (defface tall '((t :height 260)) "")
        (romacs-spell-set-languages (list (list "t" {aff:?} {dic:?} nil)))
        (romacs-spell-check-region (point-min) (point-max)))"##)).unwrap();
    assert!(compare(&mut vm, 10..16));
    vm.eval_source("(setq face-remapping-alist '((flyspell-incorrect (:height 260))))").unwrap();
    assert!(compare(&mut vm, 3..8), "a mark elsewhere cannot change this word");
    assert!(!compare(&mut vm, 10..16), "a marked word requires the remapped font");
    vm.eval_source("(setq romacs-spell-include-faces '(comment))").unwrap();
    assert!(compare(&mut vm, 10..16));
    vm.eval_source(r#"(put-text-property 11 16 'face "tall")"#).unwrap();
    assert!(compare(&mut vm, 10..16), "a bare string paints in the default face");
    vm.eval_source(r#"(set-text-properties 11 16 nil)
        (setq char-property-alias-alist '((face font-lock-face)))
        (put-text-property 11 16 'font-lock-face '(comment))"#).unwrap();
    assert!(!compare(&mut vm, 10..16));
    vm.eval_source(r#"(setq char-property-alias-alist nil)
        (put-text-property 11 16 'face '(comment))
        (overlay-put (make-overlay 12 15) 'face '(:height 185))"#).unwrap();
    assert!(!compare(&mut vm, 10..16));
}
