//! Native AVL tree and batch shift primitives for `org-element--cache`
//! (`prim/leaf/org_tree.rs`).
#![forbid(unsafe_code)]

use super::{Integer, Value};
use crate::prim::leaf::org_tree::{CollectRangeSpec, ShiftRangeSpec, SyncCtx};

// Insert or replace ELEMENT in Org AVL TREE using Org cache-key ordering.
// SYNC-KEYS-VALUE is `org-element--cache-sync-keys-value' and
// HAS-SYNC-REQUESTS is non-nil when visited elements without a current
// `:org-element--cache-sync-key' should have it frozen.
// Return ELEMENT.
defsubr! { name = "romacs--org-tree-enter", gnu = "romacs:org-tree", effect = MutatesArgs,
fn romacs_org_tree_enter(
    cx,
    tree: Value,
    element: Value,
    sync_keys_value: Value,
    has_sync_requests: Value,
) {
    cx.org_tree_enter(tree, element, SyncCtx { keys_value: sync_keys_value, freeze: has_sync_requests != Value::NIL })
}}

// Delete the element matching ELEMENT's Org cache key from AVL TREE.
// SYNC-KEYS-VALUE and HAS-SYNC-REQUESTS follow `romacs--org-tree-enter'.
// Return the deleted element, or nil when no matching element is present.
defsubr! { name = "romacs--org-tree-delete", gnu = "romacs:org-tree", effect = MutatesArgs,
fn romacs_org_tree_delete(
    cx,
    tree: Value,
    element: Value,
    sync_keys_value: Value,
    has_sync_requests: Value,
) {
    cx.org_tree_delete(tree, element, SyncCtx { keys_value: sync_keys_value, freeze: has_sync_requests != Value::NIL })
}}

// Search Org AVL TREE for buffer position POS.
// SIDE is nil (return element starting at or before POS), `both' (return
// (LOWER . UPPER)), or any other non-nil value (return element starting
// at or after POS).  LIMIT, when non-nil, bounds the search to keys
// strictly less than LIMIT.  SYNC-KEYS-VALUE and HAS-SYNC-REQUESTS
// follow `romacs--org-tree-enter'.
defsubr! { name = "romacs--org-tree-find", gnu = "romacs:org-tree", effect = MutatesArgs,
fn romacs_org_tree_find(
    cx,
    tree: Value,
    pos: Value,
    side: Value,
    limit: Value,
    sync_keys_value: Value,
    has_sync_requests: Value,
) {
    cx.org_tree_find(
        tree,
        pos,
        side,
        limit,
        SyncCtx { keys_value: sync_keys_value, freeze: has_sync_requests != Value::NIL },
    )
}}

// Find the first element in Org AVL TREE with cache key >= KEY.
// Return (ELEMENT . ELEMENT-KEY), or nil when none exists.
defsubr! { name = "romacs--org-tree-lower-bound", gnu = "romacs:org-tree", effect = MutatesArgs,
fn romacs_org_tree_lower_bound(
    cx,
    tree: Value,
    key: Value,
    sync_keys_value: Value,
    has_sync_requests: Value,
) {
    cx.org_tree_lower_bound(tree, key, SyncCtx { keys_value: sync_keys_value, freeze: has_sync_requests != Value::NIL })
}}

// Shift buffer-position properties of Org ELEMENT by OFFSET.
// When SLOTS-MASK is nil, shift all standard position properties and
// top-level plain-list `:structure' without clearing `:fragile-cache'.
// When SLOTS-MASK is an integer bitmask (bit 0=:begin, 1=:post-affiliated,
// 2=:contents-begin, 3=:contents-end, 4=:end, 5=:robust-begin,
// 6=:robust-end, 7=:structure), clear `:fragile-cache' and shift only
// the masked properties.  Return ELEMENT.
defsubr! { name = "romacs--org-tree-shift-element", gnu = "romacs:org-tree", effect = MutatesArgs,
fn romacs_org_tree_shift_element(cx, element: Value, offset: Integer; optional slots_mask: Value) {
    cx.org_tree_shift_element(element, offset.0, slots_mask)
}}

// Shift and re-parent elements in Org AVL TREE starting at START-KEY up to
// NEXT-KEY (when non-nil), THRESHOLD (when non-nil), or MAX-NODES.
// GREATER-ELEMENTS, when non-nil, is the list of greater-element type symbols.
// Return one of:
//   (done PARENT)
//   (next-request PARENT)
//   (threshold NEXT-KEY PARENT)
//   (budget NEXT-KEY PARENT)
//   (obsolete ELEMENT KEY PARENT)
//   (bad-org-data-parent ELEMENT KEY PARENT).
defsubr! { name = "romacs--org-tree-shift-range", gnu = "romacs:org-tree", effect = MutatesArgs,
#[expect(clippy::too_many_arguments, reason = "a fixed-arity primitive: its parameters are its Lisp arguments")]
fn romacs_org_tree_shift_range(
    cx,
    tree: Value,
    start_key: Value,
    next_key: Value,
    threshold: Value,
    offset: Integer,
    parent: Value,
    sync_keys_value: Value,
    has_sync_requests: Value;
    optional greater_elements: Value, max_nodes: Value
) {
    cx.org_tree_shift_range(ShiftRangeSpec {
        tree,
        start_key,
        next_key,
        threshold,
        offset: offset.0,
        parent,
        sync: SyncCtx { keys_value: sync_keys_value, freeze: has_sync_requests != Value::NIL },
        greater_elements,
        max_nodes,
    })
}}

// Return the monotonic count of char-table writes (including `modify-syntax-entry').
defsubr! { name = "romacs--char-table-writes", gnu = "romacs:org-tree", effect = Reads,
fn romacs_char_table_writes(cx) -> Value {
    cx.char_table_writes_value()
}}

// Return the monotonic count of writes to watched syntax-descriptor conses.
// When WATCH-PROPS is non-nil, watch `syntax-table' text-property conses in
// the current buffer first.
defsubr! { name = "romacs--syntax-cons-writes", gnu = "romacs:org-tree", effect = Reads,
fn romacs_syntax_cons_writes(cx; optional watch_props: Value) {
    cx.syntax_cons_writes_value(watch_props != Value::NIL)
}}

// Collect cached elements from Org AVL TREE in ascending key order whose
// `:begin' is in [FROM-POS, TO-POS) (either bound may be nil) and whose
// type matches TYPES (nil for all, a symbol, or a list of symbols).
// When AFTER-ELEMENT is non-nil, collect only elements with cache key
// strictly greater than AFTER-ELEMENT's cache key.
// Assumes a synchronized cache (monotonic `:begin' in key order).
defsubr! { name = "romacs--org-tree-collect-range", gnu = "romacs:org-tree", effect = MutatesArgs,
#[expect(clippy::too_many_arguments, reason = "a fixed-arity primitive: its parameters are its Lisp arguments")]
fn romacs_org_tree_collect_range(
    cx,
    tree: Value,
    from_pos: Value,
    to_pos: Value,
    types: Value,
    sync_keys_value: Value,
    has_sync_requests: Value;
    optional after_element: Value
) {
    cx.org_tree_collect_range(CollectRangeSpec {
        tree,
        from_pos,
        to_pos,
        types,
        sync: SyncCtx { keys_value: sync_keys_value, freeze: has_sync_requests != Value::NIL },
        after_element,
    })
}}
