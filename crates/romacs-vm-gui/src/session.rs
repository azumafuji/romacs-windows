//! The evaluator owns the VM. Prompt reads share its display resources
//! and borrow the command loop's current presentation and geometry.
use crate::{Evaluator, Lent, Opening, SCENE, SessionEnd, cli, exit, latency, next_presentation,
            prompt, roots, startup, title, tracing, trigger, world};
use crate::render::{Paints, Shown, Wait, frame, paint};
use romacs_display_runtime::paint_host::PaintSender;
use romacs_display_runtime::render_thread::DisplaySelection;
use romacs_vm::Vm;
use romacs_vm_gui::{browser_service, bundled_fonts, fonts, fonts::residency, host_wait, measure, presentation, terminal};
use romacs_vm_gui::turn_waits::TurnWaits;
use std::{cell::RefCell, rc::Rc, sync::Arc, time::Instant};

mod events;
mod lisp;
mod redisplay;
mod transport;

/// Stable across passes and shared with Lisp's nested reads.
struct Session<'a> {
    options: &'a cli::Session,
    sender: &'a PaintSender,
    host: &'a Rc<RefCell<prompt::Shared>>,
    engine: Rc<RefCell<romacs_layout::LayoutEngine>>,
    images: residency::Shared,
    native_ready: crossbeam_channel::Receiver<()>,
}

struct View {
    presentation: presentation::Presentation,
    width: u32,
    height: u32,
}

impl View {
    fn lend(&mut self) -> Lent<'_> {
        Lent { live: &mut self.presentation, width: &mut self.width, height: &mut self.height }
    }
}

struct CommandLoop<'a> {
    session: Session<'a>,
    view: View,
    first: u64,
    previous: Shown,
    trigger: trigger::Trigger,
    waits: TurnWaits,
    paint_timings: Option<latency::Paint>,
}

pub(super) fn evaluate(
    evaluator: &mut Evaluator,
    sender: &Arc<PaintSender>,
    boot: world::Boot,
    host: &Rc<RefCell<prompt::Shared>>,
) -> Result<exit::Exit, String> {
    let options = &evaluator.session;
    let world::Boot { restored, isolate_world, store_problem, writable } = boot;
    let (mut vm, carry) = world::initialize_vm(restored, isolate_world, evaluator.quit.take(), options.launch)?;
    let session = Session::install(&mut vm, sender, host, options, &evaluator.display, evaluator.size)?;
    let size = if options.live {
        lisp::initialize(&mut vm, &session, carry, store_problem.as_deref(), evaluator.size)?
    } else {
        vm.eval_source(if options.g1 { include_str!("../g1.el") } else { SCENE })?;
        evaluator.size
    };
    lisp::listen(&mut vm, host, &options.server, size)?;
    let commands = session.first_frame(&mut vm, size, &mut evaluator.early_window, writable)?;
    commands.run(&mut vm)
}

impl<'a> Session<'a> {
    fn install(vm: &mut Vm, sender: &'a Arc<PaintSender>, host: &'a Rc<RefCell<prompt::Shared>>,
               options: &'a cli::Session, display: &DisplaySelection, size: (u32, u32)) -> Result<Self, String> {
        let live = options.live;
        // After the world's first Lisp error is taken: an engine that fails to
        // start ends a session whose screen shows that error first.
        let engine = Rc::new(RefCell::new(bundled_fonts::layout_engine()?));
        startup::mark_phase("layout-engine");
        // Measuring primitives ask the engine that paints (VM2-WTPS1).
        vm.set_layout_host(Some(Box::new(measure::Host { engine: engine.clone() })));
        // The window's session ends with `kill-emacs': its hook has run, so the
        // host unwinds the evaluator to the worker, which drops the VM (killing
        // its children, as shut_down_emacs does) and exits with the status.
        if live { vm.set_session_host(Some(Box::new(|code| std::panic::resume_unwind(Box::new(SessionEnd(code)))))); }
        let images = residency::Shared::default();
        let (native_ready, waker) = { let w = host_wait::HostWake::default(); (w.ready(), w.waker()) };
        install_display_host(vm, display, sender, images.clone(), waker.clone())?;
        if live {
            sender.on_render(waker.clone()); vm.set_background_wake(waker.clone()); vm.set_echo_area_host(true);
            romacs_vm::host::catch_termination_signals(waker.clone()).map_err(|e| e.to_string())?;
            vm.set_browser_host(Some(Box::new(browser_service::Service::new(waker.clone()).with_frames(sender.clone()))));
            vm.set_terminal_host(Some(Box::new(terminal::service::Service::with_wake(waker))))?;
        }
        if let Some(floor) = options.floor {
            vm.set_collection_floor(floor);
        }
        // The frame's geometry is this process's: a world holds the chain's on
        // GNU batch's initial frame.
        let (line_height, column_width) = measure::frame_cell(vm, &engine)?;
        vm.set_frame_geometry(size.0, size.1, line_height, column_width)?;
        // A live GUI has a keyboard: prompts read it mid-command (prompt.rs).
        if live {
            vm.set_host_input(Some(Box::new(prompt::GuiHost {
                shared: host.clone(), sender: sender.clone(), engine: engine.clone(),
                images: images.clone(), native_ready: native_ready.clone(), processes: vec![],
            })));
        }
        Ok(Self { options, sender, host, engine, images, native_ready })
    }

