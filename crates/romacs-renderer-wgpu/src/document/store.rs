//! The render thread's document views: per surface, the view (a column of
//! pages, its scroll, zoom, marks, selection), the page pictures asked of
//! the document engine and those the GPU holds. Requests come from Lisp,
//! wheel and pointer input from the render thread; pictures and answers come
//! back from engine threads through one channel. Each tick takes what came,
//! moves the scroll animation, and redraws what changed through
//! [`DocumentGpuHost`]. Nothing here waits.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use romacs_display_protocol::px;
use romacs_display_protocol::document::{DocumentChange, DocumentEvent, DocumentFit, DocumentMark, DocumentPlace, PageRect};

use super::layout::{self, Column};
use super::{DocumentDraw, DocumentGpuHost, PageKey, PlacedPage, Tint};

/// How long a scroll takes to settle (its time constant).
const SCROLL_EASE: Duration = Duration::from_millis(55);
/// Logical pixels a line of scrolling moves.
const LINE: f32 = 40.0;
/// Page pictures a surface keeps beyond those it shows.
const KEPT_PICTURES: usize = 16;
/// Maximum width and height of a page texture, in device pixels.
pub const MAX_PICTURE: u32 = 8192;
/// A press that moves less than this (logical pixels) is a click.
const CLICK_SLOP: f32 = 4.0;
const SELECTION: [f32; 4] = [0.35, 0.55, 1.0, 0.35];

/// A page picture made by the engine: opaque RGBA8 rows.
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// A render asked of the engine, which can be called off.
pub trait Pending: Send {
    fn cancel(&self);
}

/// One open document as the engine serves it. Calls that answer run on
/// engine threads; `link_at` and `select` may wait, and are made off the
/// render thread.
pub trait PageSource: Send + Sync {
    fn render(&self, key: PageKey, ahead: bool, done: Box<dyn FnOnce(Result<Picture, String>) + Send>) -> Box<dyn Pending>;
    fn link_at(&self, page: u32, x: f32, y: f32) -> Option<DocumentEvent>;
    /// Extract the selected text and highlight rectangles between `from` and `to`.
    ///
    /// # Errors
    /// Returns an error if the document engine fails to read the page.
    fn select(&self, page: u32, from: (f32, f32), to: (f32, f32)) -> Result<(String, Vec<PageRect>), String>;
    /// Every page's size in points, which reads every page.
    ///
    /// # Errors
    /// Returns an error if the document engine fails to read a page.
    fn page_sizes(&self) -> Result<Vec<(f32, f32)>, String>;
}

/// A document just opened: its source, its page count, and page 1's size
/// in points, at which every page is laid out until their own sizes come.
pub struct Opening {
    pub source: Arc<dyn PageSource>,
    pub pages: u32,
    pub first_page: (f32, f32),
}

/// What an open yields: the document; or why it failed, and whether a
/// password would open it.
pub type Opened = Result<Opening, (String, bool)>;

/// What comes back from engine threads.
pub enum Message {
    Opened(u32, Opened),
    Sizes(u32, Result<Vec<(f32, f32)>, String>),
    Picture(u32, PageKey, Result<Picture, String>),
    Event(u32, DocumentEvent),
}

/// Where a view's page sizes come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sizes {
    /// Every page laid out at page 1's size; asked for once a page is shown.
    Estimated,
    /// Asked for, not yet come: the loop keeps looking.
    Asked,
    /// The pages' own sizes laid out, or the estimate kept when they failed.
    Settled,
}

/// A press on a page, and where the pointer is now (column logical pixels).
#[derive(Debug, Clone, Copy)]
struct Drag {
    from: (f32, f32),
    to: (f32, f32),
}

#[expect(clippy::struct_excessive_bools, reason = "independent view state flags")]
struct Doc {
    source: Option<Arc<dyn PageSource>>,
    sizes: Vec<(f32, f32)>,
    sizes_from: Sizes,
    logical: (u32, u32),
    fit: DocumentFit,
    column: Column,
    top: f32,
    target: f32,
    invert: bool,
    background: [f32; 3],
    marks: Vec<DocumentMark>,
    selection: Option<(u32, Vec<PageRect>)>,
    drag: Option<Drag>,
    asked: HashMap<PageKey, Box<dyn Pending>>,
    held: Vec<PageKey>,
    /// Where Lisp last sent the view while the pages' own sizes are not
    /// laid out: gone to again once they are. Scrolling drops it.
    goal: Option<(u32, Option<f32>, bool)>,
    told: Option<DocumentPlace>,
    sized: bool,
    dirty: bool,
    failed: bool,
    moving: bool,
}

