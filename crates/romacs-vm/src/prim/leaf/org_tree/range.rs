//! Batch position shifting (Phase 2) and range collection for Org AVL caches.
#![forbid(unsafe_code)]

use std::cmp::Ordering;

use crate::numbers::bignum_ops::IntResult;

use super::{
    Fault, HotSyms, Kind, Known, Leaf, MAX_AVL_DEPTH, NODE_DATA, NODE_LEFT, NODE_RIGHT, Out,
    POLL_MASK, SLOT_BEGIN, SLOT_CACHED, SLOT_CONTENTS_BEGIN, SLOT_CONTENTS_END, SLOT_END,
    SLOT_PARENT, SLOT_POST_AFFILIATED, SLOT_ROBUST_BEGIN, SLOT_ROBUST_END, SLOT_STRUCTURE,
    STD_PROP_LEN, SyncCtx, Value, add_offset, cache_key, compare_ints, compare_keys,
    corrupted_tree, element_type, find_parray, is_integer, node_slots, plist_find_cell_polled,
    read_std_prop, tree_dummyroot, write_std_prop,
};

const MASK_BEGIN: u8 = 1 << 0;
const MASK_POST_AFFILIATED: u8 = 1 << 1;
const MASK_CONTENTS_BEGIN: u8 = 1 << 2;
const MASK_CONTENTS_END: u8 = 1 << 3;
const MASK_END: u8 = 1 << 4;
const MASK_ROBUST_BEGIN: u8 = 1 << 5;
const MASK_ROBUST_END: u8 = 1 << 6;
const MASK_STRUCTURE: u8 = 1 << 7;
const MASK_ALL: u8 = 0xFF;

const MAX_PARENT_CHAIN: usize = 4096;

/// Symbols used by shift and range operations (resolved once per range call).
#[derive(Clone, Copy)]
struct RangeSyms {
    hot: HotSyms,
    plain_list: Value,
    headline: Value,
    kw_fragile_cache: Value,
    done: Value,
    next_request: Value,
    threshold: Value,
    budget: Value,
    obsolete: Value,
    bad_org_data_parent: Value,
}

impl RangeSyms {
    fn resolve(cx: &mut Leaf<'_>) -> Self {
        Self {
            hot: HotSyms::resolve(cx),
            plain_list: cx.known_symbol(Known::OrgPlainList),
            headline: cx.known_symbol(Known::OrgHeadline),
            kw_fragile_cache: cx.known_symbol(Known::OrgFragileCache),
            done: cx.known_symbol(Known::OrgDone),
            next_request: cx.known_symbol(Known::OrgNextRequest),
            threshold: cx.known_symbol(Known::OrgThreshold),
            budget: cx.known_symbol(Known::OrgBudget),
            obsolete: cx.known_symbol(Known::OrgObsolete),
            bad_org_data_parent: cx.known_symbol(Known::OrgBadOrgDataParent),
        }
    }
}

/// Fixed-capacity stack for in-order AVL traversal: zero heap allocation.
struct NodeStack {
    entries: [Value; MAX_AVL_DEPTH],
    len: usize,
}

impl NodeStack {
    #[inline]
    fn new() -> Self {
        Self { entries: [Value::NIL; MAX_AVL_DEPTH], len: 0 }
    }

    #[inline]
    fn push(&mut self, node: Value) -> Result<(), Fault> {
        if self.len >= MAX_AVL_DEPTH {
            return Err(corrupted_tree());
        }
        self.entries[self.len] = node;
        self.len += 1;
        Ok(())
    }

    #[inline]
    fn pop(&mut self) -> Option<Value> {
        if self.len == 0 {
            return None;
        }
        self.len -= 1;
        Some(self.entries[self.len])
    }
}

/// Arguments for `romacs--org-tree-shift-range`.
#[derive(Clone, Copy)]
pub(crate) struct ShiftRangeSpec {
    pub(crate) tree: Value,
    pub(crate) start_key: Value,
    pub(crate) next_key: Value,
    pub(crate) threshold: Value,
    pub(crate) offset: i64,
    pub(crate) parent: Value,
    pub(crate) sync: SyncCtx,
    pub(crate) greater_elements: Value,
    pub(crate) max_nodes: Value,
}

