//! The busy mark's burst timing, shared by scheduling and drawing.

use std::time::Duration;

/// One buffer's activity. None names work that began outside a command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BusyMark {
    pub owner: Option<u64>,
    pub since: crate::frame_time::EventTime,
    pub computing: bool,
}

const PERIOD: u128 = 1_600_000_000;
const BURST: u128 = 150_000_000;
const STEP: u128 = 16_666_667;

pub struct BusyLogoSample {
    /// Stable seed for this burst frame. The opening hold has no burst.
    pub glitch: Option<u64>,
    /// Time to the next burst frame, including the return to the still mark.
    pub next: Duration,
}

impl BusyLogoSample {
    #[must_use]
    pub fn at(age: Duration) -> Self {
        let cycle = age.as_nanos() / PERIOD;
        let relative = age.as_nanos() % PERIOD;
        let step = relative / STEP;
        let (glitch, next) = if cycle > 0 && relative < BURST {
            (
                // Each cycle exceeds one second, so even Duration::MAX
                // has fewer than u64::MAX cycles.
                u64::try_from(cycle).ok().map(|seed| seed.wrapping_mul(11).wrapping_add(step as u64)),
                ((step + 1) * STEP).min(BURST),
            )
        } else {
            (None, PERIOD)
        };
        Self {
            glitch,
            next: Duration::from_nanos_u128(next - relative),
        }
    }
}
