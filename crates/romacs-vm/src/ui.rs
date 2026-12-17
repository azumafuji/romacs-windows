//! The VM owns its input state and display settings. Attached hosts stay
//! on their thread so callbacks can use thread-local types.
//!
//! The first attachment gives the VM a key into this thread's host map.
//! The last detach removes the entry. Only a detached VM can be saved
//! in a world or moved to another thread.
use crate::Vm;
use crate::display_host::{Display, DisplayHost};
use crate::host_input::{HostInput, HostWait};
use crate::layout_host::LayoutHost;
use crate::browser_host::{Browser, BrowserHost};
use romacs_display_protocol::VisualConfig;
use crate::terminal::TerminalHost;
use std::cell::RefCell;
use rustc_hash::{FxBuildHasher, FxHashMap};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

/// The hosts a VM's UI owner attached. Not `Send`, by its contents.
#[derive(Default)]
pub(crate) struct Attached {
    pub(crate) layout_host: Option<Box<dyn LayoutHost>>,
    pub(crate) session_host: Option<SessionHost>,
    /// The window system, closed until the session opens it.
    pub(crate) display: Option<Display>,
    pub(crate) terminal_host: Option<Box<dyn TerminalHost>>,
    /// The browser service (`browser_host.rs`).
    pub(crate) browser: Option<Browser>,
    /// The embedder's keyboard while one is attached (`host_input.rs`).
    pub(crate) host_input: Option<Box<dyn HostInput>>,
    /// A host wait in progress, its host moved out of `host_input`.
    pub(crate) host_wait: Option<HostWait>,
    /// A batch session's stdin for the minibuffer (`batch_input.rs`).
    pub(crate) batch_input: Option<crate::batch_input::BatchInput>,
}

impl Attached {
    /// Whether no host is attached.
    fn is_empty(&self) -> bool {
        self.layout_host.is_none() && self.session_host.is_none() && self.display.is_none() && self.terminal_host.is_none()
            && self.browser.is_none()
            && self.host_input.is_none() && self.host_wait.is_none() && self.batch_input.is_none()
    }
}

/// An entry, shared between the thread's map and a borrow in progress: for a
/// host call (`Ui::with`) the map's borrow ends before the entry's starts, so a
/// host that runs Lisp in another VM reaches that VM's entry, never this
/// one's borrow. A read that runs no host code (`Ui::read`) holds both.
// CELL(Plain): hosts, no Lisp value.
type UiEntry = Rc<RefCell<Attached>>;

thread_local! {
    /// This thread's UIs, by VM key: read on every host query, so hashed
    /// cheaply and initialised without a lazy check.
    static UIS: RefCell<FxHashMap<u64, UiEntry>> = const { RefCell::new(FxHashMap::with_hasher(FxBuildHasher)) };
}

/// Keys never reused in the process.
static NEXT_KEY: AtomicU64 = AtomicU64::new(1);

/// A VM's key in its UI thread's map. Dropping it, with the VM, drops the
/// entry and its hosts when dropped on that thread; elsewhere the entry
/// goes with its thread.
#[derive(Debug, PartialEq, Eq)]
struct UiKey(u64);

impl UiKey {
    fn new() -> Self {
        Self(NEXT_KEY.fetch_add(1, Ordering::Relaxed))
    }
}

impl Drop for UiKey {
    fn drop(&mut self) {
        // The entry leaves the map first, and its hosts drop after the map's
        // borrow ends.
        let entry = UIS.try_with(|uis| uis.borrow_mut().remove(&self.0)).ok().flatten();
        drop(entry);
    }
}

/// No thread-local host travels with the VM.
const _: fn() = || { fn send<T: Send>() {} send::<Ui>(); };

/// State available even before the embedder attaches any hosts.
#[derive(Default)]
pub(crate) struct Ui {
    key: Option<UiKey>,
    pub(crate) visual: Box<VisualConfig>,
    /// One bounded reader across buffers. It retains only weak identities
    /// and is discarded before capture (world/image.rs).
    // CELL(Plain)
    pub(crate) face_inputs: RefCell<romacs_store::runs::Samples<crate::store_val::StoreVal>>,
    /// A key preceded by a `switch-frame` event and the frame it came from.
    pub(crate) deferred_key: Option<(crate::HostEvent, u64)>,
    /// When the command loop began waiting idle for a key, while it does.
    pub(crate) idle_since: Option<std::time::Instant>,
}

impl Ui {
    pub(crate) fn detached(&self) -> bool { self.key.is_none() }

    pub(crate) fn has_layout(&self) -> bool {
        self.read(|ui| ui.layout_host.is_some()).unwrap_or(false)
    }

    /// GNU's `FRAME_WINDOW_P` on this display.
    pub(crate) fn window_system_open(&self) -> bool {
        self.read(|ui| ui.display.as_ref().is_some_and(|display| display.open)).unwrap_or(false)
    }

