//! Frame comparison, layout and submission for redisplay and nested prompt reads.
use super::{SCENE_DUMPS, diagnostics, latency, prompt, queue, selected_window, snapshot_dump, tracing};
use romacs_display_protocol::FrameGlyphBuffer;
use romacs_display_protocol::submission::{SubmissionReceipt, SubmittedWindow};
use romacs_display_runtime::paint_host::PaintSender;
use romacs_display_runtime::thread_comm::InputEvent;
use romacs_layout_input::FrameSnapshot;
use romacs_vm_gui::fonts::residency;
use romacs_vm::{Vm, cursor_colour, placed_animations};
use serde_json::{Value as Json, json};
use std::time::Instant;

/// What one paint shows: the windows and which of them has the cursor.
pub(super) struct Frame {
    /// Shared with the prompt host's record of what is on screen
    /// (`record_painted`).
    pub(super) snapshot: std::rc::Rc<romacs_layout_input::FrameSnapshot>,
    pub(super) selected: Option<u64>,
    /// The text animations drawn over it (`Vm::text_animations`).
    pub(super) animations: Vec<(u64, romacs_display_protocol::text_animation::TextAnimation)>,
}

/// Equal frames paint identically, so an equal one needs no repaint.
/// `buffer_version` is left out: it is the VM's conservative redraw signal,
/// which also moves when nothing shown changed (a `save-excursion` restoring
/// point), and layout never reads it.
impl PartialEq for Frame {
    fn eq(&self, other: &Self) -> bool {
        self.selected == other.selected && frames_alike(&self.snapshot, &other.snapshot)
            && self.animations == other.animations
    }
}

/// Whether frames A and B paint identically; the prompt host (prompt.rs)
/// asks it too.
pub(crate) fn frames_alike(a: &romacs_layout_input::FrameSnapshot, b: &romacs_layout_input::FrameSnapshot) -> bool {
    let windows_alike = |a: &[romacs_layout_input::PlacedWindowSnapshot], b: &[romacs_layout_input::PlacedWindowSnapshot]| a.len() == b.len()
        && a.iter().zip(b).all(|(a, b)| (a.x, a.y, a.buffer_id) == (b.x, b.y, b.buffer_id) && paints_alike(&a.snapshot, &b.snapshot));
    a.id == b.id && a.font_selection == b.font_selection
        && a.font_alternatives == b.font_alternatives && a.fontsets == b.fontsets && (a.width, a.height, a.background_alpha) == (b.width, b.height, b.background_alpha)
        && a.no_font == b.no_font
        && a.chrome == b.chrome
        // The frame's own bands: the pane headers and the tab bar.
        && a.pane_headers == b.pane_headers && a.tab_bar == b.tab_bar
        && windows_alike(&a.windows, &b.windows)
        && a.children.len() == b.children.len()
        && a.children.iter().zip(&b.children).all(|(a, b)| (a.id, a.x, a.y, a.width, a.height, a.border, a.border_color, a.background, a.background_alpha, a.radius)
            == (b.id, b.x, b.y, b.width, b.height, b.border, b.border_color, b.background, b.background_alpha, b.radius)
            && a.selection == b.selection && a.cursor_color == b.cursor_color && windows_alike(&a.windows, &b.windows))
}

fn paints_alike(a: &romacs_layout_input::WindowSnapshot, b: &romacs_layout_input::WindowSnapshot) -> bool {
    a.lays_out_like(b) && a.cursor_off == b.cursor_off
}

/// What the live loop last painted: the frame, the window ends its layout
/// reported, and the presentation that showed it.
pub(super) struct Shown {
    pub(super) frame: Frame,
    pub(super) ends: Vec<romacs_vm::WindowEnd>,
    pub(super) presentation: u64,
    /// The painted tab bar's characters: each one's left edge and width.
    pub(super) tab_bar: Vec<(f32, f32)>,
}

/// The frame to paint after a batch, or None when the paint on screen still
/// shows it: equal, and still the latest presentation. A prompt read in the
/// middle of a command presents over that paint and advances PRESENTATION,
/// so the frame after the prompt is painted even when nothing else changed.
/// A kept paint's window ends are applied again: a command can drop them
/// without changing the frame (`set-window-buffer` to the buffer shown), and
/// the same frame lays out to the same ends.
pub(super) fn changed_frame(vm: &mut Vm, shown: &Shown, next: Frame, presentation: u64, force: bool) -> Result<Option<Frame>, String> {
    if force || shown.presentation != presentation || shown.frame != next { return Ok(Some(next)); }
    vm.display_apply_layout(&shown.ends)?;
    Ok(None)
}

