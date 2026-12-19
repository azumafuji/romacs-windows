//! keyboard.c `read_key_sequence`, as the Lisp port had it (its per-source
//! rules, translation order, fallbacks, fake prefixes, delayed
//! `switch-frame`, prefix help and reader hooks), but following each event
//! through the maps taken at GNU's three points (DESIGN §2.2): when the
//! sequence is replayed, when its first real event arrives, and when the
//! current buffer changed while `read_char` waited.
//!
//! A read's state is its `KeyseqFrame`, in its activation on `Reads`, so a
//! read nested in a filter, a translation or an input method leaves it as it
//! is and the collector traces and moves what it holds. A leaf makes at most
//! one write to a watched variable, as its last effect, in the Lisp port's
//! order, so each watcher runs where the Lisp reader's `setq` ran it.
mod frame;
mod mouse;

pub(super) use frame::KeyseqFrame;
use super::keyremap::{self, KEYTRAN, Lookup};
use super::read_char::{self, CharArgs};
use super::{Done, M, Known, Store, call, escape, signal, step, store, var};
use crate::brand::Gc;
use crate::gc::RootFrame;
use crate::prim::{Kind, Leaf, ReadCall};
use crate::{Value, Vm, threaded};

/// `romacs--read-key-sequence` DONT-DOWNCASE-LAST COMMAND
/// CAN-RETURN-SWITCH-FRAME, the command loop's read: the events read, or
/// nil at the end of an executing keyboard macro. It sets
/// `romacs--key-sequence-command` and `romacs--key-sequence-remapped`.
pub(crate) fn read_key_sequence(call: ReadCall<'_, '_, '_, '_>) -> bool {
    let place = super::place(&call);
    let ReadCall { m, gc, out, .. } = call;
    let flags = m.leaf(place, |vm, place| {
        let flag = |i| super::arg(vm, place, i) != Value::NIL;
        (flag(0), flag(1), flag(2))
    });
    super::activation(m, gc, out, |m, mut gc, at| {
        super::ensure_lisp_half(m, gc.by_ref(), at)?;
        read(m, gc, at, flags, out)
    })
}

/// `read-key-sequence` and `read-key-sequence-vector` (keyboard.c
/// `read_key_sequence_vs`): PROMPT CONTINUE-ECHO DONT-DOWNCASE-LAST
/// CAN-RETURN-SWITCH-FRAME CMD-LOOP, the keys as a vector, or with STRING as
/// `make_event_array` gives them.
pub(crate) fn read_key_sequence_vs(call: ReadCall<'_, '_, '_, '_>, string: bool) -> bool {
    let place = super::place(&call);
    let ReadCall { m, gc, out, .. } = call;
    super::activation(m, gc, out, |m, mut gc, at| {
        super::ensure_lisp_half(m, gc.by_ref(), at)?;
        vs(m, gc, at, place, out)?;
        m.leaf((out, string), |vm, (out, string)| {
            let keys = vm.rooted(out, 0);
            if string {
                let events = if keys == Value::NIL { Vec::new() } else {
                    Leaf::new(vm).vector_values(keys).map_err(|fault| signal(vm, fault))?
                };
                let keys = crate::prim::prims::keyboard::event_array(&mut Leaf::new(vm), &events);
                vm.set_rooted(out, 0, keys);
            } else if keys == Value::NIL {
                // A direct vector read returns [] at the end of a macro.
                let empty = Leaf::new(vm).vector(&[]);
                vm.set_rooted(out, 0, empty);
            }
            Ok(())
        })
    })
}

