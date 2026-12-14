//! The launch screen: from the window's first moment until the session's
//! first frame, the Romacs logo (`romacs_logo`) as the *Romacs* landing draws
//! it, what startup is doing, and a bar of how far it got.  The host paints
//! it on a thread of its own before any VM can.  Its light sweeps at 25
//! frames a second where the display animates
//! (`presentation::display_animates`); elsewhere (every headless harness) the
//! screen is painted again only when its words or its bar change.
//!
//! Progress is reported, never guessed.  Every startup phase
//! (`startup::mark_phase`) and every step Lisp reports
//! (`romacs-startup-progress`: the init's loads, the agents a server
//! restores, a restart's buffers) is an event.  The bar is paced by the
//! last launch's events, which `launch-profile.json` in the user's Romacs
//! state directory keeps.  The bar sits between the times the last launch
//! reached the newest event seen and the one after it, and moves with the
//! clock in between.  It never passes an event before that event happens,
//! and an event the last launch did not have holds it still.  Nothing is
//! hidden or refused: the screen only shows what startup says it does.
mod screen;

use romacs_display_protocol::px;
use romacs_display_runtime::paint_host::{INITIAL_FRAME, PaintSender};
use romacs_layout_input::Face;
use screen::{Shown, snapshot};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// What a first launch says while it builds its world.
pub const FIRST_START: &str = "Preparing Romacs (first start)...";

/// The screen's frame interval.
const PERIOD: Duration = Duration::from_millis(40);
/// How often a screen that does not animate looks for news.
const STILL_PERIOD: Duration = Duration::from_millis(100);
/// The bar's end until the session's first frame takes over.
const CAP: f64 = 0.97;
/// With no launch measured yet, the seconds at which the bar is half full:
/// it then nears its end and never reaches it.
const FIRST_GUESS: f64 = 4.0;
/// The bar's width at most, in columns.
const BAR: u32 = 48;

fn filled_cells(filled: f64, width: u32) -> usize {
    px::extent64((filled.clamp(0.0, 1.0) * f64::from(width)).round()) as usize
}

/// The words over the bar once startup failed.
const FAILED: &str = "Startup failed";
/// The rows a failed startup's error shows at most.
const ERROR_ROWS: usize = 8;
/// A failed step's colour.
const FAILED_COLOUR: u32 = 0x00ff_5f59;
/// The stage of the step a failed startup was at.
const FAILED_STAGE: &str = "failed";

/// One launch's events in order: each key (a stage, `#N` after it when it
/// came N times) and its time in seconds since the screen began.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Profile {
    pub events: Vec<(String, f64)>,
}

impl Profile {
    fn read(path: &std::path::Path) -> Self {
        let parsed = std::fs::read_to_string(path).ok().and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok());
        let events = parsed.as_ref().and_then(|value| value.get("events")).and_then(serde_json::Value::as_array)
            .map(|events| events.iter().filter_map(|event| Some((event.get(0)?.as_str()?.to_owned(), event.get(1)?.as_f64()?))).collect())
            .unwrap_or_default();
        Self { events }
    }

    fn write(&self, path: &std::path::Path) -> std::io::Result<()> {
        let json = serde_json::json!({"events": self.events.iter().map(|(key, at)| serde_json::json!([key, (at * 1000.0).round() / 1000.0])).collect::<Vec<_>>()});
        let staged = path.with_extension("json.new");
        if let Some(dir) = path.parent() { std::fs::create_dir_all(dir)?; }
        std::fs::write(&staged, json.to_string())?;
        std::fs::rename(staged, path)
    }
}

