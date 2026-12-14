//! Thread communication infrastructure for two-thread architecture.
//!
//! Provides channels between the evaluator and render threads. Input wakeups
//! are owned by the evaluator's cross-platform wait notifier after the input
//! bridge queues a converted event.

use crossbeam_channel::{Receiver, Sender, TrySendError, bounded};
use std::sync::Arc;
use std::time::Instant;

mod command_channel;
pub(crate) use command_channel::{CommandReceiver, CommandSender, command_channel};
mod frame_opacity;
use crate::host_types::GuiFrameGeometryHints;
pub(crate) use frame_opacity::FrameOpacityState;
use romacs_display_protocol::{
    ImageId, ImageLoadToken,
};
pub use romacs_display_protocol::{ImageStateEvent, PopupMenuItem, VisualConfig};

/// Selection addressed by a clipboard request.
///
/// `Clipboard` is the system clipboard; `Primary` is the X11 or Wayland
/// primary selection.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum ClipboardSelection {
    Clipboard,
}

/// Monitor information transported from the frontend to the evaluator.
#[derive(Debug, Clone, PartialEq)]
pub struct MonitorInfo {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub scale: f64,
    pub width_mm: i32,
    pub height_mm: i32,
    pub name: Option<String>,
}

/// Frame-local logical coordinates shared by one pointer action and its
/// presentation-qualified target.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PointerPosition {
    pub x: f32,
    pub y: f32,
    pub target_frame_id: u64,
}

/// How a pointer position relates to the immutable presentation on screen.
///
/// `Unpresented` is explicit for exposed/native surface area. A producer cannot
/// accidentally omit presentation state from a pointer action.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PointerTarget {
    Presented { presentation: u64 },
    Unpresented,
}

/// The unit carried by a scroll delta. This replaces the invalid state where a
/// boolean precision flag can disagree with the meaning of the numbers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ScrollDelta {
    Lines { x: f32, y: f32 },
    Pixels { x: f32, y: f32 },
}

/// Pointer action interpreted at one [`PointerPosition`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PointerAction {
    Button {
        button: u32,
        pressed: bool,
        modifiers: u32,
    },
    Move {
        modifiers: u32,
    },
    Scroll {
        delta: ScrollDelta,
        modifiers: u32,
    },
}

/// Atomic display-to-evaluator pointer input.
///
/// The transport has one variant for native move, button, and scroll actions,
/// so target qualification cannot be sent, reordered, or forgotten separately.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PositionedPointerInput {
    pub position: PointerPosition,
    pub target: PointerTarget,
    pub action: PointerAction,
}

