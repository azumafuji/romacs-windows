//! The monitors as `Fact::Monitors` reports them: read when a query, a
//! window's activation or a window made asks (`RenderComms::monitors_wanted`),
//! at most once per event-loop pass, never per key or frame.
//!
//! Where a window is: X11 records its monitor as it handles the move, after
//! telling `Moved`; Wayland as the compositor's surface enter arrives, with
//! no event at all. Both are read here, after the pass's dispatch, so the
//! report that follows a query sees a move or a hotplug before it.
//!
//! Limits: a monitor with no current mode is left out. The size is the
//! mode's, unrotated. On Wayland, winit gives the position in the output's
//! integer scale and the size in mode pixels: the size is divided by the
//! scale of a root window on that monitor (the fractional one), else by the
//! output's integer scale, so a fractionally scaled monitor with no frame
//! on it reports its size at the rounded-up scale.

use super::RenderApp;
use romacs_display_protocol::Monitor;
use winit::event_loop::ActiveEventLoop;
use winit::monitor::MonitorHandle;

/// What the window system says of one monitor, in its native pixels.
#[derive(Debug, Clone, PartialEq)]
struct Native {
    name: Option<String>,
    position: (i32, i32),
    size: (u32, u32),
}

/// How many native pixels make an editor pixel, for a monitor's position
/// and for its size.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Scales {
    position: f64,
    size: f64,
}

/// NATIVE, with FRAMES on it, in the editor's pixels.
#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "rounded quotients of i32 and u32 by a scale of at least 1")]
fn editor_monitor(native: Native, scales: Scales, frames: Vec<u64>) -> Monitor {
    // A scale below 1 or none at all is no window system's: native pixels.
    let usable = |scale: f64| if scale.is_finite() && scale >= 1.0 { scale } else { 1.0 };
    let (at, extent) = (usable(scales.position), usable(scales.size));
    Monitor {
        name: native.name,
        x: (f64::from(native.position.0) / at).round() as i32,
        y: (f64::from(native.position.1) / at).round() as i32,
        width: (f64::from(native.size.0) / extent).round() as u32,
        height: (f64::from(native.size.1) / extent).round() as u32,
        frames,
    }
}

/// MONITOR as the window system reports it: none without a current mode.
fn native(monitor: &MonitorHandle) -> Option<Native> {
    let size = monitor.current_video_mode()?.size();
    let position = monitor.position().unwrap_or_default();
    Some(Native {
        name: monitor.name().map(std::borrow::Cow::into_owned),
        position: (position.x, position.y),
        size: (size.width, size.height),
    })
}

/// MONITORS with PRIMARY first, the rest in the window system's order
/// (GNU lists the primary monitor first; Wayland has none).
fn primary_first<T: PartialEq>(mut monitors: Vec<T>, primary: Option<&T>) -> Vec<T> {
    if let Some(at) = primary.and_then(|primary| monitors.iter().position(|monitor| monitor == primary)) {
        monitors[..=at].rotate_right(1);
    }
    monitors
}

/// A native root frame's window: its frame id, the monitor it is on and
/// its own scale.
struct Root {
    frame: u64,
    monitor: MonitorHandle,
    scale: f64,
}

impl RenderApp {
    /// Multiple requests in the same pass share one report.
    pub(super) fn want_monitors(&mut self) {
        self.comms.monitors_wanted = true;
    }

    /// Tell `Fact::Monitors` if one is wanted.
    pub(super) fn publish_monitors(&mut self, event_loop: &dyn ActiveEventLoop) {
        if !std::mem::take(&mut self.comms.monitors_wanted) {
            return;
        }
        let roots = self.roots();
        let monitors = primary_first(event_loop.available_monitors().collect(), event_loop.primary_monitor().as_ref());
        let report = monitors.iter().filter_map(|monitor| self.report(monitor, &roots)).collect();
        self.comms.tell(crate::thread_comm::Fact::Monitors(report));
    }

    /// Each adopted root frame whose window is on a monitor.
    fn roots(&self) -> Vec<Root> {
        self.frame_windows
            .windows
            .values()
            .filter(|window| window.render.emacs_frame_id != 0)
            .filter_map(|window| {
                let native = window.window()?;
                Some(Root { frame: window.render.emacs_frame_id, monitor: native.current_monitor()?, scale: native.scale_factor() })
            })
            .collect()
    }

    /// MONITOR in the editor's pixels, with the ROOTS on it.
    fn report(&self, monitor: &MonitorHandle, roots: &[Root]) -> Option<Monitor> {
        let native = native(monitor)?;
        let on: Vec<&Root> = roots.iter().filter(|root| root.monitor == *monitor).collect();
        let output = monitor.scale_factor();
        let policy = self.comms.pixel_policy;
        let scales = Scales {
            position: policy.effective_scale(output),
            size: policy.effective_scale(on.first().map_or(output, |root| root.scale)),
        };
        let mut frames: Vec<u64> = on.iter().map(|root| root.frame).collect();
        frames.sort_unstable();
        Some(editor_monitor(native, scales, frames))
    }
}

#[cfg(test)]
mod tests {
    use super::{Native, Scales, editor_monitor, primary_first};
    use romacs_display_protocol::Monitor;

    fn output(position: (i32, i32), size: (u32, u32)) -> Native {
        Native { name: Some("DP-1".into()), position, size }
    }

    /// X11 draws in physical pixels: what the CRTC says, unchanged.
    #[test]
    fn physical_pixels_pass_through() {
        let scales = Scales { position: 1.0, size: 1.0 };
        assert_eq!(
            editor_monitor(output((-1920, 0), (1920, 1080)), scales, vec![1]),
            Monitor { name: Some("DP-1".into()), x: -1920, y: 0, width: 1920, height: 1080, frames: vec![1] }
        );
    }

    /// Wayland draws in logical pixels: the position comes back out of the
    /// output's integer scale, the size out of the frame's fractional one.
    #[test]
    fn logical_pixels_undo_each_scale() {
        // A 2880x1800 panel at 1.5 beside a 1920-wide one: winit scaled
        // its logical x 1920 by the output's integer scale, 2.
        let scales = Scales { position: 2.0, size: 1.5 };
        let monitor = editor_monitor(output((3840, 0), (2880, 1800)), scales, vec![]);
        assert_eq!((monitor.x, monitor.y, monitor.width, monitor.height), (1920, 0, 1920, 1200));
    }

    /// No scale below one or not a number divides a monitor's pixels.
    #[test]
    fn unusable_scales_mean_native_pixels() {
        for bad in [0.0, -2.0, 0.5, f64::NAN, f64::INFINITY] {
            let monitor = editor_monitor(output((10, 20), (800, 600)), Scales { position: bad, size: bad }, vec![]);
            assert_eq!((monitor.x, monitor.y, monitor.width, monitor.height), (10, 20, 800, 600), "scale {bad}");
        }
    }

    #[test]
    fn the_primary_monitor_comes_first_the_rest_keep_their_order() {
        assert_eq!(primary_first(vec![1, 2, 3, 4], Some(&3)), [3, 1, 2, 4]);
        assert_eq!(primary_first(vec![1, 2, 3], Some(&1)), [1, 2, 3]);
        assert_eq!(primary_first(vec![1, 2, 3], None), [1, 2, 3], "Wayland has no primary");
        assert_eq!(primary_first(vec![1, 2], Some(&9)), [1, 2], "a primary no longer listed");
    }
}
