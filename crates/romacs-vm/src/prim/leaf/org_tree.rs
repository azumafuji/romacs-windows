//! Native AVL tree and Org element cache operations (`org-element.el`).
//! Operates directly on standard `avl-tree-` records (`#s(avl-tree- [root nil nil 0] cmpfun)`)
//! and 4-slot `avl-tree--node` vectors `[left right data balance]`, preserving 100%
//! interoperability with `avl-tree.el` and `org-persist`.
#![forbid(unsafe_code)]

use std::cmp::Ordering;

use super::{Fault, Kind, Known, Leaf, Out, Value};
use crate::numbers::bignum_ops::IntResult;

mod range;

pub(crate) use range::{CollectRangeSpec, ShiftRangeSpec};

pub(super) const SLOT_BEGIN: usize = 0;
pub(super) const SLOT_POST_AFFILIATED: usize = 1;
pub(super) const SLOT_CONTENTS_BEGIN: usize = 2;
pub(super) const SLOT_CONTENTS_END: usize = 3;
pub(super) const SLOT_END: usize = 4;
pub(super) const SLOT_CACHED: usize = 9;
pub(super) const SLOT_SYNC_KEY: usize = 10;
pub(super) const SLOT_ROBUST_BEGIN: usize = 11;
pub(super) const SLOT_ROBUST_END: usize = 12;
pub(super) const SLOT_STRUCTURE: usize = 16;
pub(super) const SLOT_PARENT: usize = 17;
const STD_PROP_LEN: usize = 18;

const NODE_LEFT: usize = 0;
const NODE_RIGHT: usize = 1;
const NODE_DATA: usize = 2;
const NODE_BALANCE: usize = 3;

pub(super) const MAX_AVL_DEPTH: usize = 128;
pub(super) const POLL_MASK: usize = 255;

const STD_PROP_NAMES: [&str; STD_PROP_LEN] = [
    ":begin", ":post-affiliated", ":contents-begin", ":contents-end", ":end", ":post-blank",
    ":secondary", ":mode", ":granularity", ":cached", ":org-element--cache-sync-key",
    ":robust-begin", ":robust-end", ":true-level", ":buffer", ":deferred", ":structure", ":parent",
];

/// Minimal hot symbols needed by every `enter`, `delete`, `find`, and `lower-bound` call.
#[derive(Clone, Copy)]
pub(super) struct HotSyms {
    pub(super) avl_tree: Value,
    pub(super) standard_properties: Value,
    pub(super) ast_nil: Value,
    pub(super) item: Value,
    pub(super) table_row: Value,
    pub(super) section: Value,
    pub(super) org_data: Value,
}

impl HotSyms {
    #[inline]
    pub(super) fn resolve(cx: &mut Leaf<'_>) -> Self {
        Self {
            avl_tree: cx.known_symbol(Known::AvlTree),
            standard_properties: cx.known_symbol(Known::StandardProperties),
            ast_nil: cx.known_symbol(Known::OrgElementAstNil),
            item: cx.known_symbol(Known::OrgItem),
            table_row: cx.known_symbol(Known::OrgTableRow),
            section: cx.known_symbol(Known::OrgSection),
            org_data: cx.known_symbol(Known::OrgData),
        }
    }
}

/// Cache synchronization context matching `org-element--cache-sync-keys-value`
/// and `(and org-element--cache-sync-requests t)`.
#[derive(Clone, Copy)]
pub(crate) struct SyncCtx {
    pub(crate) keys_value: Value,
    pub(crate) freeze: bool,
}

/// Fixed-capacity stack for AVL descent paths: zero heap allocation per enter/delete.
struct PathStack {
    entries: [(Value, u8, u8); MAX_AVL_DEPTH],
    len: usize,
}

impl PathStack {
    #[inline]
    fn new() -> Self { Self { entries: [(Value::NIL, 0, 0); MAX_AVL_DEPTH], len: 0 } }

