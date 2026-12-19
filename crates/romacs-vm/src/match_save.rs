//! `save-match-data` (subr.el) as the compiler makes it: the macro's
//! `(match-data)` copies each register of a buffer match into a new marker
//! and `(set-match-data SAVED t)` reads them back, so an edit in the body
//! moves them. Here a buffer match's registers are pinned in its store's
//! markers under `PIN_ORIGIN`, which every edit of that text moves as it
//! moves a left-biased marker: through base and indirect buffers sharing it,
//! `set-buffer-multibyte`, unibyte file insertion, and `buffer-swap-text`.
//!
//! The record of a save holds no Lisp value: the compiled form keeps the
//! match buffer in a register of its own, a root, and passes it back.
use crate::{Result, Value, Vm, coordinates::{ByteOffset, CharOffset}, regexp::MatchState, text_access::{AnchorIds, TextMut, TextRef}};
use romacs_store::{AnchorId, Bias};
use std::sync::atomic::{AtomicU64, Ordering};

/// Anchor origin reserved for `save-match-data` pins.
pub(crate) const PIN_ORIGIN: u32 = 1;

/// The next save's id, unique across VMs.
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// What a save holds of the registers.
#[derive(Clone, Copy, PartialEq, Eq, romacs_snapshot::Snapshot)]
enum Held {
    /// No search had set the match data.
    Unset,
    /// A string's positions, kept as numbers.
    Numbers,
    /// A live buffer's, pinned in its store: the saved groups say which
    /// registers are set, `pins` hold their `AnchorId`s.
    Pinned,
    /// A dead buffer's: its markers would point nowhere.
    Nowhere,
}

#[derive(Clone, Copy, romacs_snapshot::Snapshot)]
struct Saved {
    id: u64,
    held: Held,
    /// Its registers in `Saves::groups`, from START, LEN of them.
    start: usize,
    len: usize,
    /// Its pinned `AnchorId`s in `Saves::pins`, from `pin_start`, `pin_len` of them.
    pin_start: usize,
    pin_len: usize,
}

/// The saves whose bodies are running, innermost last.
#[derive(Default, romacs_snapshot::Snapshot)]
pub(crate) struct Saves {
    saved: Vec<Saved>,
    groups: Vec<Option<(usize, usize)>>,
    pins: Vec<AnchorId>,
    /// Positions taken back, reused from one restore to the next.
    taken: Vec<u32>,
}

impl Saves {
    /// The save ID, its registers and pins moved to the end, where the restore
    /// reads and then drops them; None when no save has that id.
    fn take(&mut self, id: u64) -> Option<Saved> {
        let at = self.saved.iter().rposition(|s| s.id == id)?;
        let saved = self.saved.remove(at);
        if at < self.saved.len() {
            let held: Vec<_> = self.groups.drain(saved.start..saved.start + saved.len).collect();
            let held_pins: Vec<_> = self.pins.drain(saved.pin_start..saved.pin_start + saved.pin_len).collect();
            for later in &mut self.saved[at..] {
                later.start -= saved.len;
                later.pin_start -= saved.pin_len;
            }
            self.groups.extend(held);
            self.pins.extend(held_pins);
        }
        Some(Saved {
            start: self.groups.len() - saved.len,
            pin_start: self.pins.len() - saved.pin_len,
            ..saved
        })
    }

    /// Identical left-biased endpoints move together through every edit.
    /// Share a pin with either of the preceding two endpoints: adjacent
    /// captures often meet, or nest with the same start or end. Keep one
    /// ID per endpoint so saves, including out-of-order restores, stay flat.
    fn pin_groups(&mut self, text: &mut TextMut<'_>, ids: &mut AnchorIds, start: usize) -> Result<()> {
        let z = text.read().len_chars();
        let mut recent = [None; 2];
        for &(a, b) in self.groups[start..].iter().flatten() {
            for position in [a, b] {
                let at = CharOffset::clipped(crate::regexp::register_position(position), z);
                let pin = if let Some(&(_, pin)) = recent.iter().flatten().find(|(pos, _)| *pos == at) {
                    pin
                } else {
                    let byte = text.read().byte_of_char(at)?.0;
                    let pin = ids.allocate(PIN_ORIGIN);
                    text.set_marker(pin, byte, Bias::Left)?;
                    pin
                };
                self.pins.push(pin);
                recent = [Some((at, pin)), recent[0]];
            }
        }
        Ok(())
    }

    /// Set registers as `set-match-data` sets them from SAVED's list.
    fn restore(&mut self, saved: Saved, state: &mut MatchState, positions: &[u32]) {
        state.succeeded = true;
        if state.groups.len() < saved.len { state.groups.resize(saved.len, None); }
        let mut at = positions.chunks_exact(2).map(|pair| (pair[0] as usize, pair[1] as usize));
        for (register, &group) in state.groups.iter_mut().zip(&self.groups[saved.start..]) {
            *register = match (saved.held, group) {
                (_, None) => None,
                (Held::Numbers, kept) => kept,
                (_, Some(_)) => Some(at.next().unwrap_or((0, 0))),
            };
        }
        state.groups[saved.len..].fill(None);
        self.groups.truncate(saved.start);
    }
}