/// Every document view of the render thread.
pub struct DocumentStore {
    docs: HashMap<u32, Doc>,
    events: Vec<(u32, DocumentEvent)>,
    sender: Sender<Message>,
    receiver: Receiver<Message>,
    scale: f32,
    last_tick: Option<Instant>,
    /// Answers asked of engine threads and not yet taken.
    answers: Arc<std::sync::atomic::AtomicUsize>,
}

impl Default for DocumentStore {
    fn default() -> Self {
        let (sender, receiver) = channel();
        Self { docs: HashMap::new(), events: Vec::new(), sender, receiver, scale: 1.0, last_tick: None, answers: Arc::default() }
    }
}

/// What a tick did: whether a surface was redrawn, and whether a scroll is
/// still moving (the loop draws again next frame).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Ticked {
    pub redrawn: bool,
    pub moving: bool,
}

impl Doc {
    fn new(logical: (u32, u32)) -> Self {
        Self {
            source: None, sizes: Vec::new(), sizes_from: Sizes::Estimated, logical, fit: DocumentFit::Width, column: layout::column(&[], 1.0, px::of(logical.0)),
            top: 0.0, target: 0.0, invert: false, background: [0.5, 0.5, 0.5], marks: Vec::new(), selection: None,
            drag: None, asked: HashMap::new(), held: Vec::new(), goal: None, told: None, sized: false, dirty: true, failed: false, moving: false,
        }
    }

    fn surface(&self) -> (f32, f32) {
        (px::of(self.logical.0), px::of(self.logical.1))
    }

    /// Lay the pages out again at the fit, keeping the place at the top
    /// where it was and a scroll under way going on. A drag, measured in
    /// the old layout, ends.
    fn relayout(&mut self) {
        let anchor = self.column.anchor(self.top);
        let ahead = self.target - self.top;
        let scale = layout::fit_scale(self.fit, &self.sizes, self.surface());
        self.column = layout::column(&self.sizes, scale, self.surface().0);
        if let Some(anchor) = anchor {
            self.jump(self.column.height_at(anchor));
            self.target = (self.top + ahead).clamp(0.0, self.column.most(self.surface().1));
        }
        self.drag = None;
        self.dirty = true;
    }

    fn jump(&mut self, top: f32) {
        self.top = top.clamp(0.0, self.column.most(self.surface().1));
        self.target = self.top;
        self.dirty = true;
    }

    fn scroll_by(&mut self, pixels: f32) {
        self.goal = None;
        self.target = (self.target + pixels).clamp(0.0, self.column.most(self.surface().1));
    }

    fn goto(&mut self, page: u32, y: Option<f32>, center: bool) {
        if self.sizes_from != Sizes::Settled {
            self.goal = Some((page, y, center));
        }
        if self.sizes.is_empty() {
            return;
        }
        let i = (page.max(1) as usize - 1).min(self.sizes.len() - 1);
        let at = self.column.height_of(i, y.unwrap_or(0.0));
        let at = if center { at - self.surface().1 / 3.0 } else if y.is_none() { at - layout::GAP } else { at };
        self.jump(at);
    }

    fn ask_sizes(&mut self, id: u32, sender: &Sender<Message>) {
        if self.sizes_from != Sizes::Estimated {
            return;
        }
        let Some(source) = self.source.clone() else { return };
        self.sizes_from = Sizes::Asked;
        let sender = sender.clone();
        std::thread::spawn(move || {
            let _ = sender.send(Message::Sizes(id, source.page_sizes()));
        });
    }

    fn place(&self) -> Option<DocumentPlace> {
        let (i, _) = self.column.page_at(self.top + self.surface().1 / 3.0)?;
        let top = ((self.top - self.column.tops[i]) / self.column.scale).max(0.0);
        Some(DocumentPlace { page: u32::try_from(i).unwrap_or(u32::MAX - 1) + 1, top, scale: self.column.scale })
    }
}

