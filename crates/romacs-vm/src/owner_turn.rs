//! The turns a host parks at their waits (`park.rs`): each one's state taken
//! out of the VM, kept by its id until the host resumes it.
use std::{collections::BTreeMap, sync::{Arc, Weak}, time::Duration};
use romacs_core::{ClaimKey, TurnId};
use crate::{HashMap, Value, Vm, binding_exchange::ParkedBindings, command_loop::{CommandVariables, Store, stream::CommandKeys}, known::Known, loader::LoadActive,
    macro_record::MacroActive, mutator::{Mutator, MutatorRest}, quit::WaitRecord, subprocess::endpoint::{Endpoint, Held, READABLE, WaitSource}, threaded::Suspended};

type Blocks = BTreeMap<&'static str, u64>;

/// A readiness change wakes all turns that were waiting for it. Each
/// waiter owns the same descriptor until resumed. None drains it, so
/// a turn cannot consume a peer's wake. Later waiters get a fresh one.
#[derive(Default)]
pub(crate) struct Waiters(Weak<Endpoint>);

impl Waiters {
    pub(crate) fn listen(&mut self, mut wait: WaitRecord) -> crate::Result<WaitRecord> {
        let wake = if let Some(fd) = self.0.upgrade() {
            fd
        } else {
            let fd = Arc::new(crate::host::eventfd().map_err(|error| error.to_string())?);
            self.0 = Arc::downgrade(&fd);
            fd
        };
        wait.fds.push((wake.source(), READABLE));
        wait.wake = Some(wake);
        Ok(wait)
    }

    pub(crate) fn signal(&mut self) {
        let Some(wake) = std::mem::take(&mut self.0).upgrade() else { return };
        #[cfg(unix)]
        {
            // HOST(escape, internal): one write to a fresh nonblocking eventfd
            while rustix::io::write(&*wake, &1u64.to_ne_bytes()) == Err(rustix::io::Errno::INTR) {}
        }
        #[cfg(windows)]
        {
            let _ = crate::subprocess::write(wake.lend(), &1u64.to_ne_bytes());
        }
    }
}

impl Drop for Waiters {
    fn drop(&mut self) {
        // Removing the resource (including a cache flush) also ends its wait.
        self.signal();
    }
}

/// A read lends the evaluator for one round. A blocked prompt also lets
/// other roots read commands while the host holds its own keys.
#[derive(Clone, Copy)]
pub(super) enum InputOwner {
    Reading(TurnId),
    Waiting(TurnId, u64),
}

#[derive(Default)]
pub(super) struct Turns {
    /// Turns parked at a wait of their own, each resumed on its own when its
    /// wait ends (`park.rs`).
    pub(super) waiting: BTreeMap<TurnId, ParkedTurn>,
    /// A minibuffer reader lending the evaluator to ready peers, never its input.
    pub(super) input_owner: Option<InputOwner>,
    pub(super) spare: Vec<MutatorRest>,
    /// The buffer the running command runs for.
    pub(super) owner: Option<Value>,
    /// A host shares the quit signal (`Vm::share_quit_signal`).
    pub(super) publish_busy: bool,
    /// The host resumes command turns parked at their waits
    /// (`Vm::set_host_parking`).
    pub(super) host_parks: bool,
    /// Waiting command turns C-g was typed in the buffers of
    /// (`Vm::take_turn_quits`).
    pub(super) quits: Vec<TurnId>,
    /// The terminal closed under the running turn, which stops at its wait.
    closed: bool,
    /// The user's selection the running resumed turn's replaced
    /// (`turn_selection.rs`).
    pub(super) swapped: Option<crate::turn_selection::Swapped>,
    /// Waits a host turn blocked on in place, by site (`Turns::blocks`).
    blocks: Blocks,
    /// The same, by the turn that blocked, until it takes them
    /// (`Turns::take_blocks`) or ends.
    by_turn: BTreeMap<TurnId, Blocks>,
    /// Waiting turns resumed after a fallback block saw them ready: how many,
    /// and the total and longest time from ready to resumed.
    pub(super) buried: (u64, Duration, Duration),
    /// The document questions turns' waits park on (prim/leaf/document.rs),
    /// given up with the VM.
    // CELL(Plain)
    pub(super) documents: crate::document_host::DocumentWaits,
}