    fn paints(&self) -> Paints<'_> {
        Paints { sender: self.sender, host: self.host, images: &self.images,
                 force_gc: self.options.force_gc, floor: self.options.floor }
    }

    fn last_presentation(&self) -> u64 { self.host.borrow().presentation }

    fn first_frame(self, vm: &mut Vm, (mut width, mut height): (u32, u32), early_window: &mut Option<Opening>,
                   writable: Option<romacs_vm::world::store::World>) -> Result<CommandLoop<'a>, String> {
        let live = self.options.live;
        let host = self.host;
        let mut live_presentation = presentation::Presentation::default();
        let initial = frame(vm, self.options.g1, width, height)?;
        (width, height) = (initial.snapshot.width, initial.snapshot.height);
        startup::mark_phase("initial-frame");
        let mut paint_timings = None;
        host.borrow_mut().trace = tracing().then(latency::Trace::default);
        // A window asked for at the server's start is the session's first: it
        // gets the first paint, as a session's window does.
        let early = early_window.take().map(|ready| ready.recv_timeout(std::time::Duration::from_secs(30)).map_err(|e| e.to_string()).and_then(|r| r));
        if let Some(Err(error)) = &early { eprintln!("romacs: server window: {error}"); }
        if let (Some(Ok(())), Some(server)) = (&early, host.borrow_mut().server.as_mut()) { server.shown = true; }
        // The session's first paint takes the window from the launch screen.
        host.borrow_mut().end_loading();
        let paints = self.paints();
        if live { roots::synchronize(vm, paints, &mut live_presentation, (&mut width, &mut height))?; }
        let shown = host.borrow().window_shown() && host.borrow().roots.visible(initial.snapshot.id);
        let previous = if shown {
            let id = if host.borrow().painted.is_some() { next_presentation(host)? } else { self.last_presentation() };
            paint(&mut self.engine.borrow_mut(), vm, paints, id, initial, if live { Wait::No } else { Wait::Rendered }, &mut paint_timings)?
        } else {
            Shown { frame: initial, ends: Vec::new(), presentation: self.last_presentation(), tab_bar: Vec::new() }
        };
        title::consider(vm, self.sender, host);
        let trigger = trigger::Trigger::new(vm, host.borrow().window_shown())?;
        if live && shown { live_presentation.submitted(previous.presentation, Instant::now()); }
        if live && host.borrow().roots.active() { live_presentation.changed(); }
        let first = previous.presentation;
        host.borrow_mut().on_launch(first, writable.map(|current| move || world::prune(current)));
        if live_presentation.first_settled(first) { host.borrow_mut().report_ready()?; }
        let view = View { presentation: live_presentation, width, height };
        // A live command's wait parks its turn. The loop resumes it when
        // the wait ends, while other buffers stay live.
        if live { vm.set_host_parking(true); }
        Ok(CommandLoop { session: self, view, first, previous, trigger, waits: TurnWaits::default(), paint_timings })
    }
}

fn install_display_host(
    vm: &mut Vm,
    display: &DisplaySelection,
    sender: &Arc<PaintSender>,
    images: residency::Shared,
    wake: Arc<dyn Fn() + Send + Sync>,
) -> Result<(), String> {
    let alpha_sender = sender.clone();
    let visual_sender = sender.clone();
    let lose_sender = sender.clone();
    vm.eval_source(&format!("(setq romacs-pgtk--display-class {:?})", display.pgtk_display_class()))?;
    vm.set_display_host(Some(Box::new(fonts::Display::new()?.with_name(display.name().to_string_lossy().into_owned())
        .with_images(images).with_wake(wake)
        .with_alpha_hook(move |frame, alpha, limit| {
            // Only a closed window refuses, and then nothing shows it.
            let _ = alpha_sender.set_frame_alpha(frame, alpha, limit);
        })
        .with_visual_hook(move |config| {
            // Only a closed render thread refuses, and then nothing paints.
            let _ = visual_sender.set_visual_config(config.clone());
        })
        .with_lose_device_hook(move || lose_sender.debug_lose_device().unwrap_or(false))
        .with_models(sender.clone()))));
    Ok(())
}