/// Input event from render thread to Emacs
#[derive(Debug, Clone)]
pub enum InputEvent {
    /// A pressed key: the evaluator's dropping it marks its receipt taken.
    Tracked {
        delivery: romacs_display_protocol::input_progress::InputDelivery,
        event: Box<InputEvent>,
    },
    Key {
        key: crate::host_types::FrontendKey,
        modifiers: u32,
        pressed: bool,
        /// Emacs frame_id of the window that produced the key event
        emacs_frame_id: u64,
    },
    PositionedPointer(PositionedPointerInput),
    WindowResize {
        width: u32,
        height: u32,
        /// Physical device pixels per logical Emacs pixel.
        scale_factor: f64,
        /// Emacs frame_id of the window that resized
        emacs_frame_id: u64,
    },
    WindowClose {
        /// Emacs frame_id of the window being closed
        emacs_frame_id: u64,
    },
    WindowFocus {
        focused: bool,
        /// Emacs frame_id of the window that gained/lost focus
        emacs_frame_id: u64,
    },
    /// Monitor configuration changed on the active terminal.
    MonitorsChanged {
        monitors: Vec<MonitorInfo>,
    },
    /// Image decoding completed or renderer residency was lost.
    ImageStateChanged {
        event: ImageStateEvent,
    },
    /// A shader surface failed to build on the render thread AFTER the Lisp
    /// thread's naga pre-validation accepted it (the naga-accepts /
    /// wgpu-rejects edge, e.g. a device limit). Carries the surface id and the
    /// renderer's error so the evaluator can surface it to Lisp instead of the
    /// failure only living in a log line + a silently-blank quad.
    SurfaceCreateFailed {
        id: u32,
        error: String,
    },
    /// Something the render thread reports about document view `id`.
    Document {
        id: u32,
        event: romacs_display_protocol::document::DocumentEvent,
    },
    /// Something the renderer reports about native model `id` (design §3):
    /// load outcome, request settlement, readiness, camera and picks.
    Model {
        id: u32,
        event: romacs_display_protocol::model::ModelEvent,
    },
    /// A current full-frame shader request passed evaluator-side validation
    /// but was rejected later by the active device or a concurrently changed
    /// quality policy. The evaluator reports this through
    /// `romacs-frame-shader-error-functions`.
    FrameShaderFailed {
        error: String,
    },
    /// Popup menu selection made (index into menu items, -1 = cancelled)
    MenuSelection {
        index: i32,
        token: Option<romacs_display_protocol::menu::MenuToken>,
    },
    /// File(s) dropped onto the window.
    ///
    /// Carries no position. GNU builds a drop's position with
    /// `make_lispy_position` (src/keyboard.c, `DRAG_N_DROP_EVENT`) — the same
    /// posn a mouse click gets, naming the window, the part of it, and the
    /// buffer position under the pointer — so the eventual target here is the
    /// presentation-qualified `PointerTarget` that `PositionedPointer` carries,
    /// not a pair of surface coordinates. A pair sitting here would be the wrong
    /// answer waiting to be used: it is the pointer's position on the root
    /// surface, while everything a drop has to be resolved against belongs to
    /// the presentation.
    FileDrop {
        paths: Vec<String>,
    },
    /// Renderer installed this presentation as its drawing and hit-test source.
    /// This editor-snapshot lifetime event is neither GPU submission nor native
    /// display confirmation. Ingestion emits it independently of frame pacing.
    PresentationActivated {
        presentation: u64,
        emacs_frame_id: u64,
    },
    /// Renderer rejected or superseded this presentation before activation.
    PresentationDiscarded {
        presentation: u64,
        emacs_frame_id: u64,
    },
    /// Renderer no longer displays or generates hits for this presentation.
    PresentationRetired {
        presentation: u64,
    },
}

/// The render side's answer to a request the evaluator made by id.
#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    /// A window made or a clipboard written, or why not.
    Done(Result<(), String>),
    /// Clipboard text, its absence, or why it could not be read.
    Text(Result<Option<String>, String>),
}

/// What the render thread tells the evaluator's input bridge on its own
/// stream (`Fact`s are kept as state or handed to a waiter, never queued
/// as input): unbounded, since the bridge always takes them at once.
#[derive(Debug, Clone)]
pub enum Fact {
    /// FRAME's PRESENTATION has drawn: the first time it has, with the
    /// window atlas's cumulative count of face text it could not resolve.
    PresentationRendered {
        frame: u64,
        presentation: u64,
        unresolved_face_text_total: u64,
    },
    /// The windows draw with this adapter: a software rasterizer or not.
    AdapterChosen { software: bool },
    /// Whether a GPU renderer is live, so a native model can be drawn.
    ModelRenderer { live: bool },
    /// Where the pointer is over FRAME's window, in logical pixels: what a
    /// display answers GNU's `mouse_position_hook' with.  Nothing once the
    /// pointer left that window.
    PointerOver { frame: u64, at: Option<(i32, i32)> },
    /// FRAME's window is now WIDTH by HEIGHT logical pixels: its resize,
    /// told as a fact too, for a painter that draws before the evaluator
    /// reads input (the launch screen).
    WindowSize { frame: u64, width: u32, height: u32 },
    /// How a held key repeated, for the usage log's `repeat' record.
    KeyRepeatTiming(crate::input_bridge::RepeatTiming),
    /// The answer to the evaluator's request REQUEST (a window made, a
    /// clipboard read or write).  The input bridge hands it to the waiter.
    Reply { request: u64, reply: Reply },
    /// The wgpu device was lost (user shader hang → driver reset) and the
    /// render thread rebuilt its GPU state from scratch. Every renderer-side
    /// media object (decoded images, videos, shader
    /// surfaces, the frame post shader) is gone; the evaluator must
    /// re-resolve them and force a full redisplay.
    DisplayReset,
    /// The renderer evicted this image though nothing retired it.
    ImageEvicted(u32),
    /// This frame's window closed: its render state goes, after every
    /// render fact told before it.
    FrameClosed(u64),
    /// What the renderer's device imports of the browser's frames: its
    /// render node and its (fourcc, modifier) pairs. `None` without a
    /// device, or on one that cannot import DMA-BUFs.
    BrowserDisplay(Option<(u64, Vec<(u32, u64)>)>),
}

