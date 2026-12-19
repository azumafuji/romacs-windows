//! What a frame that changes nothing but the time asks of the GPU.
use super::*;
use romacs_display_protocol::frame_time::{FrameSample, observe_platform_now};
use std::time::Duration;

/// A later frame of an unchanged scene, sampled at another instant, creates
/// no GPU buffer: neither vertex-arena growth nor a draw-parameter snapshot.
#[test]
fn a_steady_frame_at_a_later_instant_creates_no_gpu_buffers() {
    let Some(mut h) = try_harness() else {
        return;
    };
    let frame = filled_box_frame();
    let origin = observe_platform_now();
    for millis in [0, 16, 33] {
        h.renderer.set_frame_sample(FrameSample::new(origin.plus(Duration::from_millis(millis)), Duration::ZERO));
        h.renderer.render_frame_glyphs(&h.view, &frame, &mut h.atlas, mapping_for(&frame, W, H), true);
        if millis > 0 {
            assert_eq!(h.renderer.glyph_stats.buffers_created, 0, "frame at {millis} ms created GPU buffers");
        }
    }
}