/// Where the bar is, 0 to [`CAP`], ELAPSED seconds into a launch that saw
/// SEEN, paced by EXPECTED (the last launch's events).
#[must_use]
pub fn fraction(expected: &Profile, seen: &[(String, f64)], elapsed: f64) -> f64 {
    let Some(total) = expected.events.last().map(|event| event.1.max(0.1)) else {
        return (elapsed / (elapsed + FIRST_GUESS)).min(CAP);
    };
    let reached = seen.iter().rev().find_map(|(key, _)| expected.events.iter().position(|(k, _)| k == key));
    let (low, high) = match reached {
        Some(i) => (expected.events[i].1, expected.events.get(i + 1).map_or(total, |event| event.1)),
        None => (0.0, expected.events.first().map_or(total, |event| event.1)),
    };
    (elapsed.clamp(low, high.max(low)) / total).min(CAP)
}

/// A step that counts how far it is (`romacs-progress-functions`: a
/// restore's buffers, the agent sessions), as it last said.
#[derive(Clone, Debug, PartialEq)]
struct Step {
    stage: String,
    label: String,
    /// Done of how many.
    count: Option<(u64, u64)>,
    failed: bool,
}

/// What startup reported so far, while the screen shows.
struct Report {
    began: Instant,
    expected: Profile,
    seen: Vec<(String, f64)>,
    counts: HashMap<String, u32>,
    label: String,
    /// The steps that count, in the order they first spoke.
    steps: Vec<Step>,
    /// When startup failed, in seconds since the screen began, and why.
    failed: Option<(f64, String)>,
}

static REPORT: Mutex<Option<Report>> = Mutex::new(None);

fn report() -> std::sync::MutexGuard<'static, Option<Report>> {
    REPORT.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Report {
    fn new(expected: Profile) -> Self {
        Self { began: Instant::now(), expected, seen: vec![], counts: HashMap::new(), label: "Opening the world".to_owned(), steps: vec![], failed: None }
    }

    /// STAGE reached, now at LABEL (empty: the words stay); a step that
    /// counts or failed (COUNT, FAILED) says LABEL on its own line.
    fn step(&mut self, stage: &str, label: &str, count: Option<(u64, u64)>, failed: bool) {
        let n = self.counts.entry(stage.to_owned()).or_insert(0);
        *n += 1;
        let key = if *n == 1 { stage.to_owned() } else { format!("{stage}#{n}") };
        self.seen.push((key, self.began.elapsed().as_secs_f64()));
        let own_line = count.is_some() || failed;
        if !label.is_empty() && !own_line { label.clone_into(&mut self.label); }
        if own_line {
            let line = Step { stage: stage.to_owned(), label: if label.is_empty() { stage.to_owned() } else { label.to_owned() }, count, failed };
            match self.steps.iter_mut().find(|s| s.stage == stage) {
                Some(known) => *known = line,
                None => self.steps.push(line),
            }
        }
    }

    /// Startup failed with ERROR: the step it was at fails, and the bar
    /// stops where it was.
    /// Startup failed with ERROR: the step it was at fails, FIRST (the
    /// first error of Romacs's Lisp startup went on past, often its cause)
    /// shows above ERROR, and the bar stops where it was.
    fn fail(&mut self, error: &str, first: Option<&str>) {
        let at = std::mem::replace(&mut self.label, FAILED.to_owned());
        self.step(FAILED_STAGE, &at, None, true);
        let shown = if let Some(first) = first.filter(|first| *first != error) {
            format!("{first}\n\nThen: {error}")
        } else {
            error.to_owned()
        };
        self.failed = Some((self.began.elapsed().as_secs_f64(), shown));
    }

    /// What the screen says now.
    fn now(&self) -> Now {
        let elapsed = self.failed.as_ref().map_or_else(|| self.began.elapsed().as_secs_f64(), |(at, _)| *at);
        Now { label: self.label.clone(), filled: fraction(&self.expected, &self.seen, elapsed), steps: self.steps.clone(),
              error: self.failed.as_ref().map(|(_, error)| error.clone()) }
    }
}

/// Startup reached STAGE, now at LABEL (empty: the words stay).  Nothing
/// once the screen has gone, or when none shows.
pub fn step(stage: &str, label: &str) { let _ = step_counted(stage, label, None, false); }