/// Frame reference in commands flowing from Emacs to the render thread.
///
/// Replaces raw `u64` `emacs_frame_id` — no sentinel values.
/// Matches GNU Emacs convention: 0 is never a valid frame ID
/// (`frame_next_id = 1` in GNU Emacs `frame.c:343`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum FrameRef {
    /// Route to the primary frame (resolved at render-time).
    Primary,
    /// Route to a specific frame by its Emacs-assigned ID.
    Frame(u64),
}

impl FrameRef {
    pub(crate) fn raw_id(&self) -> u64 {
        match self {
            Self::Primary => 0,
            Self::Frame(id) => *id,
        }
    }
}

impl From<FrameRef> for u64 {
    fn from(f: FrameRef) -> u64 {
        f.raw_id()
    }
}



/// Whether EVENT may be dropped when its queue is full: pointer motion,
/// whose next motion replaces it.  Every other input event is lossless.
pub(crate) fn is_lossy_input_event(event: &InputEvent) -> bool {
    match event {
        InputEvent::Tracked { event, .. } => is_lossy_input_event(event),
        InputEvent::PositionedPointer(PositionedPointerInput { action: PointerAction::Move { .. }, .. }) => true,
        _ => false,
    }
}

/// Whether `discard-input` drops EVENT: user key, pointer, menu and file-drop
/// events are discardable; window, focus, resize, monitor, image, surface,
/// model, document and presentation notifications stay queued.
#[must_use]
pub fn is_discardable_user_input(event: &InputEvent) -> bool {
    match event {
        InputEvent::Tracked { event, .. } => is_discardable_user_input(event),
        InputEvent::Key { .. }
        | InputEvent::PositionedPointer(_)
        | InputEvent::MenuSelection { .. }
        | InputEvent::FileDrop { .. } => true,
        InputEvent::WindowResize { .. }
        | InputEvent::WindowClose { .. }
        | InputEvent::WindowFocus { .. }
        | InputEvent::MonitorsChanged { .. }
        | InputEvent::ImageStateChanged { .. }
        | InputEvent::SurfaceCreateFailed { .. }
        | InputEvent::Document { .. }
        | InputEvent::Model { .. }
        | InputEvent::FrameShaderFailed { .. }
        | InputEvent::PresentationActivated { .. }
        | InputEvent::PresentationDiscarded { .. }
        | InputEvent::PresentationRetired { .. } => false,
    }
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
/// wherever it sits in the pipeline, while system events and later input pass.
#[derive(Debug)]
pub struct InputCutoff {
    generation: std::sync::atomic::AtomicU64,
}

impl Default for InputCutoff {
    fn default() -> Self {
        Self { generation: std::sync::atomic::AtomicU64::new(1) }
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
        self.generation.fetch_add(1, std::sync::atomic::Ordering::AcqRel) + 1
    }

    /// Whether EVENT was stamped in an earlier generation than `current()`.
    #[must_use]
    pub fn is_discarded(&self, event: &InputEvent) -> bool {
        let generation = input_generation(event);
        generation != 0 && is_discardable_user_input(event) && generation < self.current()
    }

    /// Whether EVENT already queued at `discard-input` time drops at GENERATION:
    /// untagged synthetic user input (`generation == 0`) drops too, while
    /// current/later generations (`generation >= GENERATION`) and system events stay.
    #[must_use]
    pub fn is_discarded_at(event: &InputEvent, generation: u64) -> bool {
        if !is_discardable_user_input(event) { return false; }
        let event_gen = input_generation(event);
        event_gen == 0 || event_gen < generation
    }
}

/// Whether EVENT is a pointer's button or wheel, whose click count reads
/// when the platform delivered it, however late it is read.
fn is_pointer_action(event: &InputEvent) -> bool {
    matches!(
        event,
        InputEvent::PositionedPointer(PositionedPointerInput { action: PointerAction::Button { .. } | PointerAction::Scroll { .. }, .. })
    )
}

/// Lifecycle commands for the render thread.
#[derive(Debug)]
pub(crate) enum LifecycleCommand {
    /// Shutdown the render thread
    Shutdown,
}

/// Window and chrome management commands.
#[derive(Debug)]
pub(crate) enum WindowCommand {
    /// GNU's whole-frame active/inactive ALPHA for FRAME, with the lower
    /// LIMIT (`frame-alpha-lower-limit'): the display applies it now and
    /// on every focus change.
    SetFrameAlpha { frame: u64, alpha: [f32; 2], limit: f32 },
    /// Set a top-level frame's window title
    SetWindowTitle { frame: FrameRef, title: String },
    /// Update geometry hints for a specific GUI frame window.
    /// `frame.raw_id() == 0` also targets the adopted primary window.
    SetFrameGeometryHints {
        frame: FrameRef,
        geometry_hints: GuiFrameGeometryHints,
    },
    /// Create a new OS window for a top-level Emacs frame
    CreateWindow {
        frame: FrameRef,
        width: u32,
        height: u32,
        title: String,
        geometry_hints: GuiFrameGeometryHints,
    },
    /// One bounded admission owns creation, readiness and independent rollback.
    RealizeFrame {
        frame: FrameRef,
        width: u32,
        height: u32,
        title: String,
        geometry_hints: GuiFrameGeometryHints,
        visual: Option<VisualConfig>,
        adopt_primary: bool,
        // Deferred realization owns readiness; legacy ownership is admission-only.
        // Answered as `InputEvent::Reply { request, .. }` when present.
        request: Option<u64>,
    },
    /// Associate the already-created primary OS window with its real Emacs frame ID.
    AdoptPrimaryFrame { frame: FrameRef },
    /// Destroy an OS window for a top-level Emacs frame
    DestroyWindow { frame: FrameRef },
    /// Request window attention (urgency hint / taskbar flash)
    RequestAttention { frame: FrameRef, urgent: bool },
}



/// Asset and embedded-content commands.
#[derive(Debug)]
pub(crate) enum AssetCommand {
    /// Load image from encoded data bytes (PNG, JPEG, SVG, etc.)
    /// Already-completed CPU semantics; the renderer only establishes residency.
    ImageLoadDecoded {
        load: ImageLoadToken,
        decoded: std::sync::Arc<romacs_renderer_wgpu::image_cache::SemanticImageDecoded>,
    },
    /// Retire an image after its last render presentation releases it.
    ImageRetire { image: ImageId },
    /// Create native model `id`: OBJ meshes drawn by the renderer's mesh
    /// pass at `view` on `background` (sRGB RGBA, alpha linear), `width`
    /// by `height` logical pixels.  It loads on its own thread.
    ModelCreate {
        id: u32,
        meshes: Vec<romacs_display_protocol::model::ModelMeshSpec>,
        view: romacs_display_protocol::model::ModelView,
        background: [f32; 4],
        width: u32,
        height: u32,
    },
    /// Lisp request number `req` for native model `id`.
    ModelUpdate {
        id: u32,
        req: u64,
        change: romacs_display_protocol::model::ModelChange,
    },
    /// Free native model `id` once no presented frame draws it.
    ModelFree { id: u32 },
    /// Show the document in `path` in a new view `id`, `width` by `height`
    /// logical pixels; it opens on the engine's threads.
    DocumentCreate {
        id: u32,
        path: std::path::PathBuf,
        password: Option<String>,
        width: u32,
        height: u32,
    },
    /// Lisp's request for document view `id`.
    DocumentUpdate {
        id: u32,
        change: romacs_display_protocol::document::DocumentChange,
    },
    /// Debug-only: latch the device-lost flag so the full device-loss
    /// recovery path (GPU rebuild + `Fact::DisplayReset`) runs against
    /// a healthy device. Sent by the hidden `romacs--debug-lose-device`
    /// builtin; never used in production paths.
    DebugSimulateDeviceLoss,
    /// The browser helper's frame socket (`crate::browser_frames`); it
    /// replaces the last.
    #[cfg(target_os = "linux")]
    BrowserFramesAttach { stream: std::os::unix::net::UnixStream },
    /// Free SURFACE, which a browser page bound again showed as before.
    #[cfg_attr(not(target_os = "linux"), expect(dead_code, reason = "only the Linux browser binds surfaces"))]
    BrowserFree { surface: u32 },
    /// Browser PAGE's paints are dropped and its surface freed.
    BrowserUnbind {
        #[cfg_attr(not(target_os = "linux"), expect(dead_code, reason = "no browser paints off Linux, so nothing reads the page"))]
        page: u64,
    },
}


/// Config and styling commands.
#[derive(Debug)]
// This public command enum preserves its established by-value payload API.
// Boxing `VisualConfig` only to narrow the enum would break downstream
// constructors and destructuring code.
#[allow(clippy::large_enum_variant)]
pub(crate) enum ConfigCommand {
    /// Replace the complete, already validated visual configuration snapshot.
    SetVisualConfig(VisualConfig),
}

/// Clipboard requests routed through the display owner to its serialized worker.
///
/// The evaluator may await its answer (`InputEvent::Reply`), but the Winit
/// event loop only forwards the request and never performs native clipboard
/// I/O itself.
#[derive(Debug)]
pub(crate) enum ClipboardCommand {
    SetText {
        selection: ClipboardSelection,
        text: Option<String>,
        expires_at: Instant,
        request: u64,
    },
    GetText {
        selection: ClipboardSelection,
        expires_at: Instant,
        request: u64,
    },
}

impl ClipboardCommand {
    pub(crate) fn is_expired(&self) -> bool {
        let expires_at = match self {
            Self::SetText { expires_at, .. } | Self::GetText { expires_at, .. } => expires_at,
        };
        Instant::now() >= *expires_at
    }
}

/// One paint: the primary frame, the child frames shown over it, lowest
/// first, and the text animations drawn over the primary frame, each by
/// its key. A child or an animation absent from the next paint is removed.
#[derive(Debug)]
pub(crate) struct PaintScene {
    pub root: romacs_display_protocol::FrameGlyphBuffer,
    pub children: Vec<romacs_display_protocol::FrameGlyphBuffer>,
    pub text_animations: Vec<(u64, romacs_display_protocol::text_animation::TextAnimation)>,
    /// The scene is the first to show a native key's effect: it draws as
    /// soon as it arrives (`FrameCoordinator::scene_slot_open`).
    pub input: bool,
}

impl From<romacs_display_protocol::FrameGlyphBuffer> for PaintScene {
    fn from(root: romacs_display_protocol::FrameGlyphBuffer) -> Self {
        Self { root, children: Vec::new(), text_animations: Vec::new(), input: false }
    }
}

/// Command from Emacs to render thread
#[derive(Debug)]
// This public transport enum preserves its established by-value command API.
// Boxing `Config` would move the same downstream break one level outward.
#[allow(clippy::large_enum_variant)]
pub(crate) enum RenderCommand {
    Paint(Box<PaintScene>),
    Lifecycle(LifecycleCommand),
    Window(WindowCommand),
    Asset(AssetCommand),
    Config(ConfigCommand),
    Clipboard(ClipboardCommand),
}

/// Channel capacities
// GNU Emacs' `kbd_buffer` holds 4096 input events and `tty_read_avail_input`
// stops reading terminal bytes when the buffer is under pressure rather than
// silently dropping command input.  Keep Romacs' render-to-evaluator input
// queue at the same scale and use backpressure for durable user input below.
pub(crate) const INPUT_CHANNEL_CAPACITY: usize = 4096;
const COMMAND_CHANNEL_CAPACITY: usize = 64;
/// The commands Lisp's model requests may keep waiting.  The rest of the
/// channel is a publication's (at most 16 asset loads and retirements, its
/// paint, the surface frees after it) and the other producers': a burst of
/// requests is refused as busy, never a frame.
pub(crate) const MODEL_REQUEST_ROOM: usize = COMMAND_CHANNEL_CAPACITY / 4;

/// Communication channels between threads
pub(crate) struct ThreadComms {
    /// Commands: Emacs → Render
    pub cmd_tx: CommandSender,
    pub cmd_rx: CommandReceiver,

    /// Input events: Render → Emacs
    pub input_tx: Sender<InputEvent>,
    pub input_rx: Receiver<InputEvent>,

    /// Facts and replies: Render → Emacs's input bridge
    pub facts_tx: Sender<Fact>,
    pub facts_rx: Receiver<Fact>,
}

impl ThreadComms {
    /// Create new thread communication channels
    pub fn new() -> Self {
        let (cmd_tx, cmd_rx) = command_channel(COMMAND_CHANNEL_CAPACITY);
        let (input_tx, input_rx) = bounded(INPUT_CHANNEL_CAPACITY);
        let (facts_tx, facts_rx) = crossbeam_channel::unbounded();
        Self {
            cmd_tx,
            cmd_rx,
            input_tx,
            input_rx,
            facts_tx,
            facts_rx,
        }
    }

    /// Split into Emacs-side and Render-side handles
    pub fn split(self) -> (EmacsComms, RenderComms) {
        let emacs = EmacsComms {
            cmd_tx: self.cmd_tx,
            input_rx: self.input_rx,
            facts_rx: self.facts_rx,
        };

        let render = RenderComms {
            input_interrupt: None,
            busy_completion_watch: Arc::default(),
            #[cfg(target_os = "linux")]
            browser_bindings: Arc::default(),
            keep_alive_without_frames: false,
            pixel_policy: crate::render_thread::PixelPolicy::Physical,
            maximize_primary: false,
            cmd_rx: self.cmd_rx,
            input_tx: self.input_tx,
            facts_tx: self.facts_tx,
        };

        (emacs, render)
    }
}

impl Default for ThreadComms {
    fn default() -> Self {
        Self::new()
    }
}

/// Emacs thread communication handle
pub(crate) struct EmacsComms {
    pub cmd_tx: CommandSender,
    pub input_rx: Receiver<InputEvent>,
    pub facts_rx: Receiver<Fact>,
}

/// The evaluator's out-of-band quit, as the render thread sees it. GNU
/// keyboard.c never queues the quit character typed while Lisp runs: it
/// sets `quit-flag' at once (handle_interrupt). The embedder decides which
/// key event is that character and counts it for a busy evaluator.
pub trait InputInterrupt: Send + Sync {
    /// Whether the key EVENT was taken as an interrupt instead of being
    /// queued: true only while the evaluator is busy.
    fn interrupt(&self, event: &InputEvent) -> bool;
    /// Current `discard-input` generation read at ingress (0 when unused).
    fn input_generation(&self) -> u64 { 0 }
    /// The last native window requested a close.
    fn window_closed(&self) {}
    /// How long the busy mark's work has run, while it does: the
    /// evaluator's span since it last left a wait for input, or a command
    /// parked at a wait since it first parked (`busy_owners`).
    fn busy_for_at(&self, now: romacs_display_protocol::frame_time::EventTime) -> Option<std::time::Duration>;
    /// Opaque buffer IDs of running and parked commands.
    fn busy_owners(&self) -> Vec<u64> { Vec::new() }
}

/// Render thread communication handle
pub(crate) struct RenderComms {
    pub pixel_policy: crate::render_thread::PixelPolicy,
    /// The primary window opens maximized (`PaintHost::maximize_primary`).
    pub maximize_primary: bool,
    /// The embedder's quit for a busy evaluator, when it has one.
    pub input_interrupt: Option<Arc<dyn InputInterrupt>>,
    pub(crate) busy_completion_watch: Arc<std::sync::atomic::AtomicBool>,
    /// The browser's page→surface bindings, which the session's sender
    /// sets as it binds (`PaintSender::bind_browser_surface`).
    #[cfg(target_os = "linux")]
    pub(crate) browser_bindings: Arc<crate::browser_frames::Shared>,
    /// Daemon root, rather than the primary native frame, owns display lifetime.
    pub keep_alive_without_frames: bool,
    pub cmd_rx: CommandReceiver,
    pub input_tx: Sender<InputEvent>,
    pub facts_tx: Sender<Fact>,
}

impl RenderComms {
    fn should_log_delivery(event: &InputEvent) -> bool {
        matches!(
            event,
            InputEvent::WindowResize { .. }
                | InputEvent::WindowClose { .. }
                | InputEvent::WindowFocus { .. }
                | InputEvent::MonitorsChanged { .. }
        )
    }

    fn event_name(event: &InputEvent) -> &'static str {
        match event {
            InputEvent::Tracked { event, .. } => Self::event_name(event),
            InputEvent::Key { .. } => "key",
            InputEvent::PositionedPointer(PositionedPointerInput { action, .. }) => match action {
                PointerAction::Button { .. } => "positioned-pointer-button",
                PointerAction::Move { .. } => "positioned-pointer-move",
                PointerAction::Scroll { .. } => "positioned-pointer-scroll",
            },
            InputEvent::WindowResize { .. } => "window-resize",
            InputEvent::WindowClose { .. } => "window-close",
            InputEvent::WindowFocus { .. } => "window-focus",
            InputEvent::MonitorsChanged { .. } => "monitors-changed",
            InputEvent::ImageStateChanged { .. } => "image-state-changed",
            InputEvent::SurfaceCreateFailed { .. } => "surface-create-failed",
            InputEvent::Model { .. } => "model",
            InputEvent::Document { .. } => "document",
            InputEvent::FrameShaderFailed { .. } => "frame-shader-failed",
            InputEvent::MenuSelection { .. } => "menu-selection",
            InputEvent::FileDrop { .. } => "file-drop",
            InputEvent::PresentationActivated { .. } => "presentation-activated",
            InputEvent::PresentationDiscarded { .. } => "presentation-discarded",
            InputEvent::PresentationRetired { .. } => "presentation-retired",
        }
    }

    /// How long the evaluator has been busy, while it is (`InputInterrupt`).
    pub(crate) fn evaluator_busy_for(&self, now: romacs_display_protocol::frame_time::EventTime) -> Option<std::time::Duration> {
        self.input_interrupt.as_ref().and_then(|hook| hook.busy_for_at(now))
    }

    pub(crate) fn evaluator_busy_owners(&self) -> Vec<u64> {
        self.input_interrupt.as_ref().map_or_else(Vec::new, |hook| hook.busy_owners())
    }

    /// Tell the evaluator's input bridge FACT.  Never blocks: the bridge
    /// takes facts at once, whatever input waits.
    pub(crate) fn tell(&self, fact: Fact) {
        if self.facts_tx.send(fact).is_err() {
            tracing::debug!("tell: the evaluator's input bridge is gone");
        }
    }

    /// Queue a display input event for the input bridge.
    ///
    /// After converting the display event, the bridge owns notifying the
    /// evaluator's wait backend.
    pub(crate) fn send_input(&self, event: InputEvent) {
        if let InputEvent::WindowResize { width, height, emacs_frame_id, .. } = event {
            self.tell(Fact::WindowSize { frame: emacs_frame_id, width, height });
        }
        let delivery = is_pointer_action(&event).then(|| {
            romacs_display_protocol::input_progress::InputDelivery::with_ingress(Some(romacs_display_protocol::frame_time::observe_platform_now()))
        });
        let terminal = matches!(event, InputEvent::WindowClose { emacs_frame_id: 0 });
        self.queue_input(event, delivery, terminal);
    }

    pub(super) fn send_window_close(&self, emacs_frame_id: u64, terminal: bool) {
        self.queue_input(InputEvent::WindowClose { emacs_frame_id }, None, terminal);
    }

    /// Native key repeats use evaluator consumption, not bridge dequeueing,
    /// to bound their backlog. Physical presses still use lossless delivery.
    pub(super) fn send_key_input_with_receipt(
        &self,
        event: InputEvent,
        ingress: Option<romacs_display_protocol::frame_time::EventTime>,
    ) -> Option<romacs_display_protocol::input_progress::InputReceipt> {
        if self.input_interrupt.as_ref().is_some_and(|hook| hook.interrupt(&event)) {
            return None;
        }
        let delivery = matches!(&event, InputEvent::Key { pressed: true, .. })
            .then(|| romacs_display_protocol::input_progress::InputDelivery::with_ingress(ingress));
        let receipt = delivery.as_ref().map(|delivery| delivery.receipt());
        self.queue_input(event, delivery, false);
        receipt
    }

    fn stamp_delivery(
        &self,
        event: &InputEvent,
        delivery: Option<romacs_display_protocol::input_progress::InputDelivery>,
    ) -> Option<romacs_display_protocol::input_progress::InputDelivery> {
        let delivery = delivery?;
        if !is_discardable_user_input(event) { return Some(delivery); }
        let generation = self.input_interrupt.as_ref().map_or(0, |hook| hook.input_generation());
        Some(if generation != 0 { delivery.with_generation(generation) } else { delivery })
    }

    fn queue_input(
        &self,
        event: InputEvent,
        delivery: Option<romacs_display_protocol::input_progress::InputDelivery>,
        terminal: bool,
    ) {
        // A close orders with the render facts before it on their stream.
        if let InputEvent::WindowClose { emacs_frame_id } = event {
            self.tell(Fact::FrameClosed(emacs_frame_id));
        }
        crate::presentation_feedback::trace_input_received(&event);
        let event = match self.stamp_delivery(&event, delivery) {
            Some(delivery) => InputEvent::Tracked { delivery, event: Box::new(event) },
            None => event,
        };
        let log_delivery = Self::should_log_delivery(&event);
        let event_name = Self::event_name(&event);
        if is_lossy_input_event(&event) {
            match self.input_tx.try_send(event) {
                Ok(()) => {
                    if log_delivery {
                        tracing::debug!("send_input: queued {}", event_name);
                    }
                }
                Err(TrySendError::Full(event)) => {
                    tracing::debug!(
                        "send_input: dropped lossy {} because the input queue is full",
                        Self::event_name(&event)
                    );
                }
                Err(TrySendError::Disconnected(event)) => {
                    tracing::warn!(
                        "send_input: dropped {} because the input queue is disconnected",
                        Self::event_name(&event)
                    );
                }
            }
            return;
        }

        // A full keyboard queue must not keep the close behind the turn
        // that needs it before it can read another event.
        if terminal && let Some(hook) = &self.input_interrupt { hook.window_closed(); }
        match self.input_tx.send(event) {
            Ok(()) => {
                if log_delivery {
                    tracing::debug!("send_input: queued {}", event_name);
                }
            }
            Err(err) => {
                tracing::warn!(
                    "send_input: dropped {} because the input queue is disconnected",
                    Self::event_name(&err.0)
                );
            }
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "tests/positioned_input_test.rs"]
mod positioned_input_test;
