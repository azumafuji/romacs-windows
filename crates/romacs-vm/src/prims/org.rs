//! Native Org-mode structural index, single-pass fontifier, query, and AST
//! primitives (`prim/leaf/org/`).
#![forbid(unsafe_code)]

use super::Value;

// Fontify Org-mode syntax over BEG..END of the current multibyte buffer
// using its incremental byte-offset structural index and single-pass bulk
// property splicer.  CONFIG is nil or a vector
// [NOT-DONE-KWS DONE-KWS LINK-TYPES FLAGS FACE-TABLE MOUSE-MAP ARCHIVE-TAG
//  FOOTNOTE-SECTION HEADLINE-DEFERRED LINK-ABBREVS].
// Runs inside `with-silent-modifications'; signals otherwise.
// Returns (START END . SRC-BLOCKS) where each src block is
// (LANG BODY-BEG BODY-END PRESERVE-INDENT).  FLAGS bit 256 appends display
// records after them, in buffer order: (:block TYPE BEG HEAD-END LANG BODY
// CLOSE END) taking `org--fontify-block-end' arguments, (:info KEY HASH VALUE)
// for document info keywords, both outside other blocks, and
// (:properties BEG END LINE-END) for the zeroth section's property drawer.
defsubr! { name = "romacs-org--fontify-region", gnu = "romacs:org", effect = Global,
fn org_fontify_region(cx, beg: Value, end: Value, config: Value) {
    cx.quittable(|cx| cx.org_fontify_region(beg, end, config))
}}

// Query Org headlines in [BEG, END) of the current multibyte buffer via its
// O(log N) structural index.  BEG and END default to `point-min' and
// `point-max'.  When FILTER-STR is a string, filter headline lines in Rust
// against that regexp (honoring `case-fold-search') before allocating Lisp
// values.  MAX-COUNT, when a positive integer, caps returned items.
// MODE is `positions' (default, returning ((BEG END LEVEL LINE-END) ...)) or
// `nodes' (returning Org `headline' AST nodes using CONFIG).
defsubr! { name = "romacs-org--headlines", gnu = "romacs:org", effect = Global,
fn org_headlines(
    cx;
    optional beg: Value, end: Value, filter_str: Value, max_count: Value, mode: Value, config: Value
) {
    cx.quittable(|cx| cx.org_headlines(beg, end, filter_str, max_count, mode, config))
}}

// Return (BEG . END) of the section containing the next candidate planning
// line at or after POS, or nil. SCHEDULED selects schedules instead of
// deadlines. FIRST and LAST are inclusive absolute calendar days. Nonliteral
// stamps always qualify. The caller must check the regexp and parse the node.
defsubr! { name = "romacs-org--next-planning", gnu = "romacs:org", effect = Global,
fn org_next_planning(cx, pos: Value, scheduled: Value, first: Value, last: Value) {
    cx.quittable(|cx| cx.org_next_planning(pos, scheduled, first, last))
}}

// Perform O(log N) Org heading navigation at buffer position POS.
// OP is one of:
//   `at-or-before'  -> (BEG END LEVEL LINE-END) of enclosing headline or nil
//   `parent'        -> (BEG END LEVEL LINE-END) of parent headline or nil
//   `subtree-end'   -> 1-based char position of enclosing subtree end
//   `block-start'   -> opening line of an enclosing structural span before POS,
//                     nil outside or on its start, fallback in an unclosed section
//   `section-range' -> (HEADING-BEG-OR-NIL SEC-BEG SEC-END)
//   `next'          -> 1-based char position of next headline strictly after POS or nil
//   `prev'          -> 1-based char position of previous headline strictly before POS or nil.
defsubr! { name = "romacs-org--heading-nav", gnu = "romacs:org", effect = Global,
fn org_heading_nav(cx, op: Value, pos: Value) {
    cx.quittable(|cx| cx.org_heading_nav(op, pos))
}}

// Return the Org element AST node at buffer position POS using the buffer's
// O(log N) structural index and local section scanner, with its `:parent'
// chain up to `org-data'.  Returns nil on leading blank lines at BOB, or
// the symbol `fallback' when the construct requires the full Elisp parser.
// Optional CONFIG supplies buffer-local Org syntax options.
defsubr! { name = "romacs-org--element-at", gnu = "romacs:org", effect = Global,
fn org_element_at(cx, pos: Value; optional config: Value) {
    cx.quittable(|cx| cx.org_element_at(pos, config))
}}

// Return the innermost Org object or element AST node at buffer position POS.
// Optional ELEMENT is the enclosing element if already known; optional CONFIG
// supplies buffer-local Org syntax options.  Returns `fallback' when an
// exotic inline object requires the full Elisp context parser.
defsubr! { name = "romacs-org--context-at", gnu = "romacs:org", effect = Global,
fn org_context_at(cx, pos: Value; optional element: Value, config: Value) {
    cx.quittable(|cx| cx.org_context_at(pos, element, config))
}}

// Parse [BEG, END) of the current multibyte Org buffer into an `org-data'
// AST tree directly in Rust.  GRANULARITY is `headline', `greater-element',
// `element', or `object' (default when nil).  Optional CONFIG supplies
// buffer-local Org syntax options.
defsubr! { name = "romacs-org--parse-region", gnu = "romacs:org", effect = Global,
fn org_parse_region(cx, beg: Value, end: Value, granularity: Value; optional config: Value) {
    cx.quittable(|cx| cx.org_parse_region(beg, end, granularity, config))
}}