/// Remove each pin once, replaying shared endpoints in register order.
fn unpin(text: &mut TextMut<'_>, pins: &[AnchorId], out: &mut Vec<u32>) -> Option<()> {
    for (i, &pin) in pins.iter().enumerate() {
        let byte = if i >= 1 && pin == pins[i - 1] {
            out[i - 1]
        } else if i >= 2 && pin == pins[i - 2] {
            out[i - 2]
        } else {
            u32::try_from(text.remove_marker(pin)?).ok()?
        };
        out.push(byte);
    }
    Some(())
}

/// A pin left inside a character by a conversion stands at that
/// character's end (GNU's `advance_to_char_boundary`).
fn match_positions(text: TextRef<'_>, positions: &mut [u32]) -> Result<()> {
    if !text.multibyte() || text.store_text().is_ascii() {
        for byte in positions { *byte += 1; }
        return Ok(());
    }
    for byte in positions {
        let at = (*byte as usize..=text.len_bytes()).find_map(|b| text.char_of_byte(ByteOffset(b)).ok());
        *byte = u32::try_from(at.ok_or("match position")?.0 + 1).map_err(|_| "buffer too large")?;
    }
    Ok(())
}

impl Vm {
    /// `save-match-data` begins, BUFFER the match buffer: save the match
    /// data, and return the id the end passes back.
    pub(crate) fn match_data_save(&mut self, buffer: Value) -> Result<Value> {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let regexp = &self.mutator.regexp;
        let len = regexp.groups.iter().rposition(Option::is_some).map_or(0, |at| at + 1);
        let held = if !regexp.succeeded {
            Held::Unset
        } else if buffer == Value::NIL {
            Held::Numbers
        } else if self.live_buffer_value(buffer) {
            Held::Pinned
        } else {
            Held::Nowhere
        };
        let len = if held == Held::Unset { 0 } else { len };
        let crate::mutator::Mutator { regexp, match_saves: saves, .. } = &mut self.mutator;
        let start = saves.groups.len();
        let pin_start = saves.pins.len();
        saves.groups.extend_from_slice(&regexp.groups[..len]);
        if held == Held::Pinned {
            let index = buffer.index(0)? - 1;
            let mut text = TextMut::of(self.objects.entry_mut(index))?;
            saves.pin_groups(&mut text, &mut self.anchor_ids, start)?;
        }
        let pin_len = saves.pins.len() - pin_start;
        saves.saved.push(Saved { id, held, start, len, pin_start, pin_len });
        Value::integer(id.cast_signed())
    }

    /// `save-match-data` ends: the match data the save SAVED (its id) held,
    /// back as `set-match-data` would set it from the saved list. BUFFER is
    /// the match buffer as the save found it.
    pub(crate) fn match_data_restore(&mut self, saved: Value, buffer: Value) -> Result<()> {
        let id = u64::try_from(saved.as_integer()?).map_err(|_| "match data save id")?;
        let Some(saved) = self.mutator.match_saves.take(id) else { return Ok(()) };
        let mut pins = std::mem::take(&mut self.mutator.match_saves.pins);
        let mut taken = std::mem::take(&mut self.mutator.match_saves.taken);
        taken.clear();
        let found = if saved.held == Held::Pinned {
            self.take_pins(buffer, &pins[saved.pin_start..], &mut taken)
        } else {
            None
        };
        pins.truncate(saved.pin_start);
        self.mutator.match_saves.pins = pins;
        match found {
            Some(at) => match_positions(self.text(at)?, &mut taken)?,
            None => taken.clear(),
        }
        let slot = self.names["#:vm2-match-buffer"];
        self.set_var(slot, found.unwrap_or(Value::NIL));
        let crate::mutator::Mutator { regexp, match_saves, .. } = &mut self.mutator;
        match_saves.restore(saved, regexp, &taken);
        match_saves.taken = taken;
        Ok(())
    }

    /// Resolve and remove PINS from BUFFER's store, or wherever `buffer-swap-text`
    /// moved it: returns the live buffer they were found in, or None.
    fn take_pins(&mut self, buffer: Value, pins: &[AnchorId], out: &mut Vec<u32>) -> Option<Value> {
        let Some(&first) = pins.first() else {
            return self.live_buffer_value(buffer).then_some(buffer);
        };
        if let Ok(mut text) = self.text_mut(buffer) {
            if unpin(&mut text, pins, out).is_some() {
                return text.read().state().live.then_some(buffer);
            }
            if !out.is_empty() { return None; }
        }
        let owner = self.buffer_order.iter()
            .find(|&other| self.marker_anchors(other).is_ok_and(|a| a.resolve(first).is_some()))?;
        unpin(&mut self.text_mut(owner).ok()?, pins, out)?;
        self.live_buffer_value(owner).then_some(owner)
    }
}