/// `read_key_sequence_vs`: the prompt shown (interactive reads only) while
/// the caller's keys stand, then the keys reset unless CONTINUE-ECHO, then
/// the read with the input method's two variables bound.
fn vs<'b>(m: &mut M<'_, 'b>, mut gc: Gc<'_, 'b>, at: usize, place: (usize, usize), out: &RootFrame) -> Done<()> {
    let (continue_echo, cmd_loop, flags, prompt) = m.leaf(place, |vm, place| {
        let prompt = super::arg(vm, place, 0);
        let cx = Leaf::new(vm);
        if prompt != Value::NIL && !matches!(cx.kind(prompt), Kind::String | Kind::Bytes) {
            signal(vm, crate::prim::Fault::Wrong("stringp", prompt));
            return Err(());
        }
        let flag = |i| super::arg(vm, place, i) != Value::NIL;
        let (continue_echo, dont_downcase_last, can_return, cmd_loop) = (flag(1), flag(2), flag(3), flag(4));
        // `read_key_sequence` (keyboard.c:10993): an interactive read shows
        // PROMPT now, unlogged.
        let show = prompt != Value::NIL && var(vm, Known::ExecutingKbdMacro) == Value::NIL && var(vm, Known::Noninteractive) == Value::NIL;
        Ok((continue_echo, cmd_loop, (dont_downcase_last, false, can_return), show.then(|| vm.root_frame(&[prompt]))))
    })?;
    if let Some(prompt) = prompt {
        let shown = super::call_bound(m, gc.by_ref(), at, &["message-log-max"], &prompt, |_, _| Ok(vec![Value::NIL]), |vm, prompt| {
            let format = vm.make_lisp_string(b"%s".to_vec(), false);
            Ok(vec![vm.known_symbol(Known::Message), format, vm.rooted(prompt, 0)])
        });
        m.leaf(prompt, Vm::drop_frame);
        shown?;
    }
    if !continue_echo {
        m.leaf((), |vm, ()| vm.store_stream(Store::Keys(&[], 0)));
    }
    // Only the command loop's own reads give the input method the echo area.
    let values = m.leaf(cmd_loop, |vm, cmd_loop| {
        let flag = if cmd_loop { Value::NIL } else { Value::TRUE };
        vm.root_frame(&[flag, flag])
    });
    let names = &["input-method-exit-on-first-char", "input-method-use-echo-area"];
    super::bound(m, gc, names, values, |m, gc| read(m, gc, at, flags, out))
}

/// Read into OUT while the evaluator is idle so a `C-g` typed mid-sequence
/// or during hooks queues as key 7 in order. Even on escape, discard the
/// read state and run the end hooks once if the sequence started. Only an
/// escape from a hook can replace the one already pending.
pub(super) fn read<'b>(m: &mut M<'_, 'b>, mut gc: Gc<'_, 'b>, at: usize, flags: (bool, bool, bool), out: &RootFrame) -> Done<()> {
    let (prev, resuming) = m.leaf((at, flags), |vm, (at, flags)| {
        let prev = vm.mutator.quit.busy_state();
        if prev != crate::quit::BusyState::Idle { vm.pause_busy(); }
        if at == 0 && let Some(prefix) = vm.reads.prefix.take() {
            vm.reads.act(at).keyseq = Some(*prefix);
            return (prev.as_u8(), true);
        }
        let decode = var(vm, Known::InputDecodeMap);
        let slot = vm.known_slot(Known::LocalFunctionKeyMap);
        let function = match vm.variable_value(slot) {
            Ok(map) if map != Value::UNBOUND => map,
            _ => var(vm, Known::FunctionKeyMap),
        };
        let translate = var(vm, Known::KeyTranslationMap);
        let start = vm.streams().keys(vm.stream()).len();
        vm.store_stream(Store::SingleStart(start));
        vm.reads.act(at).keyseq = Some(KeyseqFrame::new(flags, start, [decode, function, translate]));
        (prev.as_u8(), false)
    });
    let outcome = body(m, gc.by_ref(), at, out, resuming);
    // A walk an escape left at its filter, and a write it left, are dropped.
    let started = m.leaf(at, |vm, at| {
        let act = vm.reads.act(at);
        act.walk.clear();
        act.write = None;
        act.keyseq.take().is_some_and(|frame| frame.started)
    });
    let ended = if started { end_hooks(m, gc, outcome.is_err()) } else { Ok(()) };
    if prev != crate::quit::BusyState::Idle.as_u8() {
        m.leaf(prev, |vm, prev| vm.restore_busy_state(crate::quit::BusyState::from_u8(prev)));
    }
    outcome.and(ended)
}

