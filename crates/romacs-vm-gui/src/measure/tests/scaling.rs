//! Work done for long lines, offscreen text and large jumps.
use super::*;

/// A far jump under `scroll-conservatively` 101 puts point where GNU
/// does, on the last whole row going down and the first going up, and
/// redisplay lays out only the rows near point (`just_visible`), not
/// every line the jump passed over.
#[test]
fn a_far_jump_lays_out_the_rows_near_point_only() {
    let mut h = hosted();
    h.eval(r#"(progn (setq truncate-partial-width-windows nil scroll-conservatively 101) (erase-buffer)
          (let ((i 0))
            (while (< i 3000)
              (insert (format "line %d " i) (make-string (* 13 (% i 5)) ?x)
                      (if (= (% i 11) 4) (propertize "BIG" 'face 'hosted-big) "") "\n")
              (setq i (1+ i))))
          (goto-char 1) (set-window-start nil 1))"#);
    h.paint();
    let whole = |h: &mut Hosted| {
        let visible = h.eval("(pos-visible-in-window-p (point) nil t)");
        visible != "nil" && visible.split(' ').count() == 2
    };
    let laid = |h: &mut Hosted| h.eval("(let ((s (romacs--display-stats))) (+ (cdr (assq 'lines-laid s)) (cdr (assq 'lines-served s))))")
        .parse::<u64>().unwrap();
    for (target, down) in [(2500, true), (2800, true), (900, false), (40, false), (2990, true)] {
        h.eval(&format!("(progn (goto-char 1) (forward-line {target}) (romacs--display-stats t))"));
        h.paint();
        let lines = laid(&mut h);
        assert!(whole(&mut h), "line {target}: point shows whole");
        // Bounded to the window's rows near point (not the 2,552 lines passed over).
        assert!(lines < 300, "line {target}: {lines} lines laid out to redisplay one jump");
        let row = h.eval("(save-excursion (vertical-motion 0) (point))");
        if down {
            // One row more above would not show point whole (`just_visible`
            // puts point on the last row).
            let up = h.eval("(save-excursion (goto-char (window-start)) (vertical-motion -1) (point))");
            let shown = h.eval(&format!("(let ((s (window-start))) (set-window-start nil {up} t) (prog1 (pos-visible-in-window-p (point) nil t) (set-window-start nil s t)))"));
            assert!(shown == "nil" || shown.split(' ').count() != 2, "line {target}: start {up} shows point too: {shown}");
        } else {
            assert_eq!(h.eval("(window-start)"), row, "line {target}: point on the first row");
        }
    }
}

/// View wrapper that counts every byte read through `TextView::slices`.
struct CountingView<'a> {
    inner: &'a dyn romacs_layout_input::TextView,
    measured: &'a std::cell::Cell<usize>,
    indexed: bool,
}
impl romacs_layout_input::TextView for CountingView<'_> {
    fn bounds(&self) -> std::ops::Range<usize> { self.inner.bounds() }
    fn plain_ascii(&self, range: std::ops::Range<usize>) -> std::result::Result<bool, String> {
        if self.indexed { self.inner.plain_ascii(range) } else { Ok(false) }
    }
    fn slices<'a>(&'a self, range: std::ops::Range<usize>, out: &mut Vec<romacs_layout_input::Slice<'a>>) {
        self.measured.set(self.measured.get() + range.end.saturating_sub(range.start));
        self.inner.slices(range, out);
    }
    fn newline_after(&self, at: usize, limit: usize) -> Option<usize> { self.inner.newline_after(at, limit) }
    fn newline_before(&self, at: usize, limit: usize) -> Option<usize> { self.inner.newline_before(at, limit) }
    fn face_runs(&self, range: std::ops::Range<usize>, out: &mut Vec<romacs_layout_input::FaceRun>) { self.inner.face_runs(range, out); }
    fn floor_char_boundary(&self, at: usize) -> usize { self.inner.floor_char_boundary(at) }
    fn stretches(&self, range: std::ops::Range<usize>, out: &mut Vec<romacs_layout_input::Stretch>) { self.inner.stretches(range, out); }
    fn images(&self, range: std::ops::Range<usize>, out: &mut Vec<romacs_layout_input::InlineImage>) { self.inner.images(range, out); }
    fn wrap_flips(&self, range: std::ops::Range<usize>, out: &mut Vec<usize>) { self.inner.wrap_flips(range, out); }
}

