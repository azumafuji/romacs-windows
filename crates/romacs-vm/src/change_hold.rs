//! A primitive pushes holds for the activation its `Step::Call` opens.
//! The binding stack roots their payloads across Lisp and waits, and
//! `unbind_one` releases them on return or escape. Each uses the private
//! HOLD slot. Only a position needs an owner, its buffer.
use crate::{Let, Result, Value, Vm, coordinates, data::Object, repr::Hold};
use romacs_store::{AnchorId, Bias};

pub(crate) const HOLD: &str = "#:romacs-change-hold";
pub(crate) const HOLD_ORIGIN: u32 = 2;

fn held_anchor(payload: Value) -> Option<AnchorId> {
    Some(AnchorId { origin: HOLD_ORIGIN, serial: u32::try_from(payload.integer_value()?).ok()? })
}

impl Vm {
    /// Bind SLOT to VALUE for the continuation activation the next
    /// `Step::Call` opens, as GNU's specbind. False, with nothing done, when
    /// a watcher would hear it or it is a constant: the caller's Lisp does it.
    pub(crate) fn bind_for_step(&mut self, slot: usize, value: Value) -> Result<bool> {
        if self.variable_trapped(self.indirect_variable(slot)) || self.protected_variable_slot(slot) {
            return Ok(false);
        }
        // Counted before the store, which may fail with the binding made.
        self.mutator.step_bound += 1;
        // REENTRY(bind_variable, clean): a variable no watcher hears: it runs no Lisp
        self.bind_variable(slot, value)?;
        Ok(true)
    }

    /// Unbind what this step bound for an activation it does not open after
    /// all (its body is done): no Lisp has run since, so no watcher hears it.
    pub(crate) fn unbind_unused(&mut self) -> Result<()> {
        for _ in 0..std::mem::take(&mut self.mutator.step_bound) {
            // REENTRY(unbind_one, clean): bindings of variables no watcher hears, and holds: it runs no Lisp
            self.unbind_one()?;
        }
        Ok(())
    }

    fn push_hold(&mut self, kind: Hold, payload: Value, owner: Value) -> usize {
        let at = self.mutator.dynamic.len();
        self.mutator.step_bound += 1;
        // HOST(dynamic:saved): a primitive's hold, released as the binding ends
        self.mutator.dynamic.push((self.known_captured(crate::known::Known::ChangeHold), payload, owner, Let::Hold(kind)));
        at
    }

    /// Hold POSITION of the current buffer as a left-biased anchor for the
    /// next `Step::Call`'s activation: the hold's index, or None in a
    /// unibyte buffer, whose positions stay as they are.
    pub(crate) fn hold_position(&mut self, position: i64) -> Result<Option<usize>> {
        let buffer = self.buffer_cell();
        let index = self.buffer_index()?;
        let byte = {
            let Object::Buffer(b) = &self.objects[index] else { return Ok(None) };
            // As `copy-marker', clipped to the whole buffer.
            let at = coordinates::CharOffset::clipped(position, b.len_chars());
            b.byte_of_char(at)?.0
        };
        let anchor = self.create_buffer_marker(buffer, HOLD_ORIGIN, byte, Bias::Left)?;
        Ok(Some(self.push_hold(Hold::Position, Value::integer(anchor.serial)?, buffer)))
    }

    /// Hold the current buffer and its point for the next `Step::Call`'s
    /// activation, as `record_unwind_protect_excursion`: unbinding makes them
    /// current again, unless the buffer was killed meanwhile.
    pub(crate) fn hold_excursion(&mut self) -> Result<()> {
        let data = self.save_excursion_data()?;
        self.push_hold(Hold::Excursion, data, Value::NIL);
        Ok(())
    }

    /// Hold the current buffer for the next `Step::Call`'s activation, as
    /// `record_unwind_current_buffer`: unbinding makes it current again,
    /// unless it was killed meanwhile.
    pub(crate) fn hold_current_buffer(&mut self) {
        self.push_hold(Hold::Buffer, self.buffer_cell(), Value::NIL);
    }