/// [`step`], for a step that counts (COUNT: done of how many) or FAILED:
/// whether a screen showed it.
#[must_use]
pub fn step_counted(stage: &str, label: &str, count: Option<(u64, u64)>, failed: bool) -> bool {
    report().as_mut().map(|report| report.step(stage, label, count, failed)).is_some()
}

/// Startup failed with ERROR: the screen shows the step it was at failed,
/// ERROR under it with FIRST above it (the first error of Romacs's Lisp
/// startup went on past), and its bar stopped.  Nothing when no screen
/// shows.
pub fn fail(error: &str, first: Option<&str>) {
    if let Some(report) = report().as_mut() { report.fail(error, first); }
}

/// What a finished startup phase (`startup::mark_phase`) leads to next,
/// in the user's words; None keeps the words.
fn after(phase: &str) -> Option<&'static str> {
    Some(match phase {
        "world-open" => "Restoring the world",
        "world-restored" | "world-none" => "Starting Lisp",
        "session-lisp" => "Loading your init",
        "user-init" => "Finishing startup",
        "finish-loadup" => "Starting the session",
        "server" => "Drawing",
        _ => return None,
    })
}

/// Startup phase PHASE ended: an event, with what comes next.
pub fn phase(phase: &str) {
    if let Some(report) = report().as_mut() { report.phase(phase); }
}

impl Report {
    fn phase(&mut self, phase: &str) { self.step(phase, after(phase).unwrap_or(""), None, false); }
}

/// What the screen says at one moment.
#[derive(Clone, Debug, Default, PartialEq)]
struct Now {
    label: String,
    /// The bar, 0 to 1.
    filled: f64,
    steps: Vec<Step>,
    /// Why startup failed, once it did.
    error: Option<String>,
}

impl Now {
    /// Whether NEXT shows what this does: the same words and steps, the
    /// bar at the same cell.
    fn looks_like(&self, next: &Self) -> bool {
        self.label == next.label && self.steps == next.steps && self.error == next.error && filled_cells(self.filled, BAR) == filled_cells(next.filled, BAR)
    }
}

/// The words, the bar, the counting steps and a failure's error now.
fn view() -> Option<Now> {
    report().as_ref().map(Report::now)
}

