use super::{Fault, Leaf, Value, data};

impl Leaf<'_> {
    pub(crate) fn value_order_marker_buffer(&self, value: Value) -> Value {
        let Some(data::Object::Marker(marker)) = self.vm.object_if(value) else {
            unreachable!("value ordering checks the marker kind")
        };
        marker.buffer
    }

    /// A retained Lisp name takes precedence over the key, even for
    /// ASCII symbols. Compare its text in place like `string-lessp`.
    pub(crate) fn symbol_name_order(
        &self,
        a: Value,
        b: Value,
    ) -> std::result::Result<std::cmp::Ordering, Fault> {
        let name = |symbol| self.vm.kept_symbol_name(symbol).unwrap_or(symbol);
        self.string_order(name(a), name(b))
    }
}
