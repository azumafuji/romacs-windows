//! An image query waits for the decode to land or its cache entry to
//! disappear. Quitting the wait leaves the decode available for display.
//! Where the turn cannot park, use the blocking lookup as before.
use super::{Fault, ImageEnv, Leaf, Spec, Value};
use crate::graphics::{ImageEntry, ImageKey};
use crate::prim::{Next, Step, Then};
use crate::quit::{Quit, WaitRecord};

impl Leaf<'_> {
    /// After a wake, use the settled entry even on failure. The host has
    /// already logged that error. A flush or changed spec starts a new lookup.
    pub(crate) fn image_query_entry(&mut self, spec: &Spec, env: &ImageEnv, woken: bool)
                                     -> std::result::Result<(ImageKey, ImageEntry, Option<String>), Fault> {
        if woken {
            let (scale, _) = self.image_scale(spec, env)?;
            let key = self.image_key(spec, env, scale);
            if let Some(entry) = self.vm.images.get(&key).filter(|e| !e.facts.pending).cloned() {
                return Ok((key, entry, None));
            }
        }
        if self.image_may_park() { self.image_lookup_display(spec, env) } else { self.image_lookup(spec, env) }
    }

    /// Whether the wait may park its turn: where an isolate wait may
    /// (`isolate_wait`), on a host that parks turns and lands decodes
    /// between them (`Vm::set_host_parking`).
    fn image_may_park(&self) -> bool {
        self.vm.host_parks() && self.vm.may_park() && self.vm.mutator.quit.busy()
            && self.vm.turn_blocks_at().is_none() && !self.vm.isolate_has_parent()
    }

    /// Park until the pending entry for ID settles or is flushed.
    pub(crate) fn image_park(&mut self, id: u64, then: Then, saved: &[Value]) -> Next {
        self.image_wait_look()?;
        let active = self.vm.quit_variables()[1] == Value::NIL && self.vm.native_quit_reached();
        let quit = if active { Quit::Due } else { Quit::Never };
        let wait = WaitRecord::child(Vec::new(), None, quit, active).at("image");
        let wait = self.vm.images.wait_for(id, wait).map_err(Fault::Error)?;
        let saved = self.step_vec(saved);
        Ok(Step::Park { wait: Box::new(wait), then, saved })
    }

    /// Check for session stop and quit when the query parks and wakes.
    pub(crate) fn image_wait_look(&mut self) -> std::result::Result<(), Fault> {
        self.vm.stop_at_wait()?;
        self.vm.quit_fault()
    }
}
