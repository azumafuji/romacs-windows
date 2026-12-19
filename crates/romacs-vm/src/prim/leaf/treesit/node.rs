//! Node validity, navigation, positions and subtree measurements.
use super::{Fault, Kind, Leaf, Out, R, RECURSION_LIMIT, Value, native, ts};

impl Leaf<'_> {
    /// The root node of PARSER's current tree; a parser never parsed (its
    /// notifier re-entered it) parses nothing here.
    pub(crate) fn ts_root(&mut self, parser: Value) -> Out {
        let (tree, timestamp, buffer) = {
            let p = self.ts_parser(parser)?;
            (p.core.borrow_mut().tree.as_mut().map(native::Tree::generation), p.timestamp, p.buffer)
        };
        match tree {
            Some(tree) => {
                let node = tree.root();
                Ok(self.ts_allocate(ts::Object::Node(ts::LispNode { parser, node, tree, timestamp })))
            }
            None => Err(self.ts_signal("treesit-parse-error", &[buffer])),
        }
    }

    fn ts_node_uptodate(&self, node: Value) -> bool {
        let n = self.ts_node(node).ok().expect("a node");
        self.ts_parser(n.parser).is_ok_and(|p| p.timestamp == n.timestamp)
    }
    /// Validate NODE in one lookup without cloning its tree `Arc`.
    fn ts_validate_node(&mut self, node: Value) -> R<(native::Node, Value)> {
        let (ts_node, parser, timestamp) = { let n = self.ts_node(node)?; (n.node, n.parser, n.timestamp) };
        let (p_ts, buffer) = { let p = self.ts_parser(parser)?; (p.timestamp, p.buffer) };
        if p_ts != timestamp { return Err(self.ts_signal("treesit-node-outdated", &[node])); }
        if !self.lifecycle_live_p(buffer) { return Err(self.ts_signal("treesit-node-buffer-killed", &[node])); }
        Ok((ts_node, parser))
    }
    /// Validate NODE and also return its parser's buffer and visible beginning.
    fn ts_validate_node_buf(&mut self, node: Value) -> R<(native::Node, Value, i64)> {
        let (ts_node, parser, timestamp) = { let n = self.ts_node(node)?; (n.node, n.parser, n.timestamp) };
        let (p_ts, buffer, visible_beg) = { let p = self.ts_parser(parser)?; (p.timestamp, p.buffer, p.core.borrow().visible.0) };
        if p_ts != timestamp { return Err(self.ts_signal("treesit-node-outdated", &[node])); }
        if !self.lifecycle_live_p(buffer) { return Err(self.ts_signal("treesit-node-buffer-killed", &[node])); }
        Ok((ts_node, buffer, visible_beg))
    }
    /// `treesit_check_node`: an up-to-date node of a live buffer.
    pub(crate) fn ts_check_node(&mut self, node: Value) -> R<ts::LispNode> {
        self.ts_validate_node(node)?;
        Ok(self.ts_node(node)?.clone())
    }
    pub(super) fn ts_parser_buffer(&self, parser: Value) -> (Value, i64) {
        let p = self.ts_parser(parser).ok().expect("a parser");
        (p.buffer, p.core.borrow().visible.0)
    }
    /// A node's tree offset as a buffer position.
    pub(crate) fn ts_offset_pos(&self, n: &ts::LispNode, offset: u32) -> R<i64> {
        let (buffer, beg) = self.ts_parser_buffer(n.parser);
        self.ts_char(buffer, beg + i64::from(offset))
    }
    fn ts_wrap_node(&mut self, origin: Value, found: Option<native::Node>) -> Value {
        let Some(node) = found else { return Value::NIL };
        let (parser, tree, timestamp) = {
            let n = self.ts_node(origin).ok().expect("a node");
            (n.parser, n.tree.clone(), n.timestamp)
        };
        self.ts_allocate(ts::Object::Node(ts::LispNode { parser, node, tree, timestamp }))
    }

    pub(crate) fn ts_node_type(&mut self, node: Value) -> Out {
        if node == Value::NIL { return Ok(Value::NIL); }
        let (ts_node, _) = self.ts_validate_node(node)?;
        Ok(self.ts_text_value(ts_node.kind().unwrap_or(b"")))
    }
    pub(crate) fn ts_node_bound(&mut self, node: Value, end: bool) -> Out {
        if node == Value::NIL { return Ok(Value::NIL); }
        let (ts_node, buffer, beg) = self.ts_validate_node_buf(node)?;
        let offset = if end { ts_node.end() } else { ts_node.start() };
        Ok(Value::expect_fixnum(self.ts_char(buffer, beg + i64::from(offset))?))
    }
    pub(crate) fn ts_node_string(&mut self, node: Value) -> Out {
        if node == Value::NIL { return Ok(Value::NIL); }
        let (ts_node, _) = self.ts_validate_node(node)?;
        Ok(self.ts_text_value(&ts_node.sexp()))
    }
    pub(crate) fn ts_node_parent(&mut self, node: Value) -> Out {
        if node == Value::NIL { return Ok(Value::NIL); }
        let (ts_node, _) = self.ts_validate_node(node)?;
        let root = self.ts_node(node)?.tree.root();
        let parent = native::with_scratch_cursor(root, |cursor| {
            native::goto_node(cursor, ts_node, ts_node.start(), ts_node.end(), RECURSION_LIMIT)
                .then(|| cursor.parent().then(|| cursor.node())).flatten()
        });
        Ok(self.ts_wrap_node(node, parent))
    }
    /// A child index N (negative from the end) of COUNT children, or None.
    fn ts_index(&self, n: Value, count: u32) -> R<Option<u32>> {
        if !matches!(self.kind(n), Kind::Integer | Kind::Bignum) { return Err(Fault::Wrong("integerp", n)); }
        let mut index = n.integer_value().unwrap_or(i64::MAX);
        if index < 0 { index += i64::from(count); }
        if index < 0 { return Ok(None); }
        u32::try_from(index).map(Some).map_err(|_| Fault::Range1(n))
    }
    pub(crate) fn ts_node_child(&mut self, node: Value, n: Value, named: Value) -> Out {
        if node == Value::NIL { return Ok(Value::NIL); }
        let (ts_node, _) = self.ts_validate_node(node)?;
        let named = named != Value::NIL;
        let Some(index) = self.ts_index(n, ts_node.child_count(named))? else { return Ok(Value::NIL) };
        Ok(self.ts_wrap_node(node, ts_node.child(index, named)))
    }
    pub(crate) fn ts_node_check(&mut self, node: Value, property: Value) -> Out {
        if node == Value::NIL { return Ok(Value::NIL); }
        self.ts_node(node)?;
        self.check_symbol(property)?;
        let name = self.symbol_name(property)?;
        if name == "outdated" { return Ok(Value::from_bool(!self.ts_node_uptodate(node))); }
        let (ts_node, parser) = self.ts_validate_node(node)?;
        let result = match name.as_str() {
            "named" => ts_node.is_named(),
            "missing" => ts_node.is_missing(),
            "extra" => ts_node.is_extra(),
            "has-error" => ts_node.has_error(),
            "live" => { let p = self.ts_parser(parser)?; !p.deleted && self.lifecycle_live_p(p.buffer) }
            _ => {
                let message = self.string("Expecting `named', `missing', `extra', `outdated', `has-error', or `live', but got");
                let error = self.intern("error");
                let data = self.list(&[message, property]);
                return Err(Fault::Signal(error, data));
            }
        };
        Ok(Value::from_bool(result))
    }
    pub(crate) fn ts_node_field_name_for_child(&mut self, node: Value, n: Value) -> Out {
        if node == Value::NIL { return Ok(Value::NIL); }
        let (ts_node, _) = self.ts_validate_node(node)?;
        let Some(index) = self.ts_index(n, ts_node.child_count(false))? else { return Ok(Value::NIL) };
        Ok(ts_node.field_name_for_child(index).map_or(Value::NIL, |name| self.ts_text_value(name)))
    }
    pub(crate) fn ts_node_child_count(&mut self, node: Value, named: Value) -> Out {
        if node == Value::NIL { return Ok(Value::NIL); }
        let (ts_node, _) = self.ts_validate_node(node)?;
        Ok(Value::expect_fixnum(ts_node.child_count(named != Value::NIL)))
    }
    pub(crate) fn ts_node_child_by_field_name(&mut self, node: Value, field: Value) -> Out {
        if node == Value::NIL { return Ok(Value::NIL); }
        let (ts_node, _) = self.ts_validate_node(node)?;
        let field = self.string_bytes(field)?;
        Ok(self.ts_wrap_node(node, ts_node.child_by_field_name(&field)))
    }
    pub(crate) fn ts_node_sibling(&mut self, node: Value, named: Value, next: bool) -> Out {
        if node == Value::NIL { return Ok(Value::NIL); }
        let (ts_node, _) = self.ts_validate_node(node)?;
        let sibling = match (next, named != Value::NIL) {
            (true, false) => ts_node.next_sibling(),
            (true, true) => ts_node.next_named_sibling(),
            (false, false) => ts_node.prev_sibling(),
            (false, true) => ts_node.prev_named_sibling(),
        };
        Ok(self.ts_wrap_node(node, sibling))
    }
    pub(crate) fn ts_node_first_child_for_pos(&mut self, node: Value, pos: Value, named: Value) -> Out {
        if node == Value::NIL { return Ok(Value::NIL); }
        let (ts_node, buffer, beg) = self.ts_validate_node_buf(node)?;
        let delta = self.ts_position_byte(pos, buffer)? - beg;
        let target = ts::relative(delta);
        let named = named != Value::NIL;
        // treesit_cursor_first_child_for_byte (bug#60127).
        let child = native::with_scratch_cursor(ts_node, |cursor| {
            if !cursor.first_child_for_byte(target) && !cursor.first_child() { return None; }
            while i64::from(cursor.node().end()) <= delta { if !cursor.next_sibling() { return None; } }
            while named && !cursor.node().is_named() { if !cursor.next_sibling() { return None; } }
            Some(cursor.node())
        });
        Ok(self.ts_wrap_node(node, child))
    }
    pub(crate) fn ts_node_descendant_for_range(&mut self, node: Value, beg: Value, end: Value, named: Value) -> Out {
        if node == Value::NIL { return Ok(Value::NIL); }
        let (ts_node, buffer, visible) = self.ts_validate_node_buf(node)?;
        let (beg_byte, end_byte) = self.ts_position_bytes(beg, end, buffer)?;
        let (b, e) = (ts::relative(beg_byte - visible), ts::relative(end_byte - visible));
        let found = ts_node.descendant_for_range(b, e, named != Value::NIL);
        Ok(self.ts_wrap_node(node, found))
    }
    pub(crate) fn ts_node_eq(&mut self, a: Value, b: Value) -> Out {
        if a == Value::NIL || b == Value::NIL { return Ok(Value::NIL); }
        let (a, b) = (self.ts_node(a)?.node, self.ts_node(b)?.node);
        Ok(Value::from_bool(a.same(b)))
    }
    pub(crate) fn ts_node_parser(&mut self, node: Value) -> Out {
        Ok(self.ts_node(node)?.parser)
    }
    /// treesit-subtree-stat: (MAX-DEPTH MAX-WIDTH COUNT) of NODE's subtree.
    pub(crate) fn ts_subtree_stat(&mut self, node: Value) -> Out {
        let ts_node = self.ts_node(node)?.node;
        let stat = native::subtree_stat(ts_node, None);
        Ok(self.list(&[Value::expect_fixnum(stat.depth), Value::expect_fixnum(stat.width), Value::expect_fixnum(stat.count)]))
    }
    /// `romacs--treesit-subtree-exceeds`: whether NODE's subtree is deeper
    /// than DEPTH or has a node with more than WIDTH children, as
    /// `treesit-subtree-stat` would tell, without walking the rest of it
    /// once it is.
    pub(crate) fn ts_subtree_exceeds(&mut self, node: Value, depth: Value, width: Value) -> Out {
        let ts_node = self.ts_node(node)?.node;
        let (depth, width) = (self.ts_depth(depth)?, self.ts_depth(width)?);
        let stat = native::subtree_stat(ts_node, Some((depth, width)));
        Ok(Value::from_bool(stat.depth > depth || stat.width > width))
    }
}

#[cfg(test)]
mod tests {
    use super::{Fault, Leaf, Value};

    #[test]
    fn child_indices_count_from_the_end_and_reject_overflow() {
        let mut vm = crate::Vm::new();
        let leaf = Leaf::new(&mut vm);
        let index = |n: i64| leaf.ts_index(Value::expect_fixnum(n), 2);
        assert!(matches!(index(-3), Ok(None)));
        assert!(matches!(index(-2), Ok(Some(0))));
        assert!(matches!(index(-1), Ok(Some(1))));
        assert!(matches!(index(i64::from(u32::MAX)), Ok(Some(u32::MAX))));
        let wide = i64::from(u32::MAX) + 1;
        assert!(matches!(index(wide), Err(Fault::Range1(n)) if n.integer_value() == Some(wide)));
    }
}