/// `romacs--sequence-end-functions`, with an escape pending (ESCAPING)
/// kept across them.
fn end_hooks<'b>(m: &mut M<'_, 'b>, gc: Gc<'_, 'b>, escaping: bool) -> Done<()> {
    if !m.leaf((), |vm, ()| var(vm, Known::RomacsSequenceEndFunctions) != Value::NIL) { return Ok(()); }
    super::non_command_scope(m, gc, |m, gc| {
        let frame = m.leaf((), |vm, ()| {
            let hooks = [vm.known_symbol(Known::RunHooks), vm.known_symbol(Known::RomacsSequenceEndFunctions)];
            vm.root_frame(&hooks)
        });
        let then = |vm: &mut Vm, (): (), value: crate::Result<Value>| value.map(|_| ()).map_err(|error| escape(vm, error));
        let ended = if escaping {
            threaded::call_frame_keeping_escape(m, gc, &frame, (), then)
        } else {
            threaded::call_frame(m, gc, &frame, (), then)
        };
        m.leaf(frame, |vm, frame| {
            vm.drop_frame(frame);
            vm.reads.callouts += 1;
        });
        ended
    })
}

/// No Lisp values travel between leaves. A handoff lends the untouched
/// prompt to a parked turn and skips all the normal result writes.
enum Next {
    Read,
    Replay,
    Finish(Completion),
    HandOff,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Completion {
    Binding,
    PrefixHelp,
    MacroEnd,
}

fn body<'b>(m: &mut M<'_, 'b>, mut gc: Gc<'_, 'b>, depth: usize, out: &RootFrame, mut resuming: bool) -> Done<()> {
    if resuming {
        // A routed cancellation belongs to this reader, not to the key
        // queue. Look while busy, before reading the rest of the sequence.
        super::non_command_scope(m, gc.by_ref(), |m, _| {
            m.leaf((), |vm, ()| vm.stop_at_wait().and_then(|()| vm.quit_fault()).map_err(|fault| super::signal(vm, fault)))
        })?;
    }
    'replay: loop {
        if !std::mem::take(&mut resuming) {
            step(m, gc.by_ref(), depth, depth, |vm, depth| {
                vm.reads.sequence(depth).restart();
                store(vm, depth, Known::LastNonmenuEvent, Value::NIL)
            })?;
            m.leaf(depth, replay_maps)?;
        }
        while m.leaf(depth, reading) {
            if m.leaf(depth, |vm, depth| vm.reads.sequence(depth).drop_unbound()) { continue 'replay; }
            match event(m, gc.by_ref(), depth)? {
                Next::Read => {}
                Next::Replay => continue 'replay,
                Next::Finish(reason) => return finish(m, gc, depth, out, reason),
                Next::HandOff => {
                    m.leaf((depth, out), |vm, (depth, out)| {
                        if !vm.reads.sequence(depth).untouched() {
                            vm.reads.prefix = vm.reads.act(depth).keyseq.take().map(Box::new);
                        }
                        vm.set_rooted(out, 0, Value::NIL);
                    });
                    return Ok(());
                }
            }
        }
        return finish(m, gc, depth, out, Completion::Binding);
    }
}

/// Reset the command keys after the nonmenu watcher. Only a replay with
/// events already available can take maps before reading the first key.
fn replay_maps(vm: &mut Vm, depth: usize) -> Done<()> {
    let f = vm.reads.sequence(depth);
    let start = f.keys_start;
    let events = f.keybuf.get(..f.cursor.mock).unwrap_or_default();
    let first = events.first().copied();
    let second = events.get(1).copied().unwrap_or(Value::NIL);
    vm.store_stream(Store::TruncateKeys(start));
    if let Some(first) = first { take_maps(vm, depth, first, second)?; }
    Ok(())
}

/// GNU `active_maps (FIRST, SECOND)`: follow a click where it happened,
/// but only maps taken at point can also answer command remappings.
fn take_maps(vm: &mut Vm, depth: usize, first: Value, second: Value) -> Done<()> {
    let position = mouse::position(&mut Leaf::new(vm), first, second);
    let maps = vm.current_active_maps(true, position).map_err(|fault| signal(vm, fault))?;
    let keymap = vm.known_symbol(Known::Keymap);
    let binding = Leaf::new(vm).cons(keymap, maps);
    let callouts = vm.reads.callouts;
    let c = &mut vm.reads.sequence(depth).cursor;
    c.binding = binding;
    c.maps = (position == Value::NIL).then_some((maps, callouts));
    Ok(())
}

