//! Key edges as Lisp reads them: a buffer whose `romacs-key-edge-events`
//! is non-nil, shown in the selected window, gets each key's press and
//! release by its place on the keyboard as the special event
//! `(romacs-key-edge CODE PRESSED REPEAT MODIFIERS)`, which
//! `special-event-map` runs at once: CODE the W3C `KeyboardEvent.code`
//! string (`"KeyW"`, `"ControlLeft"`), PRESSED and REPEAT t or nil, MODIFIERS
//! the list of `event-modifiers` symbols held. As the window loses focus
//! every key is let go: `(romacs-key-edge reset nil nil nil)`. The keys'
//! ordinary events go as they always do.
use crate::{Result, Value, Vm};
use romacs_display_protocol::key_edge::{KeyEdge, modifier_names};

/// The variable that asks for key edges, buffer-local (lisp/vm/surface-events.el).
const KEY_EDGE_EVENTS: &str = "romacs-key-edge-events";
/// The function that reads them, buffer-local: it asks for them too.
const KEY_EDGE_FUNCTION: &str = "romacs-key-edge-function";
/// Non-nil once any buffer asked: its watcher sets it (lisp/vm/surface-events.el).
const KEY_EDGES_ASKED: &str = "romacs--key-edges-asked";

impl Vm {
    /// Tell the display whether the selected window's buffer wants key
    /// edges, when that changed: at each redisplay, whether it builds a
    /// frame (`frame_snapshot`) or finds the shown one current
    /// (`display_stale`).
    pub(crate) fn publish_key_edges(&mut self) -> Result<()> {
        // Until a buffer first asks, one global read and nothing more.
        let asked = self.slot(KEY_EDGES_ASKED);
        let wanted = self.variable_value(asked)? != Value::NIL && self.selected_buffer_wants_key_edges()?;
        self.with_display(|display| {
            if display.key_edges != wanted {
                display.key_edges = wanted;
                display.host.set_key_edges(wanted);
            }
        });
        Ok(())
    }

    fn selected_buffer_wants_key_edges(&mut self) -> Result<bool> {
        Ok(self.selected_buffer_local_non_nil(KEY_EDGE_EVENTS)? || self.selected_buffer_local_non_nil(KEY_EDGE_FUNCTION)?)
    }

    /// EDGE as the special event Lisp reads.
    pub(crate) fn key_edge_value(&mut self, edge: KeyEdge) -> Value {
        let head = self.intern("romacs-key-edge");
        let code = match edge.code {
            Some(code) => self.make_lisp_string(code.as_bytes().to_vec(), false),
            None => self.intern("reset"),
        };
        let names: Vec<Value> = modifier_names(edge.modifiers).into_iter().map(|name| self.intern(name)).collect();
        let modifiers = self.list_value(&names);
        self.list_value(&[head, code, Value::from_bool(edge.pressed), Value::from_bool(edge.repeat), modifiers])
    }

    /// Run EDGE as the special event it is, between commands, as
    /// [`Vm::run_model_event`] does a model's; dropped when the selected
    /// buffer no longer wants edges (it changed since the display was
    /// told).
    ///
    /// # Errors
    /// What the binding signalled, or a quit.
    pub fn run_key_edge(&mut self, edge: KeyEdge) -> Result<()> {
        if !self.selected_buffer_wants_key_edges()? {
            return Ok(());
        }
        let value = self.key_edge_value(edge);
        // REENTRY(call_prepared_source_raw, clean): the event list is only the call's argument; its value is discarded, and nothing heap from before it is used after
        self.call_prepared_source_raw("(lambda (event) (romacs--run-special-event event))", &[value])?;
        Ok(())
    }
}