/// Arguments for `romacs--org-tree-collect-range`.
#[derive(Clone, Copy)]
pub(crate) struct CollectRangeSpec {
    pub(crate) tree: Value,
    pub(crate) from_pos: Value,
    pub(crate) to_pos: Value,
    pub(crate) types: Value,
    pub(crate) sync: SyncCtx,
    pub(crate) after_element: Value,
}

/// Cached properties of the active parent during Phase 2 re-parenting.
#[derive(Clone, Copy)]
struct ParentInfo {
    elem: Value,
    is_greater: bool,
    is_org_data: bool,
    begin: Value,
    end: Value,
    cbeg: Value,
    cend: Value,
    structure: Value,
}

impl ParentInfo {
    fn load(
        cx: &mut Leaf<'_>,
        syms: &HotSyms,
        parent: Value,
        greater_filter: Option<&[Value]>,
    ) -> Result<Option<Self>, Fault> {
        if parent == Value::NIL {
            return Ok(None);
        }
        let ptype = element_type(cx, parent);
        let is_greater = greater_filter.is_none_or(|list| list.contains(&ptype));
        Ok(Some(Self {
            elem: parent,
            is_greater,
            is_org_data: ptype == syms.org_data,
            begin: read_std_prop(cx, syms, parent, SLOT_BEGIN, Known::OrgBegin)?,
            end: read_std_prop(cx, syms, parent, SLOT_END, Known::OrgEnd)?,
            cbeg: read_std_prop(cx, syms, parent, SLOT_CONTENTS_BEGIN, Known::OrgContentsBegin)?,
            cend: read_std_prop(cx, syms, parent, SLOT_CONTENTS_END, Known::OrgContentsEnd)?,
            structure: read_std_prop(cx, syms, parent, SLOT_STRUCTURE, Known::OrgStructure)?,
        }))
    }
}

/// Filter parsed from the TYPES argument of `romacs--org-tree-collect-range`.
enum TypeFilter {
    All,
    One(Value),
    Many(Vec<Value>),
}

impl TypeFilter {
    fn parse(cx: &mut Leaf<'_>, types: Value) -> Result<Self, Fault> {
        if types == Value::NIL {
            Ok(Self::All)
        } else if cx.kind(types) == Kind::Symbol {
            Ok(Self::One(types))
        } else {
            Ok(Self::Many(cx.list_elements(types)?))
        }
    }

    #[inline]
    fn matches(&self, el_type: Value) -> bool {
        match self {
            Self::All => true,
            Self::One(t) => *t == el_type,
            Self::Many(list) => list.contains(&el_type),
        }
    }
}

fn shift_plain_list_structure(
    cx: &mut Leaf<'_>,
    syms: &RangeSyms,
    element: Value,
    offset: i64,
) -> Result<(), Fault> {
    if element_type(cx, element) != syms.plain_list {
        return Ok(());
    }
    let parent = read_std_prop(cx, &syms.hot, element, SLOT_PARENT, Known::OrgParent)?;
    if element_type(cx, parent) == syms.hot.item {
        return Ok(());
    }
    let mut tail = read_std_prop(cx, &syms.hot, element, SLOT_STRUCTURE, Known::OrgStructure)?;
    let mut tortoise = tail;
    let mut steps: usize = 0;
    while let Some((item, rest)) = cx.pair(tail) {
        shift_structure_item(cx, item, offset)?;
        tail = rest;
        if tail == tortoise {
            return Err(Fault::Circular(tail));
        }
        steps += 1;
        if steps & POLL_MASK == 0 {
            if steps.is_power_of_two() {
                tortoise = tail;
            }
            cx.native_poll()?;
        }
    }
    if tail != Value::NIL {
        return Err(Fault::Wrong("listp", tail));
    }
    Ok(())
}

fn shift_structure_item(cx: &mut Leaf<'_>, item: Value, offset: i64) -> Result<(), Fault> {
    let Some((pos0, mut rest)) = cx.pair(item) else {
        return Err(Fault::Wrong("consp", item));
    };
    let shifted0 = add_offset(cx, pos0, offset)?;
    cx.setcar(item, shifted0)?;
    for _ in 0..5 {
        let Some((_, next)) = cx.pair(rest) else {
            return Err(Fault::Wrong("consp", rest));
        };
        rest = next;
    }
    let Some((pos6, _)) = cx.pair(rest) else {
        return Err(Fault::Wrong("consp", rest));
    };
    let shifted6 = add_offset(cx, pos6, offset)?;
    cx.setcar(rest, shifted6)?;
    Ok(())
}

