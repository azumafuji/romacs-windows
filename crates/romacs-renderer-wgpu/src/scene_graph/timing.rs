//! GPU timestamps around each target's render pass.
//!
//! Active only when the device has `TIMESTAMP_QUERY` (the renderer requests
//! it under `ROMACS_GPU_FRAME_TIMING=1`). One readback is in flight at a
//! time; a render while it is still mapping goes untimed rather than
//! waiting. GPU ticks are not a host clock: only durations leave here.

use super::draw::TargetId;
use crate::root_gpu_timing::{TimestampQueries, duration_ns};
use std::sync::{Arc, Mutex};

/// Targets one render can time; a longer list goes untimed.
const MAX_TARGETS: u32 = 32;

/// GPU time one target's pass took (MSAA resolve included).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TargetTiming {
    pub target: TargetId,
    pub gpu_ns: u64,
}

enum State {
    Idle,
    Recorded(Vec<TargetId>),
    Mapping,
    Ready(Vec<TargetTiming>),
}

pub(super) struct SceneTimer {
    queries: TimestampQueries,
    period_ns: f32,
    state: Arc<Mutex<State>>,
}

impl SceneTimer {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Option<Self> {
        if !device.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
            return None;
        }
        Some(Self {
            queries: TimestampQueries::new(device, "scene pass timestamps", MAX_TARGETS),
            period_ns: queue.get_timestamp_period(),
            state: Arc::new(Mutex::new(State::Idle)),
        })
    }

    /// Whether this render can be timed; true claims the query slots.
    pub fn begin(&self, targets: usize) -> bool {
        let free = matches!(*self.lock(), State::Idle | State::Ready(_));
        free && targets <= MAX_TARGETS as usize
    }

    pub fn writes(&self, index: usize) -> Option<wgpu::RenderPassTimestampWrites<'_>> {
        Some(self.queries.writes(u32::try_from(index).ok()?))
    }

    pub fn resolve(&self, encoder: &mut wgpu::CommandEncoder, targets: Vec<TargetId>) {
        let Ok(count) = u32::try_from(targets.len()) else { return };
        self.queries.resolve(encoder, count);
        *self.lock() = State::Recorded(targets);
    }

    /// Call after the encoder holding [`Self::resolve`] was submitted.
    pub fn submitted(&self) {
        let targets = {
            let mut state = self.lock();
            match std::mem::replace(&mut *state, State::Mapping) {
                State::Recorded(targets) => targets,
                other => {
                    *state = other;
                    return;
                }
            }
        };
        let state = self.state.clone();
        let readback = self.queries.readback.clone();
        let period_ns = self.period_ns;
        let bytes = targets.len() as u64 * 16;
        self.queries
            .readback
            .slice(..bytes)
            .map_async(wgpu::MapMode::Read, move |result| {
                let timings = result.ok().and_then(|()| {
                    let mapped = readback.slice(..bytes).get_mapped_range().ok()?;
                    let ticks: &[u64] = bytemuck::cast_slice(&mapped);
                    Some(durations(&targets, ticks, period_ns))
                });
                readback.unmap();
                let mut state = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                *state = timings.map_or(State::Idle, State::Ready);
            });
    }

    /// The latest completed timings, once.
    pub fn take(&self) -> Option<Vec<TargetTiming>> {
        let mut state = self.lock();
        match std::mem::replace(&mut *state, State::Idle) {
            State::Ready(timings) => Some(timings),
            other => {
                *state = other;
                None
            }
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

fn durations(targets: &[TargetId], ticks: &[u64], period_ns: f32) -> Vec<TargetTiming> {
    targets
        .iter()
        .zip(ticks.chunks_exact(2))
        .filter_map(|(target, pair)| {
            Some(TargetTiming {
                target: *target,
                gpu_ns: duration_ns(pair[0], pair[1], period_ns)?,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_scale_ticks_and_drop_inverted_pairs() {
        let targets = [TargetId(1), TargetId(2)];
        assert_eq!(
            durations(&targets, &[10, 20, 50, 40], 2.0),
            vec![TargetTiming {
                target: TargetId(1),
                gpu_ns: 20
            }]
        );
        assert!(durations(&targets, &[0, 1, 0, 1], 0.0).is_empty());
    }
}
