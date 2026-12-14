//! window.c window configurations: `current-window-configuration` records
//! each window object of the frame with its buffer, markers, sizes and
//! persistent parameters; `set-window-configuration` rebuilds that tree from
//! the same objects, reviving windows deleted since, as GNU does.
use super::{Fault, Fringes, Object, Out, Result, SELECTED, Value, Vm, Window, WindowKind, Windows, internal};
use crate::{HashMap, coordinates::CharOffset};

#[derive(Clone, romacs_snapshot::Snapshot)]
pub(crate) struct SavedWindow {
    window: Value,
    /// The leaf's buffer; nil for an internal window.
    buffer: Value,
    /// Markers copied from the window's start and point (the buffer's
    /// point for the selected window); nil for an internal window.
    start: Value,
    point: Value,
    /// Index in the saved preorder. The root and minibuffer have no parent.
    parent: Option<usize>,
    /// Reserve exactly enough room to restore the children in one pass.
    child_count: usize,
    kind: WindowKind,
    combination_limit: Value,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    normal_lines: Value,
    normal_cols: Value,
    left_margin: u32,
    right_margin: u32,
    /// GNU `p->left_fringe_width` and the rest (window.c:8296).
    fringes: Fringes,
    vscroll_px: u32,
    hscroll: i64,
    min_hscroll: i64,
    suspended: bool,
    /// GNU `p->old_pointm`: a copy of the window's old point marker.
    old_point: Value,
    /// GNU `p->dedicated`.
    dedicated: Value,
    /// (PARAMETER . VALUE) for each parameter `window-persistent-parameters`
    /// makes persistent, VALUE nil where the window had none.
    parameters: Vec<(Value, Value)>,
}

/// GNU `struct save_window_data`: one frame's windows, and the frame
/// selected when they were saved.
#[derive(Clone, romacs_snapshot::Snapshot)]
pub(crate) struct WindowConfiguration {
    frame: Value,
    selected_frame: Value,
    current_window: Value,
    current_buffer: Value,
    root: Value,
    /// The root's subtree in preorder, then the minibuffer window.
    windows: Vec<SavedWindow>,
}

/// What `Fset_window_configuration` restores after its `record_buffer`: the
/// buffer recorded, the frame to select again, and the buffer current at
/// saving with its point (`finish_window_configuration`).
pub(crate) struct RestoredConfiguration {
    pub recorded: Option<Value>,
    pub reselect: Value,
    pub new_current: Value,
    pub old_point: Value,
}

impl SavedWindow {
    /// Restore the node before its children, which append themselves in
    /// order. A minibuffer keeps its own placement and parent.
    fn restore(&self, w: &mut Window, parent: Value) {
        w.kind = self.kind;
        if !w.mini {
            w.parent = parent;
            // Reuse a matching allocation. A much wider former tree
            // must not pin its peak child capacity in the restored one.
            if w.children.capacity() == self.child_count {
                w.children.clear();
            } else {
                w.children = Vec::with_capacity(self.child_count);
            }
            (w.x, w.y, w.width, w.height) = (self.x, self.y, self.width, self.height);
            w.normal_lines = self.normal_lines;
            w.normal_cols = self.normal_cols;
        }
        w.left_margin = self.left_margin;
        w.right_margin = self.right_margin;
        w.fringes = self.fringes;
        w.vscroll_px = self.vscroll_px;
        (w.viewport.hscroll, w.viewport.min_hscroll, w.viewport.suspended) = (self.hscroll, self.min_hscroll, self.suspended);
        w.combination_limit = self.combination_limit;
        // A nil persistent parameter resets an existing value only.
        for &(parameter, value) in &self.parameters {
            match w.parameters.iter_mut().find(|(k, _)| *k == parameter) {
                Some((_, old)) => *old = value,
                None if value != Value::NIL => w.parameters.push((parameter, value)),
                None => {}
            }
        }
    }
}