pub(super) fn frame(vm: &mut Vm, g1: bool, width: u32, height: u32) -> Result<Frame, String> {
    let snapshot = snapshot(vm, g1, width, height)?;
    snapshot_dump::dump(&snapshot);
    let selected = selected_window::id(vm, &snapshot)?;
    let animations = if g1 { vec![] } else { vm.text_animations()? };
    Ok(Frame { snapshot: std::rc::Rc::new(snapshot), selected, animations })
}

fn snapshot(vm: &mut Vm, g1: bool, width: u32, height: u32) -> Result<romacs_layout_input::FrameSnapshot, String> {
    if g1 {
        // Preserve G1's explicitly full-height legacy selected-window fixture.
        Ok(romacs_layout_input::FrameSnapshot { font_selection: vm.font_selection_state(),
            font_alternatives: vm.font_alternative_state()?, fontsets: vm.fontset_state(), no_font: romacs_layout_input::NoFont::default(),
            id: 1, width: 400, height: 300,
            background_alpha: 1.0, children: vec![], tab_bar: None, chrome: romacs_layout_input::FrameChrome::default(), pane_headers: None, windows: vec![romacs_layout_input::PlacedWindowSnapshot {
                buffer_id: None,
                x: 0, y: 0, snapshot: vm.display_snapshot(400, 300)?,
            }],
        })
    } else { vm.frame_snapshot(width, height) }
}

fn activate(sender: &PaintSender, presentation: u64, host: &std::cell::RefCell<prompt::Shared>) -> Result<(), String> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let wait = deadline.saturating_duration_since(std::time::Instant::now());
        match sender
            .input()
            .recv_timeout(wait)
            .map_err(|e| e.to_string())?
        {
            InputEvent::PresentationActivated {
                presentation: actual,
                ..
            } if actual == presentation => return Ok(()),
            InputEvent::WindowClose { .. } => return Err("window closed".into()),
            event => queue(host).push_back(event),
        }
    }
}
/// How a paint waits for its render before it says so.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Wait {
    /// Every live paint. The evaluator never waits for drawing.
    No,
    /// Nonselected window. Its paint has no input receipt.
    Peer,
    /// The oracle transport promises a drawn frame within 30 seconds.
    Rendered,
}

/// `--gc-between-snapshot-and-paint`: collect before PRESENTATION's paint
/// and check a rooted witness survived and moved.
fn collect_with_witness(vm: &mut Vm, presentation: u64, floor: Option<usize>) -> Result<(), String> {
    // Only this explicit root is retained. The snapshot has no heap handles.
    vm.set_collection_floor(1_000_000);
    let witness = vm.eval_source("(progn (vector 9) (copy-sequence \"g1a-gc-witness\"))")?;
    // Debug prints the tagged bits: observable, never usable as a handle.
    let bits = format!("{witness:?}");
    let witness = witness.root();
    let before = vm.heap_stats().collections;
    vm.collect_garbage();
    let after = vm.heap_stats().collections;
    vm.set_collection_floor(floor.unwrap_or(1_000_000));
    let current = witness.get(vm)?;
    let moved = format!("{current:?}") != bits;
    if after <= before || !moved || current.display()? != "\"g1a-gc-witness\"" {
        return Err("forced collector did not preserve the rooted witness".into());
    }
    crate::diagnostic_line(&json!({"diagnostic":"gc-between-snapshot-and-paint","presentation":presentation,
        "collections_before":before,"collections_after":after,"witness_moved":moved})
    );
    Ok(())
}

/// What every paint of a session shares.
#[derive(Clone, Copy)]
pub(super) struct Paints<'a> {
    pub(super) sender: &'a PaintSender,
    pub(super) images: &'a residency::Shared,
    pub(super) host: &'a std::cell::RefCell<prompt::Shared>,
    pub(super) force_gc: bool,
    pub(super) floor: Option<usize>,
}

