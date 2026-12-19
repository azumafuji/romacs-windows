//! Display subpixel geometry independent of font discovery.

/// Physical color-component order used by LCD mask rasterization.
///
/// The historical name is retained for protocol compatibility, but the type
/// belongs to the display surface and is not a Fontconfig result on macOS or
/// Windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontconfigSubpixelOrder {
    Unknown,
    None,
    Rgb,
    Bgr,
    VRgb,
    VBgr,
}

impl FontconfigSubpixelOrder {
    #[must_use]
    pub fn allows_horizontal_subpixel(self) -> bool {
        matches!(self, Self::Rgb | Self::Bgr | Self::Unknown)
    }
}

/// The display's subpixel order as Fontconfig reports it for `Monospace`.
///
/// Cached until [`invalidate_cache`]; the native catalog owner calls that on
/// a catalog change, as it does for every other Fontconfig answer.
pub fn default_subpixel_order() -> FontconfigSubpixelOrder {
    cached_order(subpixel_cache(), query_default_subpixel_order)
}

/// Forget the cached order so the next query observes a new catalog.
pub fn invalidate_cache() {
    invalidate(subpixel_cache());
}

/// The cached order: its epoch, which each invalidation moves, and the
/// order last queried in that epoch, if any.
type Cache = std::sync::Mutex<(u64, Option<FontconfigSubpixelOrder>)>;

fn subpixel_cache() -> &'static Cache {
    static CACHE: Cache = std::sync::Mutex::new((0, None));
    &CACHE
}

/// CACHE's order, else QUERY's, kept only if no invalidation came while
/// QUERY ran (on another thread, a font registered meanwhile): an answer
/// from before it must not outlive it.
fn cached_order(cache: &Cache, query: impl FnOnce() -> FontconfigSubpixelOrder) -> FontconfigSubpixelOrder {
    let epoch = {
        let guard = cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(order) = guard.1 {
            return order;
        }
        guard.0
    };
    let order = query();
    let mut guard = cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if guard.0 == epoch {
        guard.1 = Some(order);
    }
    order
}

fn invalidate(cache: &Cache) {
    let mut guard = cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    *guard = (guard.0.wrapping_add(1), None);
}

/// Windows: no Fontconfig answers for the display, so the order is unknown,
/// which keeps horizontal subpixel positioning allowed, as an unknown order
/// does on Unix.
#[cfg(windows)]
fn query_default_subpixel_order() -> FontconfigSubpixelOrder {
    FontconfigSubpixelOrder::Unknown
}

#[cfg(unix)]
fn query_default_subpixel_order() -> FontconfigSubpixelOrder {
    use fontconfig_sys::constants::{
        FC_RGBA, FC_RGBA_BGR, FC_RGBA_NONE, FC_RGBA_RGB, FC_RGBA_VBGR, FC_RGBA_VRGB,
    };
    let Some(fc) = crate::catalog::handle() else {
        return FontconfigSubpixelOrder::Unknown;
    };
    let _serial = crate::catalog::serialize();
    let Ok(mut pattern) = fontconfig::Pattern::new(fc) else {
        return FontconfigSubpixelOrder::Unknown;
    };
    if pattern
        .add_string(fontconfig::FC_FAMILY, c"Monospace")
        .is_err()
    {
        return FontconfigSubpixelOrder::Unknown;
    }
    let rgba = pattern
        .font_match()
        .ok()
        .and_then(|matched| matched.get_int(FC_RGBA).ok());
    match rgba {
        Some(FC_RGBA_NONE) => FontconfigSubpixelOrder::None,
        Some(FC_RGBA_RGB) => FontconfigSubpixelOrder::Rgb,
        Some(FC_RGBA_BGR) => FontconfigSubpixelOrder::Bgr,
        Some(FC_RGBA_VRGB) => FontconfigSubpixelOrder::VRgb,
        Some(FC_RGBA_VBGR) => FontconfigSubpixelOrder::VBgr,
        _ => FontconfigSubpixelOrder::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_from_before_an_invalidation_is_not_kept() {
        let cache: Cache = std::sync::Mutex::new((0, None));
        // The invalidation lands while the query runs: its answer is
        // returned, not cached.
        let stale = cached_order(&cache, || {
            invalidate(&cache);
            FontconfigSubpixelOrder::Rgb
        });
        assert_eq!(stale, FontconfigSubpixelOrder::Rgb);
        assert_eq!(cache.lock().unwrap().1, None);
        assert_eq!(cached_order(&cache, || FontconfigSubpixelOrder::Bgr), FontconfigSubpixelOrder::Bgr);
        assert_eq!(cached_order(&cache, || FontconfigSubpixelOrder::None), FontconfigSubpixelOrder::Bgr);
        invalidate(&cache);
        assert_eq!(cached_order(&cache, || FontconfigSubpixelOrder::VRgb), FontconfigSubpixelOrder::VRgb);
    }
}