impl WindowConfiguration {
    /// GNU compares saved parents and siblings by place, so recreating a
    /// window in the same place does not change the layout. In preorder
    /// the parent indices also determine the order of every sibling list.
    fn same_layout(&self, other: &Self) -> bool {
        self.selected_frame == other.selected_frame
            && self.current_buffer == other.current_buffer
            && self.windows.len() == other.windows.len()
            && self.windows.iter().zip(&other.windows).all(|(a, b)| {
                a.parent == b.parent
                    && (self.current_window == a.window) == (other.current_window == b.window)
                    && a.buffer == b.buffer
                    && (a.x, a.y, a.width, a.height) == (b.x, b.y, b.width, b.height)
                    && (a.left_margin, a.right_margin) == (b.left_margin, b.right_margin)
                    && a.fringes == b.fringes
            })
    }
    pub(crate) fn visit_values(&mut self, f: &mut impl FnMut(&mut Value)) {
        for v in [&mut self.frame, &mut self.selected_frame, &mut self.current_window, &mut self.current_buffer, &mut self.root] {
            f(v);
        }
        for w in &mut self.windows {
            for v in [&mut w.window, &mut w.buffer, &mut w.start, &mut w.point, &mut w.old_point,
                      &mut w.normal_lines, &mut w.normal_cols, &mut w.combination_limit, &mut w.dedicated] {
                f(v);
            }
            for (k, v) in &mut w.parameters {
                f(k);
                f(v);
            }
        }
    }
    pub(crate) fn storage_bytes(&self) -> usize {
        size_of::<Self>()
            + self.windows.iter().map(|w| {
                size_of::<SavedWindow>()
                    + w.parameters.capacity() * size_of::<(Value, Value)>()
            }).sum::<usize>()
    }
}

impl Vm {
    fn config_buffer_live(&self, buffer: Value) -> bool {
        buffer != Value::NIL && self.buffer_state(buffer).is_ok_and(|s| s.live)
    }
    /// The PARAMETERs of `window-persistent-parameters` entries (PARAMETER
    /// . PERSISTENCE) whose PERSISTENCE is non-nil.
    fn persistent_window_parameters(&mut self) -> Result<Vec<Value>> {
        let Some(&slot) = self.names.get("window-persistent-parameters") else { return Ok(vec![]) };
        let mut tail = self.variable_value(slot)?;
        let mut out = vec![];
        // A circular value saves nothing, as GNU resets it.
        for _ in 0..4096 {
            let Ok((entry, rest)) = self.cons_pair(tail) else { return Ok(out) };
            if let Ok((parameter, persistence)) = self.cons_pair(entry)
                && persistence != Value::NIL {
                out.push(parameter);
            }
            tail = rest;
        }
        Ok(vec![])
    }
    fn saved_window_markers(&mut self, window: Value) -> Result<(Value, Value, Value)> {
        let w = self.window(window)?;
        if !w.live() { return Ok((Value::NIL, Value::NIL, Value::NIL)); }
        let (buffer, start, old) = (w.buffer, w.start, w.old_point);
        let point = self.window_point_value(window)?;
        let start = self.marker_position_value(start)?;
        let previous = if old == Value::NIL { point } else { self.marker_position_value(old)? };
        let old = self.window_marker(buffer, previous)?;
        // window.c:8372: the copy inserts as window points do.
        let bias = self.window_point_bias(buffer)?;
        self.set_marker_bias(old, bias)?;
        Ok((self.window_marker(buffer, start)?, self.window_marker(buffer, point)?, old))
    }