/// A first event, a prefix or an unbound sequence awaiting translation.
fn reading(vm: &mut Vm, depth: usize) -> bool {
    let c = &vm.reads.sequence(depth).cursor;
    if c.n == 0 { return true; }
    if c.binding == Value::NIL { return c.scans[KEYTRAN].start < c.n; }
    let binding = c.binding;
    Leaf::new(vm).keymapp(binding)
}

enum Arrival {
    Event { buffer_changed: bool },
    Delayed,
    HandOff,
}

/// Only a fresh event runs hooks and can change the maps in the wait.
/// A delayed switch or fake prefix retries at the same stream position.
fn event<'b>(m: &mut M<'_, 'b>, mut gc: Gc<'_, 'b>, depth: usize) -> Done<Next> {
    let start = m.leaf((), |vm, ()| vm.streams().keys(vm.stream()).len());
    loop {
        let replayed = m.leaf((depth, start), |vm, (depth, start)| {
            vm.store_stream(Store::TruncateKeys(start));
            let Some(key) = vm.reads.sequence(depth).reread() else { return false; };
            vm.store_stream(Store::PushKey(key));
            true
        });
        if !replayed {
            if m.leaf((), |vm, ()| var(vm, Known::ExecutingKbdMacro) != Value::NIL
                && read_char::at_end_of_macro(vm) && !read_char::unread_p(vm)) {
                return Ok(Next::Finish(Completion::MacroEnd));
            }
            match wait(m, gc.by_ref(), depth)? {
                Arrival::HandOff => {
                    m.leaf(start, |vm, start| vm.store_stream(Store::TruncateKeys(start)));
                    return Ok(Next::HandOff);
                }
                Arrival::Delayed => continue,
                Arrival::Event { buffer_changed } => {
                    run_read_hooks(m, gc.by_ref(), depth)?;
                    if m.leaf((depth, buffer_changed), after_wait)? { return Ok(Next::Replay); }
                }
            }
        }
        if !m.leaf(depth, |vm, depth| {
            let key = vm.reads.sequence(depth).key;
            mouse::area(&mut Leaf::new(vm), key).is_some_and(|area| vm.reads.sequence(depth).prefix_click(area))
        }) { return lookup(m, gc, depth, start); }
    }
}

/// A clean command prefix can be restored after help. Capture the current
/// buffer separately so a wait that changes it can request a replay.
fn prepare_read(vm: &mut Vm, depth: usize) -> RootFrame {
    let f = vm.reads.sequence(depth);
    f.checkpoint = None;
    if f.options.command && f.cursor.n > 0 && var(vm, Known::RomacsPrefixHelpFunctions) != Value::NIL
        && var(vm, Known::UnreadCommandEvents) == Value::NIL && var(vm, Known::ExecutingKbdMacro) == Value::NIL
        && var(vm, Known::InhibitRecordChar) == Value::NIL {
        let nonmenu = var(vm, Known::LastNonmenuEvent);
        let events = if var(vm, Known::DefiningKbdMacro) == Value::NIL { Value::NIL } else { var(vm, Known::RomacsKbdMacroEvents) };
        let keys = vm.streams().keys(vm.stream()).to_vec();
        let start = vm.streams().single_key_start(vm.stream());
        vm.reads.sequence(depth).checkpoint(nonmenu, events, keys, start);
    }
    let buffer = vm.buffer_cell();
    vm.root_frame(&[buffer])
}

/// The quit watcher can change the event. Classify it only after that write.
fn wait<'b>(m: &mut M<'_, 'b>, mut gc: Gc<'_, 'b>, depth: usize) -> Done<Arrival> {
    let before = m.leaf(depth, prepare_read);
    let method = m.leaf((), |vm, ()| var(vm, Known::LastNonmenuEvent) == Value::NIL);
    let read = read_char::read_char(m, gc.by_ref(), depth, CharArgs { seconds: None, method, keymap_read: true });
    if read.is_ok() && m.leaf(depth, |vm, depth| vm.reads.handing_off(depth)) {
        m.leaf(before, Vm::drop_frame);
        return Ok(Arrival::HandOff);
    }
    let cleared = read_char::clear_read_quit(m, gc, depth, read);
    let changed = m.leaf((depth, before, read.and(cleared)), |vm, (depth, before, result)| -> Done<Option<bool>> {
        let [buffer] = vm.release_frame(before);
        result?;
        let key = vm.reads.act(depth).result;
        let f = vm.reads.sequence(depth);
        if (f.cursor.n > 0 || !f.options.can_return_switch_frame) && switch_frame_p(&mut Leaf::new(vm), key) {
            vm.reads.sequence(depth).delayed = key;
            return Ok(None);
        }
        if depth == 0 && vm.reads.prompt == super::stream::Prompt::Peer {
            vm.reads.prompt = super::stream::Prompt::Prefix;
        }
        let f = vm.reads.sequence(depth);
        f.key = key;
        f.raw.push(key);
        f.keybuf.push(key);
        Ok(Some(buffer != vm.buffer_cell()))
    })?;
    Ok(changed.map_or(Arrival::Delayed, |buffer_changed| Arrival::Event { buffer_changed }))
}

