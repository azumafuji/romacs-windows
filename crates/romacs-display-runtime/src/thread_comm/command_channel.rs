//! Capacity-bounded command transport with CPU-only startup extraction.
//! Shutdown is one independent coalescing bit; len includes that pending bit.
//! A paint replaces a paint not yet taken (the newest frame is what draws),
//! and carries the key it replaced (`PaintScene::input`). Each native root
//! may queue its one paint even when the ordinary slots are all in use.
//!
//! Deferred startup already applies window/configuration/clipboard commands
//! ahead of staged GPU work. Extract the same commands without moving or
//! discarding the GPU backlog when staging is full. Each class retains FIFO.

#[cfg(test)]
mod tests;

use super::{LifecycleCommand, RenderCommand, WindowCommand};
use crossbeam_channel::{SendError, TryRecvError, TrySendError};
#[cfg(test)]
use crossbeam_channel::{Receiver, Sender, bounded};
#[cfg(test)]
use crossbeam_channel::{RecvError, RecvTimeoutError};
#[cfg(test)]
use std::time::{Duration, Instant};
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
#[cfg(test)]
use std::sync::Weak;

struct Pending {
    queue: VecDeque<RenderCommand>,
    receiver_alive: bool,
    shutdown: bool,
}
struct Shared {
    pending: Mutex<Pending>,
    space: Condvar,
    capacity: usize,
}

/// Only the receiver and each live sender own Shared. Tests also wait on
/// a notification channel, while production polls the queue.
#[derive(Clone)]
pub(crate) struct CommandSender {
    shared: Arc<Shared>,
    #[cfg(test)]
    wake: Arc<Sender<()>>,
}
pub(crate) struct CommandReceiver {
    shared: Arc<Shared>,
    #[cfg(test)]
    wake: Weak<Sender<()>>,
    #[cfg(test)]
    available: Receiver<()>,
}

/// Create a finite transport. The wake carries no command payloads.
pub(crate) fn command_channel(capacity: usize) -> (CommandSender, CommandReceiver) {
    assert!(capacity > 0);
    let shared = Arc::new(Shared {
        pending: Mutex::new(Pending {
            queue: VecDeque::new(),
            receiver_alive: true,
            shutdown: false,
        }),
        space: Condvar::new(),
        capacity,
    });
    #[cfg(test)]
    let (wake, available) = bounded(1);
    #[cfg(test)]
    let wake = Arc::new(wake);
    (
        CommandSender {
            shared: shared.clone(),
            #[cfg(test)]
            wake: wake.clone(),
        },
        CommandReceiver {
            shared,
            #[cfg(test)]
            wake: Arc::downgrade(&wake),
            #[cfg(test)]
            available,
        },
    )
}

fn monitor_request(command: &RenderCommand) -> bool {
    matches!(command, RenderCommand::Window(super::WindowCommand::ReportMonitors))
}

