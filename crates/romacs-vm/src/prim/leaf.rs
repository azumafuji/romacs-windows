//! The primitive's view of the machine. Only this module and its children
//! can access the backing field directly. Group leaf operations by subject
//! here and declare the Lisp entry points in `src/prims/`.
use crate::{
    Form, HashSet, Known, Primitive, Result, Value, VariableRedirect, Vm, annotations, char_table,
    data, hash, obarray,
};
use super::{Fault, Out};

pub(crate) struct Leaf<'a> {
    vm: &'a mut Vm,
}

impl<'a> Leaf<'a> {
    pub(crate) fn new(vm: &'a mut Vm) -> Self {
        Leaf { vm }
    }
    /// The engine refused the continuation. Dropping closes an open
    /// pipe. A browser request also has to be withdrawn from its peer.
    pub(crate) fn abandon_wait(&mut self) {
        if let Some(super::PendingIo::Browser(wait)) = self.vm.mutator_rest.pending_io.take().as_deref() {
            wait.retire(self.vm);
        }
    }

    /// A `Step::Call` Vec holding VALUES, an emptied one reused when the
    /// engine handed one back (`MutatorRest::step_vecs`): a call from a
    /// hot native path allocates nothing.
    pub(crate) fn step_vec(&mut self, values: &[Value]) -> Vec<Value> {
        self.vm.mutator_rest.step_vecs.take(values)
    }
    /// Hand back a `step_vec` no step took, for the next to reuse.
    pub(crate) fn give_step_vec(&mut self, used: Vec<Value>) {
        self.vm.mutator_rest.step_vecs.give(used);
    }

    /// The automatic collection's trigger (`Vm::collection_budget`).
    pub(crate) fn collection_budget(&self) -> (f64, f64) {
        self.vm.collection_budget()
    }
    /// `memory-use-counts`: (CONSES FLOATS VECTOR-CELLS SYMBOLS STRING-CHARS INTERVALS STRINGS).
    pub(crate) fn consed(&self) -> [u64; 7] {
        let c = &self.vm.allocation.consed;
        let symbols = self.vm.slots.len() as u64 + c.reused_symbols;
        [c.conses, c.floats, c.vector_cells, symbols, c.string_chars, 0, c.strings]
    }
    /// `Vm::collection_share`.
    pub(crate) fn collection_share(&self) -> f64 {
        self.vm.collection_share()
    }

    /// xdisp.c `safe_calln` (see `Vm::safe_call`).
    pub(crate) fn safe_call(&mut self, function: Value, args: &[Value]) -> Value {
        // REENTRY(safe_call, held): a leaf: its engine is not suspended
        self.vm.safe_call(function, args)
    }

    pub(super) fn time_zone(&mut self) -> &mut super::prims::time_zone::TimeZone { &mut self.vm.time_zone }

    /// The VM, for a T2 chain outside `prim` whose steps work on it
    /// directly (`command_loop`).
    pub(crate) fn vm_mut(&mut self) -> &mut Vm { self.vm }

    /// The private object V names, for writing; a frozen or image value
    /// is refused with `read_only`.
    pub(crate) fn object_mut(&mut self, v: Value) -> std::result::Result<&mut data::Object, Fault> {
        let i = self.writable_object(v)?;
        Ok(self.vm.objects.entry_mut(i))
    }

    /// As `object_mut`, the object's index, for a store that names its slot.
    pub(crate) fn writable_object(&mut self, v: Value) -> std::result::Result<usize, Fault> {
        if Vm::image_value(v) { return Err(self.read_only(v)); }
        self.vm.writable_object(v).map_err(Fault::Error)
    }
    /// GNU's `CHECK_IMPURE` signal for a write to the frozen or image
    /// object V (`frozen.rs`).
    pub fn read_only(&mut self, v: Value) -> Fault {
        let (condition, data) = self.vm.read_only_signal(v);
        Fault::Signal(condition, data)
    }