impl DocumentStore {
    /// A sender for engine threads, and a store to receive through it.
    #[must_use]
    pub fn sender(&self) -> Sender<Message> {
        self.sender.clone()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.docs.is_empty()
    }

    #[must_use]
    pub fn contains(&self, id: u32) -> bool {
        self.docs.contains_key(&id)
    }

    /// Whether the loop must come back soon: a scroll moving, or a view
    /// waiting on the engine (an open, pages, an answer).
    #[must_use]
    pub fn busy(&self) -> bool {
        self.answers.load(std::sync::atomic::Ordering::Relaxed) > 0
            || self.docs.values().any(|doc| {
                doc.moving || !doc.asked.is_empty() || doc.sizes_from == Sizes::Asked || (doc.source.is_none() && !doc.failed)
            })
    }

    pub fn take_events(&mut self) -> Vec<(u32, DocumentEvent)> {
        std::mem::take(&mut self.events)
    }

    /// A new view `id`, `logical` pixels, whose document is opening: its
    /// opener sends [`Message::Opened`].
    pub fn create(&mut self, id: u32, logical: (u32, u32)) {
        self.docs.insert(id, Doc::new(logical));
    }

    /// The device pixels per logical one the surfaces are shown at.
    pub fn set_scale(&mut self, scale: f32) {
        if scale > 0.0 && (scale - self.scale).abs() > f32::EPSILON {
            self.scale = scale;
            for doc in self.docs.values_mut() {
                doc.sized = false;
                doc.dirty = true;
            }
        }
    }

    pub fn update(&mut self, id: u32, change: DocumentChange) {
        let Some(doc) = self.docs.get_mut(&id) else { return };
        match change {
            DocumentChange::Scroll { lines, pages } => doc.scroll_by(lines * LINE + pages * (doc.surface().1 - 2.0 * LINE)),
            DocumentChange::Goto { page, y, center } => doc.goto(page, y, center),
            DocumentChange::Fit(fit) => { doc.fit = fit; doc.relayout(); }
            DocumentChange::Zoom(factor) => { doc.fit = DocumentFit::Scale(doc.column.scale * factor); doc.relayout(); }
            DocumentChange::Invert(invert) => { doc.invert = invert; doc.dirty = true; }
            DocumentChange::Marks(marks) => { doc.marks = marks; doc.dirty = true; }
            DocumentChange::Resize { width, height } => {
                doc.logical = (width.max(1), height.max(1));
                doc.sized = false;
                doc.relayout();
            }
            DocumentChange::Background(color) => { doc.background = color; doc.dirty = true; }
            DocumentChange::Unselect => { doc.selection = None; doc.drag = None; doc.dirty = true; }
        }
    }

    pub fn free(&mut self, id: u32, host: Option<&mut dyn DocumentGpuHost>) {
        if let Some(doc) = self.docs.remove(&id) {
            doc.asked.values().for_each(|pending| pending.cancel());
        }
        if let Some(host) = host {
            host.document_free(id);
        }
    }

    /// Scroll view `id` by `pixels` logical pixels at once (a wheel or a
    /// touchpad, which move as fast as the hand).
    pub fn wheel(&mut self, id: u32, pixels: f32) {
        if let Some(doc) = self.docs.get_mut(&id) {
            doc.scroll_by(pixels);
            doc.top = doc.target;
            doc.dirty = true;
        }
    }

    /// The left button went down at (U, V) of view `id` (0..1 across it).
    pub fn press(&mut self, id: u32, (u, v): (f32, f32)) {
        if let Some(doc) = self.docs.get_mut(&id) {
            let at = (u * doc.surface().0, doc.top + v * doc.surface().1);
            doc.drag = Some(Drag { from: at, to: at });
        }
    }

    /// The pointer moved to (U, V) of view `id` with the button down.
    pub fn motion(&mut self, id: u32, (u, v): (f32, f32)) -> bool {
        let Some(doc) = self.docs.get_mut(&id) else { return false };
        let to = (u * doc.surface().0, doc.top + v * doc.surface().1);
        let Some(drag) = doc.drag.as_mut() else { return false };
        drag.to = to;
        doc.dirty = true;
        true
    }

