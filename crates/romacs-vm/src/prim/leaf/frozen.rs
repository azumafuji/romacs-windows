//! Frozen regions from a leaf (`crate::frozen`): a freeze or thaw never
//! collects, so the Values it holds are valid throughout.
use super::{Fault, Leaf, Value};

impl Leaf<'_> {
    /// Ask for a region collection, as regions under id pressure do
    /// (`romacs--test-request-collection`).
    #[cfg(feature = "test-hooks")]
    pub(crate) fn request_region_collect(&mut self) {
        self.vm.allocation.request_full_collection();
    }
    pub(crate) fn freeze(&mut self, object: Value) -> std::result::Result<Value, Fault> {
        self.vm.freeze(object).map_err(|e| self.vm.freeze_fault(e))
    }
    pub(crate) fn thaw(&mut self, object: Value) -> std::result::Result<Value, Fault> {
        self.vm.thaw(object).map_err(|e| self.vm.freeze_fault(e))
    }
    pub(crate) fn seed_build(&mut self, roots: Value, table: Value, limit: Value) -> std::result::Result<Value, Fault> {
        let limit = limit.index_value().ok_or_else(|| Fault::Wrong("natnump", limit))?;
        self.vm.seed_build(roots, table, limit).map_err(Fault::Error)
    }
    pub(crate) fn request_code_counts(&mut self) -> Value {
        let count = Value::fixnum(self.vm.request_code.live_requests()).unwrap_or(Value::NIL);
        self.cons(count, Value::NIL)
    }
    pub(crate) fn frozen_regions(&mut self) -> Value {
        // Prepend live slots from the back so the list is in ascending id order.
        let mut rows = Value::NIL;
        for id in (1..self.vm.regions.len()).rev() {
            let Some(region) = &self.vm.regions[id] else { continue };
            let counts = [id, region.conses.len(), region.objects.len(), region.bytes];
            let row = self.list(&counts.map(Value::expect_fixnum));
            rows = self.cons(row, rows);
        }
        rows
    }
}
