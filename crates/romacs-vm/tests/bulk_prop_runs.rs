//! Comprehensive parity, GC, quit-poll, coordinate-mapper, chunk-streaming,
//! and 100k-run scaling tests for `buffer::bulk_runs`.

use romacs_vm::{QuitSignal, Vm};
use std::fmt::Write as _;
use std::sync::Arc;
use std::time::Instant;

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        self.0
    }

    fn gen_range(&mut self, upper: usize) -> usize {
        if upper == 0 {
            return 0;
        }
        usize::try_from((self.next_u64() >> 16) % u64::try_from(upper).unwrap()).unwrap()
    }
}

const PLISTS_FN: &str = "(defun bpr-plists ()
  (let ((out nil) (p (point-min)) (z (point-max)))
    (while (< p z)
      (push (text-properties-at p) out)
      (setq p (1+ p)))
    (nreverse out)))";

fn lisp_val_expr(spec: &str) -> String {
    if spec == "nil" || spec == "t" {
        return spec.to_owned();
    }
    if let Some(num) = spec.strip_prefix('#') {
        return num.to_owned();
    }
    format!("'{spec}")
}

const KEY_POOL: [&str; 7] = ["face", "invisible", "font-lock-multiline", "org-fold-outline", "help-echo", "foo", "bar"];
const VAL_POOL: [&str; 8] = ["nil", "t", "bold", "italic", "org-level-1", "org-level-2", "#1", "#42"];

fn setup_fuzz_vms(rng: &mut Rng, text: &str, populate_existing: bool, n_chars: usize) -> (Vm, Vm) {
    let (mut vm_bulk, mut vm_ref) = (Vm::new(), Vm::new());
    for vm in [&mut vm_bulk, &mut vm_ref] {
        vm.eval_source(PLISTS_FN).unwrap();
        vm.eval_source(&format!(
            "(progn (set-buffer (get-buffer-create \"t\")) (insert {text:?}) (setq buffer-undo-list t inhibit-modification-hooks t inhibit-read-only t))"
        ))
        .unwrap();
    }
    if populate_existing {
        let mut setup = String::from("(progn ");
        for _ in 0..24 {
            let a = rng.gen_range(n_chars);
            let b = a + 1 + rng.gen_range(n_chars - a);
            let k = KEY_POOL[rng.gen_range(KEY_POOL.len())];
            let v = VAL_POOL[1 + rng.gen_range(VAL_POOL.len() - 1)];
            let _ = write!(setup, "(put-text-property {} {} '{k} {}) ", a + 1, b + 1, lisp_val_expr(v));
        }
        setup.push(')');
        vm_bulk.eval_source(&setup).unwrap();
        vm_ref.eval_source(&setup).unwrap();
    }
    (vm_bulk, vm_ref)
}

fn apply_sequential_oracle(
    vm_ref: &mut Vm,
    char_boundaries: &[usize],
    reg_c: (usize, usize),
    clear_keys: &[&str],
    spans: &[(usize, usize, usize, usize)],
    prop_pairs: &[(u16, u16)],
) {
    let mut seq = String::from("(progn ");
    if !clear_keys.is_empty() {
        let list = clear_keys.join(" ");
        let _ = write!(seq, "(remove-list-of-text-properties {} {} '({list})) ", reg_c.0 + 1, reg_c.1 + 1);
    }
    for &(b_start, b_end, p_start, p_end) in spans {
        let cs = char_boundaries.binary_search(&b_start).unwrap() + 1;
        let ce = char_boundaries.binary_search(&b_end).unwrap() + 1;
        for &(ki, vi) in &prop_pairs[p_start..p_end] {
            let (k, v) = (KEY_POOL[usize::from(ki)], VAL_POOL[usize::from(vi)]);
            if v == "nil" {
                let _ = write!(seq, "(remove-list-of-text-properties {cs} {ce} '({k})) ");
            } else {
                let _ = write!(seq, "(put-text-property {cs} {ce} '{k} {}) ", lisp_val_expr(v));
            }
        }
    }
    seq.push(')');
    vm_ref.eval_source(&seq).unwrap();
}