fn clear_fragile_cache(cx: &mut Leaf<'_>, syms: &RangeSyms, element: Value) -> Result<(), Fault> {
    let Some((_, rest)) = cx.pair(element) else { return Ok(()) };
    let Some((plist, _)) = cx.pair(rest) else { return Ok(()) };
    if let Some(cell) = plist_find_cell_polled(cx, plist, syms.kw_fragile_cache)? {
        cx.setcar(cell, Value::NIL)?;
    }
    Ok(())
}

fn try_shift_parray_fast(
    cx: &mut Leaf<'_>,
    syms: &HotSyms,
    parray: Value,
    offset: i64,
    mask: u8,
) -> Result<bool, Fault> {
    let Some(slots) = cx.vector_slots(parray) else { return Ok(false) };
    if slots.len() < STD_PROP_LEN {
        return Ok(false);
    }
    let specs: [(u8, usize, bool); 7] = [
        (MASK_BEGIN, SLOT_BEGIN, false),
        (MASK_POST_AFFILIATED, SLOT_POST_AFFILIATED, false),
        (MASK_CONTENTS_BEGIN, SLOT_CONTENTS_BEGIN, true),
        (MASK_CONTENTS_END, SLOT_CONTENTS_END, true),
        (MASK_END, SLOT_END, false),
        (MASK_ROBUST_BEGIN, SLOT_ROBUST_BEGIN, true),
        (MASK_ROBUST_END, SLOT_ROBUST_END, true),
    ];
    let mut updates: [(usize, Value); 7] = [(0, Value::NIL); 7];
    let mut count = 0;
    for (bit, slot, optional) in specs {
        if mask & bit == 0 {
            continue;
        }
        let raw = slots[slot];
        if raw == Value::NIL || raw == syms.ast_nil {
            if optional {
                continue;
            }
            return Err(Fault::Wrong("number-or-marker-p", Value::NIL));
        }
        let Some(sum) = raw.integer_value().and_then(|n| n.checked_add(offset)).and_then(Value::fixnum) else {
            return Ok(false);
        };
        updates[count] = (slot, sum);
        count += 1;
    }
    let out = cx.vector_slots_mut(parray)?;
    for &(slot, val) in &updates[..count] {
        out[slot] = val;
    }
    Ok(true)
}

fn shift_slot_general(
    cx: &mut Leaf<'_>,
    syms: &HotSyms,
    element: Value,
    slot: usize,
    kw: Known,
    offset: i64,
    optional: bool,
) -> Result<(), Fault> {
    let val = read_std_prop(cx, syms, element, slot, kw)?;
    if val == Value::NIL {
        return if optional { Ok(()) } else { Err(Fault::Wrong("number-or-marker-p", Value::NIL)) };
    }
    let shifted = add_offset(cx, val, offset)?;
    write_std_prop(cx, syms, element, slot, shifted)
}

fn shift_element_inner(
    cx: &mut Leaf<'_>,
    syms: &RangeSyms,
    element: Value,
    offset: i64,
    mask: u8,
    clear_fragile: bool,
) -> Result<(), Fault> {
    if offset != 0 && mask & MASK_STRUCTURE != 0 {
        shift_plain_list_structure(cx, syms, element, offset)?;
    }
    if clear_fragile {
        clear_fragile_cache(cx, syms, element)?;
    }
    if offset == 0 {
        return Ok(());
    }
    if let Some(parray) = find_parray(cx, &syms.hot, element)?
        && try_shift_parray_fast(cx, &syms.hot, parray, offset, mask)?
    {
        return Ok(());
    }
    let specs: [(u8, usize, Known, bool); 7] = [
        (MASK_BEGIN, SLOT_BEGIN, Known::OrgBegin, false),
        (MASK_END, SLOT_END, Known::OrgEnd, false),
        (MASK_POST_AFFILIATED, SLOT_POST_AFFILIATED, Known::OrgPostAffiliated, false),
        (MASK_CONTENTS_BEGIN, SLOT_CONTENTS_BEGIN, Known::OrgContentsBegin, true),
        (MASK_CONTENTS_END, SLOT_CONTENTS_END, Known::OrgContentsEnd, true),
        (MASK_ROBUST_BEGIN, SLOT_ROBUST_BEGIN, Known::OrgRobustBegin, true),
        (MASK_ROBUST_END, SLOT_ROBUST_END, Known::OrgRobustEnd, true),
    ];
    for (bit, slot, kw, optional) in specs {
        if mask & bit != 0 {
            shift_slot_general(cx, &syms.hot, element, slot, kw, offset, optional)?;
        }
    }
    Ok(())
}