    /// GNU `save_window_save`: each node keeps its parent's position in
    /// the same preorder. The window objects themselves remain GC roots.
    fn save_window(&mut self, window: Value, parent: Option<usize>, persistent: &[Value], out: &mut Vec<SavedWindow>) -> Result<()> {
        let (start, point, old_point) = self.saved_window_markers(window)?;
        let w = self.window(window)?;
        let index = out.len();
        let parameters = persistent.iter().map(|&p| {
            (p, w.parameters.iter().find(|(k, _)| *k == p).map_or(Value::NIL, |(_, v)| *v))
        }).collect();
        out.push(SavedWindow {
            window,
            buffer: if w.live() { w.buffer } else { Value::NIL },
            start,
            point,
            parent,
            child_count: w.children.len(),
            kind: w.kind,
            combination_limit: w.combination_limit,
            x: w.x,
            y: w.y,
            width: w.width,
            height: w.height,
            normal_lines: w.normal_lines,
            normal_cols: w.normal_cols,
            left_margin: w.left_margin,
            right_margin: w.right_margin,
            fringes: w.fringes,
            vscroll_px: w.vscroll_px,
            hscroll: w.viewport.hscroll,
            min_hscroll: w.viewport.min_hscroll,
            suspended: w.viewport.suspended,
            old_point,
            dedicated: w.dedicated,
            parameters,
        });
        for i in 0..w.children.len() {
            let child = self.window(window)?.children[i];
            self.save_window(child, Some(index), persistent, out)?;
        }
        Ok(())
    }
    /// `Fcurrent_window_configuration` for FRAME (nil, the selected frame).
    pub(super) fn current_window_configuration(&mut self, frame: Value) -> Result<Value> {
        self.ensure_windows()?;
        let frame = if frame == Value::NIL { self.frame_value_peek() } else { frame };
        let persistent = self.persistent_window_parameters()?;
        let mut windows = vec![];
        let (root, mini, current_window) = { let f = self.frame(frame)?; (f.root, f.minibuffer, f.selected) };
        self.save_window(root, None, &persistent, &mut windows)?;
        // A child frame uses its parent's minibuffer window.
        if self.window(mini)?.frame == frame {
            self.save_window(mini, None, &persistent, &mut windows)?;
        }
        let config = WindowConfiguration {
            frame,
            selected_frame: self.frame_value_peek(),
            current_window,
            current_buffer: self.buffer_cell(),
            root,
            windows,
        };
        Ok(self.allocate_object(Object::WindowConfiguration(Box::new(config))))
    }
    /// POSITION's character position, clipped to BUFFER's accessible region
    /// (`set_marker_restricted`).
    fn config_restricted(&mut self, buffer: Value, position: Value) -> Result<Value> {
        let n = match self.marker_position_value(position) {
            Ok(v) if v != Value::NIL => v.as_integer()?,
            _ => 1,
        };
        let Object::Buffer(b) = self.object(buffer)? else { return Value::integer(n) };
        let r = b.accessible();
        let (low, high) = (b.char_of_byte(r.start)?.position(), b.char_of_byte(r.end)?.position());
        Value::integer(n.clamp(low, high))
    }
    /// Point of the current buffer to POSITION (goto-char, already clipped).
    fn config_goto(&mut self, position: Value) -> Result<()> {
        let n = position.as_integer()?;
        let buffer = self.buffer_cell();
        if let Object::Buffer(b) = self.object_mut(buffer)? {
            let at = CharOffset::from_position(n).ok_or("index out of range")?;
            b.point = b.byte_of_char(at)?;
        }
        Ok(())
    }
    fn config_marker(&mut self, marker: Value, buffer: Value, position: Value) -> Result<Value> {
        if marker == Value::NIL {
            self.window_marker(buffer, position)
        } else {
            self.set_marker_object(marker, position, buffer)
        }
    }

    /// Show BUFFER in leaf WINDOW with start START and point POINT. A window
    /// given another buffer than it showed drops it from its buffer history.
    fn config_show(&mut self, window: Value, buffer: Value, start: Value, point: Value, previous: Value) -> Result<()> {
        if buffer != previous {
            self.discard_buffer_from_window(buffer, window)?;
        }
        let (start, point) = (self.config_restricted(buffer, start)?, self.config_restricted(buffer, point)?);
        let w = self.window(window)?;
        let (start_marker, point_marker) = (w.start, w.point);
        let start_marker = self.config_marker(start_marker, buffer, start)?;
        let point_marker = self.config_marker(point_marker, buffer, point)?;
        self.show_in_window(window, buffer)?;
        let w = self.window_mut(window)?;
        w.viewport.current = false;
        w.start = start_marker;
        w.point = point_marker;
        Ok(())
    }
    /// Keep a window's own point in its marker while swapping out the
    /// selection. The buffer made current below can have a different point.
    fn config_swap_point(&mut self, window: Value, current: Value, new_current: Value) -> Result<Value> {
        let selected = self.window_root_peek(SELECTED);
        let selected_buffer = self.window(selected)?.buffer;
        let old_point = if new_current == Value::NIL {
            Value::NIL
        } else if self.window(window)?.buffer == new_current && selected != window
            && (new_current != current || selected_buffer == new_current) {
            self.marker_position_value(self.window(window)?.point)?
        } else {
            Value::integer(self.buffer_point_position(new_current)?)?
        };
        if selected_buffer != Value::NIL {
            let point = self.window_point_value(selected)?;
            self.set_marker_object(self.window(selected)?.point, point, selected_buffer)?;
        }
        Ok(old_point)
    }

