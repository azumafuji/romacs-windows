//! Interruptible pre-mutation preparation for bulk multibyte casing:
//! polled point mapping, streaming `BetweenCursor` marker remapping, and
//! chunked order-preserving `Runs` property construction.
use super::batch::{BulkPlan, CaseEdit, PreparedBulk, can_bulk, edit_delta};
use super::{Fault, Leaf};
use crate::data;
use romacs_store::{AnchorId, Bias};

const PREP_POLL_ITEMS: usize = 4096;

fn map_point_byte_polled(
    cx: &mut Leaf<'_>,
    orig_pt: usize,
    edits: &[CaseEdit],
) -> std::result::Result<usize, Fault> {
    let mut delta = 0isize;
    for (idx, e) in edits.iter().enumerate() {
        if idx > 0 && idx % PREP_POLL_ITEMS == 0 {
            cx.native_poll()?;
        }
        if e.in_place { continue; }
        if orig_pt <= e.old_start {
            return Ok(orig_pt.wrapping_add_signed(delta));
        }
        if orig_pt <= e.old_end {
            return Ok(e.old_start.wrapping_add_signed(delta) + e.new_len);
        }
        delta += edit_delta(e);
    }
    Ok(orig_pt.wrapping_add_signed(delta))
}

fn advance_edits_until(
    edits: &[CaseEdit],
    orig: usize,
    ei: &mut usize,
    delta: &mut isize,
    steps: &mut usize,
) -> bool {
    while *ei < edits.len() {
        let e = &edits[*ei];
        if e.in_place {
            *ei += 1;
        } else if e.old_end < orig {
            *delta += edit_delta(e);
            *ei += 1;
        } else {
            return true;
        }
        *steps += 1;
        if *steps >= PREP_POLL_ITEMS {
            return false;
        }
    }
    true
}

fn remap_markers_polled(
    cx: &mut Leaf<'_>,
    index: usize,
    span_start: usize,
    span_end: usize,
    edits: &[CaseEdit],
) -> std::result::Result<Vec<(AnchorId, usize, Bias)>, Fault> {
    let mut cursor = {
        let data::Object::Buffer(b) = &cx.vm.objects[index] else {
            return Err(Fault::Error("buffer required".into()));
        };
        b.store().markers().cursor_between(span_start, span_end)
    };
    let (mut out, mut pending) = (Vec::new(), None);
    let (mut ei, mut delta) = (0usize, 0isize);
    loop {
        let mut steps = 0usize;
        let done = {
            let data::Object::Buffer(b) = &cx.vm.objects[index] else {
                return Err(Fault::Error("buffer required".into()));
            };
            let markers = b.store().markers();
            let mut exhausted = false;
            while steps < PREP_POLL_ITEMS {
                let Some((id, orig, bias)) = pending.take().or_else(|| markers.next_between(&mut cursor)) else {
                    exhausted = true;
                    break;
                };
                if !advance_edits_until(edits, orig, &mut ei, &mut delta, &mut steps) {
                    pending = Some((id, orig, bias));
                    break;
                }
                let new_pos = match edits.get(ei) {
                    Some(e) if orig > e.old_start && orig < e.old_end => e.old_start.wrapping_add_signed(delta),
                    Some(e) if orig == e.old_end => e.old_start.wrapping_add_signed(delta) + e.new_len,
                    _ => orig.wrapping_add_signed(delta),
                };
                out.try_reserve(1).map_err(|_| Fault::Error("Memory exhausted".into()))?;
                out.push((id, new_pos, bias));
                steps += 1;
            }
            exhausted
        };
        if done { break; }
        cx.native_poll()?;
    }
    Ok(out)
}

fn push_prop_run(
    runs: &mut Vec<(usize, romacs_store::PropSet<crate::store_val::StoreVal>)>,
    len: usize,
    set: romacs_store::PropSet<crate::store_val::StoreVal>,
) -> std::result::Result<(), Fault> {
    use romacs_store::runs::Masked;
    if let Some(last) = runs.last_mut() && last.1.same_order(&set) {
        last.0 += len;
        return Ok(());
    }
    runs.try_reserve(1)
        .map_err(|_| Fault::Error("Memory exhausted".into()))?;
    runs.push((len, set));
    Ok(())
}