#[inline]
fn push_left_spine(cx: &Leaf<'_>, stack: &mut NodeStack, mut node: Value) -> Result<(), Fault> {
    while node != Value::NIL {
        let slots = node_slots(cx, node)?;
        stack.push(node)?;
        node = slots[NODE_LEFT];
    }
    Ok(())
}

fn seek_key_lower_bound(
    cx: &mut Leaf<'_>,
    syms: &HotSyms,
    sync: SyncCtx,
    mut node: Value,
    start_key: Value,
) -> Result<NodeStack, Fault> {
    let mut stack = NodeStack::new();
    for _ in 0..MAX_AVL_DEPTH {
        if node == Value::NIL {
            return Ok(stack);
        }
        let slots = node_slots(cx, node)?;
        let key = cache_key(cx, syms, sync, slots[NODE_DATA])?;
        if compare_keys(cx, key, start_key)? == Ordering::Less {
            node = slots[NODE_RIGHT];
        } else {
            stack.push(node)?;
            node = slots[NODE_LEFT];
        }
    }
    Err(corrupted_tree())
}

fn advance_parent(
    cx: &mut Leaf<'_>,
    syms: &HotSyms,
    mut pinfo: Option<ParentInfo>,
    begin: Value,
    greater_filter: Option<&[Value]>,
) -> Result<Option<ParentInfo>, Fault> {
    for _ in 0..MAX_PARENT_CHAIN {
        let Some(info) = pinfo else { return Ok(None) };
        if compare_ints(cx, info.end, begin)? == Ordering::Greater {
            return Ok(Some(info));
        }
        let next = read_std_prop(cx, syms, info.elem, SLOT_PARENT, Known::OrgParent)?;
        pinfo = ParentInfo::load(cx, syms, next, greater_filter)?;
    }
    Err(Fault::Error("Cyclic :parent chain in Org cache".into()))
}

fn is_obsolete_under_parent(
    cx: &mut Leaf<'_>,
    syms: &HotSyms,
    data: Value,
    begin: Value,
    pinfo: &ParentInfo,
) -> Result<bool, Fault> {
    if !pinfo.is_greater {
        return Ok(true);
    }
    if pinfo.cbeg != Value::NIL && compare_ints(cx, begin, pinfo.cbeg)? == Ordering::Less {
        return Ok(true);
    }
    if pinfo.cend != Value::NIL && compare_ints(cx, begin, pinfo.cend)? != Ordering::Less {
        return Ok(true);
    }
    let data_end = read_std_prop(cx, syms, data, SLOT_END, Known::OrgEnd)?;
    if compare_ints(cx, data_end, pinfo.end)? == Ordering::Greater {
        return Ok(true);
    }
    let contents_end = read_std_prop(cx, syms, data, SLOT_CONTENTS_END, Known::OrgContentsEnd)?;
    if contents_end != Value::NIL && compare_ints(cx, contents_end, pinfo.cend)? == Ordering::Greater {
        return Ok(true);
    }
    Ok(false)
}

fn maybe_reparent(
    cx: &mut Leaf<'_>,
    syms: &RangeSyms,
    data: Value,
    pinfo: &ParentInfo,
) -> Result<bool, Fault> {
    if pinfo.elem == data {
        return Ok(false);
    }
    let old_parent = read_std_prop(cx, &syms.hot, data, SLOT_PARENT, Known::OrgParent)?;
    let needs = if old_parent == Value::NIL {
        true
    } else {
        let old_beg = read_std_prop(cx, &syms.hot, old_parent, SLOT_BEGIN, Known::OrgBegin)?;
        if compare_ints(cx, old_beg, pinfo.begin)? == Ordering::Less {
            true
        } else {
            old_parent != pinfo.elem
                && read_std_prop(cx, &syms.hot, old_parent, SLOT_CACHED, Known::OrgCached)? == Value::NIL
        }
    };
    if !needs {
        return Ok(false);
    }
    if pinfo.is_org_data && element_type(cx, data) != syms.headline {
        return Ok(true);
    }
    write_std_prop(cx, &syms.hot, data, SLOT_PARENT, pinfo.elem)?;
    if pinfo.structure != Value::NIL
        && read_std_prop(cx, &syms.hot, data, SLOT_STRUCTURE, Known::OrgStructure)? != Value::NIL
    {
        write_std_prop(cx, &syms.hot, data, SLOT_STRUCTURE, pinfo.structure)?;
    }
    Ok(false)
}