impl Vm {
    /// The functions a full mark starts from that no Value reaches: all live
    /// request code while an engine runs here (its Rust callers hold
    /// entries), else the permanent and what the waiting turns name by id
    /// alone (`MutatorRest::code_ids`: only an outermost engine parks,
    /// `may_park`); and the release queue and obsolete code. A peer
    /// definition none of them names retires while turns wait, however
    /// often they wake.
    pub(super) fn code_pins(&self) -> Vec<usize> {
        let code = &self.request_code;
        let active = !self.mutator.stack.at_rest();
        let mut pins: Vec<usize> = (0..code.live.len()).filter(|&id| code.live[id] && (active || code.permanent[id])).collect();
        if !active {
            let mut named = code.released.clone();
            self.mutator_rest.code_ids(&mut named);
            for turn in self.owner_turns.all() { turn.rest.code_ids(&mut named); }
            pins.extend(named.into_iter().filter(|&id| code.live.get(id) == Some(&true)));
        }
        pins.extend_from_slice(code.obsolete_ids());
        pins
    }
}

impl Turns {
    /// Every parked turn.
    pub(super) fn all(&self) -> impl Iterator<Item = &ParkedTurn> {
        self.waiting.values()
    }

    pub(super) fn all_mut(&mut self) -> impl Iterator<Item = &mut ParkedTurn> {
        self.waiting.values_mut()
    }

    pub(super) fn none_parked(&self) -> bool {
        self.waiting.is_empty()
    }

    /// Every suspended engine, running turn first. Spare stacks have none.
    pub(super) fn suspended<'a>(&'a self, active: &'a MutatorRest) -> impl Iterator<Item = &'a Suspended> {
        active.suspended.iter().chain(self.all().flat_map(|turn| &turn.rest.suspended))
    }

    pub(super) fn suspended_mut<'a>(&'a mut self, active: &'a mut MutatorRest) -> impl Iterator<Item = &'a mut Suspended> {
        active.suspended.iter_mut().chain(self.all_mut().flat_map(|turn| &mut turn.rest.suspended))
    }

    pub(super) fn visit_roots(&mut self, visit: &mut impl FnMut(&mut Value)) {
        if let Some(owner) = &mut self.owner { visit(owner); }
        for turn in self.all_mut() { turn.visit_roots(visit); }
    }

    pub(super) fn has_current_buffer(&self, buffer: Value) -> bool {
        self.all().any(|turn| turn.current == buffer)
    }

    /// A resumed peer cannot take the next key, even via a direct read-event.
    pub(super) fn check_input_owner(&self) -> crate::Result<()> {
        if self.input_owner.is_some() { return Err("Another command owns the minibuffer".into()); }
        Ok(())
    }

    /// Whether a parked turn reserves FD (`ProcessPoll::reserved`), so its
    /// output wakes the named waiters instead of going to an idle poll.
    pub(super) fn reserves_channel(&self, fd: WaitSource) -> bool {
        self.all().any(|turn| turn.process_poll().and_then(ProcessPoll::reserved) == Some(fd))
    }

    /// A host turn blocked in place at SITE instead of parking.
    pub(super) fn count_block(&mut self, turn: Option<TurnId>, site: &'static str) {
        if !self.host_parks { return; }
        *self.blocks.entry(site).or_default() += 1;
        if let Some(id) = turn {
            *self.by_turn.entry(id).or_default().entry(site).or_default() += 1;
        }
    }

    /// The fallback blocks so far, by site.
    pub(super) fn blocks(&self) -> Vec<(&'static str, u64)> {
        self.blocks.iter().map(|(&site, &n)| (site, n)).collect()
    }

    /// A turn takes its own counts once. Discard any left at its end.
    pub(super) fn take_blocks(&mut self, id: TurnId) -> Blocks {
        self.by_turn.remove(&id).unwrap_or_default()
    }

