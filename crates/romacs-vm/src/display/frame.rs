//! Frame and child-frame snapshots, pane chrome, cursor/style
//! extraction, font selection/alternative/fontset state, and diagnostics.
#[cfg(test)]
use super::BUSY_COLOR_RESOLUTIONS;
use crate::{Result, Value, Vm, data::Object, prim};
use romacs_display_protocol::px;
use romacs_layout_input::{Face, FaceHandle, Style};

mod animation;

impl Vm {
    /// The selected top-level frame at the start of a host redisplay.
    pub(crate) fn freeze_host_frame(&mut self) -> (std::time::Instant, Result<romacs_layout_input::FrameSnapshot>) {
        // REENTRY(show_peers, clean): no Lisp values are held across peer callbacks
        let native = self.ensure_windows().and_then(|()| self.show_peers()).and_then(|()| self.top_geometry(self.selected_top_frame()));
        let started = crate::host::monotonic();
        let (width, height) = match native {
            Ok(native) => (native.width, native.height),
            Err(error) => return (started, Err(error)),
        };
        self.redisplay_begin();
        // REENTRY(frame_snapshot, clean): the dimensions and snapshot are plain data.
        (started, self.frame_snapshot(width, height))
    }
    /// Freeze every live leaf and the inactive minibuffer of the selected
    /// frame's top-level frame, WIDTH by HEIGHT; no heap handles escape.
    ///
    /// # Errors
    /// Returns an error if redisplay or conversion of the selected frame fails.
    pub fn frame_snapshot(&mut self, width: u32, height: u32) -> Result<romacs_layout_input::FrameSnapshot> {
        self.ensure_windows()?;
        let mut frame = self.selected_root_id();
        self.publish_input_wishes()?;
        self.prepare_redisplay()?;
        let mut size = (width, height);
        loop {
            // REENTRY(frame_snapshot_of, clean): only a native id and dimensions survive the callbacks
            let result = self.frame_snapshot_of(frame, size.0, size.1);
            // A tab caption can delete the frame even on the first paint.
            // Recompute only on actual removal, using the survivor's size.
            if self.selected_root_id() == frame || self.root_size(frame).is_some() { return result; }
            let survivor = self.frame(self.selected_top_frame())?;
            frame = survivor.id;
            size = (survivor.native.width, survivor.native.height);
            self.publish_input_wishes()?;
        }
    }
    /// Freeze every live leaf and the inactive minibuffer of the top-level
    /// frame whose id is FRAME, WIDTH by HEIGHT. The frame is named by its
    /// id, and found again after each step that runs Lisp. It paints in
    /// FRAME's own faces (`painting_frame`), whichever frame is selected.
    ///
    /// # Errors
    /// Returns an error if the frame disappears or its display data cannot be built.
    pub fn frame_snapshot_of(&mut self, frame: u64, width: u32, height: u32) -> Result<romacs_layout_input::FrameSnapshot> {
        self.painting_frame(frame, |vm| vm.frame_snapshot_in(frame, width, height))
    }
    /// `frame_snapshot_of`'s work, with FRAME the painted frame.
    fn frame_snapshot_in(&mut self, frame: u64, width: u32, height: u32) -> Result<romacs_layout_input::FrameSnapshot> {
        let font_alternatives = self.font_alternative_state()?;
        let mut windows = self.frame_window_snapshots(frame, width, height)?;
        // The windows are laid out once more when the pane headers' row
        // took another height than the last.
        let mut pane_headers = self.pane_headers_snapshot(frame, &windows)?;
        if self.refit_pane_headers(self.frame_of_id(frame)?, pane_headers.as_ref())? {
            windows = self.frame_window_snapshots(frame, width, height)?;
            pane_headers = self.pane_headers_snapshot(frame, &windows)?;
        }
        let mut echo_plate = None;
        let children = self.child_frame_snapshots(frame, &mut echo_plate);
        // Child windows measured with their own sizes; the frame's stand.
        self.display_state.width = width;
        self.display_state.height = height;
        let background_alpha = self.frame_background_alpha(self.frame_of_id(frame)?)?;
        let tab_bar = self.tab_bar_snapshot(frame)?;
        let mut chrome = self.pane_chrome(self.frame_of_id(frame)?)?;
        let [caption, glass] = self.busy_badge_colors()?;
        chrome.busy_caption = Some(caption);
        chrome.busy_plate = echo_plate.or(Some((glass, chrome.style.layer_radius)));
        let no_font = self.no_font_display();
        Ok(romacs_layout_input::FrameSnapshot { id: frame, font_selection: self.display_state.font_selection_order, font_alternatives, fontsets: self.fontset_state(), width, height, windows, background_alpha, children: children?, tab_bar, chrome, pane_headers, no_font })
    }
    /// Whether `inhibit-redisplay` holds every redisplay off.
    pub(crate) fn redisplay_inhibited(&mut self) -> Result<bool> {
        let slot = self.known_slot(crate::known::Known::InhibitRedisplay);
        Ok(self.variable_value(slot)? != crate::Value::NIL)
    }
    /// The Lisp a redisplay runs before it reads the windows, in
    /// `redisplay_internal`'s order: `prepare_menu_bars`, then the window
    /// change functions. Each runs only when it has something to do.
    pub(crate) fn prepare_redisplay(&mut self) -> Result<()> {
        if std::mem::take(&mut self.display_state.hooks_ran_as_turn) { return Ok(()); }
        if self.redisplay_inhibited()? { return Ok(()); }
        if self.treesit_redisplay.deferred.is_none() {
            self.run_pre_redisplay()?;
            self.display_state.hooked = None;
        }
        self.run_window_change_functions()
    }
    /// Top-level frame FRAME's pane chrome, from its `romacs-pane-radius`,
    /// `romacs-pane-dim` and `romacs-pane-chrome` parameters
    /// (lisp/ui/romacs-chrome.el) and the `romacs-pane-focus` and
    /// `romacs-pane-border` faces' foregrounds: the window with the focus edge
    /// is the active pane's (`active_pane_window`), whether or not the frame
    /// shows pane headers (VM2-PANE-CHROME), while the frame's panes hold
    /// the input focus (`panes_focused`); otherwise none has it (0, no
    /// window's id), and the focus colour stays for the headers and the logo.
    pub(crate) fn pane_chrome(&mut self, frame: Value) -> Result<romacs_layout_input::FrameChrome> {
        let radius = self.frame_parameter_of(frame, "romacs-pane-radius")?
            .and_then(Value::integer_value).and_then(|r| u32::try_from(r).ok()).unwrap_or(0);
        let dim = self.frame_parameter_of(frame, "romacs-pane-dim")?
            .and_then(|v| self.style_number(v)).unwrap_or(0.0).clamp(0.0, 1.0);
        // The edge and hairline are faces, so they follow every theme and
        // face change; only a frame that asks for pane chrome draws them.
        let drawn = self.frame_parameter_of(frame, "romacs-pane-chrome")?.is_some_and(|v| v != Value::NIL);
        let (focus, border) = if drawn {
            (Some(self.display_face("romacs-pane-focus")?.foreground), Some(self.display_face("romacs-pane-border")?.foreground))
        } else { (None, None) };
        let cursor = self.frame_colour_parameter(frame, "cursor-color")?;
        let style = self.frame_style(frame)?;
        let selected = match self.panes_focused(frame)? {
            Some(owner) => self.window(owner)?.id,
            None => 0,
        };
        let minibuffer = self.window(self.frame(frame)?.minibuffer)?.id;
        Ok(romacs_layout_input::FrameChrome { internal_border: self.host_border(frame), radius, dim, focus, border, cursor, selected, minibuffer, style, ..Default::default() })
    }
    /// The window of top-level frame FRAME holding the input focus, None when
    /// the focus is elsewhere: in another frame, a child frame (an agent
    /// composer) or the minibuffer a child frame hosts. A passive layer (a
    /// toast) leaves it on the active pane's window.
    pub(super) fn panes_focused(&mut self, frame: Value) -> Result<Option<Value>> {
        let (owner, focused) = self.active_pane_window(frame)?;
        let selected = self.selected_window_value()?;
        let hosted = self.window(selected)?.mini && self.minibuffer_host(frame).is_some_and(|host| self.frame_shown(host));
        Ok((focused && !hosted).then_some(owner))
    }
    /// FRAME's parameter NAME, if it has one.
    pub(crate) fn frame_parameter_of(&mut self, frame: Value, name: &str) -> Result<Option<Value>> {
        let key = self.intern(name);
        Ok(self.frame(frame)?.parameters.iter().find(|(k, _)| *k == key).map(|&(_, v)| v))
    }
    /// `frame_parameter_of` the parameter K.
    pub(crate) fn frame_parameter_known(&mut self, frame: Value, k: crate::known::Known) -> Result<Option<Value>> {
        let key = self.known_symbol(k);
        Ok(self.frame(frame)?.parameters.iter().find(|(k, _)| *k == key).map(|&(_, v)| v))
    }
    /// WINDOW's cursor in BUFFER, selected and not (xdisp.c
    /// `get_window_cursor_type`): the buffer's `cursor-type`, `t` meaning
    /// the frame's `cursor-type` parameter (a box without one), and for an
    /// unselected window `cursor-in-non-selected-windows`, `t` meaning the
    /// selected kind modified.  A nil `cursor-type` shows none either way.
    pub(super) fn window_cursor_kinds(&mut self, window: Value, buffer: Value) -> Result<romacs_layout_input::CursorKinds> {
        use romacs_layout_input::{CursorKind, CursorKinds};
        let own = self.buffer_variable(buffer, "cursor-type")?;
        if own == Value::NIL {
            return Ok(CursorKinds { selected: CursorKind::None, unselected: CursorKind::None });
        }
        let selected = if own == Value::TRUE {
            if let Some(binding) = self.terminal_binding_for_buffer(buffer)
                && binding.revision.is_some()
                && !binding.away.contains(&window)
            {
                binding.cursor_shape.to_layout_kind()
            } else {
                let frame = self.window(window)?.frame;
                match self.frame_parameter_of(frame, "cursor-type")? {
                    Some(value) => self.specified_cursor(value),
                    None => CursorKind::Box,
                }
            }
        } else {
            self.specified_cursor(own)
        };
        let other = self.buffer_variable(buffer, "cursor-in-non-selected-windows")?;
        Ok(if other == Value::TRUE {
            CursorKinds::modified(selected)
        } else {
            CursorKinds { selected, unselected: self.specified_cursor(other) }
        })
    }
    /// The cursor kind VALUE, a `cursor-type` setting, names.
    fn specified_cursor(&mut self, value: Value) -> romacs_layout_input::CursorKind {
        use romacs_layout_input::CursorKind;
        let name = |vm: &mut Self, v: Value| {
            ["nil", "box", "hollow", "bar", "hbar"].into_iter().find(|name| vm.intern(name) == v)
        };
        match self.cons_pair(value) {
            Ok((car, cdr)) => match cdr.as_integer().ok().and_then(|n| u32::try_from(n).ok()) {
                Some(size) => CursorKind::specified(name(self, car), Some(size)),
                None => CursorKind::Hollow,
            },
            Err(_) => CursorKind::specified(name(self, value), None),
        }
    }
    fn style_number(&self, v: Value) -> Option<f32> {
        match self.object_if(v) {
            Some(Object::Float(f)) => Some(px::narrow(*f)),
            _ => v.integer_value().map(px::signed),
        }
    }

