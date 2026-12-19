//! Whether the adapter is a software rasterizer, and what that turns off.

use romacs_display_protocol::VisualConfig;
use std::time::Duration;

/// The active adapter: a software rasterizer (wgpu's `DeviceType::Cpu`) or
/// not. No adapter yet counts as hardware.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct RenderBackendProfile {
    pub(super) software: bool,
}

impl RenderBackendProfile {
    #[cfg(test)]
    pub(super) const fn hardware() -> Self {
        Self { software: false }
    }

    #[cfg(test)]
    pub(super) const fn software() -> Self {
        Self { software: true }
    }

    pub(super) fn from_device_type(device_type: wgpu::DeviceType) -> Self {
        Self { software: device_type == wgpu::DeviceType::Cpu }
    }
}

/// What the renderer draws for an adapter and the visual config asked for:
/// a software adapter keeps editor correctness and draws no dynamic effects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct RenderQualityPolicy {
    software: bool,
    face_transition: Option<Duration>,
}

impl RenderQualityPolicy {
    pub(super) fn negotiate(profile: RenderBackendProfile, requested: &VisualConfig) -> Self {
        let motion = &requested.motion;
        let dynamic = !profile.software || forced_layer_animation();
        let face_transition = (dynamic && !motion.reduced && motion.face_transition_ms > 0)
            .then(|| Duration::from_millis(u64::from(motion.face_transition_ms)));
        Self { software: profile.software, face_transition }
    }

    pub(super) const fn allows_dynamic_effects(&self) -> bool {
        !self.software
    }

    /// How long text that changes face in place takes to settle; None where
    /// it changes at once: motion reduced, 0 ms, or a software adapter
    /// (unless `ROMACS_LAYER_ANIMATION` forces motion, as for layers).
    pub(super) const fn face_transition(&self) -> Option<Duration> {
        self.face_transition
    }
}

/// Whether `ROMACS_LAYER_ANIMATION` is 1 or more: motion on a renderer that
/// would otherwise draw none (a software adapter, a headless harness).
fn forced_layer_animation() -> bool {
    static FORCED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *FORCED.get_or_init(|| {
        std::env::var("ROMACS_LAYER_ANIMATION").ok().and_then(|v| v.parse::<f32>().ok()).is_some_and(|n| n >= 1.0)
    })
}

#[cfg(test)]
mod tests;