fn after_wait(vm: &mut Vm, (depth, changed): (usize, bool)) -> Done<bool> {
    let f = vm.reads.sequence(depth);
    if f.cursor.n == 0 {
        let key = f.key;
        take_maps(vm, depth, key, Value::NIL)?;
        return Ok(false);
    }
    if changed { f.cursor.mock = f.cursor.n + 1; }
    Ok(changed)
}

/// Run `romacs--key-read-functions` and (once per sequence)
/// `romacs--sequence-start-functions`, each in its own `NonCommand` scope
/// only when the hook is non-nil.
fn run_read_hooks<'b>(m: &mut M<'_, 'b>, mut gc: Gc<'_, 'b>, depth: usize) -> Done<()> {
    if m.leaf((), |vm, ()| var(vm, Known::RomacsKeyReadFunctions) != Value::NIL) {
        super::non_command_scope(m, gc.by_ref(), |m, gc| {
            call(m, gc, depth, depth, |vm, depth| {
                let key = vm.reads.sequence(depth).key;
                Ok(vec![vm.known_symbol(Known::RunHookWithArgs), vm.known_symbol(Known::RomacsKeyReadFunctions), key])
            })
        })?;
    }
    if !m.leaf(depth, |vm, depth| std::mem::replace(&mut vm.reads.sequence(depth).started, true))
        && m.leaf((), |vm, ()| var(vm, Known::RomacsSequenceStartFunctions) != Value::NIL) {
        super::non_command_scope(m, gc, |m, gc| {
            call(m, gc, depth, (), |vm, ()| {
                Ok(vec![vm.known_symbol(Known::RunHooks), vm.known_symbol(Known::RomacsSequenceStartFunctions)])
            })
        })?;
    }
    Ok(())
}

/// Whether KEY is a `switch-frame` or `select-window` event.
fn switch_frame_p(cx: &mut Leaf<'_>, key: Value) -> bool {
    let Some((head, _)) = cx.pair(key) else { return false };
    head == cx.known_symbol(Known::SwitchFrame) || head == cx.known_symbol(Known::SelectWindow)
}

/// Each simpler candidate follows the same binding. Only a successful
/// reduction changes the key, never the raw record or the command keys.
fn lookup<'b>(m: &mut M<'_, 'b>, mut gc: Gc<'_, 'b>, depth: usize, start: usize) -> Done<Next> {
    loop {
        keyremap::walk(m, gc.by_ref(), depth, Lookup::Event)?;
        let retry = m.leaf(depth, |vm, depth| {
            if vm.reads.act(depth).result != Value::NIL { return None; }
            let key = vm.reads.sequence(depth).key;
            match mouse::reduce(&mut Leaf::new(vm), key)? {
                mouse::Reduction::Retry(click) => {
                    vm.reads.sequence(depth).key = click;
                    Some(true)
                }
                mouse::Reduction::Drop => Some(false),
            }
        });
        match retry {
            None => break,
            Some(true) => {}
            Some(false) => {
                let replay = m.leaf((depth, start), |vm, (depth, start)| {
                    let replay = vm.reads.sequence(depth).drop_click();
                    vm.store_stream(Store::TruncateKeys(start));
                    replay
                });
                return Ok(if replay { Next::Replay } else { Next::Read });
            }
        }
    }
    step(m, gc.by_ref(), depth, depth, |vm, depth| {
        let binding = vm.reads.act(depth).result;
        let key = vm.reads.sequence(depth).follow(binding);
        store(vm, depth, Known::LastNonmenuEvent, key)
    })?;
    m.leaf(depth, |vm, depth| {
        let keys = vm.streams().keys(vm.stream()).len();
        let n = vm.reads.sequence(depth).cursor.n;
        vm.store_stream(Store::SingleStart(keys.saturating_sub(n)));
    });
    if keyremap::translate(m, gc.by_ref(), depth)? { return Ok(Next::Replay); }
    fallbacks(m, gc, depth)
}