    /// `delete_all_child_windows`: mark the old tree deleted. A leaf
    /// remembers its buffer in case the saved one has died.
    fn detach_windows(&mut self, root: Value) -> Result<(Vec<Value>, HashMap<u64, Value>)> {
        let mut tree = vec![root];
        let mut kept = HashMap::default();
        let mut at = 0;
        while at < tree.len() {
            let window = tree[at];
            at += 1;
            let w = self.window_mut(window)?;
            if w.children.is_empty() && w.buffer != Value::NIL {
                kept.insert(window.0, w.buffer);
            }
            tree.append(&mut w.children);
            w.kind = WindowKind::Deleted;
        }
        Ok((tree, kept))
    }

    /// A leaf gets its dedication back even if its old buffer is gone.
    /// If neither buffer survived, a non-minibuffer shows scratch instead.
    fn config_leaf(&mut self, saved: &SavedWindow, previous: Value, keep_mini: bool,
                   current: Value, new_current: Value) -> Result<()> {
        let window = saved.window;
        let w = self.window_mut(window)?;
        w.dedicated = saved.dedicated;
        let (mini, start, point) = (w.mini, w.start, w.point);
        let buffer = saved.buffer;
        if !(keep_mini && mini) && self.config_buffer_live(buffer) {
            self.config_show(window, buffer, saved.start, saved.point, previous)?;
            let marker = if saved.old_point == Value::NIL { saved.point } else { saved.old_point };
            let old_point = self.config_restricted(buffer, marker)?;
            self.set_window_old_point(window, old_point, buffer)?;
            // The buffer current at save time keeps its current point.
            if buffer != new_current && buffer == current {
                let point = self.marker_position_value(self.window(window)?.point)?;
                self.config_goto(point)?;
            }
        } else if self.config_buffer_live(previous) {
            self.config_show(window, previous, start, point, previous)?;
        } else if !mini {
            let other = self.create_named_buffer("*scratch*", false)?;
            let one = Value::expect_fixnum(1);
            self.config_show(window, other, one, one, Value::NIL)?;
            self.window_mut(window)?.dedicated = Value::NIL;
        }
        Ok(())
    }

    fn config_tree(&mut self, data: &WindowConfiguration, keep_mini: bool, current: Value, new_current: Value) -> Result<()> {
        let (tree, kept) = self.detach_windows(self.frame(data.frame)?.root)?;
        for saved in &data.windows {
            let parent = saved.parent.map_or(Value::NIL, |p| data.windows[p].window);
            saved.restore(self.window_mut(saved.window)?, parent);
            if parent != Value::NIL { self.window_mut(parent)?.children.push(saved.window); }
            for &(parameter, value) in &saved.parameters { self.note_window_parameter(parameter, value); }
            if saved.kind == WindowKind::Leaf {
                let previous = kept.get(&saved.window.0).copied().unwrap_or(Value::NIL);
                self.config_leaf(saved, previous, keep_mini, current, new_current)?;
            } else {
                self.window_mut(saved.window)?.buffer = Value::NIL;
            }
        }
        // Only nodes outside the saved tree are still marked deleted.
        for window in tree {
            if self.window(window)?.dead() { self.retire_window(window)?; }
        }
        self.frame_mut(data.frame)?.root = data.root;
        Ok(())
    }

    /// Select the saved window and record its buffer without swapping
    /// out the old selected window's point a second time (Bug#16207).
    fn config_select(&mut self, frame: Value, window: Value, new_current: Value, old_point: Value) -> Result<Option<Value>> {
        if self.window(window)?.buffer == new_current {
            self.set_marker_object(self.window(window)?.point, old_point, new_current)?;
        }
        if !self.window(window)?.live() { return Ok(None); }
        let slot = self.known_slot(crate::known::Known::SelectedFrame);
        self.set_var(slot, frame);
        self.set_frame_window_selection(frame, window)?;
        let point = self.marker_position_value(self.window(window)?.point)?;
        self.set_buffer_point_for_window(window, point)?;
        self.window_state.select_count += 1;
        let count = self.window_state.select_count;
        self.window_mut(window)?.use_time = count;
        let buffer = self.window(window)?.buffer;
        self.set_buffer_cell(buffer);
        self.record_buffer_model(buffer)?;
        Ok(Some(buffer))
    }