fn seek_collect_start(
    cx: &mut Leaf<'_>,
    syms: &HotSyms,
    sync: SyncCtx,
    mut node: Value,
    from_fix: Option<i64>,
    after_key: Option<Value>,
) -> Result<NodeStack, Fault> {
    let mut stack = NodeStack::new();
    let prune_from = from_fix.map(|fp| fp.saturating_sub(2));
    for _ in 0..MAX_AVL_DEPTH {
        if node == Value::NIL {
            return Ok(stack);
        }
        let slots = node_slots(cx, node)?;
        let data = slots[NODE_DATA];
        let skip_left = if let Some(ak) = after_key {
            let key = cache_key(cx, syms, sync, data)?;
            compare_keys(cx, key, ak)? != Ordering::Greater
        } else {
            false
        };
        let skip_pos = if let (false, Some(lim)) = (skip_left, prune_from) {
            read_std_prop(cx, syms, data, SLOT_BEGIN, Known::OrgBegin)?
                .integer_value()
                .is_some_and(|b| b < lim)
        } else {
            false
        };
        if skip_left || skip_pos {
            node = slots[NODE_RIGHT];
        } else {
            stack.push(node)?;
            node = slots[NODE_LEFT];
        }
    }
    Err(corrupted_tree())
}

fn parse_max_nodes(max_nodes: Value) -> Result<Option<usize>, Fault> {
    if max_nodes == Value::NIL {
        return Ok(None);
    }
    let Some(n) = max_nodes.integer_value() else {
        return Err(Fault::Wrong("integerp", max_nodes));
    };
    if n <= 0 {
        return Err(Fault::Range1(max_nodes));
    }
    Ok(usize::try_from(n).ok())
}

fn shift_range_step(
    cx: &mut Leaf<'_>,
    syms: &RangeSyms,
    spec: &ShiftRangeSpec,
    data: Value,
    key: Value,
    pinfo: &mut Option<ParentInfo>,
    greater_filter: Option<&[Value]>,
) -> Result<Option<Value>, Fault> {
    shift_element_inner(cx, syms, data, spec.offset, MASK_ALL, false)?;
    if pinfo.is_some_and(|info| info.elem == data) {
        *pinfo = ParentInfo::load(cx, &syms.hot, data, greater_filter)?;
    }
    let begin = read_std_prop(cx, &syms.hot, data, SLOT_BEGIN, Known::OrgBegin)?;
    *pinfo = advance_parent(cx, &syms.hot, *pinfo, begin, greater_filter)?;
    if pinfo.is_none() && spec.offset == 0 {
        return Ok(Some(cx.list(&[syms.done, Value::NIL])));
    }
    if let Some(info) = *pinfo {
        if is_obsolete_under_parent(cx, &syms.hot, data, begin, &info)? {
            return Ok(Some(cx.list(&[syms.obsolete, data, key, info.elem])));
        }
        if maybe_reparent(cx, syms, data, &info)? {
            return Ok(Some(cx.list(&[syms.bad_org_data_parent, data, key, info.elem])));
        }
    }
    Ok(None)
}