fn hex(color: romacs_display_protocol::Color) -> String {
    let channel = romacs_display_protocol::Color::linear_component_to_srgb_u8;
    format!("#{:02x}{:02x}{:02x}", channel(color.r), channel(color.g), channel(color.b))
}

/// A root and its children share a cursor policy and one list of window ends.
struct Scene {
    root: FrameGlyphBuffer,
    children: Vec<FrameGlyphBuffer>,
    ends: Vec<romacs_vm::WindowEnd>,
}

fn layout(engine: &mut romacs_layout::LayoutEngine, snapshot: &std::rc::Rc<FrameSnapshot>,
          presentation: u64, selected: Option<u64>) -> Result<Scene, String> {
    let cursor = selected.map(|id| (id, cursor_colour(snapshot)));
    let _phase = romacs_vm::stall_sample::Phase::Layout.enter();
    let (root, mut ends) = engine.layout_frame(snapshot, presentation, cursor)?;
    let (children, child_ends) = engine.layout_children(snapshot, presentation, cursor)?;
    ends.extend(child_ends);
    Ok(Scene { root, children, ends })
}

/// The prompt transport asks for glyph positions only. The outer loop also
/// reports composition and resolved face colours.
fn scene_glyphs(root: &FrameGlyphBuffer, children: &[FrameGlyphBuffer], faces: bool) -> Option<Vec<Json>> {
    if !SCENE_DUMPS.load(std::sync::atomic::Ordering::Relaxed) { return None; }
    Some(std::iter::once(root).chain(children).flat_map(|frame| {
        let (id, origin) = (frame.frame_placement.frame().get(), frame.frame_placement.outer_in_parent());
        frame.glyphs().filter_map(move |glyph| {
            let romacs_display_protocol::FrameGlyph::Char { char, composed, row_role, face_id, x, y, clip_rect, .. } = &glyph else {
                return None;
            };
            let (x, y) = (x + origin.x(), y + origin.y());
            let role = format!("{row_role:?}");
            if faces {
                let face = &frame.faces[face_id];
                Some(json!({"char":char,"composed":composed,"role":role,"foreground":hex(face.foreground),
                    "background":hex(face.background),"x":x,"y":y,"clip":clip_rect,"frame":id}))
            } else {
                Some(json!({"char":char,"role":role,"x":x,"y":y,"clip":clip_rect,"frame":id}))
            }
        })
    }).collect())
}

fn log_cursors(vm: &Vm, frame: &FrameGlyphBuffer, snapshot: &FrameSnapshot, presentation: u64) {
    if diagnostics() { crate::diagnostic_line(&json!({"diagnostic":"cursor-publication", "presentation":presentation,
        "cursors":frame.window_cursors.iter().map(|c| json!({"window":c.window_id.get(),"x":c.x,"y":c.y,"active":c.active,"color":hex(c.color)})).collect::<Vec<_>>(),
        // Point as a buffer byte: a window publishes its text from a base byte.
        "points":snapshot.windows.iter().map(|w| json!({"id":w.snapshot.id,"point_byte":vm.published_buffer_byte(w.snapshot.id, w.snapshot.point_byte)})).collect::<Vec<_>>() })); }
}

/// Capture diagnostics before submitting the scene, while the evaluator
/// still owns the frame's glyphs. Report renderer completion only when asked.
struct Report<'a> {
    snapshot: &'a FrameSnapshot,
    presentation: u64,
    resolved_fonts: usize,
    glyphs: Option<Vec<Json>>,
    layout_ns: u128,
    diagnostics_prepare_ns: u128,
}