    /// What a fallback block also watches, to see waiting turns become ready
    /// beneath it: the sources and the nearest deadline of each not yet
    /// seen ready. A claim's wait ends only between turns.
    pub(super) fn watch_buried(&self, reader: bool) -> (Vec<(WaitSource, i16)>, Option<std::time::Instant>) {
        let unseen = self.all().filter(|turn| reader || turn.ready_at.is_none())
            .filter_map(|turn| turn.wait.as_ref().filter(|wait| wait.claim.is_none()));
        unseen.fold((Vec::new(), None), |(mut fds, deadline), wait| {
            fds.extend_from_slice(&wait.fds);
            (fds, deadline.into_iter().chain(wait.deadline).min())
        })
    }

    /// Stamp each waiting turn whose wait is ready now, unseen so far.
    pub(super) fn see_buried_ready(&mut self) {
        let now = crate::host::monotonic();
        for turn in self.all_mut().filter(|turn| turn.ready_at.is_none()) {
            let Some(wait) = turn.wait.as_ref().filter(|wait| wait.claim.is_none()) else { continue };
            turn.ready_at = wait.ready_at(now);
        }
    }

    /// TURN resumes: the time a fallback block kept it buried, if one saw it ready.
    pub(super) fn record_buried(&mut self, turn: &ParkedTurn) {
        let Some(ready) = turn.ready_at else { return };
        let buried = crate::host::monotonic().saturating_duration_since(ready);
        let (count, total, longest) = &mut self.buried;
        *count += 1;
        *total += buried;
        *longest = (*longest).max(buried);
    }
}

/// An ordinary process wait pumps every channel. JUST-THIS-ONE
/// reserves the named channel without admitting any other output.
#[derive(Clone, Copy, Debug)]
pub(crate) enum ProcessPoll {
    All(Option<WaitSource>),
    Only(WaitSource),
}