    /// Publish the requested effects as the first frame opens.
    pub(crate) fn open_display(&mut self) -> bool {
        self.configured_display(|display, visual| {
            display.open = true;
            if *visual != VisualConfig::default() { display.host.set_visual_config(visual); }
        }).is_some()
    }

    pub(crate) fn set_visual(&mut self, next: VisualConfig) {
        if *self.visual == next { return; }
        *self.visual = next;
        self.configured_display(|display, visual| {
            if display.open { display.host.set_visual_config(visual); }
        });
    }

    fn configured_display<R>(&mut self, f: impl FnOnce(&mut Display, &VisualConfig) -> R) -> Option<R> {
        let entry = self.entry()?;
        let mut hosts = entry.borrow_mut();
        hosts.display.as_mut().map(|display| f(display, &self.visual))
    }

    /// This VM's entry on this thread, if it has one.
    fn lookup(&self) -> Option<UiEntry> {
        let key = self.key.as_ref()?.0;
        UIS.with(|uis| uis.borrow().get(&key).cloned())
    }

    /// `lookup` for a host's use: a key with no entry here is a VM that
    /// moved with its hosts attached.
    fn entry(&self) -> Option<UiEntry> {
        let entry = self.lookup();
        debug_assert!(entry.is_some() || self.key.is_none(), "a VM with hosts attached moved to another thread: detach them first");
        entry
    }

    /// F on this VM's UI, None when it has none here. F has no `Vm`.
    pub(crate) fn with<R>(&mut self, f: impl FnOnce(&mut Attached) -> R) -> Option<R> {
        let entry = self.entry()?;
        let mut ui = entry.borrow_mut();
        Some(f(&mut ui))
    }

    /// Run a pure read-only layout host call without requiring `&mut Vm`, so
    /// callers can borrow `TextBody` and `FaceTable` directly into `TextView`
    /// and `WindowCtx`. Layout hosts run no Lisp and never reenter the VM.
    pub(crate) fn with_layout<R>(&self, f: impl FnOnce(&mut dyn LayoutHost) -> R) -> Option<R> {
        let entry = self.entry()?;
        let mut ui = entry.borrow_mut();
        ui.layout_host.as_mut().map(|host| f(&mut **host))
    }

    /// F on this VM's UI for a read that runs no host code: read in place,
    /// under the map's borrow, as F reaches no other VM.
    pub(crate) fn read<R>(&self, f: impl FnOnce(&Attached) -> R) -> Option<R> {
        let key = self.key.as_ref()?.0;
        UIS.with(|uis| {
            let uis = uis.borrow();
            let entry = uis.get(&key);
            debug_assert!(entry.is_some(), "a VM with hosts attached moved to another thread: detach them first");
            entry.map(|entry| f(&entry.borrow()))
        })
    }

    /// This VM's entry, entered on this thread at its first attach.
    fn attach(&mut self) -> UiEntry {
        if let Some(entry) = self.entry() {
            return entry;
        }
        let key = UiKey::new();
        let entry = UiEntry::default();
        UIS.with(|uis| uis.borrow_mut().insert(key.0, entry.clone()));
        self.key = Some(key);
        entry
    }

    /// After a detach: the entry and the key go once no host is attached,
    /// and a key with no entry on this thread (a VM moved with its hosts)
    /// goes too.
    fn settle(&mut self) {
        if self.lookup().is_none_or(|entry| entry.borrow().is_empty()) {
            self.key = None;
        }
    }

    /// Put HOST in the slot SLOT names on this VM's UI, attaching the UI
    /// for a host and settling it for none; the host replaced drops after
    /// the entry's borrow ends and the UI has settled, so a host whose drop
    /// panics leaves no empty entry behind.
    pub(crate) fn set<T>(&mut self, host: Option<T>, slot: impl FnOnce(&mut Attached) -> &mut Option<T>) {
        let old = match host {
            Some(host) => slot(&mut self.attach().borrow_mut()).replace(host),
            None => self.lookup().and_then(|entry| slot(&mut entry.borrow_mut()).take()),
        };
        self.settle();
        drop(old);
    }