    /// The button went up: a click follows a link, a drag selects text.
    pub fn release(&mut self, id: u32) {
        let Some(doc) = self.docs.get_mut(&id) else { return };
        let (Some(drag), Some(source)) = (doc.drag.take(), doc.source.clone()) else { return };
        doc.dirty = true;
        let (Some((page, from)), Some((other, to))) = (point_on(&doc.column, drag.from), point_on(&doc.column, drag.to)) else { return };
        let to = match other.cmp(&page) {
            std::cmp::Ordering::Equal => to,
            std::cmp::Ordering::Greater => (doc.column.sizes[page].0 / doc.column.scale, doc.column.sizes[page].1 / doc.column.scale),
            std::cmp::Ordering::Less => (0.0, 0.0),
        };
        let sender = self.sender.clone();
        let answers = self.answers.clone();
        answers.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let moved = (drag.to.0 - drag.from.0).hypot(drag.to.1 - drag.from.1) >= CLICK_SLOP;
        let page = u32::try_from(page).unwrap_or(u32::MAX - 1) + 1;
        std::thread::spawn(move || {
            let event = if moved {
                source.select(page, from, to).ok().map(|(text, rects)| DocumentEvent::Selected { page, text, rects })
            } else {
                source.link_at(page, from.0, from.1)
            };
            if let Some(event) = event {
                let _ = sender.send(Message::Event(id, event));
            }
            answers.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
        });
    }

    /// Take what engine threads sent, move scrolls, and redraw what changed.
    pub fn tick(&mut self, now: Instant, host: &mut dyn DocumentGpuHost) -> Ticked {
        let elapsed = self.last_tick.map_or(Duration::ZERO, |last| now.saturating_duration_since(last));
        self.last_tick = Some(now);
        self.receive(host);
        let mut ticked = Ticked::default();
        let scale = self.scale;
        let ids: Vec<u32> = self.docs.keys().copied().collect();
        for id in ids {
            let Some(doc) = self.docs.get_mut(&id) else { continue };
            doc.moving = ease(doc, elapsed);
            ticked.moving |= doc.moving;
            if doc.dirty {
                ticked.redrawn |= redraw(id, doc, scale, &self.sender, host);
                if !ticked.moving {
                    tell_place(id, doc, &mut self.events);
                }
            }
        }
        ticked
    }

    fn receive(&mut self, host: &mut dyn DocumentGpuHost) {
        while let Ok(message) = self.receiver.try_recv() {
            match message {
                Message::Opened(id, opened) => self.opened(id, opened),
                Message::Sizes(id, sizes) => self.sized(id, sizes),
                Message::Picture(id, key, picture) => self.pictured(id, key, picture, host),
                Message::Event(id, event) => self.event(id, event),
            }
        }
    }

    fn opened(&mut self, id: u32, opened: Opened) {
        let Some(doc) = self.docs.get_mut(&id) else { return };
        match opened {
            Ok(Opening { source, pages, first_page }) => {
                doc.source = Some(source);
                doc.sizes = vec![first_page; pages as usize];
                doc.relayout();
                if let Some((page, y, center)) = doc.goal {
                    doc.goto(page, y, center);
                }
                self.events.push((id, DocumentEvent::Ready { pages }));
            }
            Err((error, password)) => {
                doc.failed = true;
                self.events.push((id, DocumentEvent::Failed { error, password }));
            }
        }
    }

    fn pictured(&mut self, id: u32, key: PageKey, picture: Result<Picture, String>, host: &mut dyn DocumentGpuHost) {
        let Some(doc) = self.docs.get_mut(&id) else { return };
        if doc.asked.remove(&key).is_none() {
            return;
        }
        match picture.and_then(|p| host.document_page_upload(id, key, p.width, p.height, &p.rgba)) {
            Ok(()) => {
                doc.held.retain(|k| *k != key);
                doc.held.push(key);
                doc.dirty = true;
            }
            Err(error) => {
                tracing::warn!("document {id} page {}: {error}", key.page);
                let index = key.page as usize - 1;
                if doc.column.visible(doc.top, doc.top + doc.surface().1).contains(&index) {
                    doc.ask_sizes(id, &self.sender);
                }
            }
        }
    }