impl Report<'_> {
    fn finish(self, paints: Paints<'_>, wait: Wait, submit_ns: u128) -> Result<u128, String> {
        let Self { snapshot, presentation, resolved_fonts, glyphs, layout_ns, diagnostics_prepare_ns } = self;
        let Paints { sender, host, .. } = paints;
        let activation_start = Instant::now();
        if wait == Wait::Rendered { activate(sender, presentation, host)?; }
        let activation_ns = activation_start.elapsed().as_nanos();
        let wait_start = Instant::now();
        let render = || sender.wait_for_render(snapshot.id, presentation, std::time::Duration::from_secs(30));
        let diagnostic = match wait {
            Wait::No | Wait::Peer => None,
            Wait::Rendered => Some(render()?),
        };
        let wait_render_ns = wait_start.elapsed().as_nanos();
        let diagnostic_write_start = Instant::now();
        if diagnostics() { crate::diagnostic_line(&json!({"diagnostic":if diagnostic.is_some() { "paint" } else { "paint-submitted" },"presentation":presentation,
            "buffer_versions":snapshot.windows.iter().map(|w|w.snapshot.buffer_version).collect::<Vec<_>>(),"resolved_fonts":resolved_fonts,
            "unresolved_face_text_total":diagnostic.map(|sample| sample.unresolved_face_text_total)})
        ); }
        if let Some(glyphs) = glyphs { crate::diagnostic_line(&json!({"diagnostic":"submitted-scene","frame":snapshot.id, "presentation":presentation,
            "vscroll_px":snapshot.windows.first().map(|w|w.snapshot.vscroll_px),"glyphs":glyphs})
        ); }
        if tracing() {
            crate::diagnostic_line(&json!({"diagnostic":if diagnostic.is_some() { "latency-paint" } else { "latency-submit" }, "presentation":presentation, "units":"ns",
                "layout_ns":layout_ns,"diagnostics_prepare_ns":diagnostics_prepare_ns,"submit_ns":submit_ns,
                "activation_ns":activation_ns,"wait_render_ns":wait_render_ns,
                "activation_and_render_ns":activation_ns + wait_render_ns,
                "diagnostics_write_ns":diagnostic_write_start.elapsed().as_nanos(),
                "render_semantics":"renderer-successful-submit-not-compositor-present",
                "timing_scope":"activation/wait split is scheduler-dependent; diagnostics_prepare includes cursor log; key total includes diagnostic writes and layout apply"}));
        }
        Ok(diagnostic_write_start.elapsed().as_nanos())
    }
}

pub(super) fn paint(engine: &mut romacs_layout::LayoutEngine, vm: &mut Vm, paints: Paints, presentation: u64, shown: Frame, wait: Wait,
         timings: &mut Option<latency::Paint>) -> Result<Shown, String> {
    let Paints { sender, images, host, force_gc, floor } = paints;
    if force_gc { collect_with_witness(vm, presentation, floor)?; }
    let layout_start = Instant::now();
    let (snapshot, selected) = (&shown.snapshot, shown.selected);
    let Scene { root: frame, children, ends } = layout(engine, snapshot, presentation, selected)?;
    let layout_ns = layout_start.elapsed().as_nanos();
    let diagnostic_start = Instant::now();
    let resolved_fonts = frame.fonts.len();
    log_cursors(vm, &frame, snapshot, presentation);
    let glyphs = scene_glyphs(&frame, &children, true);
    let diagnostics_prepare_ns = diagnostic_start.elapsed().as_nanos();
    let tab_bar = romacs_layout::tab_bar_extents(&frame);
    let submit_start = Instant::now();
    images.borrow_mut().publish(sender, std::iter::once(&frame).chain(&children))?;
    if wait == Wait::Peer {
        sender.submit_scene(frame, children, placed_animations(&shown.animations, &ends), false)?;
    } else {
        vm.typing_submitted(&submit_scene_receipt(sender, (vm.typing_picture(snapshot).as_ref(), vm.typing_awaits_frame()), &ends, (frame, children), &shown.animations, presentation)?);
    }
    images.borrow_mut().retire_surfaces(sender)?;
    let submit_ns = submit_start.elapsed().as_nanos();
    let report = Report { snapshot, presentation, resolved_fonts, glyphs, layout_ns, diagnostics_prepare_ns };
    let diagnostics_write_ns = report.finish(paints, wait, submit_ns)?;
    let apply_start = tracing().then(Instant::now);
    vm.display_apply_layout(&ends)?;
    let layout_apply_ns = apply_start.map_or(0, |start| start.elapsed().as_nanos());
    let mode_line_start = tracing().then(Instant::now);
    for message in vm.take_display_diagnostics() {
        crate::diagnostic_line(&json!({"diagnostic":"mode-line","presentation":presentation,"message":message})
        );
    }
    if let Some(start) = mode_line_start {
        *timings = Some(latency::Paint { layout: layout_ns,
            diagnostic: diagnostics_prepare_ns + diagnostics_write_ns + start.elapsed().as_nanos(),
            submit: submit_ns, layout_apply: layout_apply_ns });
    }
    let shown = Shown { frame: shown, ends, presentation, tab_bar };
    Ok(if wait == Wait::Peer { shown } else { record_painted(&mut host.borrow_mut(), shown) })
}

