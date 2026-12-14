//! The stretches display specifications stand for: a `(space ...)` as GNU's
//! `produce_stretch_glyph` makes it, and Romacs's own
//! `(tree :width PX :step PX :lane L :parent P :cont BOOL :child BOOL
//! :rails MASK :active-rails MASK :active BOOL :node KIND :rail-face FACE
//! :active-face FACE :node-face FACE)`: one row of a reply tree, drawn by
//! the host as vectors in a stretch PX pixels wide.  A `(space ... :rule
//! STYLE)` draws a rule along the stretch's middle in its face's
//! foreground: `t` or `hairline`, `accent`, `double` or `dashed`.
//!
//! It replaces its text on a window-system frame only; elsewhere the text
//! it covers shows. `MASK` is an integer of lane bits,
//! `KIND` `filled`, `ring` or `match` (anything else draws no node), and
//! each `FACE`'s foreground in the window gives its colour, the default
//! face's when it names none.
use super::{unsupported, Method, Origin, Shape, Source, R};
use crate::prim::Kind;
use romacs_display_protocol::px;
use crate::Value;
use romacs_layout_input::{FaceHandle, TreeConnector, TreeNodeKind};

/// A width never counts the line-number gutter. An alignment counts it
/// once, before the first number or when anchored to the left or center.
enum Alignment {
    Width,
    Left,
    AfterGutter,
    Anchored(i64),
}

impl Alignment {
    fn take_gutter(&mut self, width: i64) -> f64 {
        if matches!(self, Self::Left) {
            *self = Self::AfterGutter;
            px::signed64(width)
        } else {
            0.0
        }
    }
}

impl Source<'_, '_> {
    /// `spec`'s stretch in a header or mode line (`Leaf::band_stretches`): a
    /// `(space ...)` as the text's stretch is, but that it reads no buffer
    /// character: a `:relative-width` counts a column, the band's space;
    /// `None` for another display.
    pub(in crate::prim::leaf) fn band_stretch(&mut self, spec: Value) -> Option<romacs_layout_input::StretchWidth> {
        use romacs_layout_input::StretchWidth;
        let s = self.syms;
        if self.leaf.pair(spec).is_none_or(|(car, _)| car != s.space) { return None; }
        let plist = self.leaf.pair(spec).map_or(Value::NIL, |(_, p)| p);
        let column = self.view.column;
        if self.leaf.plist_value(plist, s.width) == Value::NIL
            && let Some(factor) = self.leaf.number_value(self.leaf.plist_value(plist, s.relative_width)).filter(|&f| f > 0.0) {
            return Some(StretchWidth::Width { width: px::truncate64(factor * px::signed64(column)), zero_ok: false });
        }
        let origin = Origin { charpos: self.view.begv, string: Value::NIL, strpos: None, from_display: true, text_area: true, whitespace_under: false };
        Some(match self.stretch_shape(spec, origin) {
            Ok(Shape::Stretch { width, zero_ok, .. }) => StretchWidth::Width { width, zero_ok },
            Ok(Shape::Align { target, .. }) => StretchWidth::AlignTo(target),
            // What the text's stretches refuse (a height of its own, physical
            // units) shows as one column, as GNU's default width is.
            Ok(_) | Err(_) => StretchWidth::Width { width: column, zero_ok: false },
        })
    }

    /// `produce_stretch_glyph`'s width, before it depends on the x position.
    /// In pixels, a height other than the face's is refused: the host
    /// makes a stretch as tall as its face.
    pub(super) fn stretch_shape(&mut self, spec: Value, origin: Origin) -> R<Shape> {
        let s = self.syms;
        let plist = self.leaf.pair(spec).map_or(Value::NIL, |(_, p)| p);
        for key in [":height", ":relative-height", ":ascent"] {
            let key = self.leaf.intern(key);
            if self.leaf.plist_value(plist, key) != Value::NIL { return Err(unsupported("of a space with its own height in a displayed window")); }
        }
        let rule = self.stretch_rule(plist);
        let width = self.leaf.plist_value(plist, s.width);
        if width != Value::NIL && let Some(tem) = self.pixels(width, &mut Alignment::Width)? {
            return Ok(Shape::Stretch { width: px::truncate64(tem), zero_ok: true, rule });
        }
        let relative = self.leaf.plist_value(plist, s.relative_width);
        if let Some(factor) = self.leaf.number_value(relative).filter(|&f| f > 0.0) {
            let c = if origin.string == Value::NIL { self.char_at(self.leaf.buffer_byte(self.view.buffer, origin.charpos)?) }
                else { self.leaf.vm.str_view_from(origin.string, origin.strpos.unwrap_or(0)).and_then(|v| v.chars().next()).unwrap_or(0x20) };
            // FACTOR times the host's glyph of C (Org's table separators); a TAB's would depend on x.
            if c == 0x09 || c == 0x0a { return Err(unsupported("of a space of relative width in a displayed window")); }
            return Ok(Shape::RelativeStretch { factor, c });
        }
        let align = self.leaf.plist_value(plist, s.align_to);
        if align != Value::NIL {
            let mut alignment = Alignment::Left;
            if let Some(offset) = self.pixels(align, &mut alignment)? {
                let base = match alignment {
                    Alignment::Anchored(x) => x - self.view.left_margin,
                    _ => 0,
                };
                return Ok(Shape::Align { target: px::truncate64(offset).saturating_add(base), rule });
            }
        }
        // FRAME_COLUMN_WIDTH: one column.
        Ok(Shape::Stretch { width: self.view.column, zero_ok: false, rule })
    }