/// Integer upcase/shift fallback comes before prefix help, shifted
/// function keys after it. Only retry after the last translation settles.
fn fallbacks<'b>(m: &mut M<'_, 'b>, gc: Gc<'_, 'b>, depth: usize) -> Done<Next> {
    let replay = m.leaf(depth, |vm, depth| {
        let f = vm.reads.sequence(depth);
        let c = &f.cursor;
        if c.binding != Value::NIL { return Some(false); }
        let (key, n, settled) = (f.key, c.n, c.scans[KEYTRAN].start >= c.n);
        // Even while a translation is pending, the reader interns
        // the unshifted name. Only a settled key can be retried.
        let lower = if var(vm, Known::TranslateUpperCaseKeyBindings) == Value::NIL { None } else {
            unshifted(&mut Leaf::new(vm), key).filter(|_| settled)
        };
        if n > 1 && (lower.is_none() || key.integer_value().is_none()) {
            let help = var(vm, Known::HelpChar);
            let events = var(vm, Known::HelpEventList);
            if help_event_p(&Leaf::new(vm), key, help, events) { return None; }
        }
        if let Some(lower) = lower { vm.reads.sequence(depth).shift_down(lower); }
        Some(lower.is_some())
    });
    match replay {
        Some(true) => Ok(Next::Replay),
        Some(false) => Ok(Next::Read),
        None => prefix_help(m, gc, depth),
    }
}

/// EVENT without its shift: an upper-case character's lower case, a
/// shifted one's unshifted, or a symbol's name without `S-`. None for
/// another event.
fn unshifted(cx: &mut Leaf<'_>, event: Value) -> Option<Value> {
    if let Some(c) = event.integer_value() {
        let down = |c: i64| cx.case_convert(Value::integer(c).unwrap_or(Value::NIL), true).ok().and_then(Value::integer_value).unwrap_or(c);
        return keyremap::unshifted_char(c, down).and_then(|c| Value::integer(c).ok());
    }
    if cx.kind(event) != Kind::Symbol || event == Value::NIL { return None; }
    let name = cx.symbol_name(event).ok()?;
    keyremap::unshifted_name(&name).map(|name| cx.intern(&name))
}

/// keyboard.c `help_char_p` of the event's head: `help-char` or a member of
/// `help-event-list`.
fn help_event_p(cx: &Leaf<'_>, event: Value, help_char: Value, mut tail: Value) -> bool {
    let head = cx.pair(event).map_or(event, |(head, _)| head);
    if cx.eql(head, help_char) { return true; }
    while let Some((item, rest)) = cx.pair(tail) {
        if item == head { return true; }
        tail = rest;
    }
    false
}

/// Offer a clean prefix to the hook. A taken help key rewinds the read.
fn prefix_help<'b>(m: &mut M<'_, 'b>, mut gc: Gc<'_, 'b>, depth: usize) -> Done<Next> {
    if m.leaf(depth, |vm, depth| vm.reads.sequence(depth).can_restore()) {
        super::non_command_scope(m, gc.by_ref(), |m, gc| {
            call(m, gc, depth, depth, |vm, depth| {
                let f = vm.reads.sequence(depth);
                let (prefix, key) = (f.keybuf[..f.cursor.n - 1].to_vec(), f.key);
                let run = vm.known_symbol(Known::RunHookWithArgsUntilSuccess);
                let hook = vm.known_symbol(Known::RomacsPrefixHelpFunctions);
                Ok(vec![run, hook, Leaf::new(vm).vector_from(prefix), key])
            })
        })?;
        if m.leaf(depth, |vm, depth| vm.reads.act(depth).result != Value::NIL) {
            restore(m, gc, depth)?;
            return Ok(Next::Read);
        }
    }
    Ok(Next::Finish(Completion::PrefixHelp))
}