/// Compare `write_silent_prop_runs` character-by-character against sequential
/// `remove-list-of-text-properties` + `put-text-property` / removal on `nil`.
fn check_fuzz_case(seed: u64, text: &str, populate_existing: bool) {
    let mut rng = Rng::new(seed);
    let char_boundaries: Vec<usize> = text.char_indices().map(|(i, _)| i).chain(std::iter::once(text.len())).collect();
    let n_chars = char_boundaries.len() - 1;
    let (mut vm_bulk, mut vm_ref) = setup_fuzz_vms(&mut rng, text, populate_existing, n_chars);

    let reg_c_start = rng.gen_range(n_chars / 3 + 1);
    let reg_c_end = reg_c_start + 1 + rng.gen_range(n_chars - reg_c_start);
    let region = char_boundaries[reg_c_start]..char_boundaries[reg_c_end];

    let n_clear = rng.gen_range(4);
    let clear_keys: Vec<&str> = (0..n_clear).map(|_| KEY_POOL[rng.gen_range(KEY_POOL.len())]).collect();

    let (mut spans, mut prop_pairs, mut c_at) = (Vec::new(), Vec::new(), reg_c_start);
    while c_at < reg_c_end {
        if rng.gen_range(3) == 0 {
            c_at += 1 + rng.gen_range((reg_c_end - c_at).min(4));
            continue;
        }
        let c_end = (c_at + 1 + rng.gen_range((reg_c_end - c_at).min(6))).min(reg_c_end);
        let p_start = prop_pairs.len();
        for _ in 0..=rng.gen_range(3) {
            prop_pairs.push((
                u16::try_from(rng.gen_range(KEY_POOL.len())).unwrap(),
                u16::try_from(rng.gen_range(VAL_POOL.len())).unwrap(),
            ));
        }
        spans.push((char_boundaries[c_at], char_boundaries[c_end], p_start, prop_pairs.len()));
        c_at = c_end;
    }

    apply_sequential_oracle(&mut vm_ref, &char_boundaries, (reg_c_start, reg_c_end), &clear_keys, &spans, &prop_pairs);
    vm_bulk.test_bulk_write_props(Some("t"), region.clone(), &clear_keys, &KEY_POOL, &VAL_POOL, &spans, &prop_pairs).unwrap();

    let expected = vm_ref.eval_source("(bpr-plists)").unwrap().display().unwrap();
    let actual = vm_bulk.eval_source("(bpr-plists)").unwrap().display().unwrap();
    assert_eq!(actual, expected, "seed={seed} populate={populate_existing} region={region:?}");

    vm_bulk.test_bulk_write_props(Some("t"), region.clone(), &clear_keys, &KEY_POOL, &VAL_POOL, &spans, &prop_pairs).unwrap();
    let tick_before = vm_bulk.eval_source("(buffer-modified-tick)").unwrap().as_integer().unwrap();
    let (changed_fixed, _) = vm_bulk.test_bulk_write_props(Some("t"), region, &clear_keys, &KEY_POOL, &VAL_POOL, &spans, &prop_pairs).unwrap();
    let tick_after = vm_bulk.eval_source("(buffer-modified-tick)").unwrap().as_integer().unwrap();
    assert!(!changed_fixed, "fixed-point re-apply must report changed=false (seed={seed})");
    assert_eq!(tick_before, tick_after, "no-op bulk write must not bump buffer-modified-tick");
}

#[test]
fn fuzz_parity_ascii_and_multibyte_empty_and_populated() {
    let ascii = "The quick brown fox jumps over 12345 lazy dogs!\n* Heading :tag:\n";
    let utf8 = "αβγδε-日本語-🚀🎉-éàü-hello *Org* café-𐐷-end\n";
    for seed in 1..=30 {
        check_fuzz_case(seed, ascii, false);
        check_fuzz_case(seed + 1000, ascii, true);
        check_fuzz_case(seed + 2000, utf8, false);
        check_fuzz_case(seed + 3000, utf8, true);
    }
}