    #[inline]
    fn push(&mut self, parent: Value, branch: usize, dir: usize) -> Result<(), Fault> {
        if self.len >= MAX_AVL_DEPTH {
            return Err(corrupted_tree());
        }
        self.entries[self.len] = (parent, u8::from(branch != 0), u8::from(dir != 0));
        self.len += 1;
        Ok(())
    }

    #[inline]
    fn pop(&mut self) -> Option<(Value, usize, usize)> {
        if self.len == 0 {
            return None;
        }
        self.len -= 1;
        let (p, b, d) = self.entries[self.len];
        Some((p, usize::from(b), usize::from(d)))
    }
}

#[inline]
fn bal_value(balance: i64) -> Value { Value::fixnum(balance).unwrap_or(Value::NIL) }

#[inline]
fn corrupted_tree() -> Fault { Fault::Error("Corrupted or cyclic AVL tree".into()) }

#[inline]
pub(super) fn element_type(cx: &Leaf<'_>, element: Value) -> Value {
    match cx.pair(element) {
        Some((head, _)) if cx.kind(head) == Kind::Symbol => head,
        _ => Value::NIL,
    }
}

/// Scan PLIST for KEY using Brent cycle detection and periodic quit polls.
/// Return the value cons cell `(VAL . REST)` when found, or `None`.
pub(super) fn plist_find_cell_polled(
    cx: &mut Leaf<'_>,
    mut plist: Value,
    key: Value,
) -> Result<Option<Value>, Fault> {
    let (mut tortoise, mut power, mut lam, mut steps) = (plist, 1usize, 0usize, 0usize);
    while let Some((k, after_k)) = cx.pair(plist) {
        let Some((_, next)) = cx.pair(after_k) else { break };
        if k == key {
            return Ok(Some(after_k));
        }
        plist = next;
        if plist == tortoise {
            return Err(Fault::Circular(plist));
        }
        lam += 1;
        if lam == power {
            tortoise = plist;
            power = power.saturating_mul(2);
            lam = 0;
        }
        steps += 1;
        if steps & POLL_MASK == 0 {
            cx.native_poll()?;
        }
    }
    Ok(None)
}

#[inline]
pub(super) fn plist_get_polled(cx: &mut Leaf<'_>, plist: Value, key: Value) -> Out {
    Ok(match plist_find_cell_polled(cx, plist, key)? {
        Some(cell) => cx.pair(cell).map_or(Value::NIL, |(v, _)| v),
        None => Value::NIL,
    })
}

#[inline]
pub(super) fn find_parray(
    cx: &mut Leaf<'_>,
    syms: &HotSyms,
    element: Value,
) -> Result<Option<Value>, Fault> {
    let Some((head, rest)) = cx.pair(element) else { return Ok(None) };
    if cx.kind(head) != Kind::Symbol {
        return Ok(None);
    }
    let Some((plist, _)) = cx.pair(rest) else { return Ok(None) };
    let Some((first_k, after_k)) = cx.pair(plist) else { return Ok(None) };
    if first_k == syms.standard_properties {
        let Some((parray, _)) = cx.pair(after_k) else { return Ok(None) };
        return Ok(cx.is_vector(parray).then_some(parray));
    }
    let candidate = plist_get_polled(cx, plist, syms.standard_properties)?;
    Ok(cx.is_vector(candidate).then_some(candidate))
}

#[inline]
pub(super) fn read_std_prop(
    cx: &mut Leaf<'_>,
    syms: &HotSyms,
    element: Value,
    slot: usize,
    kw: Known,
) -> Out {
    let Some((head, rest)) = cx.pair(element) else { return Ok(Value::NIL) };
    if cx.kind(head) != Kind::Symbol {
        return Ok(Value::NIL);
    }
    let Some((plist, _)) = cx.pair(rest) else { return Ok(Value::NIL) };
    if let Some((first_k, after_k)) = cx.pair(plist)
        && first_k == syms.standard_properties
        && let Some((parray, _)) = cx.pair(after_k)
        && let Some(slots) = cx.vector_slots(parray)
        && let Some(&val) = slots.get(slot)
    {
        return Ok(if val == syms.ast_nil { Value::NIL } else { val });
    }
    read_std_prop_slow(cx, syms, plist, slot, kw)
}