    /// The rule PLIST's `:rule` asks for: a symbol `RuleStyle::from_name`
    /// knows, else none.
    fn stretch_rule(&mut self, plist: Value) -> Option<romacs_layout_input::RuleStyle> {
        let value = self.tree_get(plist, ":rule");
        if value == Value::NIL { return None; }
        romacs_layout_input::RuleStyle::from_name(self.leaf.symbol_name_ref(value).ok()?)
    }

    /// Emit the stretch tree `spec` stands for at `origin`, in the text area
    /// when `text_area`.
    pub(super) fn tree_replacement(&mut self, spec: Value, text_area: bool, origin: Origin) -> R<()> {
        let plist = self.leaf.pair(spec).map_or(Value::NIL, |(_, p)| p);
        let width = self.tree_get(plist, ":width").integer_value().filter(|&w| w >= 0).unwrap_or(self.view.column);
        let tree = self.tree_connector(plist)?;
        let at = self.trees.len();
        self.trees.push(tree);
        self.emit(Origin { text_area, ..origin }.element(Shape::Tree { width, at }, Method::Stretch));
        Ok(())
    }

    /// The tree a `Shape::Tree` draws.
    pub(in crate::prim::leaf) fn tree(&self, at: usize) -> TreeConnector {
        self.trees.get(at).copied().unwrap_or_default()
    }

    /// The connector `plist` describes.
    fn tree_connector(&mut self, plist: Value) -> R<TreeConnector> {
        let lane = |v: Value| v.integer_value().and_then(|n| u16::try_from(n.clamp(0, i64::from(u16::MAX))).ok());
        let flag = |v: Value| v != Value::NIL;
        let faces = [":rail-face", ":active-face", ":node-face"].map(|key| self.tree_get(plist, key));
        let [rail_color, active_color, node_color] = self.tree_colors(faces)?;
        let node = self.tree_get(plist, ":node");
        Ok(TreeConnector {
            step_px: lane(self.tree_get(plist, ":step")).unwrap_or(12),
            lane: lane(self.tree_get(plist, ":lane")).unwrap_or(0),
            parent: lane(self.tree_get(plist, ":parent")),
            cont: flag(self.tree_get(plist, ":cont")),
            child: flag(self.tree_get(plist, ":child")),
            rails: self.tree_mask(plist, ":rails"),
            active_rails: self.tree_mask(plist, ":active-rails"),
            active_branch: flag(self.tree_get(plist, ":active")),
            node: match self.leaf.symbol_name_ref(node) {
                Ok("filled") => TreeNodeKind::Filled,
                Ok("ring") => TreeNodeKind::Ring,
                Ok("match") => TreeNodeKind::Match,
                _ => TreeNodeKind::None,
            },
            rail_color, active_color, node_color,
        })
    }

    /// KEY's value in PLIST.
    fn tree_get(&mut self, plist: Value, key: &str) -> Value {
        let key = self.leaf.intern(key);
        self.leaf.plist_value(plist, key)
    }

    /// KEY's lanes in PLIST as an integer bitmask.
    fn tree_mask(&mut self, plist: Value, key: &str) -> u64 {
        self.tree_get(plist, key).integer_value().and_then(|bits| u64::try_from(bits).ok()).unwrap_or(0)
    }

