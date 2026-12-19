//! Convert platform units once, retaining fractional displacement until the
//! integral Lisp scroll boundary. State is bounded to the current input target.

use crate::thread_comm::ScrollDelta;
use winit::event::{DeviceId, MouseScrollDelta, TouchPhase};

/// The pixels of a touchpad's scroll that count as one wheel line or notch.
pub(super) const WHEEL_PIXELS_PER_LINE: f64 = 50.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ScrollTarget {
    pub frame: u64,
    pub height: f32,
    pub scale: f64,
    pub modifiers: u32,
    pub device: Option<DeviceId>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Units {
    Lines,
    Pixels,
    Continuous,
}

#[derive(Default)]
pub(super) struct ScrollInput {
    context: Option<(ScrollTarget, Units)>,
    remainder: [f64; 2],
    wheel_pixels: [f64; 2],
}

/// DELTA's units and amounts, pixels in logical ones at SCALE.
fn units_of(delta: MouseScrollDelta, scale: f64) -> Option<(Units, f64, f64)> {
    Some(match delta {
        MouseScrollDelta::LineDelta(x, y) => (Units::Lines, f64::from(x), f64::from(y)),
        // XI2 gives no word on the device: a wheel turns whole
        // increments, a touchpad parts of them.
        MouseScrollDelta::ContinuousLineDelta(x, y) if x.fract() == 0.0 && y.fract() == 0.0 => (Units::Lines, f64::from(x), f64::from(y)),
        MouseScrollDelta::ContinuousLineDelta(x, y) => (Units::Continuous, f64::from(x), f64::from(y)),
        MouseScrollDelta::PixelDelta(p) => (Units::Pixels, p.x / scale, p.y / scale),
        _ => return None,
    })
}

impl ScrollInput {
    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }

    pub(super) fn convert(
        &mut self,
        delta: MouseScrollDelta,
        target: ScrollTarget,
        phase: TouchPhase,
    ) -> Option<ScrollDelta> {
        if phase == TouchPhase::Started {
            self.reset();
        }
        let Some((units, mut x, mut y)) = units_of(delta, target.scale) else {
            self.reset();
            return None;
        };
        if !x.is_finite() || !y.is_finite() || !target.scale.is_finite() || target.scale <= 0.0 {
            self.reset();
            return None;
        }
        if units == Units::Continuous {
            if !target.height.is_finite() || target.height <= 0.0 {
                self.reset();
                return None;
            }
            // XI2 units are wheel increments, not physical pixels. GNU/GTK
            // choose distance using the logical viewport, independent of DPI.
            let distance = f64::from(target.height).powf(2.0 / 3.0);
            x *= distance;
            y *= distance;
        }
        if self.context != Some((target, units)) {
            self.reset();
            self.context = Some((target, units));
        }
        let mut output = [0.0; 2];
        for (axis, delta) in [x, y].into_iter().enumerate() {
            let sum = self.remainder[axis] + delta;
            if !sum.is_finite() || sum.abs() > f64::from(i32::MAX) {
                self.reset();
                return None;
            }
            output[axis] = if units == Units::Lines {
                sum.trunc()
            } else {
                sum.round()
            };
            self.remainder[axis] = sum - output[axis];
        }
        let result = self.delivery(units, output);
        if matches!(phase, TouchPhase::Ended | TouchPhase::Cancelled) {
            self.reset();
        }
        result
    }

    fn delivery(&mut self, units: Units, output: [f64; 2]) -> Option<ScrollDelta> {
        let [x, y] = output.map(romacs_display_protocol::px::narrow);
        if x == 0.0 && y == 0.0 {
            return None;
        }
        if units == Units::Lines {
            return Some(ScrollDelta::Lines { x, y });
        }
        let lines = std::array::from_fn(|axis| {
            let pixels = self.wheel_pixels[axis] + output[axis];
            let steps = (pixels / WHEEL_PIXELS_PER_LINE).trunc();
            self.wheel_pixels[axis] = pixels - steps * WHEEL_PIXELS_PER_LINE;
            romacs_display_protocol::px::narrow(steps)
        });
        Some(ScrollDelta::Pixels { x, y, lines })
    }
}

#[cfg(test)]
#[path = "tests/scroll_input_test.rs"]
mod tests;