#[cold]
fn read_std_prop_slow(
    cx: &mut Leaf<'_>,
    syms: &HotSyms,
    plist: Value,
    slot: usize,
    kw: Known,
) -> Out {
    let candidate = plist_get_polled(cx, plist, syms.standard_properties)?;
    if let Some(slots) = cx.vector_slots(candidate)
        && let Some(&val) = slots.get(slot)
    {
        return Ok(if val == syms.ast_nil { Value::NIL } else { val });
    }
    let key = cx.known_symbol(kw);
    plist_get_polled(cx, plist, key)
}

pub(super) fn write_std_prop(
    cx: &mut Leaf<'_>,
    syms: &HotSyms,
    element: Value,
    slot: usize,
    value: Value,
) -> Result<(), Fault> {
    if let Some(parray) = find_parray(cx, syms, element)?
        && cx.vector_slots(parray).is_some_and(|s| slot < s.len())
    {
        return vector_set_slot(cx, parray, slot, value);
    }
    write_std_prop_slow(cx, syms, element, slot, value)
}

#[cold]
fn write_std_prop_slow(
    cx: &mut Leaf<'_>,
    syms: &HotSyms,
    element: Value,
    slot: usize,
    value: Value,
) -> Result<(), Fault> {
    let Some((head, rest)) = cx.pair(element) else { return Ok(()) };
    if cx.kind(head) != Kind::Symbol {
        return Ok(());
    }
    let Some((plist, _)) = cx.pair(rest) else {
        return Err(Fault::Wrong("consp", rest));
    };
    let mut vals = Vec::with_capacity(STD_PROP_LEN);
    for name in STD_PROP_NAMES {
        let key = cx.intern(name);
        vals.push(plist_get_polled(cx, plist, key)?);
    }
    if slot < vals.len() {
        vals[slot] = value;
    }
    let parray = cx.vector_from(vals);
    let tail = cx.cons(parray, plist);
    let new_plist = cx.cons(syms.standard_properties, tail);
    cx.setcar(rest, new_plist)?;
    Ok(())
}

#[inline]
pub(super) fn vector_set_slot(
    cx: &mut Leaf<'_>,
    vec: Value,
    slot: usize,
    value: Value,
) -> Result<(), Fault> {
    if !cx.is_vector(vec) {
        return Err(Fault::Wrong("vectorp", vec));
    }
    let object = cx.writable_object(vec)?;
    cx.vm.objects
        .update_element(object, slot, value)
        .map_err(|_| Fault::Range(vec, Value::fixnum(slot).unwrap_or(Value::NIL)))
}

#[inline]
pub(super) fn compare_ints(cx: &Leaf<'_>, a: Value, b: Value) -> Result<Ordering, Fault> {
    if let (Some(x), Some(y)) = (a.integer_value(), b.integer_value()) {
        return Ok(x.cmp(&y));
    }
    let Some(ra) = cx.int_ref(a) else {
        return Err(Fault::Wrong("number-or-marker-p", a));
    };
    let Some(rb) = cx.int_ref(b) else {
        return Err(Fault::Wrong("number-or-marker-p", b));
    };
    Ok(ra.to_bigint().cmp(&rb.to_bigint()))
}

#[inline]
pub(super) fn add_offset(cx: &mut Leaf<'_>, val: Value, offset: i64) -> Out {
    if let Some(n) = val.integer_value() {
        if let Some(sum) = n.checked_add(offset).and_then(Value::fixnum) {
            return Ok(sum);
        }
        return Ok(cx.int_result(IntResult::from_i128(i128::from(n) + i128::from(offset))));
    }
    let Some(r) = cx.int_ref(val) else {
        return Err(Fault::Wrong("number-or-marker-p", val));
    };
    Ok(cx.int_result(IntResult::from_bigint(r.to_bigint() + offset)))
}