impl CommandSender {
    pub fn try_send(&self, command: RenderCommand) -> Result<(), TrySendError<RenderCommand>> {
        self.admit(command, None).map(drop)
    }
    /// As `try_send`, but `Full` once LIMIT commands wait: a producer that
    /// must leave the rest of the channel to others.
    pub fn try_send_within(&self, command: RenderCommand, limit: usize) -> Result<(), TrySendError<RenderCommand>> {
        self.admit(command, Some(limit.min(self.shared.capacity))).map(drop)
    }
    /// Return the queued request this one supersedes so its caller
    /// can retire the answer that will never come.
    pub fn try_send_superseding(&self, command: RenderCommand) -> Result<Option<RenderCommand>, TrySendError<RenderCommand>> {
        self.admit(command, None)
    }
    fn admit(&self, mut command: RenderCommand, limit: Option<usize>) -> Result<Option<RenderCommand>, TrySendError<RenderCommand>> {
        let mut pending = self.shared.pending.lock().unwrap();
        if !pending.receiver_alive {
            return Err(TrySendError::Disconnected(command));
        }
        if monitor_request(&command) && pending.queue.iter().any(monitor_request) { return Ok(None); }
        let mut replaced = None;
        if matches!(&command, RenderCommand::Lifecycle(LifecycleCommand::Shutdown)) {
            // Cancellation is one coalescing bit, independent of FIFO capacity.
            pending.shutdown = true;
        } else {
            // A paint is a mailbox per top-level frame: it replaces a paint
            // of its own frame the renderer has not taken, and goes behind
            // what was sent since, so its producer never waits for drawing
            // and the renderer draws each frame's newest.  Another frame's
            // paint is never replaced.
            let frame = paint_frame(&command);
            let superseded = frame
                .and_then(|frame| pending.queue.iter().position(|queued| paint_frame(queued) == Some(frame)));
            // Assets may fill every ordinary slot. Each root still has
            // one paint. A producer's explicit limit always counts it.
            let full = match limit {
                Some(limit) => pending.queue.len() - usize::from(superseded.is_some()) >= limit,
                None => frame.is_none() && pending.queue.len() >= self.shared.capacity,
            };
            if full && !exempt_from_capacity(&command) {
                return Err(TrySendError::Full(command));
            }
            if let Some(index) = superseded { carry_input(pending.queue.remove(index), &mut command); }
            if frame.is_none() { replaced = supersede(&mut pending.queue, &command); }
            pending.queue.push_back(command);
            coalesce_exempt(&mut pending.queue);
        }
        // Publish and notify under the same lock.
        #[cfg(test)]
        let _ = self.wake.try_send(());
        Ok(replaced)
    }
    pub fn send(&self, mut command: RenderCommand) -> Result<(), SendError<RenderCommand>> {
        loop {
            match self.try_send(command) {
                Ok(()) => return Ok(()),
                Err(TrySendError::Disconnected(command)) => return Err(SendError(command)),
                Err(TrySendError::Full(full)) => command = full,
            }
            let mut pending = self.shared.pending.lock().unwrap();
            while pending.receiver_alive && pending.queue.len() >= self.shared.capacity {
                pending = self.shared.space.wait(pending).unwrap();
            }
        }
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        let pending = self.shared.pending.lock().unwrap();
        pending.queue.len() + usize::from(pending.shutdown)
    }
}

/// COMMAND replaces REPLACED, a paint of its frame: a key's effect is in
/// every newer paint, so it draws as the key's would have.
fn carry_input(replaced: Option<RenderCommand>, command: &mut RenderCommand) {
    if let (Some(RenderCommand::Paint(old)), RenderCommand::Paint(new)) = (replaced, command) {
        new.input |= old.input;
    }
}

/// The top-level frame a paint draws, if COMMAND is one.
fn paint_frame(command: &RenderCommand) -> Option<u64> {
    match command {
        RenderCommand::Paint(scene) => Some(scene.root.frame_placement.frame().get()),
        _ => None,
    }
}

/// Keep the latest request per native root. An untaken realization
/// has no window yet, so only its reply needs retiring. Configuration
/// carried by a realization must never be dropped.
fn supersede(queue: &mut VecDeque<RenderCommand>, command: &RenderCommand) -> Option<RenderCommand> {
    use WindowCommand::{RealizeFrame, SetMinimized, SetWindowTitle};
    let index = match command {
        RenderCommand::Window(RealizeFrame { frame, visual: None, .. }) => queue.iter().position(|old|
            matches!(old, RenderCommand::Window(RealizeFrame { frame: id, visual: None, .. }) if id == frame)),
        RenderCommand::Window(SetMinimized { frame, .. }) => queue.iter().position(|old|
            matches!(old, RenderCommand::Window(SetMinimized { frame: id, .. }) if id == frame)),
        RenderCommand::Window(SetWindowTitle { frame, .. }) => queue.iter().position(|old|
            matches!(old, RenderCommand::Window(SetWindowTitle { frame: id, .. }) if id == frame)),
        _ if is_capture(command) => queue.iter().position(is_capture),
        _ => None,
    };
    queue.remove(index?)
}