    /// The foregrounds FACES have in the window, the default face's for
    /// one that names no face.
    fn tree_colors(&mut self, faces: [Value; 3]) -> R<[[u8; 3]; 3]> {
        let names = faces.map(|face| self.leaf.symbol_name(face).ok().filter(|_| face != Value::NIL));
        let table = self.leaf.vm.window_faces(self.view.window).map_err(crate::prim::Fault::Error)?;
        let vm = &*self.leaf.vm;
        let table = vm.display_state.table(&table);
        let default = table.face(FaceHandle(0)).foreground;
        Ok(names.map(|name| name.and_then(|name| vm.named(table, &name)).map_or(default, |face| table.face(face).foreground)))
    }

    /// A window element used as an alignment anchor, or its width once
    /// anchored. The host has no scroll bars and counts no fringe width.
    fn window_element(&self, prop: Value, alignment: &mut Alignment) -> Option<f64> {
        let s = &self.syms;
        let v = &self.view;
        if prop == s.text { return Some(px::signed64(v.box_width - v.lnum)); }
        if matches!(alignment, Alignment::Left | Alignment::AfterGutter) {
            let once = if matches!(alignment, Alignment::Left) { v.lnum } else { 0 };
            let right = v.left_margin + v.box_width;
            let elements = [
                (s.left, v.left_margin + once), (s.right, right),
                (s.center, v.left_margin + i64::midpoint(once, v.box_width)),
                (s.left_fringe, v.left_margin), (s.right_fringe, right),
                (s.left_margin, 0), (s.right_margin, right),
                (s.scroll_bar, right + v.right_margin),
            ];
            let &(_, x) = elements.iter().find(|(k, _)| *k == prop)?;
            *alignment = Alignment::Anchored(x);
            return Some(0.0);
        }
        let widths = [(s.left_fringe, 0), (s.right_fringe, 0), (s.left_margin, v.left_margin),
                      (s.right_margin, v.right_margin), (s.scroll_bar, 0)];
        widths.iter().find(|(k, _)| *k == prop).map(|&(_, w)| px::signed64(w))
    }

    /// `calc_pixel_width_or_height`: numbers count columns, `(N)` counts
    /// pixels. An `:align-to` expression shares its anchor across terms.
    fn pixels(&mut self, mut prop: Value, alignment: &mut Alignment) -> R<Option<f64>> {
        let s = self.syms;
        if prop == Value::NIL { return Ok(Some(0.0)); }
        if self.leaf.kind(prop) == Kind::Symbol {
            let name = self.leaf.symbol_name(prop)?;
            if ["in", "mm", "cm"].contains(&name.as_str()) { return Err(unsupported("of a display width in physical units")); }
            if prop == s.height || prop == s.width { return Err(unsupported("of a font-relative display width in a displayed window")); }
            if let Some(width) = self.window_element(prop, alignment) { return Ok(Some(width)); }
            self.leaf.vm.note_unknown();
            prop = self.leaf.variable_value(prop)?.unwrap_or(Value::NIL);
        }
        if let Some(n) = self.leaf.number_value(prop) {
            return Ok(Some(n * px::signed64(self.view.column) + alignment.take_gutter(self.view.lnum)));
        }
        let Some((mut car, cdr)) = self.leaf.pair(prop) else { return Ok(None) };
        if car == s.image && self.leaf.vm.window_system_open() && let Some(spec) = self.leaf.image_spec(prop)? {
            self.leaf.vm.note_unknown();
            let env = self.leaf.image_env(Value::NIL)?;
            let (_, entry, _) = self.leaf.image_lookup_display(&spec, &env)?;
            return Ok(Some(f64::from(entry.facts.width)));
        }
        if self.leaf.kind(car) == Kind::Symbol {
            if car == s.plus || car == s.minus {
                return self.pixel_sum(cdr, car == s.minus, alignment);
            }
            self.leaf.vm.note_unknown();
            car = self.leaf.variable_value(car)?.unwrap_or(Value::NIL);
        }
        let Some(units) = self.leaf.number_value(car) else { return Ok(None) };
        // (NUM . UNIT): the line number counted before UNIT's measure.
        let offset = alignment.take_gutter(self.view.lnum);
        if cdr == Value::NIL { return Ok(Some(units + offset)); }
        Ok(self.pixels(cdr, alignment)?.map(|factor| units * factor + offset))
    }

    fn pixel_sum(&mut self, terms: Value, subtract: bool, alignment: &mut Alignment) -> R<Option<f64>> {
        let mut total = 0.0;
        for (i, term) in self.leaf.vm.list_values(terms).unwrap_or_default().into_iter().enumerate() {
            let Some(value) = self.pixels(term, alignment)? else { return Ok(None) };
            if i == 0 { total = value; }
            else if subtract { total -= value; }
            else { total += value; }
        }
        Ok(Some(total))
    }
}
