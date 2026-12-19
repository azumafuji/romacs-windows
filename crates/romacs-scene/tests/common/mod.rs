//! Helpers shared by the scene's test targets.

use std::time::Duration;

use romacs_display_protocol::motion_spec::{
    MotionDuration, MotionSpec, TransitionEasing, TweenSpec,
};

/// A linear tween of `ms` milliseconds.
pub fn linear(ms: u64) -> MotionSpec {
    MotionDuration::new(Duration::from_millis(ms)).map_or(MotionSpec::Instant, |duration| {
        MotionSpec::Tween(TweenSpec {
            duration,
            easing: TransitionEasing::Linear,
            bezier: None,
        })
    })
}