    /// Hold the traversal cursor fixnum INDEX names for the next
    /// `Step::Call`'s activation: its return or escape closes the cursor.
    pub(crate) fn hold_cursor(&mut self, index: Value) {
        self.push_hold(Hold::Cursor, index, Value::NIL);
    }

    /// The lock and unlock calls share one activation. Unbinding on
    /// either return or escape releases its pipe, like a held cursor.
    pub(crate) fn hold_output(&mut self, key: romacs_core::ClaimKey) {
        let depth = self.mutator_rest.output_claims.len();
        self.mutator_rest.output_claims.push(key);
        self.push_hold(Hold::Output, Value::expect_fixnum(depth), Value::NIL);
    }

    /// The anchors of the positions held in BUFFERS, by object index.
    pub(crate) fn held_anchors(&self, buffers: &[usize]) -> Vec<AnchorId> {
        // HOST(dynamic:saved): reads the holds' anchors, no saved value
        self.mutator.dynamic.iter()
            .filter(|&&(_, _, owner, kind)| kind == Let::Hold(Hold::Position) && owner.object_index_if().is_some_and(|i| buffers.contains(&i)))
            .filter_map(|&(_, payload, ..)| held_anchor(payload))
            .collect()
    }

    /// The position the hold at AT has moved to (`marker_position`).
    pub(crate) fn held_position(&self, at: usize) -> Result<i64> {
        // HOST(dynamic:saved): a hold's payload is its anchor, not a saved value
        let (_, payload, buffer, Let::Hold(Hold::Position)) = self.mutator.dynamic[at] else { return Err("a held anchor".into()) };
        let anchor = held_anchor(payload).ok_or("a held anchor")?;
        let Some(Object::Buffer(b)) = self.object_if(buffer).filter(|_| self.live_buffer_value(buffer)) else {
            return Err("Marker does not point anywhere".into());
        };
        let byte = b.store().markers().resolve(anchor).ok_or("Marker does not point anywhere")?;
        Ok(b.char_of_byte(coordinates::ByteOffset(byte))?.position())
    }

    /// Reset HOOK's binding to nil should the next `Step::Call`'s activation
    /// escape: the hold's index, for `disarm_reset`.
    pub(crate) fn hold_reset(&mut self, hook: Value) -> usize {
        self.push_hold(Hold::Reset, hook, Value::NIL)
    }

    /// The hook ran to its end: its reset at AT does nothing.
    pub(crate) fn disarm_reset(&mut self, at: usize) {
        // HOST(dynamic:saved): a reset's payload, disarmed; no variable's saved value
        self.mutator.dynamic[at].1 = Value::NIL;
    }

    /// Release a popped hold even on escape. Leave killed buffers alone.
    pub(crate) fn release_hold(&mut self, hold: Hold, payload: Value, owner: Value) -> Result<()> {
        match hold {
            Hold::Cursor => if let Some(index) = payload.index_value() { self.map_cursors.close(index); },
            Hold::Output => if let Some(depth) = payload.index_value() { self.release_output_claim(depth); },
            Hold::Buffer => if self.live_buffer_value(payload) { self.set_buffer_cell(payload); },
            Hold::Excursion => if self.marker(payload).is_ok_and(|m| self.live_buffer_value(m.buffer)) {
                self.restore_excursion_data(payload)?;
            },
            Hold::Position => {
                if let Some(anchor) = held_anchor(payload)
                    && self.live_buffer_value(owner)
                    && let Some(index) = owner.object_index_if()
                    && let Object::Buffer(b) = self.objects.entry_mut(index) {
                    let _ = crate::text::apply_store_marker(b.store_mut(), anchor, None);
                }
            }
            Hold::Reset => {
                // GNU reset_var_on_error stores nil without notifying watchers.
                if let Some(index) = payload.index_if(7) { self.assign_variable(index - 1, Value::NIL)?; }
            }
        }
        Ok(())
    }
}