/// The engine that paints, counting the characters it measures and
/// the text it lays out for a question.
struct Counting {
    host: Host,
    measured: Rc<std::cell::Cell<usize>>,
    indexed: bool,
    interrupt: Option<std::sync::Arc<romacs_vm::QuitSignal>>,
}
impl romacs_vm::LayoutHost for Counting {
    fn measure(&mut self, input: &romacs_layout_input::MeasureInput, columns: &dyn romacs_layout_input::Columns) -> Result<romacs_layout_input::Measured, String> {
        self.measured.set(self.measured.get() + input.text.utf8.chars().count());
        romacs_vm::LayoutHost::measure(&mut self.host, input, columns)
    }
    fn measure_band(&mut self, input: &romacs_layout_input::MeasureInput, columns: &dyn romacs_layout_input::Columns) -> Result<Vec<f32>, String> {
        self.measured.set(self.measured.get() + input.text.utf8.chars().count());
        romacs_vm::LayoutHost::measure_band(&mut self.host, input, columns)
    }
    fn lay_out(&mut self, frame: &romacs_layout_input::FrameSnapshot, columns: &dyn romacs_layout_input::Columns) -> Result<Vec<romacs_vm::WindowEnd>, String> {
        let text: usize = frame.windows.iter().map(|w| w.snapshot.text.utf8.chars().count()).sum();
        self.measured.set(self.measured.get() + text);
        romacs_vm::LayoutHost::lay_out(&mut self.host, frame, columns)
    }
    fn query(&mut self, view: &dyn romacs_layout_input::TextView, ctx: &romacs_layout_input::WindowCtx<'_>, columns: &dyn romacs_layout_input::Columns, query: romacs_layout_input::Query) -> Result<romacs_layout_input::Reply, String> {
        if !self.indexed && matches!(query, romacs_layout_input::Query::Project { .. }) {
            return Ok(romacs_layout_input::Reply::Projection(None));
        }
        if let Some(signal) = self.interrupt.take() {
            // Start counting here, after the host measured the default cell.
            self.measured.set(0);
            signal.interrupt();
        }
        let wrapped = CountingView { inner: view, measured: &self.measured, indexed: self.indexed };
        romacs_vm::LayoutHost::query(&mut self.host, &wrapped, ctx, columns, query)
    }
}

