//! A top-level form's macro lookup and expansion, in place or as a
//! request on the loading turn. Function bodies still compile in place.
use crate::Known;
use super::{Form, Primitive, Result, Value, Vm, expand};

/// A top-level form's head, after looking up its macro and handling
/// autoloads. A deferred call roots the expander before its arguments; a
/// deferred load roots `[autoload-do-load FUNDEF SYMBOL macro]`.
pub(crate) enum Expanded {
    No,
    InPlace,
    Call(crate::gc::RootFrame),
    Load(crate::gc::RootFrame),
}

impl Expanded {
    /// The request boundary carries only Plain values. A frame belongs to
    /// a deferred call, with the flag distinguishing its two kinds.
    pub(crate) fn into_plain(self) -> (Option<crate::gc::RootFrame>, bool) {
        match self {
            Self::No => (None, false),
            Self::InPlace => (None, true),
            Self::Call(call) => (Some(call), false),
            Self::Load(call) => (Some(call), true),
        }
    }

    pub(crate) fn from_plain(head: (Option<crate::gc::RootFrame>, bool)) -> Self {
        match head {
            (None, false) => Self::No,
            (None, true) => Self::InPlace,
            (Some(call), false) => Self::Call(call),
            (Some(call), true) => Self::Load(call),
        }
    }
}

impl Vm {
    /// `expand_macro` for a top-level form, a Lisp value: the form rooted at
    /// FRAME's slot I is replaced by its expansion there, or a stepping
    /// walk takes the expander call and installs its result on resume.
    /// Nothing holds collection at a form's top level, so the form is
    /// read from its root again after anything that may run Lisp, and its
    /// arguments go to the expander as the reader made them, as GNU's
    /// `macroexpand` passes them. SOURCE when the form is the reader's datum
    /// as read: only the backquote's template needs its spelling. A
    /// stepping walk also takes the head's macro autoload as a call, and
    /// retries the form unexpanded once it ran, LOADED.
    pub(crate) fn expand_rooted(&mut self, frame: &crate::gc::RootFrame, i: usize, source: bool, steps: bool, loaded: bool) -> Result<Expanded> {
        let Ok((head, _)) = self.cons_pair(self.rooted(frame, i)) else {
            return Ok(Expanded::No);
        };
        let Some(head) = head.index_if(7).and_then(|slot| slot.checked_sub(1)) else {
            return Ok(Expanded::No);
        };
        let stepping = steps && self.mutator.expanded_symbols.is_none();
        if stepping && !loaded && let Some((fundef, symbol)) = self.macro_autoload(head) {
            let macro_only = self.intern("macro");
            let autoload = Value::reference(Primitive::AutoloadDoLoad as usize, 6);
            return Ok(Expanded::Load(self.root_frame(&[autoload, fundef, symbol, macro_only])));
        }
        // A retry looks the macro up as the native load leaves it, at most
        // once: a file that left the autoload in place compiles a call.
        // REENTRY(call_macro, rooted): the form is FRAME's, read again below
        let found = if loaded { self.loaded_macro(head)? } else { self.call_macro(head)? };
        let Some((slot, function)) = found else {
            return Ok(Expanded::No);
        };
        self.expand_head((frame, i), head, (slot, function), source, stepping)
    }

    fn expand_head(&mut self, (frame, i): (&crate::gc::RootFrame, usize), head: usize, (slot, function): (usize, Value), source: bool, stepping: bool) -> Result<Expanded> {
        let form = self.rooted(frame, i);
        if head == self.known_slot(Known::Backquote) && self.standard_backquote(function) {
            let datum = if source { self.source_form(form, 0) } else { self.expansion_form(form, 0) };
            if let Ok(Form::List(items)) = datum
                && let [_, template] = items.as_slice()
                && let Ok(part) = expand::Walk::standard().template(template, 0)
            {
                let value = self.literal(&part.form)?;
                self.set_rooted(frame, i, value);
                return Ok(Expanded::InPlace);
            }
        }
        // The argument list, walked without allocating: no collection can
        // move it before the expander roots it. An improper or circular one
        // is no macro call here, as a dotted form is none; converting the
        // form reports it.
        let (_, args) = self.cons_pair(form)?;
        let Some(arguments) = self.conses().proper_list(args) else {
            return Ok(Expanded::No);
        };
        // A list expander first needs the native lambda compiler.
        if stepping {
            let lambda = self.known_symbol(Known::Lambda);
            if !self.cons_pair_if(function).is_some_and(|(head, _)| head == lambda) {
                let mut call = Vec::with_capacity(arguments.len() + 1);
                call.push(function);
                call.extend(arguments);
                self.mutator.expanding.push(slot);
                return Ok(Expanded::Call(self.root_frame(&call)));
            }
        }
        // REENTRY(run_expander, rooted): the arguments were read from FRAME's form just before; the call roots them
        let value = self.run_expander(slot, function, &arguments)?;
        self.collect_expanded(value)?;
        self.set_rooted(frame, i, value);
        Ok(Expanded::InPlace)
    }
}