#[inline]
pub(super) fn is_integer(cx: &Leaf<'_>, v: Value) -> bool {
    v.integer_value().is_some() || cx.bignum_ref(v).is_some()
}

/// Three-way comparison matching `org-element--cache-key-less-p` in both directions.
#[inline]
pub(super) fn compare_keys(cx: &mut Leaf<'_>, a: Value, b: Value) -> Result<Ordering, Fault> {
    if let (Some(x), Some(y)) = (a.integer_value(), b.integer_value()) {
        return Ok(x.cmp(&y));
    }
    compare_keys_general(cx, a, b)
}

#[cold]
fn compare_keys_general(cx: &mut Leaf<'_>, a: Value, b: Value) -> Result<Ordering, Fault> {
    if is_integer(cx, a) {
        if is_integer(cx, b) {
            return compare_ints(cx, a, b);
        }
        let b_head = cx.pair(b).map_or(Value::NIL, |(car, _)| car);
        return Ok(if compare_ints(cx, a, b_head)? == Ordering::Greater {
            Ordering::Greater
        } else {
            Ordering::Less
        });
    }
    if is_integer(cx, b) {
        let a_head = cx.pair(a).map_or(Value::NIL, |(car, _)| car);
        return Ok(if compare_ints(cx, a_head, b)? == Ordering::Less {
            Ordering::Less
        } else {
            Ordering::Greater
        });
    }
    compare_key_lists(cx, a, b)
}

fn compare_key_lists(cx: &mut Leaf<'_>, mut a: Value, mut b: Value) -> Result<Ordering, Fault> {
    let (mut tort_a, mut tort_b, mut power, mut lam, mut steps) = (a, b, 1usize, 0usize, 0usize);
    loop {
        match (cx.pair(a), cx.pair(b)) {
            (Some((ca, ra)), Some((cb, rb))) => match compare_ints(cx, ca, cb)? {
                Ordering::Equal => {
                    a = ra;
                    b = rb;
                }
                ord => return Ok(ord),
            },
            (None, None) if a == Value::NIL && b == Value::NIL => return Ok(Ordering::Equal),
            (None, Some(_)) if a == Value::NIL => return Ok(Ordering::Less),
            (Some(_), None) if b == Value::NIL => return Ok(Ordering::Greater),
            (None, _) => return Err(Fault::Wrong("listp", a)),
            (Some(_), None) => return Err(Fault::Wrong("listp", b)),
        }
        if a == tort_a {
            return Err(Fault::Circular(a));
        }
        if b == tort_b {
            return Err(Fault::Circular(b));
        }
        lam += 1;
        if lam == power {
            tort_a = a;
            tort_b = b;
            power = power.saturating_mul(2);
            lam = 0;
        }
        steps += 1;
        if steps & POLL_MASK == 0 {
            cx.native_poll()?;
        }
    }
}

/// Compute `org-element--cache-key` for ELEMENT, populating `:org-element--cache-sync-key`
/// when `sync.freeze` is true.
#[inline]
pub(super) fn cache_key(cx: &mut Leaf<'_>, syms: &HotSyms, sync: SyncCtx, element: Value) -> Out {
    let sync_prop = read_std_prop(cx, syms, element, SLOT_SYNC_KEY, Known::OrgCacheSyncKey)?;
    if let Some((ver, key)) = cx.pair(sync_prop)
        && ver == sync.keys_value
        && key != Value::NIL
    {
        return Ok(key);
    }
    let begin = read_std_prop(cx, syms, element, SLOT_BEGIN, Known::OrgBegin)?;
    let el_type = element_type(cx, element);
    let delta = if el_type == syms.item || el_type == syms.table_row {
        1
    } else if el_type == syms.section {
        -1
    } else if el_type == syms.org_data {
        -2
    } else {
        0
    };
    let key = if delta == 0 {
        if !is_integer(cx, begin) {
            return Err(Fault::Wrong("number-or-marker-p", begin));
        }
        begin
    } else {
        add_offset(cx, begin, delta)?
    };
    if sync.freeze {
        let cell = cx.cons(sync.keys_value, key);
        write_std_prop(cx, syms, element, SLOT_SYNC_KEY, cell)?;
    }
    Ok(key)
}

