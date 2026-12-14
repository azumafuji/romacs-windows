//! The current time zone and the cached rule read for it.
use super::Leaf;

impl Leaf<'_> {
    pub(crate) fn local_zone(&self) -> crate::LocalZone { self.vm.local_zone.clone() }

    pub(crate) fn set_local_zone(&mut self, zone: crate::LocalZone) {
        self.vm.local_zone = zone;
        self.vm.zone_cache = None;
    }
    /// The zone rule last read for RULE from a file of identity FILE
    /// (`Vm::zone_cache`).
    pub(crate) fn cached_zone(&self, rule: Option<&str>, file: Option<(i64, i64, u64)>) -> Option<std::sync::Arc<crate::prim::prims::time::ZoneRule>> {
        self.vm.zone_cache.as_ref().filter(|(cached, at, _)| cached.as_deref() == rule && *at == file).map(|(_, _, zone)| zone.clone())
    }
    pub(crate) fn cache_zone(&mut self, rule: Option<String>, file: Option<(i64, i64, u64)>, zone: std::sync::Arc<crate::prim::prims::time::ZoneRule>) {
        self.vm.zone_cache = Some((rule, file, zone));
    }
}