    /// Every page's size came: lay the pages out at them, the place at the
    /// top kept, or the place Lisp last sent the view to gone to again. A
    /// page tree with fewer pages than its count claimed gives fewer sizes,
    /// and the view shows those pages.
    fn sized(&mut self, id: u32, sizes: Result<Vec<(f32, f32)>, String>) {
        let Some(doc) = self.docs.get_mut(&id) else { return };
        doc.sizes_from = Sizes::Settled;
        let goal = doc.goal.take();
        match sizes {
            Ok(sizes) if !sizes.is_empty() && sizes != doc.sizes => {
                doc.sizes = sizes;
                doc.relayout();
            }
            Ok(_) => {}
            Err(error) => return tracing::warn!("document {id} page sizes: {error}"),
        }
        if let Some((page, y, center)) = goal {
            doc.goto(page, y, center);
        }
    }

    fn event(&mut self, id: u32, event: DocumentEvent) {
        let Some(doc) = self.docs.get_mut(&id) else { return };
        if let DocumentEvent::Selected { page, rects, .. } = &event {
            doc.selection = Some((*page, rects.clone()));
            doc.dirty = true;
        }
        self.events.push((id, event));
    }
}

/// The page and point under column position AT.
fn point_on(column: &Column, at: (f32, f32)) -> Option<(usize, (f32, f32))> {
    let (i, y) = column.page_at(at.1)?;
    Some((i, ((at.0 - column.left(i)) / column.scale, y)))
}

/// Move DOC's scroll toward its target over ELAPSED: whether it still moves.
fn ease(doc: &mut Doc, elapsed: Duration) -> bool {
    let gap = doc.target - doc.top;
    if gap.abs() < 0.5 {
        if gap != 0.0 {
            doc.top = doc.target;
            doc.dirty = true;
        }
        return false;
    }
    let step = 1.0 - (-elapsed.as_secs_f32() / SCROLL_EASE.as_secs_f32()).exp();
    doc.top += gap * step.max(0.12);
    doc.dirty = true;
    true
}

fn tell_place(id: u32, doc: &mut Doc, events: &mut Vec<(u32, DocumentEvent)>) {
    if let Some(place) = doc.place() && Some(place) != doc.told {
        doc.told = Some(place);
        events.push((id, DocumentEvent::Moved(place)));
    }
}

/// The picture of page I (zero-based) DOC wants at SCALE device pixels per logical one.
fn wanted_key(doc: &Doc, i: usize, scale: f32) -> PageKey {
    let (w, h) = doc.column.sizes[i];
    let most = px::of(MAX_PICTURE) * (w / h.max(1.0)).min(1.0);
    let width = px::extent((w * scale).round().clamp(1.0, most.max(1.0)));
    PageKey { page: u32::try_from(i).unwrap_or(u32::MAX - 1) + 1, width, invert: doc.invert }
}

/// Redraw DOC's surface: its target, the pages it shows (or their nearest
/// pictures meanwhile), and ask for what is missing. Whether it drew.
fn redraw(id: u32, doc: &mut Doc, scale: f32, sender: &Sender<Message>, host: &mut dyn DocumentGpuHost) -> bool {
    doc.dirty = false;
    if !doc.sized {
        if let Err(error) = host.document_target(id, doc.logical, scale) {
            tracing::warn!("document {id}: {error}");
            return false;
        }
        doc.sized = true;
    }
    let shown = doc.column.visible(doc.top, doc.top + doc.surface().1);
    ask(id, doc, &shown, scale, sender);
    forget(id, doc, &shown, scale, host);
    let draw = drawing(doc, &shown, scale);
    let result = host.document_draw(id, &draw);
    if !draw.pages.is_empty() {
        doc.ask_sizes(id, sender);
    }
    match result {
        Ok(()) => true,
        Err(error) => {
            tracing::warn!("document {id}: {error}");
            false
        }
    }
}

/// The pages to keep ready: those shown, and the next two and one before.
fn wanted(doc: &Doc, shown: &std::ops::Range<usize>) -> std::ops::Range<usize> {
    shown.start.saturating_sub(1)..(shown.end + 2).min(doc.sizes.len())
}