/// Validate an `avl-tree-` record and return its 4-slot dummyroot node vector.
#[inline]
pub(super) fn tree_dummyroot(cx: &Leaf<'_>, syms: &HotSyms, tree: Value) -> Out {
    let Some(slots) = cx.record_slots(tree) else {
        return Err(Fault::Wrong("avl-tree-p", tree));
    };
    if slots.len() < 2 || slots[0] != syms.avl_tree {
        return Err(Fault::Wrong("avl-tree-p", tree));
    }
    let dummy = slots[1];
    if cx.vector_slots(dummy).is_none_or(|v| v.len() != 4) {
        return Err(corrupted_tree());
    }
    Ok(dummy)
}

#[inline]
pub(super) fn node_slots(cx: &Leaf<'_>, node: Value) -> Result<[Value; 4], Fault> {
    let Some(slots) = cx.vector_slots(node) else {
        return Err(corrupted_tree());
    };
    let [l, r, d, b] = *slots else {
        return Err(corrupted_tree());
    };
    Ok([l, r, d, b])
}

#[inline]
fn node_balance(slots: [Value; 4]) -> Result<i64, Fault> {
    let Some(bal) = slots[NODE_BALANCE].integer_value() else {
        return Err(corrupted_tree());
    };
    if (-1..=1).contains(&bal) {
        Ok(bal)
    } else {
        Err(corrupted_tree())
    }
}

fn enter_rotate(
    cx: &mut Leaf<'_>,
    parent: Value,
    branch: usize,
    dir: usize,
    br: Value,
    p1: Value,
) -> Result<(), Fault> {
    let opp = 1 - dir;
    let sgn: i64 = if dir == 0 { -1 } else { 1 };
    let p1_slots = node_slots(cx, p1)?;
    let b1 = node_balance(p1_slots)?;
    let top = if sgn * b1 > 0 {
        vector_set_slot(cx, br, dir, p1_slots[opp])?;
        vector_set_slot(cx, p1, opp, br)?;
        vector_set_slot(cx, br, NODE_BALANCE, bal_value(0))?;
        p1
    } else {
        let p2 = p1_slots[opp];
        let p2_slots = node_slots(cx, p2)?;
        let b2 = node_balance(p2_slots)?;
        vector_set_slot(cx, p1, opp, p2_slots[dir])?;
        vector_set_slot(cx, p2, dir, p1)?;
        vector_set_slot(cx, br, dir, p2_slots[opp])?;
        vector_set_slot(cx, p2, opp, br)?;
        vector_set_slot(cx, br, NODE_BALANCE, bal_value(if sgn * b2 > 0 { -sgn } else { 0 }))?;
        vector_set_slot(cx, p1, NODE_BALANCE, bal_value(if sgn * b2 < 0 { sgn } else { 0 }))?;
        p2
    };
    vector_set_slot(cx, parent, branch, top)?;
    vector_set_slot(cx, top, NODE_BALANCE, bal_value(0))
}

fn enter_balance(cx: &mut Leaf<'_>, parent: Value, branch: usize, dir: usize) -> Result<bool, Fault> {
    let br = node_slots(cx, parent)?[branch];
    let br_slots = node_slots(cx, br)?;
    let bal = node_balance(br_slots)?;
    let sgn: i64 = if dir == 0 { -1 } else { 1 };
    if sgn * bal < 0 {
        vector_set_slot(cx, br, NODE_BALANCE, bal_value(0))?;
        Ok(false)
    } else if bal == 0 {
        vector_set_slot(cx, br, NODE_BALANCE, bal_value(sgn))?;
        Ok(true)
    } else {
        enter_rotate(cx, parent, branch, dir, br, br_slots[dir])?;
        Ok(false)
    }
}