#[test]
fn plist_order_nil_removals_and_preserved_keys() {
    let mut vm = Vm::new();
    vm.eval_source(PLISTS_FN).unwrap();
    vm.eval_source(
        "(progn
           (insert \"abcdefghij\")
           (setq buffer-undo-list t inhibit-modification-hooks t inhibit-read-only t)
           (put-text-property 1 11 'org-fold-outline 'kept)
           (put-text-property 1 11 'face 'old-face)
           (put-text-property 1 11 'keymap 'my-map)
           (put-text-property 1 11 'invisible 'old-inv))",
    )
    .unwrap();
    // Clear `face` only; preserve `org-fold-outline` and `keymap`; remove `invisible` on 3..6 via nil.
    let (changed, _) = vm
        .test_bulk_write_props(
            None,
            0..10,
            &["face"],
            &["face", "invisible", "help-echo"],
            &["org-level-1", "nil", "tip"],
            &[(1, 4, 0, 1), (4, 7, 1, 3)],
            &[(0, 0), (1, 1), (2, 2)],
        )
        .unwrap();
    assert!(changed);
    // Byte 0 (pos 1): face removed, others preserved in exact order (invisible keymap org-fold-outline).
    assert_eq!(
        vm.eval_source("(text-properties-at 1)").unwrap().display().unwrap(),
        "(invisible old-inv keymap my-map org-fold-outline kept)"
    );
    // Byte 1..4 (pos 2..4): face put newest-first after clearing old face.
    assert_eq!(
        vm.eval_source("(text-properties-at 2)").unwrap().display().unwrap(),
        "(face org-level-1 invisible old-inv keymap my-map org-fold-outline kept)"
    );
    // Byte 4..7 (pos 5..7): invisible removed via nil, help-echo put newest-first, keymap & org-fold-outline preserved.
    assert_eq!(
        vm.eval_source("(text-properties-at 5)").unwrap().display().unwrap(),
        "(help-echo tip keymap my-map org-fold-outline kept)"
    );
    // Byte 7..10 (pos 8..10): face cleared, others preserved.
    assert_eq!(
        vm.eval_source("(text-properties-at 8)").unwrap().display().unwrap(),
        "(invisible old-inv keymap my-map org-fold-outline kept)"
    );
}