fn flush_prop_chunk(
    acc: &mut Option<romacs_store::Runs<romacs_store::PropSet<crate::store_val::StoreVal>>>,
    runs: &mut Vec<(usize, romacs_store::PropSet<crate::store_val::StoreVal>)>,
) {
    if runs.is_empty() { return; }
    let chunk = romacs_store::Runs::from_runs(runs.drain(..));
    match acc {
        Some(existing) => existing.join(chunk),
        None => *acc = Some(chunk),
    }
}

fn build_spliced_props_polled(
    cx: &mut Leaf<'_>,
    index: usize,
    plan: &BulkPlan,
) -> std::result::Result<Option<romacs_store::Runs<romacs_store::PropSet<crate::store_val::StoreVal>>>, Fault> {
    let empty = matches!(&cx.vm.objects[index], data::Object::Buffer(b) if b.store().props_is_empty());
    if empty {
        return Ok(None);
    }
    let (mut acc, mut runs, mut cursor, mut steps) = (None, Vec::new(), plan.span_start, 0usize);
    for e in &plan.edits {
        steps += 1;
        if steps >= PREP_POLL_ITEMS || runs.len() >= PREP_POLL_ITEMS {
            flush_prop_chunk(&mut acc, &mut runs);
            steps = 0;
            cx.native_poll()?;
        }
        if e.in_place { continue; }
        if cursor < e.old_start {
            collect_prop_runs_polled(cx, index, cursor..e.old_start, &mut acc, &mut runs, &mut steps)?;
        }
        if e.new_len > 0 {
            let data::Object::Buffer(b) = &cx.vm.objects[index] else {
                return Err(Fault::Error("buffer required".into()));
            };
            push_prop_run(&mut runs, e.new_len, b.store().props_at(e.old_start))?;
        }
        cursor = e.old_end;
    }
    if cursor < plan.span_end {
        collect_prop_runs_polled(cx, index, cursor..plan.span_end, &mut acc, &mut runs, &mut steps)?;
    }
    flush_prop_chunk(&mut acc, &mut runs);
    Ok(Some(acc.unwrap_or_default()))
}

fn collect_prop_runs_polled(
    cx: &mut Leaf<'_>,
    index: usize,
    range: std::ops::Range<usize>,
    acc: &mut Option<romacs_store::Runs<romacs_store::PropSet<crate::store_val::StoreVal>>>,
    runs: &mut Vec<(usize, romacs_store::PropSet<crate::store_val::StoreVal>)>,
    steps: &mut usize,
) -> std::result::Result<(), Fault> {
    let mut at = range.start;
    while at < range.end {
        let next = {
            let data::Object::Buffer(b) = &cx.vm.objects[index] else {
                return Err(Fault::Error("buffer required".into()));
            };
            let mut end = at;
            for (seg, set) in b.store().prop_runs(at..range.end) {
                push_prop_run(runs, seg.len(), set.clone())?;
                end = seg.end;
                *steps += 1;
                if *steps >= PREP_POLL_ITEMS || runs.len() >= PREP_POLL_ITEMS {
                    break;
                }
            }
            end
        };
        if next <= at { break; }
        at = next;
        if *steps >= PREP_POLL_ITEMS || runs.len() >= PREP_POLL_ITEMS {
            flush_prop_chunk(acc, runs);
            *steps = 0;
            cx.native_poll()?;
        }
    }
    Ok(())
}

/// Pre-compute remapped markers and spliced property runs inside the
/// interruptible planning phase before live buffer mutation or undo starts.
pub(super) fn prepare_bulk_apply(
    cx: &mut Leaf<'_>,
    plan: &mut BulkPlan,
) -> std::result::Result<(), Fault> {
    let index = cx.vm.buffer_index().map_err(Fault::Error)?;
    if !plan.has_change || plan.all_in_place || !can_bulk(cx.vm, index) {
        return Ok(());
    }
    let orig_pt = {
        let data::Object::Buffer(b) = &cx.vm.objects[index] else {
            return Err(Fault::Error("buffer required".into()));
        };
        b.point.0
    };
    let new_pt = map_point_byte_polled(cx, orig_pt, &plan.edits)?;
    let remapped = remap_markers_polled(cx, index, plan.span_start, plan.span_end, &plan.edits)?;
    let spliced_props = build_spliced_props_polled(cx, index, plan)?;
    plan.prepared = Some(PreparedBulk { new_pt, remapped, spliced_props });
    Ok(())
}
