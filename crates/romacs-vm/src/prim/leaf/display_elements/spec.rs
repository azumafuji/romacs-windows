//! The display replacement shared by the iterator and point adjustment.
use super::{R, Replacement, Syms, unsupported};
use crate::Value;
use crate::prim::Leaf;

impl Leaf<'_> {
    /// Whether SPEC shows a replacement over invisible text. Unsupported
    /// specifications do not override invisibility during point motion.
    pub(crate) fn display_replaces(&mut self, spec: Value) -> bool {
        if spec == Value::NIL { return false; }
        if self.vm.str_view(spec).is_some() { return true; }
        let syms = Syms::new(self);
        self.display_spec(&syms, spec, false, false).is_ok_and(|r| r.is_some())
    }

    pub(super) fn display_spec(&mut self, s: &Syms, spec: Value, in_string: bool, nested: bool) -> R<Option<Replacement>> {
        let mut spec = spec;
        let mut eval = true;
        if let Some((head, tail)) = self.pair(spec) && head == s.disable_eval {
            eval = false;
            spec = self.pair(tail).map_or(Value::NIL, |(first, _)| first);
        }
        let simple = |leaf: &Leaf<'_>, head: Value| {
            head != Value::NIL && ![s.image, s.surface, s.tree, s.space, s.when, s.slice, s.space_width, s.height, s.raise, s.left_fringe, s.right_fringe, s.min_width]
                .contains(&head) && !leaf.pair(head).is_some_and(|(h, _)| h == s.margin)
        };
        let items: Vec<Value> = match self.pair(spec) {
            Some((head, _)) if simple(self, head) => self.vm.list_values(spec).unwrap_or_default(),
            _ => self.vector_values(spec).unwrap_or_else(|_| vec![spec]),
        };
        let mut found = None;
        // `(slice X Y WIDTH HEIGHT)' beside an image picks its part (it->slice).
        let mut slice = Value::NIL;
        for item in items {
            if let Some((head, tail)) = self.pair(item) && head == s.slice { slice = tail; }
            if let Some(r) = self.single_display_spec(s, item, eval, nested)? {
                if found.is_none() { found = Some(r); }
                if in_string { break; }
            }
        }
        Ok(found.map(|r| match r { Replacement::Image(spec, text_area, _) => Replacement::Image(spec, text_area, slice), r => r }))
    }

    /// `handle_single_display_spec`. A nested string's spec matters only
    /// for `min-width`, which GNU applies before it stops there; FORM in
    /// `(when FORM ...)` cannot change what a nested string shows.
    fn single_display_spec(&mut self, s: &Syms, spec: Value, eval: bool, nested: bool) -> R<Option<Replacement>> {
        let mut spec = spec;
        if let Some((head, rest)) = self.pair(spec) && head == s.when {
            let Some((form, value)) = self.pair(rest) else { return Ok(None) };
            let form = if eval { form } else { Value::NIL };
            if form == Value::NIL { return Ok(None); }
            if form != Value::TRUE && !nested {
                return Err(unsupported("of a `(when FORM ...)' display specification"));
            }
            spec = value;
        }
        if let Some((head, rest)) = self.pair(spec) && head == s.min_width
            && self.pair(rest).is_some_and(|(w, _)| self.pair(w).is_some()) {
            return Err(unsupported("of a `(min-width ...)' display specification"));
        }
        if nested { return Ok(None); }
        if let Some((head, rest)) = self.pair(spec) {
            let has_arg = self.pair(rest).is_some();
            if has_arg && [s.height, s.space_width, s.raise].contains(&head) { return Ok(None); }
            if head == s.slice { return Ok(None); }
            if has_arg && (head == s.left_fringe || head == s.right_fringe) { return Ok(Some(Replacement::Nothing)); }
        }
        self.display_replacement(s, spec)
    }

    fn display_replacement(&mut self, s: &Syms, spec: Value) -> R<Option<Replacement>> {
        // `(margin LOCATION)': a nil or absent LOCATION is the text area.
        let (value, location) = match self.pair(spec) {
            Some((head, rest)) if let Some((h, tail)) = self.pair(head) && h == s.margin => {
                let location = self.pair(tail).map_or(Value::NIL, |(l, _)| l);
                if location == Value::NIL || location == s.left_margin || location == s.right_margin {
                    (self.pair(rest).map_or(rest, |(v, _)| v), location)
                } else { (spec, Value::NIL) }
            }
            _ => (spec, Value::NIL),
        };
        let text_area = location == Value::NIL;
        Ok(if self.vm.str_view(value).is_some() { Some(Replacement::String(value, text_area)) }
            else if self.pair(value).is_some_and(|(h, _)| h == s.space) { Some(Replacement::Space(value, text_area)) }
            // valid_image_p, on a window-system frame only: elsewhere the text shows.
            // A live native surface (a model) shows as an image does.
            else if self.vm.ui.window_system_open()
                && match self.pair(value) {
                    Some((h, _)) if h == s.image => self.image_spec(value)?.is_some(),
                    Some((h, _)) if h == s.surface => self.surface_glyph(value).is_some(),
                    _ => false,
                } { Some(Replacement::Image(value, text_area, Value::NIL)) }
            else if self.vm.ui.window_system_open() && self.pair(value).is_some_and(|(h, _)| h == s.tree) { Some(Replacement::Tree(value, text_area)) }
            else { None })
    }
}