#[test]
fn indirect_buffers_narrowing_and_validation() {
    let mut vm = Vm::new();
    vm.eval_source(
        "(progn
           (set-buffer (get-buffer-create \"base\"))
           (insert \"0123456789abcdef\")
           (setq buffer-undo-list t inhibit-modification-hooks t inhibit-read-only t)
           (put-text-property 1 17 'keep 'yes)
           (let ((ind (make-indirect-buffer (current-buffer) \"ind\" t)))
             (with-current-buffer ind
               (narrow-to-region 5 13))))",
    )
    .unwrap();

    // Writing outside narrowing on `ind` must fail and leave properties untouched.
    let err = vm
        .test_bulk_write_props(Some("ind"), 0..16, &["face"], &["face"], &["bold"], &[(0, 4, 0, 1)], &[(0, 0)])
        .unwrap_err();
    assert!(err.contains("accessible"), "unexpected error: {err}");

    // Writing inside `ind`'s narrowed range 4..12 updates shared body & modiff for both base and ind.
    let base_tick_before = vm.eval_source("(with-current-buffer \"base\" (buffer-modified-tick))").unwrap().as_integer().unwrap();
    let (changed, _) = vm
        .test_bulk_write_props(Some("ind"), 4..12, &[], &["face"], &["org-todo"], &[(4, 8, 0, 1)], &[(0, 0)])
        .unwrap();
    assert!(changed);
    let base_tick_after = vm.eval_source("(with-current-buffer \"base\" (buffer-modified-tick))").unwrap().as_integer().unwrap();
    assert!(base_tick_after > base_tick_before);
    assert_eq!(vm.eval_source("(with-current-buffer \"base\" (get-text-property 5 'face))").unwrap().display().unwrap(), "org-todo");
    assert_eq!(vm.eval_source("(with-current-buffer \"base\" (get-text-property 1 'keep))").unwrap().display().unwrap(), "yes");
    assert_eq!(vm.eval_source("(with-current-buffer \"ind\" (get-text-property 5 'face))").unwrap().display().unwrap(), "org-todo");
    assert_eq!(vm.eval_source("(with-current-buffer \"base\" (get-text-property 4 'face))").unwrap().display().unwrap(), "nil");

    // Non-silent buffer (undo enabled or inhibit-modification-hooks nil) is rejected.
    vm.eval_source("(with-current-buffer \"base\" (setq inhibit-modification-hooks nil))").unwrap();
    let err = vm.test_bulk_write_props(Some("base"), 0..4, &[], &["face"], &["bold"], &[(0, 4, 0, 1)], &[(0, 0)]).unwrap_err();
    assert!(err.contains("with-silent-modifications"), "unexpected error: {err}");
    vm.eval_source("(with-current-buffer \"base\" (setq inhibit-modification-hooks t buffer-undo-list nil))").unwrap();
    let err = vm.test_bulk_write_props(Some("base"), 0..4, &[], &["face"], &["bold"], &[(0, 4, 0, 1)], &[(0, 0)]).unwrap_err();
    assert!(err.contains("with-silent-modifications"), "unexpected error: {err}");

    // Overlapping / unsorted / off-boundary spans are rejected.
    vm.eval_source("(progn (set-buffer (get-buffer-create \"mb\")) (insert \"aλz\") (setq buffer-undo-list t inhibit-modification-hooks t inhibit-read-only t))").unwrap();
    assert!(vm.test_bulk_write_raw_spans(Some("mb"), 0..4, &[(0, 2)], "face", "bold").is_err(), "mid-UTF-8 boundary must error");
    assert!(vm.test_bulk_write_raw_spans(Some("mb"), 0..4, &[(1, 3), (0, 1)], "face", "bold").is_err(), "unsorted spans must error");
    assert!(vm.test_bulk_write_raw_spans(Some("mb"), 0..4, &[(0, 3), (1, 4)], "face", "bold").is_err(), "overlapping spans must error");
}

#[test]
fn syntax_table_updates_reach_scanner() {
    let mut vm = Vm::new();
    vm.eval_source(
        "(progn
           (insert \"q bc q x\")
           (setq buffer-undo-list t inhibit-modification-hooks t inhibit-read-only t
                 syntax-propertize--done most-positive-fixnum
                 parse-sexp-lookup-properties t
                 bpr-delim (string-to-syntax \"\\\"\")))",
    )
    .unwrap();
    assert_eq!(vm.eval_source("(scan-sexps 1 1)").unwrap().as_integer().unwrap(), 2);
    vm.test_bulk_write_props(
        None,
        0..8,
        &[],
        &["syntax-table"],
        &["@bpr-delim"],
        &[(0, 1, 0, 1), (5, 6, 0, 1)],
        &[(0, 0)],
    )
    .unwrap();
    assert_eq!(vm.eval_source("(scan-sexps 1 1)").unwrap().as_integer().unwrap(), 7);
    vm.test_bulk_write_props(None, 0..8, &["syntax-table"], &[], &[], &[], &[]).unwrap();
    assert_eq!(vm.eval_source("(scan-sexps 1 1)").unwrap().as_integer().unwrap(), 2);
}

#[test]
fn byte_char_mapper_exhaustive_parity_across_chunks_and_encodings() {
    let mut vm = Vm::new();

    // 1. Empty buffer.
    vm.eval_source("(set-buffer (get-buffer-create \"m-empty\"))").unwrap();
    let (mc, mb) = vm.test_byte_char_mapper(Some("m-empty"), &[0, 1, 10], &[-5, 0, 1, 2, 10]).unwrap();
    assert_eq!(mc, vec![1, 1, 1]);
    assert_eq!(mb, vec![0, 0, 0, 0, 0]);

    // 2. Pure ASCII multi-chunk buffer (> 96 KiB).
    vm.eval_source("(progn (set-buffer (get-buffer-create \"m-ascii\")) (insert (make-string 100000 ?x)))").unwrap();
    let (lb, lc, _, _) = vm.test_buffer_stats(Some("m-ascii")).unwrap();
    assert_eq!((lb, lc), (100_000, 100_000));
    let bytes: Vec<usize> = (0..=lb).step_by(37).chain([0, lb / 2, lb, lb + 5]).collect();
    let chars: Vec<i64> = (1..=i64::try_from(lc + 1).unwrap()).step_by(41).chain([-1, 0, 1, 100_001, 100_050]).collect();
    let (mc, mb) = vm.test_byte_char_mapper(Some("m-ascii"), &bytes, &chars).unwrap();
    assert_eq!(mc.len(), bytes.len());
    assert_eq!(mb.len(), chars.len());

    // 3. Mixed ASCII chunks + 2/3/4-byte UTF-8 chunks (> 140 KiB across multiple 32 KiB chunks).
    vm.eval_source(
        "(progn
           (set-buffer (get-buffer-create \"m-mixed\"))
           (insert (make-string 36000 ?a))
           (dotimes (_ 2500) (insert \"αβγ-日本語-🚀🎉-z\\n\"))
           (insert (make-string 40000 ?b))
           (dotimes (_ 1200) (insert \"é𐐷€x\")))",
    )
    .unwrap();
    let (lb, lc, _, _) = vm.test_buffer_stats(Some("m-mixed")).unwrap();
    assert!(lb > 130_000 && lb > lc);
    let mut rng = Rng::new(0xDEAD_BEEF);
    let mut test_bytes: Vec<usize> = (0..=lb).step_by(97).collect();
    // Reverse and random probes too, including mid-UTF-8 byte offsets.
    let mut rev_bytes: Vec<usize> = (0..=lb).step_by(211).collect();
    rev_bytes.reverse();
    test_bytes.extend(rev_bytes);
    for _ in 0..500 {
        test_bytes.push(rng.gen_range(lb + 10));
    }
    let mut test_chars: Vec<i64> = (1..=i64::try_from(lc + 1).unwrap()).step_by(89).collect();
    let mut rev_chars: Vec<i64> = (1..=lc + 1).step_by(193).map(|n| i64::try_from(n).unwrap()).collect();
    rev_chars.reverse();
    test_chars.extend(rev_chars);
    for _ in 0..500 {
        test_chars.push(i64::try_from(rng.gen_range(lc + 10)).unwrap() - 3);
    }
    let (mc, mb) = vm.test_byte_char_mapper(Some("m-mixed"), &test_bytes, &test_chars).unwrap();
    assert_eq!((mc.len(), mb.len()), (test_bytes.len(), test_chars.len()));

    // 4. Raw multibyte bytes mixed with ASCII/UTF-8.
    vm.eval_source(
        "(progn
           (set-buffer (get-buffer-create \"m-raw\"))
           (insert \"abc\")
           (insert (unibyte-string 128 200 255))
           (insert \"λ🚀\")
           (dotimes (_ 200) (insert (unibyte-string 65 130 254 10))))",
    )
    .unwrap();
    let (lb, lc, _, _) = vm.test_buffer_stats(Some("m-raw")).unwrap();
    let raw_bytes_all: Vec<usize> = (0..=lb).collect();
    let raw_chars_all: Vec<i64> = (1..=i64::try_from(lc + 1).unwrap()).collect();
    let (mc, mb) = vm.test_byte_char_mapper(Some("m-raw"), &raw_bytes_all, &raw_chars_all).unwrap();
    assert_eq!((mc.len(), mb.len()), (raw_bytes_all.len(), raw_chars_all.len()));
}

#[test]
fn for_each_text_chunk_matches_buffer_substring_across_multi_chunk_ropes() {
    let mut vm = Vm::new();

    // Multi-chunk UTF-8 buffer (> 128 KiB -> 4+ chunks).
    vm.eval_source(
        "(progn
           (set-buffer (get-buffer-create \"s-utf8\"))
           (dotimes (i 2500)
             (insert (format \"* Heading %04d αβγ 日本語 🚀\\nbody line %d\\n\" i i))))",
    )
    .unwrap();
    let (lb, lc, _, _) = vm.test_buffer_stats(Some("s-utf8")).unwrap();
    let (streamed, chunk_count, completed) = vm.test_stream_buffer_chunks(Some("s-utf8"), 0..lb, None).unwrap();
    assert!(completed);
    assert!(chunk_count >= 4, "expected multi-chunk rope, got {chunk_count}");
    let expected = vm.eval_source("(with-current-buffer \"s-utf8\" (buffer-substring-no-properties (point-min) (point-max)))").unwrap().as_str().unwrap().to_owned();
    assert_eq!(streamed, expected.as_bytes());

    // Sub-range streaming.
    let sub_beg = 10_000i64;
    let sub_end = i64::try_from(lc).unwrap() - 5_000;
    let (_, sub_bytes) = vm.test_byte_char_mapper(Some("s-utf8"), &[], &[sub_beg, sub_end]).unwrap();
    let (sub_streamed, _, sub_done) = vm.test_stream_buffer_chunks(Some("s-utf8"), sub_bytes[0]..sub_bytes[1], None).unwrap();
    assert!(sub_done);
    let sub_expected = vm
        .eval_source(&format!("(with-current-buffer \"s-utf8\" (buffer-substring-no-properties {sub_beg} {sub_end}))"))
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(sub_streamed, sub_expected.as_bytes());

    // Early stop after >= 1024 bytes visits fewer chunks than the whole buffer.
    let (partial, partial_chunks, partial_done) = vm.test_stream_buffer_chunks(Some("s-utf8"), 0..lb, Some(1024)).unwrap();
    assert!(!partial_done);
    assert!(partial_chunks >= 1 && partial_chunks < chunk_count, "partial={partial_chunks} total={chunk_count}");
    assert_eq!(partial.as_slice(), &expected.as_bytes()[..partial.len()]);

    // Empty range & off-boundary rejection.
    let (empty_bytes, empty_chunks, empty_done) = vm.test_stream_buffer_chunks(Some("s-utf8"), 0..0, None).unwrap();
    assert!(empty_done && empty_bytes.is_empty() && empty_chunks == 0);
    vm.eval_source("(progn (set-buffer (get-buffer-create \"s-bad\")) (insert \"λ\"))").unwrap();
    assert!(vm.test_stream_buffer_chunks(Some("s-bad"), 0..1, None).is_err());

    // Raw multibyte bytes expand to exact GNU-internal bytes.
    vm.eval_source(
        "(progn
           (set-buffer (get-buffer-create \"s-raw\"))
           (dotimes (_ 1500)
             (insert \"hi\")
             (insert (unibyte-string 128 191 255))
             (insert \"é\\n\")))",
    )
    .unwrap();
    let (raw_lb, _, _, _) = vm.test_buffer_stats(Some("s-raw")).unwrap();
    let (raw_streamed, _, raw_done) = vm.test_stream_buffer_chunks(Some("s-raw"), 0..raw_lb, None).unwrap();
    assert!(raw_done);
    assert_eq!(raw_streamed.len(), raw_lb);
    // Verify the expanded bytes round-trip through unibyte encoding / char codes.
    assert!(raw_streamed.starts_with(&[b'h', b'i', 0xC0, 0x80, 0xC0, 0xBF, 0xC1, 0xBF, 0xC3, 0xA9, b'\n']));

    // Quit mid-stream on multi-chunk buffer.
    let signal = Arc::new(QuitSignal::new());
    vm.share_quit_signal(signal.clone());
    vm.enter_busy();
    assert!(signal.interrupt());
    let q = vm.test_stream_buffer_chunks(Some("s-utf8"), 0..lb, None).unwrap_err();
    assert_eq!(q, "quit");
}

#[test]
fn gc_stress_preserves_stored_values_and_uninterned_keys_across_compaction() {
    let mut vm = Vm::new();
    vm.set_collection_floor(1);
    vm.eval_source(
        "(progn
           (set-buffer (get-buffer-create \"gc-bulk\"))
           (insert \"0123456789abcdefghij\")
           (setq buffer-undo-list t inhibit-modification-hooks t inhibit-read-only t
                 g-unint (make-symbol \"ephemeral-prop\")
                 g-vec (vector \"payload-str\" (list 1 2 3) 'nested)
                 g-cons (cons (copy-sequence \"head\") (copy-sequence \"tail\"))))",
    )
    .unwrap();

    let (changed, _) = vm
        .test_bulk_write_props(
            Some("gc-bulk"),
            0..20,
            &[],
            &["face", "@g-unint", "help-echo"],
            &["@g-vec", "@g-cons", "bold"],
            &[(0, 8, 0, 2), (8, 16, 2, 3)],
            &[(0, 0), (1, 1), (2, 2)],
        )
        .unwrap();
    assert!(changed);

    // Drop all Lisp variable references to the heap payloads (keep only uninterned key name check via plist),
    // churn garbage with collection_floor=1, and force multiple compacting collections.
    vm.eval_source("(setq g-vec nil g-cons nil g-unint nil)").unwrap();
    for _ in 0..8 {
        vm.eval_source("(let ((i 0)) (while (< i 200) (list (make-string 32 ?z) (vector i (1+ i))) (setq i (1+ i))))").unwrap();
        vm.collect_compacting();
    }

    assert!(
        vm.eval_source(
            "(with-current-buffer \"gc-bulk\"
               (let* ((p1 (text-properties-at 1))
                      (uk (car p1))
                      (uv (car (cdr p1)))
                      (fv (get-text-property 1 'face))
                      (hv (get-text-property 9 'help-echo)))
                 (and (symbolp uk)
                      (not (intern-soft (symbol-name uk)))
                      (equal (symbol-name uk) \"ephemeral-prop\")
                      (equal uv '(\"head\" . \"tail\"))
                      (equal fv [\"payload-str\" (1 2 3) nested])
                      (eq hv 'bold))))"
        )
        .unwrap()
        .is_t()
    );
}

#[test]
fn quit_mid_build_leaves_buffer_untouched_on_both_fast_and_merge_paths() {
    for populate in [false, true] {
        let mut vm = Vm::new();
        let signal = Arc::new(QuitSignal::new());
        vm.share_quit_signal(signal.clone());
        vm.enter_busy();

        let n_runs = 6_000usize;
        let len = n_runs * 2;
        vm.eval_source(&format!(
            "(progn
               (set-buffer (get-buffer-create \"qbuf\"))
               (insert (make-string {len} ?a))
               (setq buffer-undo-list t inhibit-modification-hooks t inhibit-read-only t)
               {})",
            if populate { "(put-text-property 1 11 'keep 'orig)" } else { "nil" }
        ))
        .unwrap();
        vm.eval_source("(set-buffer-modified-p nil)").unwrap();
        let tick_before = vm.eval_source("(buffer-modified-tick)").unwrap().as_integer().unwrap();
        let (_, _, count_before, empty_before) = vm.test_buffer_stats(Some("qbuf")).unwrap();
        let stats_before = (count_before, empty_before);

        let spans: Vec<(usize, usize, usize, usize)> = (0..n_runs).map(|i| (i * 2, i * 2 + 1, i % 2, (i % 2) + 1)).collect();
        let prop_pairs = [(0u16, 0u16), (0u16, 1u16)];
        assert!(signal.interrupt());
        let err = vm
            .test_bulk_write_props(Some("qbuf"), 0..len, &["face"], &["face"], &["bold", "italic"], &spans, &prop_pairs)
            .unwrap_err();
        assert_eq!(err, "quit", "expected quit signal (populate={populate})");

        assert!(vm.eval_source("(buffer-modified-p)").unwrap().is_nil());
        assert_eq!(vm.eval_source("(buffer-modified-tick)").unwrap().as_integer().unwrap(), tick_before);
        let (_, _, count_after, empty_after) = vm.test_buffer_stats(Some("qbuf")).unwrap();
        assert_eq!((count_after, empty_after), stats_before);
        if populate {
            assert_eq!(vm.eval_source("(get-text-property 1 'keep)").unwrap().display().unwrap(), "orig");
        }
        assert!(vm.eval_source("(get-text-property 1 'face)").unwrap().is_nil());
    }
}

fn bench_sequential_100k(content: &str, n_runs: usize, line_chars: usize) -> (std::time::Duration, std::time::Duration) {
    let mut vm_seq = Vm::new();
    vm_seq
        .eval_source(&format!(
            "(progn (set-buffer (get-buffer-create \"bench-seq\")) (insert {content:?}) (setq buffer-undo-list t inhibit-modification-hooks t inhibit-read-only t))"
        ))
        .unwrap();
    let t2 = Instant::now();
    vm_seq
        .eval_source(&format!(
            "(let ((i 0) (faces [org-level-1 org-level-2 org-level-3 org-todo org-done]))
               (while (< i {n_runs})
                 (let* ((s (1+ (* i {line_chars}))) (e (+ s 18)))
                   (put-text-property s e 'face (aref faces (% i 5)))
                   (put-text-property s e 'font-lock-multiline t)
                   (when (= (% i 2) 0) (put-text-property s e 'help-echo 'tip)))
                 (setq i (1+ i))))"
        ))
        .unwrap();
    let seq_empty = t2.elapsed();
    vm_seq.eval_source("(with-current-buffer \"bench-seq\" (put-text-property (point-min) (point-max) 'fontified t))").unwrap();
    let t3 = Instant::now();
    vm_seq
        .eval_source(&format!(
            "(progn
               (remove-list-of-text-properties (point-min) (point-max) '(face font-lock-multiline help-echo))
               (let ((i 0) (faces [org-level-2 org-level-3 org-level-4 org-done org-todo]))
                 (while (< i {n_runs})
                   (let* ((s (1+ (* i {line_chars}))) (e (+ s 18)))
                     (put-text-property s e 'face (aref faces (% i 5)))
                     (put-text-property s e 'font-lock-multiline t)
                     (when (= (% i 2) 0) (put-text-property s e 'help-echo 'tip2)))
                   (setq i (1+ i)))))"
        ))
        .unwrap();
    (seq_empty, t3.elapsed())
}

#[test]
fn scaling_benchmark_100k_runs_over_5mb_buffer() {
    let n_runs = 100_000usize;
    let line = "* TODO Heading αβγ :tag: body text for org line!!\n";
    let (line_bytes, line_chars) = (line.len(), line.chars().count());
    let total_bytes = n_runs * line_bytes;
    let content = line.repeat(n_runs);

    let key_table = ["face", "font-lock-multiline", "help-echo"];
    let val_table_1 = ["org-level-1", "org-level-2", "org-level-3", "org-todo", "org-done", "t", "tip"];
    let val_table_2 = ["org-level-2", "org-level-3", "org-level-4", "org-done", "org-todo", "t", "tip2"];

    let (mut spans, mut prop_pairs) = (Vec::with_capacity(n_runs), Vec::with_capacity(n_runs * 3));
    for i in 0..n_runs {
        let start = i * line_bytes;
        let p_start = prop_pairs.len();
        prop_pairs.push((0u16, u16::try_from(i % 5).unwrap()));
        prop_pairs.push((1u16, 5u16));
        if i % 2 == 0 { prop_pairs.push((2u16, 6u16)); }
        spans.push((start, start + 21, p_start, prop_pairs.len()));
    }

    let mut vm_bulk = Vm::new();
    vm_bulk
        .eval_source(&format!(
            "(progn (set-buffer (get-buffer-create \"bench-bulk\")) (insert {content:?}) (setq buffer-undo-list t inhibit-modification-hooks t inhibit-read-only t))"
        ))
        .unwrap();

    let (changed_first, bulk_empty) = vm_bulk
        .test_bulk_write_props(Some("bench-bulk"), 0..total_bytes, &key_table, &key_table, &val_table_1, &spans, &prop_pairs)
        .unwrap();
    assert!(changed_first);
    vm_bulk.eval_source("(with-current-buffer \"bench-bulk\" (put-text-property (point-min) (point-max) 'fontified t))").unwrap();
    let (changed_second, bulk_merge) = vm_bulk
        .test_bulk_write_props(Some("bench-bulk"), 0..total_bytes, &key_table, &key_table, &val_table_2, &spans, &prop_pairs)
        .unwrap();
    assert!(changed_second);

    for i in [0usize, 1, 49_999, 50_000, n_runs - 1] {
        let pos = i * line_chars + 1;
        assert_eq!(vm_bulk.eval_source(&format!("(with-current-buffer \"bench-bulk\" (get-text-property {pos} 'face))")).unwrap().display().unwrap(), val_table_2[i % 5]);
        assert_eq!(vm_bulk.eval_source(&format!("(with-current-buffer \"bench-bulk\" (get-text-property {pos} 'font-lock-multiline))")).unwrap().display().unwrap(), "t");
        assert_eq!(vm_bulk.eval_source(&format!("(with-current-buffer \"bench-bulk\" (get-text-property {pos} 'fontified))")).unwrap().display().unwrap(), "t");
        assert_eq!(vm_bulk.eval_source(&format!("(with-current-buffer \"bench-bulk\" (get-text-property {pos} 'help-echo))")).unwrap().display().unwrap(), if i % 2 == 0 { "tip2" } else { "nil" });
    }

    let (seq_empty, seq_merge) = bench_sequential_100k(&content, n_runs, line_chars);
    let (be, bm, se, sm) = (bulk_empty.as_secs_f64() * 1e3, bulk_merge.as_secs_f64() * 1e3, seq_empty.as_secs_f64() * 1e3, seq_merge.as_secs_f64() * 1e3);
    eprintln!("BULK_BENCH 5.2MB UTF-8 100k multi-prop runs: bulk_empty={be:.2}ms vs seq_empty={se:.2}ms ({:.1}x) | bulk_merge={bm:.2}ms vs seq_merge={sm:.2}ms ({:.1}x)", se / be.max(1e-3), sm / bm.max(1e-3));
    assert!(bulk_empty * 2 < seq_empty, "expected >=2x speedup on empty path: bulk={bulk_empty:?} seq={seq_empty:?}");
    assert!(bulk_merge * 2 < seq_merge, "expected >=2x speedup on merge path: bulk={bulk_merge:?} seq={seq_merge:?}");
}