    /// `Fset_window_configuration` up to its `record_buffer`: None when the
    /// configuration's frame is dead (the value is nil); else the buffer it
    /// recorded, whose `buffer-list-update-hook` the caller runs there, and
    /// what `finish_window_configuration` restores after it.
    pub(super) fn set_window_configuration(&mut self, config: Value, dont_set_frame: Value, dont_set_miniwindow: Value) -> Result<Option<RestoredConfiguration>> {
        self.ensure_windows()?;
        let entry_frame = self.frame_value_peek();
        let Some(Object::WindowConfiguration(data)) = self.object_if(config) else {
            return Err("window configuration required".into());
        };
        let data = (**data).clone();
        let current = self.buffer_cell();
        let new_current = if self.config_buffer_live(data.current_buffer) { data.current_buffer } else { Value::NIL };
        let old_point = self.config_swap_point(data.current_window, current, new_current)?;
        if !self.frame(data.frame)?.live { return Ok(None); }
        self.config_tree(&data, dont_set_miniwindow != Value::NIL, current, new_current)?;
        let recorded = self.config_select(data.frame, data.current_window, new_current, old_point)?;
        self.display_state.version += 1;
        let reselect = if dont_set_frame == Value::NIL { data.selected_frame } else { entry_frame };
        Ok(Some(RestoredConfiguration { recorded, reselect, new_current, old_point }))
    }
    /// `Fset_window_configuration` after its `record_buffer`: `select_window` made
    /// the configuration's frame the selected one; RESELECT, the frame
    /// selected at saving or with DONT-SET-FRAME at entry, is selected again
    /// (window.c:8075), and NEW-CURRENT, the buffer current at saving, is
    /// current again, at OLD-POINT unless the selected window shows it.
    pub(super) fn finish_window_configuration(&mut self, reselect: Value, new_current: Value, old_point: Value) -> Result<Value> {
        if reselect != self.frame_value_peek() && self.frame(reselect)?.live {
            self.select_frame_value(reselect, false)?;
        }
        if new_current != Value::NIL && self.config_buffer_live(new_current) {
            self.set_buffer_cell(new_current);
            let selected = self.window_root_peek(SELECTED);
            if self.window(selected)?.buffer != new_current {
                self.config_goto(old_point)?;
            }
        }
        self.display_state.version += 1;
        Ok(Value::TRUE)
    }
}

