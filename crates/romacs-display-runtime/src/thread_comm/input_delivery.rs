//! How each input event is delivered: whether a full queue may drop it,
//! whether `discard-input` drops it and by which generation
//! ([`InputCutoff`]), and when a pointer action was delivered.

use super::{InputEvent, PointerAction, PositionedPointerInput};

/// Whether EVENT may be dropped when its queue is full: pointer motion,
/// whose next motion replaces it.  Every other input event is lossless.
pub(crate) fn is_lossy_input_event(event: &InputEvent) -> bool {
    match event {
        InputEvent::Tracked { event, .. } => is_lossy_input_event(event),
        InputEvent::PositionedPointer(PositionedPointerInput { action: PointerAction::Move { .. }, .. }) => true,
        _ => false,
    }
}

/// The native root of a discardable key or pointer event. Root zero
/// denotes input without a known target, reserved for the active prompt.
#[must_use]
pub fn user_input_root(event: &InputEvent) -> Option<u64> {
    match event {
        InputEvent::Tracked { event, .. } => user_input_root(event),
        InputEvent::Key { emacs_frame_id, .. } => Some(*emacs_frame_id),
        InputEvent::PositionedPointer(input) => Some(input.position.target_frame_id),
        InputEvent::WindowResize { .. }
        | InputEvent::WindowClose { .. } | InputEvent::WindowFailed { .. }
        | InputEvent::WindowFocus { .. }
        | InputEvent::Document { .. }
        | InputEvent::Model { .. }
        | InputEvent::KeyEdge(_)
        | InputEvent::SurfacePointer(_)
        | InputEvent::SurfaceStreamEnded { .. }
        | InputEvent::PresentationActivated { .. } => None,
    }
}

/// A discard drops user keys and clicks. System notifications stay queued.
#[must_use]
pub fn is_discardable_user_input(event: &InputEvent) -> bool {
    user_input_root(event).is_some()
}

/// The discard generation carried by EVENT, or 0 when untagged.
#[must_use]
pub fn input_generation(event: &InputEvent) -> u64 {
    match event {
        InputEvent::Tracked { delivery, .. } => delivery.generation(),
        _ => 0,
    }
}

/// Shared `discard-input` generation across the render thread, input bridge
/// and evaluator: read at ingress (one Acquire load, no RMW) and incremented
/// only on `discard-input`. User input from an earlier generation drops
/// wherever it sits in the pipeline, except for a parked reader's input.
/// Only an earlier generation or a discard consults the exception.
#[derive(Debug)]
pub struct InputCutoff {
    generation: std::sync::atomic::AtomicU64,
    /// Each waiting native root and the oldest generation it retains.
    readers: std::sync::Mutex<Vec<(u64, u64)>>,
}

impl Default for InputCutoff {
    fn default() -> Self {
        Self { generation: std::sync::atomic::AtomicU64::new(1), readers: std::sync::Mutex::default() }
    }
}

impl InputCutoff {
    /// Current discard generation read at input ingress (1-based; 0 = untagged).
    #[must_use]
    pub fn current(&self) -> u64 {
        self.generation.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Advance the discard generation so user input stamped earlier drops.
    pub fn discard_now(&self) -> u64 {
        self.discard_except(&[])
    }

    /// Keep waiting readers' keys, including those still in the bridge.
    /// Successive discards preserve each reader's original generation.
    pub fn discard_except(&self, roots: &[u64]) -> u64 {
        let mut readers = self.readers.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let before = self.generation.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        readers.retain(|(id, _)| roots.contains(id));
        for &root in roots {
            if !readers.iter().any(|&(id, _)| id == root) { readers.push((root, before)); }
        }
        before + 1
    }

    /// Whether EVENT was stamped in an earlier generation than `current()`.
    #[must_use]
    pub fn is_discarded(&self, event: &InputEvent) -> bool {
        let generation = input_generation(event);
        generation != 0 && generation < self.current() && self.drops(event, generation)
    }

    fn drops(&self, event: &InputEvent, generation: u64) -> bool {
        let Some(id) = user_input_root(event) else { return false };
        let readers = self.readers.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        !readers.iter().any(|&(root, from)| root == id && (generation == 0 || generation >= from))
    }

    /// Whether EVENT already queued at `discard-input` time drops at GENERATION:
    /// apart from readers, untagged synthetic user input (`generation == 0`) drops too, while
    /// current/later generations (`generation >= GENERATION`) and system events stay.
    #[must_use]
    pub fn is_discarded_at(&self, event: &InputEvent, generation: u64) -> bool {
        let stamp = input_generation(event);
        stamp < generation && self.drops(event, stamp)
    }
}

/// A pointer action's delivery, from now: none for other input.
pub(super) fn pointer_delivery(event: &InputEvent) -> Option<romacs_display_protocol::input_progress::InputDelivery> {
    is_pointer_action(event).then(|| {
        romacs_display_protocol::input_progress::InputDelivery::with_ingress(Some(romacs_display_protocol::frame_time::observe_platform_now()))
    })
}

/// Whether EVENT is a pointer's button or wheel, whose click count reads
/// when the platform delivered it, however late it is read.
fn is_pointer_action(event: &InputEvent) -> bool {
    matches!(
        event,
        InputEvent::PositionedPointer(PositionedPointerInput { action: PointerAction::Button { .. } | PointerAction::Scroll { .. }, .. })
    )
}