fn ask(id: u32, doc: &mut Doc, shown: &std::ops::Range<usize>, scale: f32, sender: &Sender<Message>) {
    let Some(source) = doc.source.clone() else { return };
    let keys: Vec<(PageKey, bool)> = wanted(doc, shown).map(|i| (wanted_key(doc, i, scale), !shown.contains(&i))).collect();
    doc.asked.retain(|key, pending| {
        let keep = keys.iter().any(|(k, _)| k == key);
        if !keep { pending.cancel(); }
        keep
    });
    for (key, ahead) in keys {
        if doc.held.contains(&key) || doc.asked.contains_key(&key) {
            continue;
        }
        let sender = sender.clone();
        let pending = source.render(key, ahead, Box::new(move |picture| {
            let _ = sender.send(Message::Picture(id, key, picture));
        }));
        doc.asked.insert(key, pending);
    }
}

/// Drop the pictures past the limit, those of pages farthest from view first.
fn forget(id: u32, doc: &mut Doc, shown: &std::ops::Range<usize>, scale: f32, host: &mut dyn DocumentGpuHost) {
    let near = wanted(doc, shown);
    let current: Vec<PageKey> = near.clone().map(|i| wanted_key(doc, i, scale)).collect();
    let distance = |key: &PageKey| {
        let i = key.page as usize - 1;
        let off = if i < near.start { near.start - i } else { i.saturating_sub(near.end) };
        off * 2 + usize::from(!current.contains(key))
    };
    while doc.held.len() > KEPT_PICTURES + near.len() {
        let Some((index, _)) = doc.held.iter().enumerate().max_by_key(|(_, key)| distance(key)) else { break };
        let key = doc.held.remove(index);
        host.document_page_drop(id, key);
    }
}

/// The best picture held of page I: the wanted one, else the nearest in width.
fn best_held(doc: &Doc, i: usize, scale: f32) -> Option<PageKey> {
    let want = wanted_key(doc, i, scale);
    doc.held.iter().copied().filter(|k| k.page == want.page && k.invert == want.invert)
        .min_by_key(|k| k.width.abs_diff(want.width))
}

fn drawing(doc: &Doc, shown: &std::ops::Range<usize>, scale: f32) -> DocumentDraw {
    let px = |r: [f32; 4]| [r[0] * scale, (r[1] - doc.top) * scale, r[2] * scale, (r[3] - doc.top) * scale];
    let mut pages = Vec::new();
    let mut tints = Vec::new();
    for i in shown.clone() {
        let (w, h) = doc.column.sizes[i];
        let (x, y) = (doc.column.left(i), doc.column.tops[i]);
        let rect = px([x, y, x + w, y + h]);
        match best_held(doc, i, scale) {
            Some(key) => pages.push(PlacedPage { key, rect }),
            None => tints.push(Tint { rect, color: if doc.invert { [0.0, 0.0, 0.0, 1.0] } else { [1.0, 1.0, 1.0, 1.0] } }),
        }
    }
    tints.extend(overlays(doc, shown).into_iter().map(|(rect, color)| Tint { rect: px(rect), color }));
    DocumentDraw { background: doc.background, pages, tints }
}

/// The marks, the selection and the drag box over the pages shown, in
/// column logical pixels.
fn overlays(doc: &Doc, shown: &std::ops::Range<usize>) -> Vec<([f32; 4], [f32; 4])> {
    let on_page = |page: u32, r: &PageRect| {
        let i = page as usize - 1;
        shown.contains(&i).then(|| {
            let (x, y, s) = (doc.column.left(i), doc.column.tops[i], doc.column.scale);
            [x + r[0] * s, y + r[1] * s, x + r[2] * s, y + r[3] * s]
        })
    };
    let mut out: Vec<_> = doc.marks.iter().filter_map(|m| on_page(m.page, &m.rect).map(|r| (r, m.color))).collect();
    if let Some((page, rects)) = &doc.selection {
        out.extend(rects.iter().filter_map(|r| on_page(*page, r)).map(|r| (r, SELECTION)));
    }
    if let Some(drag) = doc.drag {
        let (a, b) = (drag.from, drag.to);
        out.push(([a.0.min(b.0), a.1.min(b.1), a.0.max(b.0), a.1.max(b.1)], [SELECTION[0], SELECTION[1], SELECTION[2], 0.15]));
    }
    out
}

#[cfg(test)]
mod tests;
