//! Coding category ids and priority order, shared by definitions and detection.
use super::{Fault, Leaf, Out, R, Value};

/// coding.c `coding_categories`[].id: the coding system set up for each
/// category (nil while its id is -1), and `coding_priorities`[].
pub(in crate::prim::leaf) const CATEGORY_SYSTEMS: &str = "#:vm2-coding-category-systems";
pub(in crate::prim::leaf) const PRIORITIES: &str = "#:vm2-coding-priorities";
pub(super) const CATEGORIES: [&str; 21] = [
    "iso-7",
    "iso-7-tight",
    "iso-8-1",
    "iso-8-2",
    "iso-7-else",
    "iso-8-else",
    "utf-8-auto",
    "utf-8",
    "utf-8-sig",
    "utf-16-auto",
    "utf-16-be",
    "utf-16-le",
    "utf-16-be-nosig",
    "utf-16-le-nosig",
    "charset",
    "sjis",
    "big5",
    "ccl",
    "emacs-mule",
    "raw-text",
    "undecided",
];

pub(super) const CATEGORY_ISO_7: usize = 0;
pub(super) const CATEGORY_ISO_7_TIGHT: usize = 1;
pub(super) const CATEGORY_ISO_8_1: usize = 2;
pub(super) const CATEGORY_ISO_8_2: usize = 3;
pub(super) const CATEGORY_ISO_7_ELSE: usize = 4;
pub(super) const CATEGORY_ISO_8_ELSE: usize = 5;
pub(in crate::prim::leaf) const CATEGORY_UTF_8_AUTO: usize = 6;
pub(in crate::prim::leaf) const CATEGORY_UTF_8_NOSIG: usize = 7;
pub(super) const CATEGORY_UTF_8_SIG: usize = 8;
pub(super) const CATEGORY_UTF_16_AUTO: usize = 9;
pub(super) const CATEGORY_UTF_16_BE: usize = 10;
pub(super) const CATEGORY_UTF_16_LE: usize = 11;
pub(super) const CATEGORY_UTF_16_BE_NOSIG: usize = 12;
pub(super) const CATEGORY_UTF_16_LE_NOSIG: usize = 13;
pub(super) const CATEGORY_CHARSET: usize = 14;
pub(super) const CATEGORY_SJIS: usize = 15;
pub(super) const CATEGORY_BIG5: usize = 16;
pub(super) const CATEGORY_CCL: usize = 17;
pub(super) const CATEGORY_EMACS_MULE: usize = 18;
pub(in crate::prim::leaf) const CATEGORY_RAW_TEXT: usize = 19;
pub(super) const CATEGORY_UNDECIDED: usize = 20;

impl Leaf<'_> {
    /// Hidden category vectors, created in `syms_of_coding`'s initial state.
    pub(in crate::prim::leaf) fn coding_category_state(&mut self, name: &str) -> Value {
        let slot = self.vm.slot(name);
        let value = self.vm.var(slot);
        if value != Value::UNBOUND {
            return value;
        }
        let initial: Vec<Value> = if name == PRIORITIES {
            (0..CATEGORIES.len()).map(Value::expect_fixnum).collect()
        } else {
            vec![Value::NIL; CATEGORIES.len()]
        };
        let vector = self.vector_from(initial);
        self.vm.set_var(slot, vector);
        vector
    }

    /// coding.c `Fset_coding_system_priority`.
    pub(crate) fn set_coding_system_priority(&mut self, systems: &[Value]) -> Out {
        self.coding_init()?;
        let categories = self.coding_category_state(CATEGORY_SYSTEMS);
        let priorities = self.coding_category_state(PRIORITIES);
        let mut changed = [false; CATEGORIES.len()];
        let mut order = Vec::with_capacity(CATEGORIES.len());
        for &system in systems {
            let spec = self.coding_required(system)?;
            let attrs = self.vector_get(spec, Value::expect_fixnum(0))?;
            let category = self.category_index(attrs, 14)?;
            if changed[category] {
                continue;
            }
            changed[category] = true;
            order.push(category);
            let index = Value::expect_fixnum(category);
            if self.vector_get(categories, index)? != Value::NIL {
                self.vector_set(categories, index, system)?;
            }
            let variable = self.intern(&format!("coding-category-{}", CATEGORIES[category]));
            self.variable_set(variable, system)?;
        }
        for i in 0..CATEGORIES.len() {
            let category = self.category_index(priorities, i)?;
            if !changed[category] {
                order.push(category);
            }
        }
        self.store_coding_order(priorities, &order)
    }

    /// Romacs: the categories' priority order from CATEGORIES, symbols as
    /// `coding-category-list` names them, then the rest in their order,
    /// with `coding-category-list` updated as coding.c updates it.  It
    /// gives back an order `coding-category-list` recorded, which
    /// `set-coding-system-priority` cannot for a category with no coding
    /// system set up (startup's locale replay, lisp/romacs/session/romacs-loadup-bootstrap.el).
    pub(crate) fn set_coding_category_order(&mut self, categories: &[Value]) -> Out {
        self.coding_init()?;
        let priorities = self.coding_category_state(PRIORITIES);
        let mut order: Vec<usize> = Vec::with_capacity(CATEGORIES.len());
        for &category in categories {
            let name = self.symbol_name(category)?;
            let index = name
                .strip_prefix("coding-category-")
                .and_then(|short| CATEGORIES.iter().position(|c| *c == short))
                .ok_or_else(|| Fault::Wrong("coding-category-p", category))?;
            if !order.contains(&index) {
                order.push(index);
            }
        }
        for i in 0..CATEGORIES.len() {
            let category = self.category_index(priorities, i)?;
            if !order.contains(&category) {
                order.push(category);
            }
        }
        self.store_coding_order(priorities, &order)
    }

    /// Read a category from a coding spec or the priority vector.
    pub(super) fn category_index(&self, vector: Value, index: usize) -> R<usize> {
        let value = self.vector_get(vector, Value::expect_fixnum(index))?;
        let category = value.index_value().unwrap_or(0);
        if category >= CATEGORIES.len() { return Err(Fault::Range(vector, value)); }
        Ok(category)
    }

    fn store_coding_order(&mut self, priorities: Value, order: &[usize]) -> Out {
        let mut names = Vec::with_capacity(order.len());
        for (i, &category) in order.iter().enumerate() {
            self.vector_set(priorities, Value::expect_fixnum(i), Value::expect_fixnum(category))?;
            names.push(self.intern(&format!("coding-category-{}", CATEGORIES[category])));
        }
        let list = self.list(&names);
        let variable = self.intern("coding-category-list");
        self.store_variable(variable, list)?;
        Ok(Value::NIL)
    }

    /// coding.c `Fcoding_system_priority_list`: the base names of the systems
    /// set up for each category, in priority order.
    pub(crate) fn coding_system_priority_list(&mut self, highestp: Value) -> Out {
        self.coding_init()?;
        let categories = self.coding_category_state(CATEGORY_SYSTEMS);
        let priorities = self.coding_category_state(PRIORITIES);
        let mut bases = Vec::new();
        for i in 0..CATEGORIES.len() {
            let category = self.vector_get(priorities, Value::expect_fixnum(i))?;
            let system = self.vector_get(categories, category)?;
            if system == Value::NIL {
                continue;
            }
            let spec = self.coding_spec(system)?;
            let attrs = self.vector_get(spec, Value::expect_fixnum(0))?;
            let base = self.vector_get(attrs, Value::expect_fixnum(0))?;
            if highestp != Value::NIL {
                return Ok(base);
            }
            bases.push(base);
        }
        Ok(self.list(&bases))
    }
}