/// The user's Romacs state directory's profile of launches.
pub fn profile_path() -> Option<PathBuf> {
    std::env::var_os("XDG_STATE_HOME").map(PathBuf::from).filter(|path| path.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state")))
        .map(|state| state.join("romacs/launch-profile.json"))
}

/// Interruptible stop signal shared between [`Loading`] and the painter thread,
/// so [`Loading::finish`] wakes the painter immediately instead of blocking up
/// to [`STILL_PERIOD`] in `thread::sleep`.
#[derive(Clone, Default)]
struct Stop(Arc<(Mutex<bool>, Condvar)>);

impl Stop {
    fn is_stopped(&self) -> bool {
        *self.0.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn signal(&self) {
        *self.0.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = true;
        self.0.1.notify_all();
    }

    fn wait_timeout(&self, duration: Duration) -> bool {
        let guard = self.0.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if *guard || duration.is_zero() {
            return *guard;
        }
        let (guard, _) = self.0.1.wait_timeout_while(guard, duration, |stopped| !*stopped)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard
    }
}

/// The screen: [`Loading::finish`] hands its window to the session;
/// dropped unfinished (startup failed first) it stops, and keeps no pace.
pub struct Loading {
    stop: Stop,
    thread: Option<std::thread::JoinHandle<u64>>,
    profile: Option<PathBuf>,
    /// Whether the first frame painted, once asked: the painter's answer.
    first: std::sync::mpsc::Receiver<bool>,
    painted: std::cell::OnceCell<bool>,
    /// The presentation after every one the painter may have submitted:
    /// where the session starts should the painter panic.
    next: Arc<std::sync::atomic::AtomicU64>,
}

impl Loading {
    /// Whether the screen's first frame painted, waiting for it to be.
    pub fn shown(&self) -> bool {
        *self.painted.get_or_init(|| self.first.recv().unwrap_or(false))
    }

    /// End the screen; the presentation the session's own frames start
    /// at, after every one this screen may have submitted.  This launch's
    /// events become the next one's pace.
    pub fn finish(mut self) -> u64 {
        self.stop.signal();
        let joined = self.thread.take().map(std::thread::JoinHandle::join);
        // After the join the painter's answer is in, or it never will be.
        let shown = self.shown();
        let presentation = match joined {
            None => 1,
            Some(Ok(presentation)) => presentation,
            Some(Err(_)) => {
                eprintln!("romacs: the launch screen's painter panicked");
                if !shown { frame_event(Some("loading painter stopped")); }
                report().take();
                self.next.load(std::sync::atomic::Ordering::SeqCst)
            }
        };
        if let Some(report) = report().take() && shown && let Some(path) = self.profile.take() {
            let mut events = report.seen;
            events.push(("first-frame".to_owned(), report.began.elapsed().as_secs_f64()));
            // Beside the first frame, not before it.
            std::thread::spawn(move || {
                if let Err(error) = (Profile { events }).write(&path) {
                    eprintln!("romacs: launch profile {}: {error}", path.display());
                }
            });
        }
        presentation
    }
}

impl Drop for Loading {
    /// Unfinished: the painter stops and lets the window go, and what was
    /// reported is dropped.  After `finish`, nothing is left to do.
    fn drop(&mut self) {
        self.stop.signal();
        if let Some(thread) = self.thread.take() { let _ = thread.join(); }
        report().take();
    }
}

/// The screen's face: the bare VM's default face in FAMILY at SIZE pixels
/// (white on black, normal weight/slant/width, no decorations), constructed
/// directly without building a throwaway `Vm` before the world is adopted.
fn screen_face(family: String, size: f32) -> Face {
    Face {
        foreground: [0xff, 0xff, 0xff],
        background: [0x00, 0x00, 0x00],
        family,
        pixel_size: size,
        weight: 400,
        italic: false,
        width: 5,
        decor: romacs_layout_input::Decor::default(),
    }
}

/// `romacs-world`'s `loading-frame`: the first frame painted, or ERROR.
fn frame_event(error: Option<&str>) {
    romacs_vm::host::event_line("romacs-world", &serde_json::json!({"event": "loading-frame", "painted": error.is_none(), "error": error}));
}

/// Say whether the screen's first frame PAINTED: on stderr (`romacs-world`'s
/// `loading-frame`) and to the session through TX ([`Loading::shown`]).
/// One that failed takes the screen's report with it.
fn first_frame(painted: &Result<(), String>, tx: &std::sync::mpsc::Sender<bool>) {
    frame_event(painted.as_ref().err().map(String::as_str));
    let _ = tx.send(painted.is_ok());
    if painted.is_err() { report().take(); }
}

struct Painter<'a> {
    sender: &'a PaintSender,
    face: &'a Face,
    engine: Option<romacs_layout::LayoutEngine>,
    // Braille can be taller than a face's cell. Retain the logo scale that
    // left room for the words and bar at each window size.
    scales: HashMap<(u32, u32), f64>,
}

impl Painter<'_> {
    fn paint(&mut self, presentation: u64, size: (u32, u32), t: f64, now: &Now) -> Result<(), String> {
        let engine = match &mut self.engine {
            Some(engine) => engine,
            None => self.engine.insert(crate::bundled_fonts::layout_engine()?),
        };
        let cell = engine.frame_metrics(self.face)?;
        let scale = self.scales.entry(size).or_insert(1.0);
        let mut tries = 0;
        loop {
            let shown = Shown {
                t, scale: *scale, label: &now.label, filled: now.filled, steps: &now.steps,
                error: now.error.as_deref(),
            };
            let screen = std::rc::Rc::new(snapshot(self.face, size, cell, &shown));
            let length = screen.windows[0].snapshot.text.utf8.len();
            let (frame, ends) = engine.layout_frame(&screen, presentation, None)?;
            tries += 1;
            if tries > 5 || ends.first().is_none_or(|end| end.visible_end > length) { return self.sender.submit(frame); }
            *scale *= 0.88;
        }
    }

    fn run(&mut self, initial: (u32, u32), stopped: &Stop, submitted: &std::sync::atomic::AtomicU64,
           first_tx: &std::sync::mpsc::Sender<bool>) -> u64 {
        let sender = self.sender;
        // The window's size as the compositor made it, once it says.
        let size = || sender.window_size(INITIAL_FRAME).unwrap_or(initial);
        let (mut t, mut presentation, mut shown) = (0.0, 1, size());
        let mut now = view().unwrap_or_default();
        let painted = self.paint(presentation, shown, t, &now);
        first_frame(&painted, first_tx);
        // A first frame that failed may still have been submitted.
        if painted.is_err() { return presentation + 1; }
        let mut last = Instant::now();
        while !stopped.is_stopped() {
            let animates = crate::presentation::display_animates(sender);
            if stopped.wait_timeout(if animates == Some(true) { PERIOD } else { STILL_PERIOD }.saturating_sub(last.elapsed())) { break; }
            // The adapter is chosen as the first frame paints.
            if animates.is_none() { last = Instant::now(); continue; }
            let dt = last.elapsed().min(Duration::from_millis(80)).as_secs_f64();
            last = Instant::now();
            let (next, size_now) = (view().unwrap_or_default(), size());
            if animates == Some(true) {
                t += dt;
            } else if now.looks_like(&next) && size_now == shown {
                continue;
            }
            (now, shown) = (next, size_now);
            // Counted before it is painted: a frame submitted and not
            // rendered in time still holds its presentation.
            presentation += 1;
            submitted.store(presentation + 1, std::sync::atomic::Ordering::SeqCst);
            if self.paint(presentation, shown, t, &now).is_err() { break; }
            // Paced by the renderer: the next frame waits for this one, a
            // slow one only slows the motion. In slices, so a stop (the
            // session's first frame) ends the wait at once rather than
            // after a frame's second.
            let end = Instant::now() + Duration::from_secs(1);
            while !stopped.is_stopped()
                && sender.wait_for_render(INITIAL_FRAME, presentation, Duration::from_millis(20)).is_err()
                && Instant::now() < end {}
        }
        presentation + 1
    }
}