impl ProcessPoll {
    fn reserved(self) -> Option<WaitSource> {
        match self {
            Self::All(fd) => fd,
            Self::Only(fd) => Some(fd),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WaitSite {
    Block(&'static str),
    Prompt,
    Prefix(u64),
}

impl WaitRecord {
    /// Resume the same command read immediately after its ready peers.
    pub(crate) fn prompt() -> Self {
        Self { site: WaitSite::Prompt,
            ..Self::child(Vec::new(), Some(Duration::ZERO), crate::quit::Quit::Never, false) }
    }

    /// The frame's next key, with no deadline or implicit prompt loan.
    pub(crate) fn prefix(root: u64) -> Self {
        Self { site: WaitSite::Prefix(root),
            ..Self::child(Vec::new(), None, crate::quit::Quit::Never, false) }
    }

    /// Index only the peer copy. The host and the continuation keep
    /// poll order so that every event still goes to its descriptor.
    fn for_peers(&self) -> Self {
        let mut copy = self.clone();
        if matches!(copy.processes, Some(ProcessPoll::All(None))) { copy.fds.sort_unstable(); }
        copy
    }

    fn ready_at(&self, now: std::time::Instant) -> Option<std::time::Instant> {
        if let Some(end) = self.deadline.filter(|&end| end <= now) { return Some(end); }
        crate::subprocess::poll_now(&self.fds).is_ok_and(|events| events.iter().any(|&event| event != 0)).then_some(now)
    }

    pub(crate) fn selecting(mut self, named: Option<WaitSource>, just_this: bool) -> Self {
        self.processes = if just_this { named.map(ProcessPoll::Only) } else { Some(ProcessPoll::All(named)) };
        self
    }
}

pub(super) struct ParkedTurn {
    pub(super) mutator: Mutator,
    pub(super) rest: MutatorRest,
    bindings: ParkedBindings,
    loader: LoadActive,
    pub(super) queues: Option<Box<crate::autoload::parked::ParkedQueues>>,
    macros: MacroActive,
    input: CommandKeys,
    typing: Vec<crate::typing::Active>,
    command_variables: CommandVariables,
    owner: Option<Value>,
    current: Value,
    quit_flag: Value,
    /// Physical presses routed to this turn before its one host wake.
    pub(super) quit_presses: u8,
    wait: Option<WaitRecord>,
    /// Dynamic binding indices for filters and sentinels, including nested
    /// callbacks. The process objects stay rooted in the exchanged bindings.
    callbacks: Vec<usize>,
    /// A blocked drain or callback owes a status notification on resume.
    pub(super) deferred_status: bool,
    /// When a fallback block saw its wait ready, which it then stayed buried
    /// under until resumed (`Turns::watch_buried`).
    ready_at: Option<std::time::Instant>,
    /// A turn parked at a wait (`park.rs`): the quit signal's busy state it
    /// ran in, which the host's own replaces until it resumes.
    pub(super) busy: Option<crate::quit::BusyState>,
    /// The window and frame it was selected in when it parked, its own again
    /// when it resumes (`turn_selection.rs`).
    pub(super) selection: Option<crate::turn_selection::Selection>,
    /// The deadline of the call it runs for, taken away while it is parked
    /// (`call_deadline::suspend`).
    pub(super) call_deadline: Option<crate::host::call_deadline::Suspended>,
}

impl Vm {
    /// Turn-local debug stops leave and return with the stack. The call
    /// counter belongs to the VM and continues in the incoming stack.
    fn install_turn_stack(&mut self, mut next: Mutator, rest: MutatorRest) -> (Mutator, MutatorRest) {
        self.mutator.backtrace.hand_off_tokens(&mut next.backtrace);
        let old = std::mem::replace(&mut self.mutator, next);
        let old_rest = std::mem::replace(&mut self.mutator_rest, rest);
        self.sync_call_flags();
        (old, old_rest)
    }

    /// The running turn's state taken out of the VM, a fresh pair in its
    /// place: mutator and rest, bindings, loader, macro, typing, keys and
    /// command context.
    pub(super) fn take_turn(&mut self, bindings: ParkedBindings, current: Value, command_variables: CommandVariables, wait: Option<&WaitRecord>) -> ParkedTurn {
        let mut next = Mutator::new();
        next.process_signals = false;
        next.current_stream = self.mutator.current_stream;
        let nested = self.owner_turns.spare.pop().unwrap_or_default();
        let mut input = CommandKeys::default();
        self.reads.exchange_prefix(&mut input);
        self.store_stream(Store::Park(&mut input, self.owner_turns.owner.and(self.turn_claims.running())));
        let callbacks = self.parked_callbacks();
        let queues = self.parked_queues();
        let (mutator, rest) = self.install_turn_stack(next, nested);
        ParkedTurn {
            callbacks, queues, mutator, rest, bindings, input,
            loader: std::mem::take(&mut self.loader.active),
            macros: self.macro_record.take_active(),
            typing: self.typing.park_active(),
            command_variables,
            owner: self.owner_turns.owner.take(),
            current,
            quit_presses: 0,
            quit_flag: self.var(self.known_captured(Known::QuitFlag)),
            wait: wait.map(WaitRecord::for_peers),
            deferred_status: false,
            ready_at: None,
            busy: None,
            selection: self.selection_now(),
            call_deadline: None,
        }
    }

    fn parked_callbacks(&self) -> Vec<usize> {
        let Some(slot) = self.known_slot_peek(Known::RomacsFiltering) else { return Vec::new() };
        // HOST(dynamic:saved): only positions of exchanged callback bindings.
        self.mutator.dynamic.iter().enumerate().filter_map(|(i, binding)| (binding.0 == slot).then_some(i)).collect()
    }

    /// A fresh turn's command context: no quit, no command, no match data.
    pub(super) fn fresh_turn_context(&mut self) {
        self.set_var(self.known_captured(Known::QuitFlag), Value::NIL);
        let zero = Value::integer(0).unwrap_or(Value::NIL);
        let reset = self.restore_turn_command_variables([Value::NIL, Value::NIL, zero, Value::NIL, Value::NIL, Value::NIL, Value::NIL, Value::NIL, Value::NIL]);
        debug_assert!(reset.is_ok(), "a fresh turn's command context accepts its defaults");
        let slot = self.slot("#:vm2-match-buffer");
        self.set_var(slot, Value::NIL);
    }

    /// PARKED's state back in the VM, the pair it replaces among the spares
    /// (`take_turn`).
    pub(super) fn put_turn(&mut self, id: TurnId, mut parked: ParkedTurn) {
        if parked.deferred_status { self.subprocesses.tick += 1; }
        let (_, rest) = self.install_turn_stack(parked.mutator, parked.rest);
        self.owner_turns.spare.push(rest);
        self.loader.active = parked.loader;
        self.macro_record.restore_active(parked.macros);
        self.reads.exchange_prefix(&mut parked.input);
        self.store_stream(Store::Resume(&mut parked.input, id));
        self.typing.restore_active(parked.typing);
        self.owner_turns.owner = parked.owner;
        self.set_var(self.known_captured(Known::QuitFlag), parked.quit_flag);
        if let Some(queues) = parked.queues { self.resume_queues(&queues); }
        assert!(self.restore_bindings(parked.bindings).is_ok(), "parked pair and bindings belong together");
        let restored = self.restore_turn_command_variables(parked.command_variables);
        debug_assert!(restored.is_ok(), "unwatched command cells accept the saved values");
    }

    pub(crate) fn previous_command(&self) -> Option<&CommandKeys> {
        if self.owner_turns.owner.is_some() { return None; }
        let id = self.streams().pending_command(self.stream())?;
        self.owner_turns.waiting.get(&id).map(|turn| &turn.input)
    }

    pub(crate) fn note_command_owner(&mut self, buffer: Value) {
        // A minibuffer command runs inside its caller's command extent.
        if self.owner_turns.owner.is_none() {
            self.owner_turns.owner = Some(buffer);
            if self.owner_turns.publish_busy {
                self.mutator.quit.command_owner(self.busy_buffer_id(buffer), self.selected_root_id());
            }
        }
    }

    pub(super) fn clear_command_owner(&mut self) {
        self.owner_turns.owner = None;
        if self.owner_turns.publish_busy { self.mutator.quit.command_owner(None, 0); }
    }

    /// The same target for a queued quit and one arriving during a resume.
    pub(super) fn waiting_quit_target(&mut self, buffer: Value) -> Option<TurnId> {
        buffer.index(0).ok().and_then(|index| index.checked_sub(1))
            .and_then(|index| self.claim_holder(index))
            .filter(|holder| self.owner_turns.waiting.contains_key(holder))
            .or_else(|| self.owner_turns.waiting.iter().find_map(|(&id, turn)| (turn.owner == Some(buffer)).then_some(id)))
    }

    /// C-g in BUFFER, a waiting command turn's (LAST its key): the host
    /// resumes with `Woke::Quit` (`Vm::take_turn_quits`) the turn writing
    /// it, else the first waiting for it. The keys queued behind it run
    /// after, as GNU's `cmd_error` leaves type-ahead alone (keyboard.c).
    pub(crate) fn route_waiting_quit(&mut self, buffer: Value, last: Value) -> bool {
        if last.integer_value() != Some(crate::QUIT_CHAR)
            || matches!(self.owner_turns.input_owner, Some(InputOwner::Reading(_))) {
            return false;
        }
        let Some(id) = self.waiting_quit_target(buffer) else { return false };
        if self.parked_prompt() == Some(id) { return false; }
        self.queue_turn_quit(id)
    }

    /// Route one quit press from ROOT to its blocked prompt, if any.
    pub fn quit_prompt_wait(&mut self, root: u64) -> bool {
        self.blocked_prompt().is_some_and(|(id, own)| root == own && self.queue_turn_quit(id))
    }

    fn queue_turn_quit(&mut self, id: TurnId) -> bool {
        let Some(turn) = self.owner_turns.waiting.get_mut(&id) else { return false };
        if turn.quit_presses == 0 { self.owner_turns.quits.push(id); }
        turn.quit_presses = turn.quit_presses.saturating_add(1);
        true
    }

    pub(crate) fn session_stopping_at_wait(&self) -> bool {
        (self.owner_turns.closed || self.terminal_stopping())
            && !self.mutator.quit_unwinding && !self.aftermath_held()
    }

    /// Stop at a host wait even if the close event has not been admitted yet.
    pub(crate) fn stop_at_wait(&mut self) -> std::result::Result<(), crate::prim::Fault> {
        if !self.session_stopping_at_wait() { return Ok(()); }
        if self.terminal_stopping() { self.note_owner_terminal_closed(); }
        self.mutator.mark_quit();
        Err(crate::prim::Fault::Signal(self.intern("quit"), Value::NIL))
    }

    pub(crate) fn terminal_stopping(&self) -> bool { self.mutator.quit.terminal_closed() }

    pub(crate) fn note_owner_terminal_closed(&mut self) {
        self.owner_turns.closed = true;
        self.mutator.quit.note_turn_exit();
    }

    /// The GUI has reached the last window's ordinary close handler.
    pub fn acknowledge_terminal_close(&self) { self.mutator.quit.clear_turn_exit(); }

    pub(super) fn finish_turn_exit(&mut self) {
        if std::mem::take(&mut self.owner_turns.closed) { self.mutator.quit.clear_turn_exit(); }
    }

    /// The turns parked now, each with the live buffer whose claim it waits
    /// for, if that is its wait. The first live buffer in list order wins.
    pub(crate) fn turn_waits(&self) -> Vec<(u64, Option<Value>)> {
        let mut buffers = HashMap::default();
        if self.owner_turns.all().any(|turn| matches!(turn.wait_claim(), Some(ClaimKey::Buffer(_)))) {
            for buffer in self.buffer_order.iter() {
                if let Some(state) = self.buffer_state_if(buffer) && state.live && state.display_id != 0 {
                    buffers.entry(state.display_id).or_insert(buffer);
                }
            }
        }
        self.owner_turns.waiting.iter().map(|(id, turn)| {
            let buffer = match turn.wait_claim() {
                Some(ClaimKey::Buffer(wanted)) => buffers.get(&wanted.0).copied(),
                _ => None,
            };
            (id.0, buffer)
        }).collect()
    }

    /// The parked turn that owns the minibuffer and its input.
    pub fn parked_prompt(&self) -> Option<TurnId> {
        match self.owner_turns.input_owner? {
            InputOwner::Reading(id) | InputOwner::Waiting(id, _) => Some(id),
        }
    }

    /// The prompt at a real wait and the native root whose keys it keeps.
    pub fn blocked_prompt(&self) -> Option<(TurnId, u64)> {
        match self.owner_turns.input_owner? {
            InputOwner::Waiting(id, root) => Some((id, root)),
            InputOwner::Reading(_) => None,
        }
    }

    /// The turns waiting for a suffix, each with its own native frame.
    pub fn parked_prefixes(&self) -> impl Iterator<Item = (TurnId, u64)> + '_ {
        self.owner_turns.waiting.iter().filter_map(|(&id, turn)| match turn.wait.as_ref()?.site {
            WaitSite::Prefix(root) => Some((id, root)),
            _ => None,
        })
    }

    /// Readiness is level-triggered. Another reader may already have drained
    /// the descriptor whose first wake we retained for the burial metric.
    pub(crate) fn prompt_peer_ready(&self) -> bool {
        self.turn_claims.handoffs_pending() || self.owner_turns.all().any(|turn| {
            turn.ready_at.is_some() && turn.wait.as_ref().is_some_and(|wait| wait.ready_at(crate::host::monotonic()).is_some())
        })
    }
}

impl ParkedTurn {
    pub(super) fn dispatching(&self, process: Value) -> bool {
        // HOST(dynamic:saved): park_bindings saved each callback's process.
        self.callbacks.iter().any(|&i| self.mutator.dynamic[i].1 == process)
    }

    /// The idle pass must not run a waiting command's callback outside
    /// its dynamic extent. An unnamed wait owns only inputs it polled,
    /// never a process started later by a peer.
    pub(super) fn reads_channel(&self, fd: WaitSource) -> bool {
        let Some(wait) = &self.wait else { return false };
        match wait.processes {
            Some(ProcessPoll::All(None)) => wait.fds.binary_search_by_key(&fd, |&(channel, _)| channel).is_ok(),
            named => named.and_then(ProcessPoll::reserved) == Some(fd),
        }
    }

    fn process_poll(&self) -> Option<ProcessPoll> {
        self.wait.as_ref()?.processes
    }

    pub(super) fn pumps_output(&self, channel: Option<WaitSource>) -> bool {
        match self.process_poll() {
            Some(ProcessPoll::All(_)) => true,
            Some(ProcessPoll::Only(fd)) => channel == Some(fd),
            None => false,
        }
    }

    /// The buffer its command runs for, if a command's.
    pub(super) fn owner(&self) -> Option<Value> {
        self.owner
    }

    /// The buffer whose claim it waits for, if it parked on one.
    pub(super) fn wait_claim(&self) -> Option<ClaimKey> {
        self.wait.as_ref().and_then(|wait| wait.claim)
    }

    fn visit_roots(&mut self, visit: &mut impl FnMut(&mut Value)) {
        self.input.visit_values(visit);
        self.command_variables.iter_mut().for_each(&mut *visit);
        visit(&mut self.current);
        visit(&mut self.quit_flag);
        if let Some(queues) = &mut self.queues { queues.visit_roots(visit); }
        if let Some(owner) = &mut self.owner { visit(owner); }
        let mutator = &mut self.mutator;
        visit(&mut mutator.command_point.1);
        mutator.external_roots.iter_mut().for_each(&mut *visit);
        mutator.parked_bases.iter_mut().flatten().for_each(&mut *visit);
        // HOST(dynamic:saved): parked bindings are traced as the active ones are
        for (slot, value, owner, _) in &mut mutator.dynamic {
            visit(value);
            visit(owner);
            visit(&mut Value::reference(*slot + 1, 7));
        }
        if let Some(escape) = &mut mutator.propagated_escape { escape.visit_values(visit); }
        for handler in &mut mutator.signal_handlers { handler.visit_values(visit); }
        mutator.backtrace.visit_values(visit);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_report_the_first_live_buffer_with_the_claimed_id() {
        use romacs_core::{BufferId, Step};

        let mut vm = Vm::new();
        for id in [7, 3, 6, 4] {
            let step = vm.run_turn(TurnId(id), "(accept-process-output nil 5)").unwrap();
            assert!(matches!(step, Step::Waiting(_)));
        }
        let [first, second, _unassigned] = ["first", "second", "unassigned"].map(|name| vm.create_named_buffer(name, false).unwrap());
        let id = vm.assign_busy_buffer_id(first).unwrap();
        vm.buffer_state_mut(second).unwrap().display_id = id;
        let wanted = ClaimKey::Buffer(BufferId(id));
        for (turn, claim) in [(7, wanted), (3, ClaimKey::Buffer(BufferId(0))), (6, ClaimKey::Feature(42)), (4, wanted)] {
            vm.owner_turns.waiting.get_mut(&TurnId(turn)).unwrap().wait = Some(WaitRecord::claim(claim));
        }
        let waits = |buffer| [(3, None), (4, buffer), (6, None), (7, buffer)];
        assert_eq!(vm.turn_waits(), waits(Some(first)));
        vm.buffer_state_mut(first).unwrap().live = false;
        assert_eq!(vm.turn_waits(), waits(Some(second)));
        vm.buffer_state_mut(second).unwrap().live = false;
        assert_eq!(vm.turn_waits(), waits(None));
    }

    #[test]
    fn an_assigned_owner_id_leaves_the_buffer_clean() {
        let mut vm = Vm::new();
        let buffer = vm.create_named_buffer("owner-read", false).unwrap();
        let id = vm.assign_busy_buffer_id(buffer).unwrap();
        let index = buffer.index(0).unwrap() - 1;
        vm.objects.forget_store(index);
        assert!(!vm.objects.stored_into(index));
        assert_eq!(vm.busy_buffer_id(buffer), Some(id));
        assert!(!vm.objects.stored_into(index));
    }

    #[test]
    fn waiters_signal_makes_the_registered_source_readable() {
        let mut waiters = Waiters::default();
        let wait = waiters.listen(WaitRecord::prompt()).unwrap();
        assert_eq!(crate::subprocess::poll_now(&wait.fds).unwrap(), [0]);
        waiters.signal();
        assert_eq!(crate::subprocess::poll_now(&wait.fds).unwrap(), [READABLE]);
    }
}