    /// F on the open display's host, None while the frame is on the
    /// initial terminal.
    pub(crate) fn with_window_system<R>(&mut self, f: impl FnOnce(&mut (dyn DisplayHost + 'static)) -> R) -> Option<R> {
        self.with_display(|display| display.open.then(|| f(display.host.as_mut()))).flatten()
    }

    /// F on the attached display, open or not.
    pub(crate) fn with_display<R>(&mut self, f: impl FnOnce(&mut Display) -> R) -> Option<R> {
        self.configured_display(|display, _| f(display))
    }

    /// F on the attached keyboard, None with none (or during a host wait,
    /// which holds it).
    pub(crate) fn with_input<R>(&mut self, f: impl FnOnce(&mut (dyn HostInput + 'static)) -> R) -> Option<R> {
        self.with(|ui| ui.host_input.as_mut().map(|host| f(host.as_mut()))).flatten()
    }

    /// A key deferred by `switch-frame` precedes any more host input.
    pub(crate) fn input_pending(&mut self) -> bool {
        self.deferred_key.is_some() || self.with_input(HostInput::input_pending).unwrap_or(false)
    }

    pub(crate) fn top_level_frames(&mut self) -> bool {
        self.with_input(HostInput::top_level_frames).unwrap_or(false)
    }

    /// Whether a keyboard is attached and not in a host wait.
    pub(crate) fn has_keyboard(&self) -> bool {
        self.read(|ui| ui.host_input.is_some()).unwrap_or(false)
    }

    /// F on the terminal service, or the error a terminal command gives
    /// without one.
    pub(crate) fn with_terminal<R>(&mut self, f: impl FnOnce(&mut (dyn TerminalHost + 'static)) -> R) -> Result<R, String> {
        self.with(|ui| ui.terminal_host.as_mut().map(|host| f(host.as_mut()))).flatten().ok_or_else(|| "No terminal host attached".into())
    }

    /// F on the browser service, or the error a browser call gives without one.
    pub(crate) fn with_browser<R>(&mut self, f: impl FnOnce(&mut (dyn BrowserHost + 'static)) -> R) -> Result<R, String> {
        self.with(|ui| ui.browser.as_mut().map(|browser| f(browser.host.as_mut()))).flatten()
            .ok_or_else(|| "No browser service in this session".into())
    }
}

/// Ends the session with an exit code; never returns.
pub type SessionHost = Box<dyn FnMut(i32) -> std::convert::Infallible>;

impl Vm {
    /// Attach (Some) or detach (None) the session's end.
    pub fn set_session_host(&mut self, host: Option<SessionHost>) {
        self.ui.set(host, |ui| &mut ui.session_host);
    }

    /// Attach the browser service (None detaches it).
    pub fn set_browser_host(&mut self, host: Option<Box<dyn BrowserHost>>) {
        let browser = host.map(|host| {
            let mut host = Box::new(crate::host_calls::Counted(host)) as Box<dyn BrowserHost>;
            Browser { pending: host.pending_flag(), host }
        });
        self.ui.set(browser, |ui| &mut ui.browser);
    }

    /// Whether page events wait for `romacs--browser-dispatch`: one load.
    pub fn browser_events_pending(&self) -> bool {
        self.ui.read(|ui| ui.browser.as_ref().is_some_and(|browser| browser.pending.load(Ordering::Acquire))).unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::{DisplayHost, HostInput, LayoutHost, UIS, VisualConfig, Vm};
    use crate::{FaceFont, FontEntity, FontQuery, OpenedFont};
    use romacs_layout_input::{FrameSnapshot, MeasureInput, Measured, WindowEnd};

    // CELL(Plain): settings received by the display during the test.
    struct Effects(std::rc::Rc<std::cell::RefCell<Vec<VisualConfig>>>);

    impl DisplayHost for Effects {
        fn window_system(&self) -> &'static str { "pgtk" }
        fn display_name(&self) -> String { String::new() }
        fn list_fonts(&mut self, _: &FontQuery) -> Vec<FontEntity> { vec![] }
        fn font_families(&mut self) -> Vec<String> { vec![] }
        fn open_font(&mut self, _: &FontEntity, _: i64) -> Option<OpenedFont> { None }
        fn char_font(&mut self, _: &FaceFont, _: char) -> Option<(OpenedFont, u32)> { None }
        fn set_visual_config(&mut self, config: &VisualConfig) { self.0.borrow_mut().push(config.clone()); }
    }

    #[test]
    fn opening_the_display_publishes_pending_effects_and_only_changes_follow() {
        let mut vm = Vm::new();
        let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let mut requested = VisualConfig::default();
        requested.motion.reduced = !requested.motion.reduced;
        vm.ui.set_visual(requested.clone());
        assert!(!vm.open_display());
        vm.set_display_host(Some(Box::new(Effects(seen.clone()))));
        assert!(seen.borrow().is_empty());
        assert!(vm.open_display());
        vm.ui.set_visual(requested.clone());
        vm.ui.set_visual(VisualConfig::default());
        assert_eq!(*seen.borrow(), [requested, VisualConfig::default()]);
    }

    struct NoLayout;
    impl LayoutHost for NoLayout {
        fn measure(&mut self, _: &MeasureInput, _: &dyn romacs_layout_input::Columns) -> Result<Measured, String> { Err("none".into()) }
        fn lay_out(&mut self, _: &FrameSnapshot, _: &dyn romacs_layout_input::Columns) -> Result<Vec<WindowEnd>, String> { Err("none".into()) }
        fn query(&mut self, _: &dyn romacs_layout_input::TextView, _: &romacs_layout_input::WindowCtx<'_>, _: &dyn romacs_layout_input::Columns, _: romacs_layout_input::Query) -> Result<romacs_layout_input::Reply, String> { Err("none".into()) }
    }

    struct NoKeys;
    impl HostInput for NoKeys {
        fn input_pending(&mut self) -> bool { false }
        fn redisplay(&mut self, _: crate::HostFrame) -> Result<Vec<crate::WindowEnd>, String> { Ok(vec![]) }
        fn next_event(&mut self, _: Option<std::time::Duration>) -> Result<crate::HostEvent, String> { Err("none".into()) }
    }

    fn entries() -> usize {
        UIS.with(|uis| uis.borrow().len())
    }

    #[test]
    fn a_host_attaches_on_its_thread_and_detaching_the_last_drops_the_entry() {
        let mut vm = Vm::new();
        let before = entries();
        assert!(vm.ui.detached());
        vm.set_layout_host(Some(Box::new(NoLayout)));
        assert!(vm.ui.has_layout() && !vm.ui.detached());
        assert_eq!(entries(), before + 1);
        vm.set_session_host(Some(Box::new(|_| -> std::convert::Infallible { unreachable!("not ended") })));
        vm.set_layout_host(None);
        assert!(!vm.ui.has_layout() && !vm.ui.detached(), "the session host keeps the entry");
        vm.set_session_host(None);
        assert!(vm.ui.detached(), "the last detach removes the key");
        assert_eq!(entries(), before);
    }

    #[test]
    fn two_vms_on_one_thread_keep_their_own_hosts() {
        let (mut a, mut b, c) = (Vm::new(), Vm::new(), Vm::new());
        a.set_layout_host(Some(Box::new(NoLayout)));
        b.set_layout_host(Some(Box::new(NoLayout)));
        b.set_layout_host(None);
        assert!(a.ui.has_layout(), "B's detach leaves A's host");
        assert!(!b.ui.has_layout() && b.ui.detached());
        assert!(!c.ui.has_layout() && c.ui.detached());
    }

    #[test]
    fn a_keyboard_is_a_host_of_the_ui() {
        let (mut a, mut b) = (Vm::new(), Vm::new());
        a.set_host_input(Some(Box::new(NoKeys)));
        assert!(a.ui.has_keyboard() && !a.ui.detached());
        assert_eq!(a.ui.with_input(super::super::host_input::HostInput::input_pending), Some(false));
        assert!(!b.ui.has_keyboard() && b.ui.with_input(super::super::host_input::HostInput::input_pending).is_none(), "B has no keyboard of A's");
        a.set_layout_host(Some(Box::new(NoLayout)));
        a.set_host_input(None);
        assert!(!a.ui.has_keyboard() && !a.ui.detached(), "the layout host keeps the entry");
        a.set_layout_host(None);
        assert!(a.ui.detached(), "the last detach removes the key");
        b.set_host_input(None);
    }

    #[test]
    fn a_host_callback_can_attach_and_detach_a_second_vm() {
        let (mut owner, mut peer) = (Vm::new(), Vm::new());
        owner.set_host_input(Some(Box::new(NoKeys)));
        let before = entries();
        let result = owner.ui.with_input(|_| {
            peer.set_layout_host(Some(Box::new(NoLayout)));
            assert_eq!(entries(), before + 1);
            peer.set_layout_host(None);
        });
        assert_eq!(result, Some(()));
        assert_eq!(entries(), before);
        assert!(owner.ui.has_keyboard());
    }

    #[test]
    fn dropping_a_vm_drops_its_entry() {
        let before = entries();
        let mut vm = Vm::new();
        vm.set_layout_host(Some(Box::new(NoLayout)));
        assert_eq!(entries(), before + 1);
        drop(vm);
        assert_eq!(entries(), before);
    }

    #[test]
    fn a_host_taken_out_and_put_back_keeps_the_key() {
        let mut vm = Vm::new();
        vm.set_layout_host(Some(Box::new(NoLayout)));
        let host = vm.ui.with(|ui| ui.layout_host.take()).flatten();
        assert!(host.is_some() && !vm.ui.detached(), "a loan is no detach");
        vm.ui.with(|ui| ui.layout_host = host);
        assert!(vm.ui.has_layout());
    }

    #[test]
    fn a_vm_with_a_ui_is_not_at_rest() {
        let mut vm = Vm::new();
        vm.set_layout_host(Some(Box::new(NoLayout)));
        assert!(vm.world_quiescent().is_err_and(|why| why.contains("ui_key")));
        vm.set_layout_host(None);
        assert!(vm.world_quiescent().err().is_none_or(|why| !why.contains("ui_key")));
    }
}