fn del_rotate(
    cx: &mut Leaf<'_>,
    parent: Value,
    branch: usize,
    dir: usize,
    br: Value,
    p1: Value,
) -> Result<bool, Fault> {
    let opp = 1 - dir;
    let sgn: i64 = if dir == 0 { -1 } else { 1 };
    let p1_slots = node_slots(cx, p1)?;
    let b1 = node_balance(p1_slots)?;
    if sgn * b1 <= 0 {
        vector_set_slot(cx, br, opp, p1_slots[dir])?;
        vector_set_slot(cx, p1, dir, br)?;
        vector_set_slot(cx, parent, branch, p1)?;
        if b1 == 0 {
            vector_set_slot(cx, br, NODE_BALANCE, bal_value(-sgn))?;
            vector_set_slot(cx, p1, NODE_BALANCE, bal_value(sgn))?;
            return Ok(false);
        }
        vector_set_slot(cx, br, NODE_BALANCE, bal_value(0))?;
        vector_set_slot(cx, p1, NODE_BALANCE, bal_value(0))?;
        return Ok(true);
    }
    let p2 = p1_slots[dir];
    let p2_slots = node_slots(cx, p2)?;
    let b2 = node_balance(p2_slots)?;
    vector_set_slot(cx, p1, dir, p2_slots[opp])?;
    vector_set_slot(cx, p2, opp, p1)?;
    vector_set_slot(cx, br, opp, p2_slots[dir])?;
    vector_set_slot(cx, p2, dir, br)?;
    vector_set_slot(cx, br, NODE_BALANCE, bal_value(if sgn * b2 < 0 { sgn } else { 0 }))?;
    vector_set_slot(cx, p1, NODE_BALANCE, bal_value(if sgn * b2 > 0 { -sgn } else { 0 }))?;
    vector_set_slot(cx, parent, branch, p2)?;
    vector_set_slot(cx, p2, NODE_BALANCE, bal_value(0))?;
    Ok(true)
}

fn del_balance(cx: &mut Leaf<'_>, parent: Value, branch: usize, dir: usize) -> Result<bool, Fault> {
    let br = node_slots(cx, parent)?[branch];
    let br_slots = node_slots(cx, br)?;
    let bal = node_balance(br_slots)?;
    let opp = 1 - dir;
    let sgn: i64 = if dir == 0 { -1 } else { 1 };
    if sgn * bal > 0 {
        vector_set_slot(cx, br, NODE_BALANCE, bal_value(0))?;
        Ok(true)
    } else if bal == 0 {
        vector_set_slot(cx, br, NODE_BALANCE, bal_value(-sgn))?;
        Ok(false)
    } else {
        del_rotate(cx, parent, branch, dir, br, br_slots[opp])
    }
}

fn splice_predecessor(cx: &mut Leaf<'_>, path: &mut PathStack, br: Value) -> Result<(), Fault> {
    let mut cur_parent = br;
    let mut cur_branch = NODE_LEFT;
    loop {
        let pred = node_slots(cx, cur_parent)?[cur_branch];
        let pred_slots = node_slots(cx, pred)?;
        if pred_slots[NODE_RIGHT] == Value::NIL {
            vector_set_slot(cx, br, NODE_DATA, pred_slots[NODE_DATA])?;
            vector_set_slot(cx, cur_parent, cur_branch, pred_slots[NODE_LEFT])?;
            return Ok(());
        }
        path.push(cur_parent, cur_branch, NODE_RIGHT)?;
        cur_parent = pred;
        cur_branch = NODE_RIGHT;
    }
}