/// SHOWN, which the loop just painted, recorded as what a prompt's
/// redisplay finds on screen (`prompt::Shared::unchanged`).
pub(super) fn record_painted(shared: &mut prompt::Shared, shown: Shown) -> Shown {
    let frame = &shown.frame;
    shared.painted = Some((std::rc::Rc::clone(&frame.snapshot), frame.selected, shown.presentation, shown.ends.clone(), frame.animations.clone()));
    shown
}

pub(super) struct PromptPaint {
    pub(super) glyphs: usize,
    pub(super) ends: Vec<romacs_vm::WindowEnd>,
    pub(super) receipt: SubmissionReceipt,
    pub(super) tab_bar: Vec<(f32, f32)>,
}

/// Lay out and submit a frame for a prompt waiting inside a command
/// (prompt.rs). The same cursor policy as `paint`; no VM access, because the
/// evaluator is suspended in Lisp and redisplay already ran in its own engine.
pub(super) fn paint_prompt(
    engine: &mut romacs_layout::LayoutEngine,
    sender: &PaintSender,
    images: &residency::Shared,
    presentation: u64,
    (frame, snapshot): (Option<&romacs_vm::HostFrame<'_>>, &std::rc::Rc<romacs_layout_input::FrameSnapshot>),
) -> Result<PromptPaint, String> {
    let Scene { root: glyphs, children, ends } = layout(engine, snapshot, presentation, frame.map(|f| f.selected))?;
    let count = glyphs.len();
    let observed = scene_glyphs(&glyphs, &children, false);
    images.borrow_mut().publish(sender, std::iter::once(&glyphs).chain(&children))?;
    let tab_bar = if frame.is_none() { romacs_layout::tab_bar_extents(&glyphs) } else { Vec::new() };
    let key = frame.map_or((None, false), |f| (f.typing.as_ref(), f.input));
    let receipt = submit_scene_receipt(sender, key, &ends, (glyphs, children), frame.map_or(&[], |f| &f.text_animations[..]), presentation)?;
    images.borrow_mut().retire_surfaces(sender)?;
    if let Some(observed) = observed {
        crate::diagnostic_line(&json!({"diagnostic":"submitted-scene","frame":snapshot.id,"presentation":presentation,"glyphs":observed}));
    }
    Ok(PromptPaint { glyphs: count, ends, receipt, tab_bar })
}

/// What the scene of FRAME and CHILDREN, laid out as ENDS, showed of the
/// window PICTURE names: its painted bytes, and its cursor where the scene
/// drew the selected window's (typing.rs `TypingPicture::painted`).
fn submitted_window(picture: Option<&romacs_vm::TypingPicture>, ends: &[romacs_vm::WindowEnd],
                    (frame, children): (&FrameGlyphBuffer, &[FrameGlyphBuffer])) -> Option<SubmittedWindow> {
    let picture = picture?;
    ends.iter().find_map(|end| {
        let cursor = std::iter::once(frame).chain(children).flat_map(|frame| &frame.window_cursors)
            .any(|cursor| cursor.active && u64::try_from(cursor.window_id.get()) == Ok(end.id));
        picture.painted(end, cursor)
    })
}

/// Submit the scene, and its receipt once the render thread took it: stamped
/// here, on the evaluator thread, as `submit_scene` returns. PICTURE is the
/// pending step's window, INPUT whether the scene is a key's first.
fn submit_scene_receipt(
    sender: &PaintSender,
    (picture, input): (Option<&romacs_vm::TypingPicture>, bool),
    ends: &[romacs_vm::WindowEnd],
    (frame, children): (FrameGlyphBuffer, Vec<FrameGlyphBuffer>),
    animations: &[(u64, romacs_display_protocol::text_animation::TextAnimation)],
    presentation: u64,
) -> Result<SubmissionReceipt, String> {
    let window = submitted_window(picture, ends, (&frame, &children));
    sender.submit_scene(frame, children, placed_animations(animations, ends), input)?;
    let submitted_at = romacs_display_protocol::frame_time::observe_platform_now();
    Ok(SubmissionReceipt { presentation, submitted_at, window })
}