/// A taken help key: the read goes on as before it came, in the Lisp
/// port's order: the macro being defined forgets the entry this read
/// stored, the read's own state comes back, then `last-nonmenu-event`, then
/// the command keys and their start, as they were.
fn restore<'b>(m: &mut M<'_, 'b>, mut gc: Gc<'_, 'b>, depth: usize) -> Done<()> {
    step(m, gc.by_ref(), depth, depth, |vm, depth| {
        let f = vm.reads.sequence(depth);
        let (Some(macro_events), key) = (f.checkpoint.as_ref().map(|c| c.macro_events), f.key) else { return Ok(()) };
        if var(vm, Known::DefiningKbdMacro) == Value::NIL { return Ok(()); }
        let events = var(vm, Known::RomacsKbdMacroEvents);
        let unstored = Leaf::new(vm).pair(events).is_some_and(|(head, rest)| head == key && rest == macro_events);
        if unstored { store(vm, depth, Known::RomacsKbdMacroEvents, macro_events)?; }
        Ok(())
    })?;
    step(m, gc.by_ref(), depth, depth, |vm, depth| {
        let f = vm.reads.sequence(depth);
        let Some(nonmenu) = f.restore() else { return Ok(()); };
        store(vm, depth, Known::LastNonmenuEvent, nonmenu)
    })?;
    m.leaf(depth, |vm, depth| {
        if let Some(c) = vm.reads.sequence(depth).checkpoint.take() {
            vm.store_stream(Store::Keys(&c.keys, c.single_start));
        }
    });
    Ok(())
}

/// Finalize the sequence before publishing the command. GNU's shift write
/// tells no watcher. The command and its remapping each have their own step.
fn finish<'b>(m: &mut M<'_, 'b>, mut gc: Gc<'_, 'b>, depth: usize, out: &RootFrame, reason: Completion) -> Done<()> {
    let symbol = step(m, gc.by_ref(), depth, depth, move |vm, depth| {
        let command = complete(vm, depth, reason)?;
        let symbol = command != Value::NIL && Leaf::new(vm).kind(command) == Kind::Symbol;
        vm.reads.sequence(depth).cursor.binding = command;
        store(vm, depth, Known::RomacsKeySequenceCommand, command)?;
        Ok(symbol)
    })?;
    if symbol { keyremap::remap(m, gc.by_ref(), depth)?; }
    step(m, gc, depth, (depth, symbol), |vm, (depth, symbol)| {
        let remapped = if symbol { vm.reads.act(depth).result } else { Value::NIL };
        store(vm, depth, Known::RomacsKeySequenceRemapped, remapped)
    })?;
    m.leaf((depth, out), move |vm, (depth, out)| {
        let keys = if reason == Completion::MacroEnd { Value::NIL } else {
            let keys = std::mem::take(&mut vm.reads.sequence(depth).keybuf);
            Leaf::new(vm).vector_from(keys)
        };
        vm.set_rooted(out, 0, keys);
    });
    Ok(())
}

/// Preserve events a translation supplied past the binding, then leave
/// delayed switch-frame for the next read and transfer the raw keys.
fn complete(vm: &mut Vm, depth: usize, reason: Completion) -> Done<Value> {
    let command = match reason {
        Completion::Binding => vm.reads.sequence(depth).cursor.binding,
        Completion::PrefixHelp => var(vm, Known::PrefixHelpCommand),
        Completion::MacroEnd => Value::NIL,
    };
    if reason != Completion::MacroEnd {
        if vm.reads.sequence(depth).finish_shift() {
            super::put(vm, Known::ThisCommandKeysShiftTranslated, Value::TRUE)?;
        }
        let f = vm.reads.sequence(depth);
        let c = &f.cursor;
        let rest = f.keybuf.get(c.n..c.mock).unwrap_or_default().to_vec();
        f.keybuf.truncate(c.n.max(c.mock));
        for event in rest { vm.store_stream(Store::PushKey(event)); }
    }
    let f = vm.reads.sequence(depth);
    let (delayed, raw) = (f.delayed, std::mem::take(&mut f.raw));
    vm.set_unread_switch_frame(delayed);
    vm.store_stream(Store::RawKeys(raw));
    Ok(command)
}