/// A root's lifecycle and latest settings must reach it even under
/// asset pressure. The queue bounds these by coalescing per root.
fn exempt_from_capacity(command: &RenderCommand) -> bool {
    use WindowCommand::{DestroyWindow, RealizeFrame, SetFrameAlpha, SetMinimized, SetWindowTitle};
    matches!(command, RenderCommand::Window(
        DestroyWindow { .. } | RealizeFrame { visual: None, .. } | SetFrameAlpha { .. }
        | SetMinimized { .. } | SetWindowTitle { .. }
    )) || is_capture(command)
}

fn is_capture(command: &RenderCommand) -> bool {
    matches!(command, RenderCommand::Config(super::ConfigCommand::Pointer(crate::render_thread::PointerCommand::Capture { .. })))
}

/// Keep the exempt commands bounded without changing what they do, after
/// the newest was queued: a frame's destruction once, and a frame's alpha
/// setters only those that decide its state: the last, which sets its pair
/// and limit, and the last to set each of its active and inactive alphas,
/// which decide the scalar applied whatever its focus (a negative alpha,
/// GNU's nil, keeps the scalar the setter before applied).  At most three
/// setters and one destruction wait per frame however fast Lisp sets them.
fn coalesce_exempt(queue: &mut VecDeque<RenderCommand>) {
    use super::WindowCommand::{DestroyWindow, SetFrameAlpha};
    let keep: Vec<bool> = (0..queue.len()).map(|index| match &queue[index] {
        RenderCommand::Window(DestroyWindow { frame }) => !queue.iter().skip(index + 1)
            .any(|later| matches!(later, RenderCommand::Window(DestroyWindow { frame: other }) if other == frame)),
        RenderCommand::Window(SetFrameAlpha { frame, alpha, .. }) => {
            let later: Vec<[f32; 2]> = queue.iter().skip(index + 1).filter_map(|later| match later {
                RenderCommand::Window(SetFrameAlpha { frame: other, alpha, .. }) if other == frame => Some(*alpha),
                _ => None,
            }).collect();
            later.is_empty() || (0..2).any(|side| alpha[side] >= 0.0 && later.iter().all(|next| next[side] < 0.0))
        }
        _ => true,
    }).collect();
    if keep.iter().all(|kept| *kept) { return; }
    let mut keep = keep.into_iter();
    queue.retain(|_| keep.next().unwrap_or(true));
}

fn startup_command(command: &RenderCommand, daemon: bool) -> bool {
    matches!(command, RenderCommand::Window(super::WindowCommand::RealizeFrame { .. }))
        || (daemon && matches!(command,
            RenderCommand::Window(_) | RenderCommand::Config(_) | RenderCommand::Clipboard(_)
        ))
}

impl CommandReceiver {
    /// Mark captures waiting at the instant of an escape, keeping their
    /// place in order. A newer capture can still supersede a queued one.
    pub(crate) fn refuse_captures(&self, staged: &mut VecDeque<RenderCommand>, reason: &'static str) {
        use crate::render_thread::PointerCommand;
        let mut pending = self.shared.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        for command in staged.iter_mut().chain(&mut pending.queue) {
            if let RenderCommand::Config(super::ConfigCommand::Pointer(PointerCommand::Capture { refusal, .. })) = command {
                refusal.get_or_insert(reason);
            }
        }
    }