impl Windows<'_> {
    fn configuration(&self, config: Value) -> std::result::Result<&WindowConfiguration, Fault> {
        match self.vm.object_if(config) {
            Some(Object::WindowConfiguration(data)) => Ok(data),
            _ => Err(Fault::Wrong("window-configuration-p", config)),
        }
    }
    pub(crate) fn current_window_configuration(&mut self, frame: Value) -> Out {
        self.live_frame(frame)?;
        self.vm.current_window_configuration(frame).map_err(internal)
    }
    pub(crate) fn set_window_configuration(&mut self, config: Value, dont_set_frame: Value, dont_set_miniwindow: Value) -> std::result::Result<Option<RestoredConfiguration>, Fault> {
        self.configuration(config)?;
        self.vm.set_window_configuration(config, dont_set_frame, dont_set_miniwindow).map_err(internal)
    }
    pub(crate) fn finish_window_configuration(&mut self, reselect: Value, new_current: Value, old_point: Value) -> Out {
        self.vm.finish_window_configuration(reselect, new_current, old_point).map_err(internal)
    }
    /// `Fset_window_configuration` records each window's current buffer
    /// before replacing it with another live, non-minibuffer buffer.
    pub(crate) fn window_configuration_records(&self, config: Value) -> std::result::Result<Vec<Value>, Fault> {
        let data = self.configuration(config)?;
        let minibuffer = self.vm.minibuffer_window_buffer();
        let mut out = vec![];
        for saved in &data.windows {
            let current = self.vm.window(saved.window).map_err(internal)?.buffer;
            if current != Value::NIL && current != saved.buffer
                && minibuffer != Some(saved.buffer) && self.vm.config_buffer_live(saved.buffer)
            {
                out.push(saved.window);
            }
        }
        Ok(out)
    }
    /// The saved point markers of CONFIG, with the buffer each points into.
    pub(crate) fn configuration_points(&self, config: Value) -> std::result::Result<Vec<(Value, Value)>, Fault> {
        let data = self.configuration(config)?;
        Ok(data.windows.iter().filter(|p| p.point != Value::NIL).map(|p| (p.point, p.buffer)).collect())
    }
    pub(crate) fn set_marker_advances(&mut self, marker: Value) -> std::result::Result<(), Fault> {
        self.vm.set_marker_bias(marker, romacs_store::Bias::Right).map_err(internal)
    }
    pub(crate) fn window_configuration_p(&self, object: Value) -> Value {
        Value::from_bool(matches!(self.vm.object_if(object), Some(Object::WindowConfiguration(_))))
    }
    /// window.c `compare_window_configurations`: the same layout, whatever
    /// the values of point and the scroll positions.
    pub(crate) fn window_configuration_equal_p(&self, x: Value, y: Value) -> Out {
        let a = self.configuration(x)?;
        let b = self.configuration(y)?;
        Ok(Value::from_bool(a.same_layout(b)))
    }
    pub(crate) fn window_configuration_frame(&self, config: Value) -> Out {
        Ok(self.configuration(config)?.frame)
    }
}

#[cfg(test)]
mod tests {
    use super::{Value, Vm};

    #[test]
    fn nested_configuration_restores_window_identity_and_order_after_collection() {
        let mut vm = Vm::new();
        vm.set_gc_moving(true);
        let same = vm.eval_source_raw(
            "(vector 0)
             (current-buffer)
             (setq first (selected-window) single (current-window-configuration)
                   mini (minibuffer-window))
             (set-window-new-pixel first 230)
             (setq left (split-window-internal first 230 nil 0.5))
             (set-window-new-pixel left 320)
             (setq right (split-window-internal left 320 t 0.5))
             (select-window right)
             (setq branch (window-parent right))
             (set-window-hscroll right 7)
             (set-window-combination-limit branch (list 'kept))
             (setq nested (current-window-configuration))
             (set-window-combination-limit branch nil)
             (setq left nil)
             (set-window-configuration single)
             (garbage-collect)
             (setq deleted (and (windowp right) (not (window-live-p right))
                                (not (window-valid-p branch))))
             (set-window-configuration nested)
             (garbage-collect)
             (and deleted
                  (eq (minibuffer-window) mini)
                  (window-valid-p branch)
                  (not (window-live-p branch))
                  (window-live-p right)
                  (eq (selected-window) right)
                  (eq (window-parent right) branch)
                  (eq (window-top-child (frame-root-window)) first)
                  (eq (window-left-child branch) (window-child branch))
                  (eq (window-next-sibling first) branch)
                  (eq (window-next-sibling (window-child branch)) right)
                  (equal (window-combination-limit branch) '(kept))
                  (= (window-hscroll right) 7)
                  (window-configuration-equal-p nested (current-window-configuration)))",
        );
        assert_eq!(same, Ok(Value::TRUE));
    }

    #[test]
    fn configuration_equality_compares_places_instead_of_window_ids() {
        let mut vm = Vm::new();
        let same = vm.eval_source_raw(
            "(current-buffer)
             (setq top (selected-window) single (current-window-configuration))
             (set-window-new-pixel top 230)
             (setq first (split-window-internal top 230 nil 0.5))
             (setq saved (current-window-configuration))
             (set-window-configuration single)
             (set-window-new-pixel top 230)
             (setq second (split-window-internal top 230 nil 0.5))
             (set-window-hscroll second 9)
             (and (not (eq first second))
                  (not (window-configuration-equal-p saved single))
                  (window-configuration-equal-p saved (current-window-configuration)))",
        );
        assert_eq!(same, Ok(Value::TRUE));
    }
}