fn shift_range_loop(
    cx: &mut Leaf<'_>,
    syms: &RangeSyms,
    spec: &ShiftRangeSpec,
    root: Value,
    greater_filter: Option<&[Value]>,
    max_nodes: Option<usize>,
) -> Out {
    let mut stack = seek_key_lower_bound(cx, &syms.hot, spec.sync, root, spec.start_key)?;
    let mut pinfo = ParentInfo::load(cx, &syms.hot, spec.parent, greater_filter)?;
    let (mut exit_flag, mut visited, mut shifted) = (false, 0usize, 0usize);
    while let Some(node) = stack.pop() {
        visited += 1;
        if visited & POLL_MASK == 0 {
            cx.native_poll()?;
        }
        let slots = node_slots(cx, node)?;
        let data = slots[NODE_DATA];
        let key = cache_key(cx, &syms.hot, spec.sync, data)?;
        if spec.next_key != Value::NIL && compare_keys(cx, key, spec.next_key)? != Ordering::Less {
            return Ok(cx.list(&[syms.next_request, pinfo.map_or(Value::NIL, |p| p.elem)]));
        }
        if exit_flag {
            return Ok(cx.list(&[syms.threshold, key, pinfo.map_or(Value::NIL, |p| p.elem)]));
        }
        if max_nodes.is_some_and(|limit| shifted >= limit) {
            return Ok(cx.list(&[syms.budget, key, pinfo.map_or(Value::NIL, |p| p.elem)]));
        }
        if let Some(early) =
            shift_range_step(cx, syms, spec, data, key, &mut pinfo, greater_filter)?
        {
            return Ok(early);
        }
        shifted += 1;
        let begin = read_std_prop(cx, &syms.hot, data, SLOT_BEGIN, Known::OrgBegin)?;
        if spec.threshold != Value::NIL
            && compare_ints(cx, begin, spec.threshold)? == Ordering::Greater
        {
            exit_flag = true;
        }
        push_left_spine(cx, &mut stack, slots[NODE_RIGHT])?;
    }
    Ok(cx.list(&[syms.done, pinfo.map_or(Value::NIL, |p| p.elem)]))
}

fn collect_range_loop(
    cx: &mut Leaf<'_>,
    syms: &HotSyms,
    spec: &CollectRangeSpec,
    root: Value,
    filter: &TypeFilter,
    after_key: Option<Value>,
) -> Out {
    let stop_fix = spec.to_pos.integer_value().map(|tp| tp.saturating_add(2));
    let mut stack = seek_collect_start(
        cx, syms, spec.sync, root, spec.from_pos.integer_value(), after_key,
    )?;
    let mut out = Vec::new();
    let mut visited: usize = 0;
    while let Some(node) = stack.pop() {
        visited += 1;
        if visited & POLL_MASK == 0 {
            cx.native_poll()?;
        }
        let slots = node_slots(cx, node)?;
        let data = slots[NODE_DATA];
        let begin = read_std_prop(cx, syms, data, SLOT_BEGIN, Known::OrgBegin)?;
        if stop_fix.is_some_and(|lim| begin.integer_value().is_some_and(|b| b >= lim)) {
            break;
        }
        let after_ok = match after_key {
            None => true,
            Some(ak) => {
                let key = cache_key(cx, syms, spec.sync, data)?;
                compare_keys(cx, key, ak)? == Ordering::Greater
            }
        };
        let from_ok =
            spec.from_pos == Value::NIL || compare_ints(cx, begin, spec.from_pos)? != Ordering::Less;
        let to_ok =
            spec.to_pos == Value::NIL || compare_ints(cx, begin, spec.to_pos)? == Ordering::Less;
        if after_ok && from_ok && to_ok && filter.matches(element_type(cx, data)) {
            out.push(data);
        }
        push_left_spine(cx, &mut stack, slots[NODE_RIGHT])?;
    }
    build_list_polled(cx, out)
}

fn build_list_polled(cx: &mut Leaf<'_>, out: Vec<Value>) -> Out {
    let mut acc = Value::NIL;
    for (i, val) in out.into_iter().rev().enumerate() {
        if i & POLL_MASK == 0 {
            cx.native_poll()?;
        }
        acc = cx.cons(val, acc);
    }
    Ok(acc)
}

