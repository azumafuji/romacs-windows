//! Synchronous JSON transport for the isolated Wayland harness. Each
//! command waits for a rendered frame before the harness gets a reply.
use super::CommandLoop;
use crate::{SCENE_DUMPS, next_presentation, reply, title, tracing};
use crate::render::{Frame, Wait, changed_frame, frame, paint};
use romacs_display_protocol::frame_time::EventTime;
use romacs_vm::Vm;
use serde_json::{Value as Json, json};
use std::io::BufRead;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

type Requests = Receiver<std::io::Result<String>>;

pub(super) fn requests() -> Requests {
    let (writer, reader) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        for request in std::io::stdin().lock().lines() {
            if writer.send(request).is_err() { break; }
        }
    });
    reader
}

impl CommandLoop<'_> {
    pub(super) fn handle_request(&mut self, vm: &mut Vm, requests: &Requests) -> Result<bool, String> {
        let request = match requests.recv_timeout(Duration::from_millis(50)) {
            Ok(request) => request.map_err(|e| e.to_string())?,
            Err(RecvTimeoutError::Timeout) => return Ok(true),
            Err(RecvTimeoutError::Disconnected) => return Ok(false),
        };
        let result = serde_json::from_str::<Json>(&request)
            .map_err(|e| e.to_string())
            .and_then(|request| {
                if request.get("apply_journal").and_then(Json::as_bool) == Some(true) {
                    Ok(json!({"journal_applied":vm.display_apply_journal()}))
                } else {
                    vm.submit(&request)
                }
            });
        // An evaluation may mutate before signalling; its error must not hide that paint.
        vm.land_images()?;
        let next = self.snapshot(vm)?;
        // A borrow in the condition would outlive it into paint's publication.
        let lost = self.session.images.borrow().must_repaint(self.session.sender, next.snapshot.id);
        if let Some(next) = changed_frame(vm, &self.previous, next, self.session.last_presentation(), lost)? {
            self.paint_rendered(vm, next)?;
        }
        match result {
            Err(error) => reply(&json!({"error":error,"presentation":self.session.last_presentation()}))?,
            Ok(result) => reply(&json!({"result":result,"presentation":self.session.last_presentation()}))?,
        }
        Ok(true)
    }

    pub(super) fn paint_key(&mut self, vm: &mut Vm, received: Option<EventTime>, command_start: Instant, command_ns: u128) -> Result<(), String> {
        let snapshot_start = Instant::now();
        let next = self.snapshot(vm)?;
        let snapshot_ns = snapshot_start.elapsed().as_nanos();
        self.paint_rendered(vm, next)?;
        if tracing() {
            crate::diagnostic_line(&json!({"diagnostic":"latency-key","presentation":self.session.last_presentation(),"units":"ns",
                "queue_ns":received.map(|t| command_start.duration_since(t.into_instant()).as_nanos()),
                "command_ns":command_ns,"snapshot_ns":snapshot_ns,
                "key_to_paint_complete_ns":received.map(|t| t.into_instant().elapsed().as_nanos()),
                "key_to_command_complete_ns":received.map(|t| t.into_instant().elapsed().as_nanos()),
                "presentation_pending":false,
                "evaluator_total_ns":command_start.elapsed().as_nanos(),
                "force_gc":self.session.options.force_gc,"gc_floor":self.session.options.floor,"scene_dumps":SCENE_DUMPS.load(std::sync::atomic::Ordering::Relaxed)}));
        }
        Ok(())
    }

    fn snapshot(&self, vm: &mut Vm) -> Result<Frame, String> {
        let next = frame(vm, self.session.options.g1, self.view.width, self.view.height)?;
        title::consider(vm, self.session.sender, self.session.host);
        Ok(next)
    }

    fn paint_rendered(&mut self, vm: &mut Vm, next: Frame) -> Result<(), String> {
        let presentation = next_presentation(self.session.host)?;
        self.previous = paint(&mut self.session.engine.borrow_mut(), vm, self.session.paints(),
                              presentation, next, Wait::Rendered, &mut self.paint_timings)?;
        Ok(())
    }
}