#[test]
fn pointer_hit_below_truncated_line_measures_only_visible_text() {
    let mut h = hosted();
    let measured = count_layout(&mut h.vm, h.engine.clone());
    let mut differences = Vec::new();
    for preceding_rows in [0, 3] {
        let counts = [100_000, 10_000_000].map(|length| {
            h.eval(&format!(r#"(progn (erase-buffer) (setq truncate-lines t)
                  (dotimes (_ {preceding_rows}) (insert "before\n"))
                  (insert (make-string {length} ?x) "\nafter\n")
                  (goto-char 1) (set-window-start nil 1))"#));
            measured.set(0);
            let hit = h.eval(&format!(
                "(nth 1 (posn-at-x-y 2 (+ 2 (* {} (frame-char-height))) (selected-window)))",
                preceding_rows + 1
            ));
            let expected = (preceding_rows * 7 + length + 2).to_string();
            assert_eq!(hit, expected, "GNU hits the first character after the truncated line");
            measured.get()
        });
        if counts[0] != counts[1] {
            differences.push(format!(
                "after {preceding_rows} rows: expected GNU tail-independent work, Romacs measured {counts:?}"
            ));
        }
    }
    assert!(differences.is_empty(), "{}", differences.join("\n"));
}

/// Asking about a position far below the window lays out the window
/// and the row its bottom cuts, not the text between.
#[test]
fn a_far_position_lays_out_the_window_only() {
    for text in ["some ordinary prose text", "λ → ✻ prose — mixed"] {
        let mut costs = vec![];
        for lines in [300, 30_000] {
            let mut h = hosted();
            let measured = count_layout(&mut h.vm, h.engine.clone());
            h.eval(&format!(r#"(progn (erase-buffer) (dotimes (i {lines}) (insert (format "line %06d of {text}\n" i)))
                  (goto-char 1) (set-window-start nil 1))"#));
            h.paint();
            for form in ["(pos-visible-in-window-p (point-max))", "(pos-visible-in-window-p (point-max) nil t)",
                         "(posn-at-point (point-max))", "(posn-at-point (/ (point-max) 2))", "(pos-visible-in-window-p t nil t)"] {
                measured.set(0);
                let answer = h.eval(form);
                if form.contains("point-max") { assert_eq!(answer, "nil", "{text}: {form}"); }
                costs.push((lines, form, measured.get()));
            }
        }
        let (near, far) = costs.split_at(costs.len() / 2);
        let over: Vec<_> = near.iter().zip(far).filter(|(n, f)| f.2 > 5_000 || f.2 > n.2 + 100).collect();
        assert!(over.is_empty(), "{text}: elements measured grow with the buffer: {over:?}");
    }
}

fn count_layout(vm: &mut Vm, engine: Rc<RefCell<romacs_layout::LayoutEngine>>) -> Rc<std::cell::Cell<usize>> {
    count_view(vm, engine, true)
}

/// Withhold fixed-cell layout and projection for a full-walk control. Both
/// hosts see exactly the same bytes, properties and faces.
pub(super) fn count_view(vm: &mut Vm, engine: Rc<RefCell<romacs_layout::LayoutEngine>>, indexed: bool) -> Rc<std::cell::Cell<usize>> {
    let measured = Rc::new(std::cell::Cell::new(0));
    vm.set_layout_host(Some(Box::new(Counting { host: Host { engine }, measured: measured.clone(), indexed, interrupt: None })));
    measured
}

fn dense_motion() -> (Hosted, Rc<std::cell::Cell<usize>>) {
    let mut h = hosted();
    h.eval(r##"(progn
      (erase-buffer) (delete-all-overlays)
      (setq noninteractive nil truncate-partial-width-windows nil)
      (set (make-local-variable 'truncate-lines) nil) (set (make-local-variable 'word-wrap) nil)
      (set (make-local-variable 'char-property-alias-alist) '((face font-lock-face)))
      (insert (make-string 131072 ?x))
      (let ((a (list :foreground "#b21c63")) (b (list :foreground "#344f91")))
        (dotimes (i 16384)
          (let ((p (1+ (* i 8))))
            (put-text-property p (+ p 8) 'font-lock-face (if (= (% i 2) 0) a b)))))
      (goto-char 120000))"##);
    let measured = count_layout(&mut h.vm, h.engine.clone());
    (h, measured)
}

#[test]
fn dense_motion_does_not_read_the_whole_line_on_the_first_query() {
    let (mut h, measured) = dense_motion();
    assert_eq!(h.eval("(vertical-motion 1)"), "1");
    assert!(measured.get() < 8192, "measured {} units", measured.get());
}

fn interrupt_motion(form: &str) -> (Hosted, Rc<std::cell::Cell<usize>>) {
    let (mut h, measured) = dense_motion();
    let interrupt = Some(h.vm.quit_signal());
    h.vm.set_layout_host(Some(Box::new(Counting {
        host: Host { engine: h.engine.clone() }, measured: measured.clone(), indexed: true, interrupt,
    })));
    h.vm.enter_busy();
    let run = format!("(condition-case e {form} (quit 'quitted) (error e))");
    let result = h.vm.eval_source(&run).unwrap().display().unwrap();
    h.vm.leave_busy();
    assert_eq!(result, "quitted", "{form}");
    assert_eq!(measured.get(), 0, "a stopped query must not fall through to the walker");
    assert_eq!(h.eval("(point)"), "120000", "{form}");
    (h, measured)
}

#[test]
fn dense_motion_quits_inside_the_first_property_walk_and_can_retry() {
    let (mut h, measured) = interrupt_motion("(vertical-motion 1)");
    assert_eq!(h.eval("(vertical-motion 1)"), "1");
    assert!(measured.get() < 8192, "measured {} units", measured.get());
}

#[test]
fn dense_motion_recenter_propagates_quit() {
    interrupt_motion("(recenter)");
}

#[test]
fn dense_motion_scroll_propagates_quit() {
    interrupt_motion("(scroll-up 1)");
}

#[test]
fn dense_motion_move_to_line_propagates_quit() {
    interrupt_motion("(move-to-window-line 1)");
}

fn tail_cost(measured: &std::cell::Cell<usize>, work: impl FnOnce()) -> (usize, Option<u64>) {
    measured.set(0);
    let before = romacs_vm::host::instruction_count();
    work();
    let instructions = before.zip(romacs_vm::host::instruction_count()).map(|(a, b)| b - a);
    (measured.get(), instructions)
}

fn check_tail_scaling(label: &str, small: (usize, Option<u64>), large: (usize, Option<u64>)) {
    assert_eq!(small.0, large.0, "{label}: host measurements depend on tail length");
    if let (Some(small), Some(large)) = (small.1, large.1) {
        assert!(large <= small * 2, "{label}: retired instructions grew from {small} to {large}");
    }
}

#[test]
fn truncated_tail_query_cost() {
    let mut h = hosted();
    let measured = count_layout(&mut h.vm, h.engine.clone());
    let mut results = Vec::new();
    for rows in [0, 8] {
        for size in [100 << 10, 10 << 20] {
            h.eval(&format!(r#"(progn (erase-buffer) (setq truncate-lines t romacs-display-check nil)
                  (dotimes (_ {rows}) (insert "above\n"))
                  (setq tail-start (point))
                  (insert (make-string {size} ?x) "\n")
                  (setq below (point)) (insert "below\nthird\n")
                  (goto-char 1) (set-window-start nil 1))"#));
            for form in ["(posn-at-point below)", "(pos-visible-in-window-p below nil t)",
                         "(progn (goto-char tail-start) (vertical-motion 1) (= (point) below))"] {
                let cost = tail_cost(&measured, || assert_ne!(h.eval(form), "nil", "{form}"));
                eprintln!("{rows} preceding rows, {size} bytes, {form}: {cost:?} (host elements, instructions)");
                assert!(cost.0 > 0, "{form}: no hosted measurements");
                results.push((rows, form, cost));
            }
        }
    }
    for pair in results.chunks_exact(6) {
        for ((rows, form, small), (_, _, large)) in pair[..3].iter().zip(&pair[3..]) {
            check_tail_scaling(&format!("{rows} preceding rows, {form}"), *small, *large);
            // Position lookup measures once for visibility and again
            // for the coordinates. The other queries walk the tail once.
            let walks = if form.starts_with("(posn-at-point") { 2 } else { 1 };
            let budget = walks * (16_384 + 128);
            assert!(large.0 <= budget, "{form}: {} elements exceed {walks} long-line batches", large.0);
        }
    }
}

/// Measuring text over a long truncated line reads what its row shows.
#[test]
fn truncated_tail_size_cost() {
    let mut h = hosted();
    let measured = count_layout(&mut h.vm, h.engine.clone());
    let costs: Vec<_> = [100 << 10, 10 << 20].into_iter().map(|size| {
        h.eval(&format!(r#"(progn (erase-buffer) (setq truncate-lines t romacs-display-check nil)
              (insert "above\n" (make-string {size} ?x) "\nbelow\n") (goto-char 1) (set-window-start nil 1))"#));
        let mut answer = String::new();
        let cost = tail_cost(&measured, || answer = h.eval("(window-text-pixel-size nil 1 (point-max))"));
        (answer, cost)
    }).collect();
    assert_eq!(costs[0].0, costs[1].0, "the same size whatever the tail");
    check_tail_scaling("window-text-pixel-size", costs[0].1, costs[1].1);
    assert!(costs[1].1.0 <= 16_384, "{costs:?}");
}

fn tail_command_costs(sizes: &[usize]) -> Vec<(usize, Option<u64>)> {
    let sizes = sizes.to_vec();
    crate::evaluator::on_evaluator(move || {
        let mut vm = Vm::new();
        vm.set_frame_geometry(960, 800, 20, 10).unwrap();
        vm.set_display_host(Some(Box::new(crate::fonts::Display::new().unwrap())));
        crate::test_home::private_home(&mut vm, "truncated-tail-command");
        crate::startup::initialize_loadup(&mut vm, crate::startup::Launch::Loadup, None).unwrap();
        let engine = Rc::new(RefCell::new(romacs_layout::LayoutEngine::new().unwrap()));
        let measured = count_layout(&mut vm, engine);
        let mut costs = Vec::new();
        for size in sizes {
            vm.eval_source(&format!(r#"(progn (switch-to-buffer (get-buffer-create "truncated-tail"))
                  (buffer-disable-undo) (erase-buffer) (setq truncate-lines t line-move-visual t noninteractive nil)
                  (insert (make-string {size} ?x) "\nshort\n")
                  (goto-char 1) (set-window-start nil 1))"#)).unwrap();
            vm.display_apply_layout(&[]).unwrap();
            for (key, command, point) in [(14, "next-line", size + 2), (16, "previous-line", 1)] {
                vm.set_host_input(Some(Box::new(Keys([key].into()))));
                let cost = tail_cost(&measured, || {
                    let step = vm.host_command().unwrap();
                    assert!(step.signal.is_none(), "{step:?}");
                });
                assert_eq!(vm.eval_source("(list last-command (point))").unwrap().display().unwrap(),
                           format!("({command} {point})"));
                eprintln!("{command}, {size} bytes: {cost:?} (host elements, instructions)");
                assert!(cost.0 > 0, "{command}: no hosted measurements");
                costs.push(cost);
                vm.set_host_input(None);
            }
        }
        costs
    })
}

#[test]
fn truncated_tail_command_cost() {
    let costs = tail_command_costs(&[100 << 10, 10 << 20]);
    // A measurement's batch or a few (the command asks several times),
    // and no more for a longer line, for both C-n off and C-p onto it.
    assert!(costs[2].0 <= costs[0].0 && costs[0].0 < 6 * 16_400, "C-n: host measurements depend on tail length: {costs:?}");
    assert!(costs[3].0 <= costs[1].0 && costs[1].0 < 6 * 16_400, "C-p: host measurements depend on tail length: {costs:?}");
}

#[test]
fn truncated_tail_short_commands() {
    let costs = tail_command_costs(&[160]);
    assert_eq!(costs.len(), 2);
}

/// C-x h M-w in the loaded-up session: M-w asks whether the mark, at
/// the buffer's end, shows (`indicate-copied-region`), and lays out
/// no more of a long buffer than of a short one.
#[test]
fn copying_the_whole_buffer_lays_out_the_window_only() {
    crate::evaluator::on_evaluator(|| {
        let mut costs = vec![];
        for lines in [300, 30_000] {
            let mut vm = Vm::new();
            vm.set_frame_geometry(960, 800, 20, 10).unwrap();
            vm.set_display_host(Some(Box::new(crate::fonts::Display::new().unwrap())));
            crate::test_home::private_home(&mut vm, "copy-region");
            crate::startup::initialize_loadup(&mut vm, crate::startup::Launch::Loadup, None).unwrap();
            let engine = Rc::new(RefCell::new(romacs_layout::LayoutEngine::new().unwrap()));
            let measured = count_layout(&mut vm, engine.clone());
            vm.eval_source(&format!(r#"(progn (switch-to-buffer (get-buffer-create "copied")) (buffer-disable-undo)
                  (dotimes (i {lines}) (insert (format "line %06d of some prose\n" i))) (goto-char 1) (set-window-start nil 1)
                  (setq transient-mark-mode t))"#)).unwrap();
            let snapshot = vm.frame_snapshot(960, 800).unwrap();
            let (_, ends) = engine.borrow_mut().layout_frame(&std::rc::Rc::new(snapshot.clone()), 1, None).unwrap();
            vm.display_apply_layout(&ends).unwrap();
            vm.set_host_input(Some(Box::new(Keys([24, 104, 134_217_847].into()))));
            assert!(vm.host_command().unwrap().signal.is_none());
            assert_eq!(vm.eval_source("(list (point) (= (mark t) (point-max)))").unwrap().display().unwrap(), "(1 t)");
            measured.set(0);
            let copied = vm.host_command().unwrap();
            assert!(copied.signal.is_none(), "{copied:?}");
            assert_eq!(vm.eval_source("(list last-command (= (length (current-kill 0)) (buffer-size)))").unwrap().display().unwrap(),
                       "(kill-ring-save t)");
            costs.push(measured.get());
            vm.set_host_input(None);
        }
        assert!(costs[0] > 0, "M-w asked whether the mark shows: {costs:?}");
        assert!(costs[1] < 5_000 && costs[1] <= costs[0] + 100, "elements measured by M-w grow with the buffer: {costs:?}");
    });
}