    /// The window tree, through window.rs's own surface: reads, writes
    /// and allocation only, never evaluation or collection.
    pub fn windows(&mut self) -> crate::window::Windows<'_> {
        crate::window::Windows::new(self.vm)
    }
}

mod active_keymaps;
pub(crate) mod agent_log;
mod animate;
mod backtrace;
mod bidi;
mod bool_vector;
mod browser;
pub(crate) mod browser_wait;
mod buffer_lifecycle;
mod buffer_locals;
mod call_process_wait;
mod casetab;
mod casing;
mod category;
mod character_tables;
mod charset;
mod clipboard;
mod coding;
mod coding_mule;
mod coding_safe;
mod compare_buffer;
mod compiled_lisp;
mod completion;
mod definitions;
mod display_elements;
mod display_hosted;
mod display_stats;
mod document;
mod job_wait;
mod editor_mark;
mod effects;
mod eieio_slots;
mod face;
mod field;
mod file_attributes;
pub(crate) mod file_watch;
mod fileio;
mod filelock;
mod filesave;
mod finalizer;
mod font;
mod fontify_stops;
mod foreign;
mod frozen;
mod gnutls;
pub(crate) mod graphics;
mod hash_walk;
mod host_calls;
pub(crate) mod inotify;
mod insdel;
mod insert_rows;
mod invisible;
mod isolate;
mod json;
mod keeper;
mod keyboard;
mod keymap_copy;
mod kind;
mod labeled_restrictions;
mod line_events;
mod line_move;
mod load_progress;
mod macro_record;
mod map_keymap;
mod markdown;
mod match_rows;
mod model;
mod modification;
mod org;
pub(crate) mod org_tree;
mod overlays;
mod point_motion;
mod point_position;
mod point_predicates;
mod printing;
mod process;
mod process_framing;
mod process_jobs;
mod process_output;
mod process_wait;
mod profiler;
mod quit_poll;
mod random;
mod reading;
mod records;
mod redisplay;
pub(crate) mod remote;
pub(crate) mod remote_proc;
mod search;
mod session;
mod skip_chars;
mod spell;
mod sqlite;
mod string_compare;
mod strings;
mod subst_char;
mod surface;
mod symbol_cells;
mod sympos;
mod syntax_scan;
mod terminal;
mod text_pixel_size;
mod text_properties;
mod translate_region;
mod transpose_regions;
pub(crate) mod treesit;
mod undo;
mod value_order;
mod values;
mod variables;
mod where_is;
mod width;
mod word_motion;
mod world;

#[cfg(all(test, unix))]
pub(crate) use call_process_wait::{call_process_stop, wait_child};
#[cfg(all(test, target_os = "linux"))]
pub(crate) use call_process_wait::{ChildEnd, call_process_reap};
#[cfg(test)]
pub(crate) use display_hosted::{NO_RUNS, RUN_CHARS};
pub(crate) use call_process_wait::call_process;
pub(crate) use casing::{CaseMapping, RegionCase};
pub(crate) use completion::{CompletionWalks, NativeSpec, OrderlessPass, OrderlessSpec};
pub(crate) use display_hosted::{Elements, FaceKey, Shown, ShownKind};
pub(crate) use eieio_slots::SlotLayout;
pub(crate) use face::{FaceKeys, FaceProps};
pub(super) use fileio::{PreparedWrite, STALL_LIMIT, WriteCursor, io_text};
pub(crate) use fileio::{metadata_modtime, visited_modtime_matches};
pub(crate) use insert_rows::PrintedRows;
pub(crate) use kind::Kind;
pub(crate) use process::{CallOutput, CallSpec, Select, Target};
pub(crate) use records::Source;
pub(crate) use string_compare::Span;
pub(crate) use strings::ConcatPart;
pub(crate) use syntax_scan::{NearParen, Op as SyntaxOp, Outcome as SyntaxOutcome};
pub(crate) use text_pixel_size::{TextSizeArgs, LineLabels};
pub(crate) use text_properties::{PropertyBegin, Retry};
pub(crate) use translate_region::{Translation, TranslationTable};
pub(crate) use values::{natural_number, substring_range};