/// Show the screen as presentation 1, before any VM can, laid out by an
/// engine of its own on a thread of its own in FAMILY at SIZE pixels
/// (`screen_face`), once the bundled fonts are registered; it keeps
/// reporting until [`Loading::finish`].  The caller goes on meanwhile; the
/// painter says whether the first frame painted (`romacs-world`'s
/// `loading-frame`, [`Loading::shown`]).  Painted means submitted: the
/// first frame never waits for the GPU to start.
/// PROFILE paces the bar, and this launch's events are written there when
/// it ends.
///
/// # Errors
/// Returns an error if the loading thread cannot start. A failure painting its
/// first frame is reported separately through [`Loading::shown`].
pub fn start(sender: Arc<PaintSender>, width: u32, height: u32, (family, size): (String, f32), profile: Option<PathBuf>) -> Result<Loading, String> {
    let face = screen_face(family, size);
    let expected = profile.as_deref().map(Profile::read).unwrap_or_default();
    *report() = Some(Report::new(expected));
    let stop = Stop::default();
    let stopped = stop.clone();
    let next = Arc::new(std::sync::atomic::AtomicU64::new(2));
    let submitted = next.clone();
    let (first_tx, first) = std::sync::mpsc::channel();
    let thread = std::thread::Builder::new().name("romacs-loading".into()).spawn(move || {
        Painter { sender: &sender, face: &face, engine: None, scales: HashMap::new() }
            .run((width, height), &stopped, &submitted, &first_tx)
    }).map_err(|e| e.to_string())?;
    Ok(Loading { stop, thread: Some(thread), profile, first, painted: std::cell::OnceCell::new(), next })
}

#[cfg(test)]
mod tests;