impl Leaf<'_> {
    /// Insert or replace ELEMENT in Org AVL TREE using Org cache-key order.
    pub(crate) fn org_tree_enter(&mut self, tree: Value, element: Value, sync: SyncCtx) -> Out {
        self.quittable(|cx| {
            let syms = HotSyms::resolve(cx);
            let dummy = tree_dummyroot(cx, &syms, tree)?;
            let elem_key = cache_key(cx, &syms, sync, element)?;
            let mut path = PathStack::new();
            let (mut parent, mut branch) = (dummy, NODE_LEFT);
            loop {
                let br = node_slots(cx, parent)?[branch];
                if br == Value::NIL {
                    let new_node = cx.vector(&[Value::NIL, Value::NIL, element, bal_value(0)]);
                    vector_set_slot(cx, parent, branch, new_node)?;
                    while let Some((p, b, d)) = path.pop() {
                        if !enter_balance(cx, p, b, d)? {
                            break;
                        }
                    }
                    return Ok(element);
                }
                let br_data = node_slots(cx, br)?[NODE_DATA];
                let br_key = cache_key(cx, &syms, sync, br_data)?;
                let dir = match compare_keys(cx, elem_key, br_key)? {
                    Ordering::Less => NODE_LEFT,
                    Ordering::Greater => NODE_RIGHT,
                    Ordering::Equal => {
                        vector_set_slot(cx, br, NODE_DATA, element)?;
                        return Ok(element);
                    }
                };
                path.push(parent, branch, dir)?;
                parent = br;
                branch = dir;
            }
        })
    }

    /// Delete the element matching ELEMENT's cache key from Org AVL TREE.
    pub(crate) fn org_tree_delete(&mut self, tree: Value, element: Value, sync: SyncCtx) -> Out {
        self.quittable(|cx| {
            let syms = HotSyms::resolve(cx);
            let dummy = tree_dummyroot(cx, &syms, tree)?;
            let elem_key = cache_key(cx, &syms, sync, element)?;
            let mut path = PathStack::new();
            let (mut parent, mut branch) = (dummy, NODE_LEFT);
            loop {
                let br = node_slots(cx, parent)?[branch];
                if br == Value::NIL {
                    return Ok(Value::NIL);
                }
                let br_slots = node_slots(cx, br)?;
                let br_key = cache_key(cx, &syms, sync, br_slots[NODE_DATA])?;
                let dir = match compare_keys(cx, elem_key, br_key)? {
                    Ordering::Less => NODE_LEFT,
                    Ordering::Greater => NODE_RIGHT,
                    Ordering::Equal => {
                        let deleted = br_slots[NODE_DATA];
                        if br_slots[NODE_RIGHT] == Value::NIL {
                            vector_set_slot(cx, parent, branch, br_slots[NODE_LEFT])?;
                        } else if br_slots[NODE_LEFT] == Value::NIL {
                            vector_set_slot(cx, parent, branch, br_slots[NODE_RIGHT])?;
                        } else {
                            path.push(parent, branch, NODE_LEFT)?;
                            splice_predecessor(cx, &mut path, br)?;
                        }
                        while let Some((p, b, d)) = path.pop() {
                            if !del_balance(cx, p, b, d)? {
                                break;
                            }
                        }
                        return Ok(deleted);
                    }
                };
                path.push(parent, branch, dir)?;
                parent = br;
                branch = dir;
            }
        })
    }

    /// Search Org AVL TREE for POS with SIDE (`nil`, `both`, or upper) and optional LIMIT key.
    pub(crate) fn org_tree_find(
        &mut self,
        tree: Value,
        pos: Value,
        side: Value,
        limit: Value,
        sync: SyncCtx,
    ) -> Out {
        self.quittable(|cx| {
            let syms = HotSyms::resolve(cx);
            let both = cx.known_symbol(Known::OrgBoth);
            if !is_integer(cx, pos) {
                return Err(Fault::Wrong("integerp", pos));
            }
            let dummy = tree_dummyroot(cx, &syms, tree)?;
            let mut node = node_slots(cx, dummy)?[NODE_LEFT];
            let (mut lower, mut upper) = (Value::NIL, Value::NIL);
            for _ in 0..MAX_AVL_DEPTH {
                if node == Value::NIL {
                    return Ok(find_result(cx, both, side, lower, upper));
                }
                let slots = node_slots(cx, node)?;
                let element = slots[NODE_DATA];
                if limit != Value::NIL {
                    let key = cache_key(cx, &syms, sync, element)?;
                    if compare_keys(cx, key, limit)? != Ordering::Less {
                        node = slots[NODE_LEFT];
                        continue;
                    }
                }
                let begin = read_std_prop(cx, &syms, element, SLOT_BEGIN, Known::OrgBegin)?;
                match compare_ints(cx, begin, pos)? {
                    Ordering::Greater => {
                        upper = element;
                        node = slots[NODE_LEFT];
                    }
                    Ordering::Less => {
                        lower = element;
                        node = slots[NODE_RIGHT];
                    }
                    Ordering::Equal => {
                        let el_type = element_type(cx, element);
                        if el_type == syms.section || el_type == syms.org_data || side == both {
                            lower = element;
                            node = slots[NODE_RIGHT];
                        } else {
                            let chosen = resolve_exact_find(cx, &syms, element, el_type, begin)?;
                            return Ok(find_result(cx, both, side, chosen, chosen));
                        }
                    }
                }
            }
            Err(corrupted_tree())
        })
    }

    /// Find the first element in TREE whose cache key is `>= KEY`, returning `(ELEMENT . KEY)` or `nil`.
    pub(crate) fn org_tree_lower_bound(
        &mut self,
        tree: Value,
        target_key: Value,
        sync: SyncCtx,
    ) -> Out {
        self.quittable(|cx| {
            let syms = HotSyms::resolve(cx);
            let dummy = tree_dummyroot(cx, &syms, tree)?;
            let mut node = node_slots(cx, dummy)?[NODE_LEFT];
            let mut best: Option<(Value, Value)> = None;
            for _ in 0..MAX_AVL_DEPTH {
                if node == Value::NIL {
                    return Ok(match best {
                        Some((elem, key)) => cx.cons(elem, key),
                        None => Value::NIL,
                    });
                }
                let slots = node_slots(cx, node)?;
                let element = slots[NODE_DATA];
                let key = cache_key(cx, &syms, sync, element)?;
                match compare_keys(cx, key, target_key)? {
                    Ordering::Less => node = slots[NODE_RIGHT],
                    Ordering::Greater => {
                        best = Some((element, key));
                        node = slots[NODE_LEFT];
                    }
                    Ordering::Equal => return Ok(cx.cons(element, key)),
                }
            }
            Err(corrupted_tree())
        })
    }
}

fn resolve_exact_find(
    cx: &mut Leaf<'_>,
    syms: &HotSyms,
    element: Value,
    el_type: Value,
    begin: Value,
) -> Out {
    if el_type == syms.item || el_type == syms.table_row {
        let parent = read_std_prop(cx, syms, element, SLOT_PARENT, Known::OrgParent)?;
        if parent != Value::NIL {
            let cbeg = read_std_prop(cx, syms, parent, SLOT_CONTENTS_BEGIN, Known::OrgContentsBegin)?;
            if is_integer(cx, cbeg) && compare_ints(cx, begin, cbeg)? == Ordering::Equal {
                return Ok(parent);
            }
        }
    }
    Ok(element)
}

#[inline]
fn find_result(cx: &mut Leaf<'_>, both: Value, side: Value, lower: Value, upper: Value) -> Value {
    if side == both {
        cx.cons(lower, upper)
    } else if side == Value::NIL {
        lower
    } else {
        upper
    }
}