    /// FRAME's material (`romacs-style`), a vector of its numbers
    /// (`romacs-style--wire`), else the `flat` style.
    fn frame_style(&mut self, frame: Value) -> Result<Style> {
        let value = self.frame_parameter_of(frame, "romacs-style")?;
        let Some(Object::Vector(slots)) = value.and_then(|v| self.object_if(v)) else { return Ok(Style::default()) };
        let Ok(values) = <&[Value; 7]>::try_from(slots.as_slice()) else { return Ok(Style::default()) };
        let numbers = values.map(|v| self.style_number(v));
        let [Some(layer_radius), Some(band_radius), Some(reach), Some(drop), Some(opacity), Some(glow_reach), Some(glow_opacity)] = numbers
        else { return Ok(Style::default()) };
        Ok(Style { layer_radius, band_radius, shadow: [reach, drop, opacity], glow: [glow_reach, glow_opacity] })
    }
    /// FRAME's parameter NAME when it names a colour.
    fn frame_colour_parameter(&mut self, frame: Value, name: &str) -> Result<Option<[u8; 3]>> {
        let value = self.frame_parameter_of(frame, name)?;
        let Some(text) = value.and_then(|v| self.source_string_if(v)) else { return Ok(None) };
        Ok(romacs_display_protocol::x11_color_value(text).map(Into::into))
    }
    /// FRAME's parameter NAME when it is a `#RRGGBB` colour.
    fn frame_hex_parameter(&mut self, frame: Value, name: &str) -> Result<Option<[u8; 3]>> {
        let value = self.frame_parameter_of(frame, name)?;
        let Some(text) = value.and_then(|v| self.source_string_if(v)) else { return Ok(None) };
        if !text.starts_with('#') || text.len() != 7 { return Ok(None); }
        Ok(romacs_display_protocol::x11_color_value(text).map(Into::into))
    }
    /// Every shown descendant of the top-level frame whose id is TOP,
    /// lowest first: a visible frame whose ancestors are visible, placed in
    /// TOP. Frames are named by their ids: a window's redisplay runs Lisp,
    /// which may collect and move them, or delete one.
    fn child_frame_snapshots(&mut self, top: u64, echo_plate: &mut Option<([u8; 3], f32)>) -> Result<Vec<romacs_layout_input::ChildFrameSnapshot>> {
        let root = self.frame_of_id(top)?;
        let style = self.frame_style(root)?;
        let ids: Vec<u64> = self.child_frames_bottom_up(root).into_iter().filter_map(|f| self.frame(f).ok().map(|f| f.id)).collect();
        let mut children = vec![];
        for id in ids {
            if let Some(child) = self.child_frame_snapshot(id, &style, echo_plate)? {
                children.push(child);
            }
        }
        Ok(children)
    }
    /// Background and glow colours for child frame FRAME with corner RADIUS.
    /// A glass layer (RADIUS > 0) takes its colours from faces; an unrounded
    /// child frame falls back to its `background-color` parameter or default.
    fn child_frame_layer_colors(&mut self, frame: Value, radius: u32, default_bg: [u8; 3]) -> Result<([u8; 3], Option<[u8; 3]>)> {
        if radius == 0 {
            return Ok((self.frame_hex_parameter(frame, "background-color")?.unwrap_or(default_bg), None));
        }
        let named = |vm: &mut Self, parameter: &str, default: &str| -> Result<String> {
            Ok(match vm.frame_parameter_of(frame, parameter)? {
                Some(v) => vm.symbol_name_of(v).filter(|name| name != "nil").unwrap_or_else(|| default.into()),
                None => default.into(),
            })
        };
        let face = named(self, "romacs-layer-face", "romacs-layer-glass")?;
        let glow = named(self, "romacs-layer-glow-face", "romacs-layer-glow")?;
        Ok((self.display_face(&face)?.background, Some(self.display_face(&glow)?.foreground)))
    }
    /// Freeze one shown child frame by ID under its top-level STYLE.
    fn child_frame_snapshot(
        &mut self,
        id: u64,
        style: &romacs_layout_input::Style,
        echo_plate: &mut Option<([u8; 3], f32)>,
    ) -> Result<Option<romacs_layout_input::ChildFrameSnapshot>> {
        let Some(frame) = self.frames().into_iter().find(|&f| self.frame(f).is_ok_and(|f| f.id == id)) else { return Ok(None) };
        if !self.frame_shown(frame) { return Ok(None); }
        let (x, y) = self.frame_origin(frame)?;
        let f = self.frame(frame)?;
        let (width, height, border, root, hosts, background_alpha) =
            (f.width, f.height, f.border, f.root, f.hosts_minibuffer, f.alpha_background);
        let default = self.display_face("default")?;
        let edge = self.display_face("child-frame-border")?;
        // An unspecified border face draws in the default foreground.
        let border_color = if edge.background == default.background { default.foreground } else { edge.background };
        // A number is the layer's own; `t' is the style's, whichever is in force now.
        let radius = match self.frame_parameter_of(frame, "romacs-layer-radius")? {
            Some(Value::TRUE) => px::extent(style.layer_radius),
            value => value.and_then(Value::integer_value).and_then(|r| u32::try_from(r).ok()).unwrap_or(0),
        };
        let (background, glow) = self.child_frame_layer_colors(frame, radius, default.background)?;
        // All FRAME's reads come before its windows' redisplay, which runs
        // Lisp that may collect and move it.
        let selection = self.frame_parameter_of(frame, "romacs-layer-selection")?
            .and_then(Value::integer_value).and_then(|row| u32::try_from(row).ok());
        let shadow = self.frame_parameter_of(frame, "romacs-layer-shadow")?.is_some_and(|v| v != Value::NIL);
        let outline = match self.frame_parameter_of(frame, "romacs-layer-outline-face")?.and_then(|v| self.symbol_name_of(v)) {
            Some(face) if face != "nil" => Some(self.display_face(&face)?.foreground),
            _ => None,
        };
        let cursor_color = self.frame_colour_parameter(frame, "cursor-color")?;
        // A peer may own this prompt even while another root is selected.
        // Save its window id before formatting the child can run Lisp.
        let mini = if hosts { Some(self.window(self.frame(self.top_frame(frame))?.minibuffer)?.id) } else { None };
        let mut windows = self.snapshot_leaves(self.leaf_ids(root)?, false)?;
        if let Some(mini) = mini {
            *echo_plate = Some((background, px::of(radius)));
            let local = |n: u32, origin: i32| u32::try_from(i64::from(n) - i64::from(origin)).unwrap_or(0);
            windows.extend(self.snapshot_leaves(vec![mini], false)?.into_iter().map(|placed|
                romacs_layout_input::PlacedWindowSnapshot { x: local(placed.x, x), y: local(placed.y, y), ..placed }));
        }
        // The frame's `background-color' is its default face's background
        // (frame.c gui_set_background_color): text whose faces leave the
        // background unspecified shows it.
        if background != default.background {
            for face in windows.iter_mut().flat_map(|w| w.snapshot.faces.iter_mut()) {
                if face.background == default.background { face.background = background; }
            }
        }
        Ok(Some(romacs_layout_input::ChildFrameSnapshot {
            id, x, y, width, height, border, border_color,
            background, background_alpha, windows,
            selection, radius, glow, shadow, outline, cursor_color,
        }))
    }
    /// The exact list returned by the family setter, held in a lazy traced slot.
    pub fn font_alternative_family_root(&self) -> crate::handle::Local<'_> {
        crate::handle::Local::new(self, self.font_alternative_family_value())
    }
    fn font_alternative_family_value(&self) -> Value {
        self.names.get(prim::FONT_ALTERNATIVE_FAMILIES)
            .map(|&slot| self.var(slot))
            .filter(|&value| value != Value::UNBOUND)
            .unwrap_or(Value::NIL)
    }
    /// Freeze live Lisp state, not a stale copy from the setter. Malformed later
    /// user mutation is an error rather than silently missing fallback rows.
    /// `char-script-table''s `symbol' ranges.
    fn symbol_script_ranges(&mut self) -> Vec<(u32, u32)> {
        let (table, symbol) = (self.slot("char-script-table"), self.slot("symbol"));
        let symbol = Value::reference(symbol + 1, 7);
        let Ok(table) = self.variable_value(table) else { return Vec::new() };
        self.char_table_runs(table).map_or_else(|_| Vec::new(), |runs| runs.into_iter().filter(|&(_, _, value)| value == symbol).map(|(from, to, _)| (from, to)).collect())
    }
    /// The fontsets painting reads; a change goes to the display host too,
    /// so its own answers retire before a query asks for one.
    pub fn fontset_state(&mut self) -> std::sync::Arc<romacs_layout_input::FontsetState> {
        self.ensure_charsets();
        let option = self.known_slot(crate::known::Known::UseDefaultFontForSymbols);
        let wanted = !matches!(self.variable_value(option), Ok(Value::NIL | Value::UNBOUND) | Err(_));
        if wanted == self.display_state.fontsets.symbols_empty() {
            let symbols = if wanted { self.symbol_script_ranges() } else { Vec::new() };
            // A table without the script stays empty, and costs this walk.
            if !symbols.is_empty() || !wanted { self.display_state.fontsets.set_symbols(symbols); }
        }
        let (tick, charsets) = (self.charsets.ordered_tick, &self.charsets);
        let (state, changed) = self.display_state.fontsets.state(tick, || {
            // The fontset protocol only names 32-bit charset ids.
            let rank: std::collections::HashMap<_, _> = charsets.ordered.iter()
                .take_while(|&&id| Some(id) != charsets.non_preferred_head)
                .filter_map(|&id| u32::try_from(id).ok()).zip(0_u32..).collect();
            let preferred = u32::try_from(rank.len()).unwrap_or(u32::MAX);
            (rank, preferred)
        });
        if changed { self.with_window_system_host(|host| host.set_fontsets(std::sync::Arc::clone(&state))); }
        state
    }
    /// The current alternative font families, including in-place Lisp edits.
    ///
    /// # Errors
    /// Rejects circular or improper lists and non-symbol family names.
    pub fn font_alternative_state(&mut self) -> Result<romacs_layout_input::FontAlternativeState> {
        fn spine(vm: &Vm, original: Value) -> Result<Vec<Value>> {
            let mut seen = std::collections::HashSet::new();
            let mut tail = original;
            let mut values = Vec::new();
            while tail != Value::NIL {
                if !seen.insert(tail.0) {
                    return Err("circular-list in alternative font family state".into());
                }
                let (car, cdr) = vm.cons_pair(tail)
                    .map_err(|_| "listp required in alternative font family state")?;
                values.push(car);
                tail = cdr;
            }
            Ok(values)
        }
        let mut rows = Vec::new();
        for row in spine(self, self.font_alternative_family_value())? {
            let mut names = Vec::new();
            for symbol in spine(self, row)? {
                let name = self.alternative_name(symbol).ok_or("symbolp required in alternative font family state")?;
                names.push(name.to_owned());
            }
            rows.push(names);
        }
        if rows != self.display_state.font_alternatives.family_alist() {
            // Direct setcar/setcdr bypasses the setter. Invalidate when its
            // changed effective state is first observed, before publication.
            self.display_state.set_font_alternative_families(rows);
        }
        Ok(self.display_state.font_alternatives.clone())
    }
    /// An alternative family's name: a symbol's, nil's or t's.
    fn alternative_name(&self, symbol: Value) -> Option<&str> {
        if symbol == Value::NIL { return Some("nil"); }
        if symbol == Value::TRUE { return Some("t"); }
        symbol.index_if(7).and_then(|index| index.checked_sub(1)).and_then(|slot| self.symbol_names.get(slot)).map(String::as_str)
    }
    /// Whether the alternative families' alist Lisp holds now names other
    /// families than the state last observed (`font_alternative_state').
    /// The live alist is walked from the variable's value: while each of
    /// its conses is, by its bits, the one kept when its names last
    /// matched, with the car and cdr it held then, it names the same
    /// symbols; else its names are compared, and the conses kept again. No
    /// kept bits are read through. An in-place `aset' of a family's name
    /// string slips past: its symbol stays.
    pub(crate) fn font_alternatives_moved(&mut self) -> bool {
        let root = self.font_alternative_family_value();
        if self.alternative_cells_hold(root) { return false; }
        let renamed = self.font_alternatives_renamed();
        self.display_state.alternative_cells = (!renamed).then(|| (root.0, self.alternative_cells(root)));
        renamed
    }
    /// Whether ROOT, the alist's value now, walked along the rows
    /// `FONT_ALTERNATIVES` names, meets the conses `alternative_cells` kept, in
    /// order, holding what they held, and ends where they ended.
    fn alternative_cells_hold(&self, root: Value) -> bool {
        let Some((seen, cells)) = &self.display_state.alternative_cells else { return false };
        if *seen != root.0 { return false; }
        let mut kept = cells.iter();
        let mut rows = root;
        for names in self.display_state.font_alternatives.family_alist() {
            let Ok((row, rest)) = self.cons_pair(rows) else { return false };
            if kept.next() != Some(&(rows.0, row.0, rest.0)) { return false; }
            let mut tail = row;
            for _ in names {
                let Ok((symbol, next)) = self.cons_pair(tail) else { return false };
                if kept.next() != Some(&(tail.0, symbol.0, next.0)) { return false; }
                tail = next;
            }
            if tail != Value::NIL { return false; }
            rows = rest;
        }
        rows == Value::NIL && kept.next().is_none()
    }
    /// The conses of ROWS, the alternative families' alist, as
    /// `alternative_cells` keeps them, along the rows `FONT_ALTERNATIVES`
    /// names.
    fn alternative_cells(&self, mut rows: Value) -> Vec<super::CellBits> {
        let mut cells = vec![];
        for names in self.display_state.font_alternatives.family_alist() {
            let Ok((row, rest)) = self.cons_pair(rows) else { break };
            cells.push((rows.0, row.0, rest.0));
            let mut tail = row;
            for _ in names {
                let Ok((symbol, next)) = self.cons_pair(tail) else { break };
                cells.push((tail.0, symbol.0, next.0));
                tail = next;
            }
            rows = rest;
        }
        cells
    }
    /// Whether the alternative families' alist names other families than
    /// the state last observed, read without allocating. A malformed or
    /// circular one reads as renamed, for `font_alternative_state` to
    /// report.
    fn font_alternatives_renamed(&self) -> bool {
        let mut rows = self.font_alternative_family_value();
        for names in self.display_state.font_alternatives.family_alist() {
            let Ok((row, rest)) = self.cons_pair(rows) else { return true };
            let mut tail = row;
            for name in names {
                let Ok((symbol, next)) = self.cons_pair(tail) else { return true };
                if self.alternative_name(symbol) != Some(name.as_str()) { return true; }
                tail = next;
            }
            if tail != Value::NIL { return true; }
            rows = rest;
        }
        rows != Value::NIL
    }
    pub fn font_selection_order(&self) -> [romacs_layout_input::FontSelectionAttribute; 4] {
        self.display_state.font_selection_order.order()
    }
    pub fn font_selection_state(&self) -> romacs_layout_input::FontSelectionState {
        self.display_state.font_selection_order
    }
    /// The default face as realized for the painted frame.
    ///
    /// # Errors
    /// Returns an error if the frame has no usable default face.
    pub fn display_default_face(&self) -> Result<Face> {
        self.snapshot_face("default")
    }
    /// The terminal's sixteen base colours: the `ansi-color-*` faces'
    /// foregrounds, Alacritty's where the theme holds no such face.
    /// Cached per `face_revision` and painted frame on `DisplayState`.
    pub(super) fn terminal_ansi(&self) -> [[u8; 3]; 16] {
        const NAMES: [&str; 8] = ["black", "red", "green", "yellow", "blue", "magenta", "cyan", "white"];
        let frame = self.painted_frame_id();
        if let Some(&(_, cached)) = self.display_state.terminal_ansi_colors.iter().find(|(own, _)| *own == frame) {
            return cached;
        }
        std::array::from_fn(|i| {
            let name = format!("ansi-color-{}{}", if i < 8 { "" } else { "bright-" }, NAMES[i % 8]);
            self.snapshot_face(&name).map_or(crate::terminal::DEFAULT_ANSI[i], |face| face.foreground)
        })
    }

    pub(super) fn warm_terminal_ansi(&mut self) {
        let frame = self.painted_frame_id();
        if !self.display_state.terminal_ansi_colors.iter().any(|(own, _)| *own == frame) {
            let colors = self.terminal_ansi();
            self.display_state.terminal_ansi_colors.push((frame, colors));
        }
    }
    /// The face NAME as painting realizes it: one that is no face paints
    /// in the default face (`painted_face`).
    pub(crate) fn display_face(&self, name: &str) -> Result<Face> {
        self.with_painted_table(|table| table.face(self.named(table, name).unwrap_or(FaceHandle(0))))
    }
    /// Once per face change and painted frame, realize the badge's colours
    /// apart from the window face table, so text snapshots need not carry its faces.
    fn busy_badge_colors(&mut self) -> Result<[[u8; 3]; 2]> {
        let frame = self.painted_frame_id();
        if let Some(&(_, colors)) = self.display_state.busy_badge_colors.iter().find(|(own, _)| *own == frame) { return Ok(colors); }
        #[cfg(test)]
        BUSY_COLOR_RESOLUTIONS.with(|count| count.set(count.get() + 1));
        let table = self.face_table_for(0, frame, &romacs_face::Remap::empty(), false)?;
        let face = |name| table.face(self.named(&table, name).unwrap_or(FaceHandle(0)));
        let colors = [face("font-lock-comment-face").foreground, face("romacs-layer-glass").background];
        self.display_state.busy_badge_colors.push((frame, colors));
        Ok(colors)
    }
    /// Commit scalar display mutations only after the frozen frame has painted.
    pub fn display_apply_journal(&mut self) -> bool {
        let mut changed = false;
        self.referrers();
        let (windows, objects) = (self.referrers.as_ref().map_or(&[][..], |r| &r.windows), &mut self.objects);
        for &i in windows {
            if let Object::Window(w) = objects.entry_mut(i)
                && let Some(next) = w.pending_vscroll.take()
                && next != w.vscroll_px
            {
                w.vscroll_px = next;
                changed = true;
            }
        }
        if changed {
            self.display_state.version += 1;
        }
        changed
    }
    /// Record a display diagnostic the host reports after the paint.
    pub(crate) fn display_diagnostic(&mut self, text: String) {
        self.display_state.diagnostics.get_mut().push(text);
    }
    pub fn take_display_diagnostics(&mut self) -> Vec<String> {
        std::mem::take(self.display_state.diagnostics.get_mut())
    }
    /// How a window-system frame shows a character no font has a glyph for:
    /// `glyphless-char-display`'s `no-font` extra slot, as
    /// `lookup_glyphless_char_display` reads it for C -1, the graphical half
    /// of a cons, nil or any other method being `empty-box`.
    pub(crate) fn no_font_display(&mut self) -> romacs_layout_input::NoFont {
        use romacs_layout_input::NoFont;
        let slot = self.known_slot(crate::known::Known::GlyphlessCharDisplay);
        let table = self.variable_value(slot).unwrap_or(Value::NIL);
        let method = match self.object_if(table) { Some(Object::CharTable(t)) => t.extras().first().copied().unwrap_or(Value::NIL), _ => Value::NIL };
        let method = self.cons_pair_if(method).map_or(method, |(graphical, _)| graphical);
        if method == self.known_symbol(crate::known::Known::HexCode) { NoFont::HexCode }
        else if method == self.known_symbol(crate::known::Known::ThinSpace) { NoFont::ThinSpace }
        else if let Some(text) = self.str_view(method).and_then(|view| view.as_str().map(str::to_owned)) { NoFont::Acronym(text) }
        else { NoFont::EmptyBox }
    }
}
