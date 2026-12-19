//! keyboard.c `adjust_point_for_property`, invisible text. Only a completed
//! command adjusts point. A Lisp motion within that command sees the text.
use super::{Known, get, step};
use crate::Value;
use crate::prim::{Fault, Leaf};

type R<T> = Result<T, Fault>;

fn position(n: i64) -> R<Value> {
    Value::integer(n).map_err(Fault::Error)
}

/// An invisible range. An ellipsis or an overlay string gives the two
/// ends distinct places on screen.
struct Hidden {
    start: i64,
    end: i64,
    ellipsis: bool,
}

impl Hidden {
    /// Entering from outside stops at the near edge. Once there, cross
    /// the run, taking one visible step if both edges look the same.
    fn landing(&self, [point, low, high]: [i64; 3], old: i64, modified: bool,
               mut inherits: impl FnMut(i64) -> R<bool>) -> R<i64> {
        let (start, end) = (self.start, self.end);
        let forward = point > old;
        let (near, far) = if forward { (start, end) } else { (end, start) };
        let edge = if point == start || point == end {
            point
        } else if (start..=end).contains(&old) {
            far
        } else {
            near
        };
        if modified || self.ellipsis { return Ok(edge); }
        if edge == far {
            if old != near { return Ok(far); }
            return Ok(if forward { (end + 1).min(high) } else { (start - 1).max(low) });
        }
        // Prefer the edge where inserted text would be visible.
        Ok(if inherits(near)? && !inherits(far)? { far } else { near })
    }
}

pub(super) fn after_command(cx: &mut Leaf<'_>, buffer: Value, tick: Value, old: Value) -> R<()> {
    let vm = cx.vm_mut();
    if vm.buffer_cell() != buffer { return Ok(()); }
    let key = vm.known_symbol(Known::Invisible);
    let text = vm.current_text().map_err(Fault::Error)?;
    let at = text.point();
    let bounds = text.accessible();
    if at <= bounds.start || at >= bounds.end { return Ok(()); }
    if text.multibyte() {
        if vm.char_property_absent(buffer, key, at.0 - 1..at.0 + 1) { return Ok(()); }
    } else if let Some(crate::data::Object::ByteBuffer(b)) = vm.object_if(buffer)
        && b.store().props_is_empty() && vm.overlay_store(buffer).is_none_or(|s| s.overlay_values.is_empty())
        && vm.textget_variables().1 == Value::NIL { return Ok(()); }
    let window = vm.selected_window_value().map_err(Fault::Error)?;
    if vm.window(window).map_err(Fault::Error)?.buffer != buffer
        || get(vm, Known::CompositionBreakAtPoint) != Value::NIL
        || get(vm, Known::DisablePointAdjustment) != Value::NIL
        || get(vm, Known::GlobalDisablePointAdjustment) != Value::NIL { return Ok(()); }
    let old = old.as_integer().map_err(Fault::Error)?;
    let positions @ [point, _, _] = cx.point_positions()?;
    if point == old { return Ok(()); }
    let Some(run) = cx.quittable(|cx| hidden(cx, buffer, window, key, positions))? else { return Ok(()) };
    let display = cx.known_symbol(Known::Display);
    let spec = cx.vm_mut().get_char_property_values(position(run.start)?, display, window).map_err(Fault::Error)?;
    if cx.display_replaces(spec) { return Ok(()); }
    let modified = step::modified_tick(cx.vm_mut())? != tick;
    let target = run.landing(positions, old, modified, |p| {
        let prop = cx.get_pos_property(position(p)?, key, window)?;
        Ok(prop != Value::NIL && cx.invisible_kind(prop)? != 0)
    })?;
    if target != point { cx.goto_char_position(target)?; }
    Ok(())
}

/// Walk only the relevant property and overlay boundaries, joining
/// adjacent hidden runs even when different properties hide them.
fn hidden(cx: &mut Leaf<'_>, buffer: Value, window: Value, key: Value, [point, low, high]: [i64; 3]) -> R<Option<Hidden>> {
    cx.vm_mut().mirror_shown(buffer).map_err(Fault::Error)?;
    let keys = cx.vm_mut().deciding_keys(key).map_err(Fault::Error)?;
    let mut run = Hidden { start: point, end: point, ellipsis: false };
    for (edge, limit) in [(&mut run.end, high), (&mut run.start, low)] {
        let forward = limit > point;
        for steps in 1u32.. {
            if *edge == limit { break; }
            if steps.is_multiple_of(1024) { cx.native_poll()?; }
            let at = position(if forward { *edge } else { *edge - 1 })?;
            let (prop, overlay) = cx.vm_mut().get_char_property_and_overlay_values(at, key, window).map_err(Fault::Error)?;
            if prop == Value::NIL { break; }
            let kind = cx.invisible_kind(prop)?;
            if kind == 0 { break; }
            run.ellipsis |= kind > 1 || overlay_strings(cx, overlay)?;
            *edge = if forward {
                cx.vm_mut().next_keys_change(buffer, (*edge, limit), &keys)
            } else {
                cx.vm_mut().previous_keys_change(buffer, (*edge, limit), &keys)
            }.map_err(Fault::Error)?;
        }
    }
    Ok((run.start < run.end).then_some(run))
}

fn overlay_strings(cx: &mut Leaf<'_>, overlay: Value) -> R<bool> {
    if overlay == Value::NIL { return Ok(false); }
    for name in [Known::BeforeString, Known::AfterString] {
        let key = cx.known_symbol(name);
        if cx.vm_mut().overlay_get(overlay, key).map_err(Fault::Error)? != Value::NIL { return Ok(true); }
    }
    Ok(false)
}