    fn take(
        &self,
        select: impl FnOnce(&VecDeque<RenderCommand>) -> Option<usize>,
    ) -> Result<RenderCommand, TryRecvError> {
        let mut pending = self.shared.pending.lock().unwrap();
        if std::mem::take(&mut pending.shutdown) {
            #[cfg(test)]
            self.rearm(&pending);
            return Ok(RenderCommand::Lifecycle(LifecycleCommand::Shutdown));
        }
        if let Some(index) = select(&pending.queue) {
            let command = pending.queue.remove(index).unwrap();
            self.shared.space.notify_all();
            #[cfg(test)]
            self.rearm(&pending);
            return Ok(command);
        }
        // Unserviceable startup work still belongs to this stream.
        if pending.queue.is_empty() && Arc::strong_count(&self.shared) == 1 {
            Err(TryRecvError::Disconnected)
        } else {
            Err(TryRecvError::Empty)
        }
    }
    pub fn try_recv(&self) -> Result<RenderCommand, TryRecvError> {
        self.take(|queue| (!queue.is_empty()).then_some(0))
    }
    #[cfg(test)]
    fn rearm(&self, pending: &Pending) {
        if (!pending.queue.is_empty() || pending.shutdown)
            && let Some(wake) = self.wake.upgrade()
        {
            let _ = wake.try_send(());
        }
    }
    pub(crate) fn take_shutdown(&self) -> bool {
        let mut pending = self.shared.pending.lock().unwrap();
        let shutdown = std::mem::take(&mut pending.shutdown);
        #[cfg(test)]
        if shutdown {
            self.rearm(&pending);
        }
        shutdown
    }
    #[cfg(test)]
    pub(crate) fn try_recv_startup(&self) -> Result<RenderCommand, TryRecvError> {
        self.try_recv_startup_for(true, true)
    }
    pub(crate) fn try_recv_startup_for(
        &self,
        staging_full: bool,
        daemon: bool,
    ) -> Result<RenderCommand, TryRecvError> {
        self.take(|queue| {
            if staging_full {
                queue.iter().position(|command| startup_command(command, daemon))
            } else {
                (!queue.is_empty()).then_some(0)
            }
        })
    }
    pub(crate) fn has_startup_command_for(&self, daemon: bool) -> bool {
        let pending = self.shared.pending.lock().unwrap();
        pending.shutdown || pending.queue.iter().any(|command| startup_command(command, daemon))
    }
    #[cfg(test)]
    pub fn recv(&self) -> Result<RenderCommand, RecvError> {
        loop {
            match self.try_recv() {
                Ok(command) => return Ok(command),
                Err(TryRecvError::Disconnected) => return Err(RecvError),
                Err(TryRecvError::Empty) => {}
            }
            // Recheck even on disconnect: a last command may have been admitted.
            let _ = self.available.recv();
        }
    }
    #[cfg(test)]
    pub fn recv_timeout(&self, timeout: Duration) -> Result<RenderCommand, RecvTimeoutError> {
        let deadline = Instant::now() + timeout;
        loop {
            match self.try_recv() {
                Ok(command) => return Ok(command),
                Err(TryRecvError::Disconnected) => return Err(RecvTimeoutError::Disconnected),
                Err(TryRecvError::Empty) => {}
            }
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return Err(RecvTimeoutError::Timeout);
            };
            match self.available.recv_timeout(remaining) {
                Ok(()) | Err(RecvTimeoutError::Disconnected) => {}
                Err(RecvTimeoutError::Timeout) => return Err(RecvTimeoutError::Timeout),
            }
        }
    }
    #[cfg(test)]
    pub fn try_iter(&self) -> impl Iterator<Item = RenderCommand> + '_ {
        std::iter::from_fn(|| self.try_recv().ok())
    }
    pub fn len(&self) -> usize {
        let pending = self.shared.pending.lock().unwrap();
        pending.queue.len() + usize::from(pending.shutdown)
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    #[cfg(test)]
    pub(crate) fn available(&self) -> &Receiver<()> {
        &self.available
    }
}
impl Drop for CommandReceiver {
    fn drop(&mut self) {
        let commands = {
            let mut pending = self.shared.pending.lock().unwrap();
            pending.receiver_alive = false;
            pending.shutdown = false;
            std::mem::take(&mut pending.queue)
        };
        self.shared.space.notify_all();
        // Drop queued replies/resources outside the transport lock.
        drop(commands);
    }
}