impl Leaf<'_> {
    /// Return the monotonic VM counter of char-table mutations (including `modify-syntax-entry`).
    pub(crate) fn char_table_writes_value(&mut self) -> Value {
        let n = self.vm.char_table_writes();
        i64::try_from(n)
            .ok()
            .and_then(Value::fixnum)
            .unwrap_or_else(|| self.int_result(IntResult::from_i128(i128::from(n))))
    }

    /// Return the monotonic count of writes to watched syntax-descriptor conses.
    /// When `watch_props` is true, ensure current-buffer `syntax-table` text-property
    /// conses are watched first (polling quit if interrupted).
    pub(crate) fn syntax_cons_writes_value(&mut self, watch_props: bool) -> Out {
        if watch_props {
            self.quittable(|cx| {
                let index = cx.vm.buffer_index().map_err(Fault::Error)?;
                let stop = cx.native_stop();
                let stopped = if let crate::data::Object::Buffer(text) = &cx.vm.objects[index] {
                    let generation = text.syntax_unset_cache().1;
                    if text.syntax.borrow().watched_prop_gen == generation {
                        false
                    } else if super::super::syntax_scan::view::watch_syntax_properties(
                        text, &cx.vm.store_pool, &mut cx.vm.conses, &stop,
                    )
                    .is_err()
                    {
                        true
                    } else {
                        text.syntax.borrow_mut().watched_prop_gen = generation;
                        false
                    }
                } else {
                    false
                };
                if stopped {
                    cx.native_poll()?;
                }
                Ok(())
            })?;
        }
        let n = i128::from(self.vm.conses.watch.stores(crate::list_index::Kind::Syntax as usize))
            + i128::from(self.vm.conses.watch.stores(crate::list_index::Kind::SyntaxTable as usize));
        Ok(i64::try_from(n)
            .ok()
            .and_then(Value::fixnum)
            .unwrap_or_else(|| self.int_result(IntResult::from_i128(n))))
    }

    /// Shift position properties of ELEMENT by OFFSET, matching `org-element--cache-shift-positions`.
    pub(crate) fn org_tree_shift_element(
        &mut self,
        element: Value,
        offset: i64,
        slots_mask: Value,
    ) -> Out {
        let syms = RangeSyms::resolve(self);
        let (mask, clear_fragile) = if slots_mask == Value::NIL {
            (MASK_ALL, false)
        } else {
            let Some(n) = slots_mask.integer_value() else {
                return Err(Fault::Wrong("integerp", slots_mask));
            };
            let bits = u8::try_from(n & 0xFF).unwrap_or(0);
            (bits, true)
        };
        self.quittable(|cx| {
            shift_element_inner(cx, &syms, element, offset, mask, clear_fragile)?;
            Ok(element)
        })
    }

    /// Execute Phase 2 shift & re-parenting over `[START-KEY, NEXT-KEY)` up to THRESHOLD / MAX-NODES.
    pub(crate) fn org_tree_shift_range(&mut self, spec: ShiftRangeSpec) -> Out {
        let syms = RangeSyms::resolve(self);
        let dummy = tree_dummyroot(self, &syms.hot, spec.tree)?;
        if spec.threshold != Value::NIL && !is_integer(self, spec.threshold) {
            return Err(Fault::Wrong("integerp", spec.threshold));
        }
        let max_nodes = parse_max_nodes(spec.max_nodes)?;
        let greater_filter = if spec.greater_elements == Value::NIL {
            None
        } else {
            Some(self.list_elements(spec.greater_elements)?)
        };
        if spec.parent == Value::NIL && spec.offset == 0 {
            return Ok(self.list(&[syms.done, Value::NIL]));
        }
        let root = node_slots(self, dummy)?[NODE_LEFT];
        self.quittable(|cx| {
            shift_range_loop(cx, &syms, &spec, root, greater_filter.as_deref(), max_nodes)
        })
    }

    /// Collect cached elements in `[FROM-POS, TO-POS)` matching TYPES (and strictly after AFTER-ELEMENT).
    pub(crate) fn org_tree_collect_range(&mut self, spec: CollectRangeSpec) -> Out {
        let syms = HotSyms::resolve(self);
        let dummy = tree_dummyroot(self, &syms, spec.tree)?;
        if spec.from_pos != Value::NIL && !is_integer(self, spec.from_pos) {
            return Err(Fault::Wrong("integerp", spec.from_pos));
        }
        if spec.to_pos != Value::NIL && !is_integer(self, spec.to_pos) {
            return Err(Fault::Wrong("integerp", spec.to_pos));
        }
        let filter = TypeFilter::parse(self, spec.types)?;
        if spec.from_pos != Value::NIL
            && spec.to_pos != Value::NIL
            && compare_ints(self, spec.from_pos, spec.to_pos)? != Ordering::Less
        {
            return Ok(Value::NIL);
        }
        let root = node_slots(self, dummy)?[NODE_LEFT];
        self.quittable(|cx| {
            let after_key = if spec.after_element == Value::NIL {
                None
            } else {
                Some(cache_key(cx, &syms, spec.sync, spec.after_element)?)
            };
            collect_range_loop(cx, &syms, &spec, root, &filter, after_key)
        })
    }
}
