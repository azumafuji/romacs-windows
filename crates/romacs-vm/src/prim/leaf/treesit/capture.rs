//! Query matches, predicate calls and fontification batches. Lisp values stay in the task.
use super::{Fault, Leaf, Next, R, RefCell, Value, native, ts};
use crate::coordinates::ByteOffset;

/// One predicate's verdict on a match.
enum Verdict {
    Pass,
    Fail,
    /// `#pred?`: call F with ARGS.
    Call(Value, Vec<Value>),
}

// The task values of treesit-query-capture.
const CAPTURE_PARSER: usize = 0;
const CAPTURE_FN: usize = 1;
/// A fontify task's settings (`romacs--treesit-fontify`).
const CAPTURE_SPANS: usize = 2;
const CAPTURE_FLAGS: usize = 3;

impl Leaf<'_> {
    fn ts_capture_state(&self, task: Value) -> std::cell::RefMut<'_, ts::Capture> {
        std::cell::RefMut::map(self.ts_task(task).state.borrow_mut(), |s| match s {
            ts::TaskState::Capture(c) => c,
            _ => unreachable!("a capture task"),
        })
    }
    /// treesit-query-capture on the up-to-date NODE, until its first
    /// `#pred?` call.
    pub(crate) fn ts_capture(&mut self, node: Value, query: Value, beg: Value, end: Value, node_only: Value, grouped: Value) -> R<Next> {
        let flags = i64::from(node_only != Value::NIL) | i64::from(grouped != Value::NIL) << 1;
        self.ts_capture_with(node, query, beg, end, flags, None)
    }
    /// `romacs--treesit-fontify`: NODE's captures by QUERY between BEG and
    /// END, as `treesit-query-capture` finds them, its predicates run; done
    /// with the task itself, whose captures `ts_fontify_next` hands out for
    /// faces between REGION's ends. QUERY's patterns are the settings
    /// SPANS names, a vector of (FIRST-PATTERN . OVERRIDE).
    pub(crate) fn ts_fontify(&mut self, node: Value, query: Value, beg: Value, end: Value, region: (i64, i64), spans: Value) -> R<Next> {
        let settings = self.vector_values(spans)?.into_iter()
            .map(|span| self.pair(span).and_then(|(first, _)| first.integer_value()).and_then(|first| u32::try_from(first).ok()))
            .collect::<Option<Vec<u32>>>().ok_or_else(|| Fault::Wrong("vectorp", spans))?;
        let fontify = ts::Fontify { start: region.0, end: region.1, settings, batch: 0, next: (0, 0) };
        self.ts_capture_with(node, query, beg, end, 0, Some((fontify, spans)))
    }
    /// The next capture of a finished fontify TASK, as (name, node, override),
    /// and the region its faces go in; None when all are applied.
    pub(crate) fn ts_fontify_next(&mut self, task: Value) -> Option<(Value, Value, Value, i64, i64)> {
        let (pair, setting, start, end) = {
            let mut s = self.ts_capture_state(task);
            let f = s.fontify.as_ref().expect("a fontify task");
            let (start, end, (mut at, mut pair)) = (f.start, f.end, f.next);
            let found = loop {
                let Some(&passed) = s.passed.get(at) else { break None };
                let (pattern, first, count) = s.matches[passed];
                if pair < count {
                    break Some((first + 2 * pair, f.setting(pattern)));
                }
                (at, pair) = (at + 1, 0);
            };
            s.fontify.as_mut().expect("a fontify task").next = (at, pair + 1);
            let (pair, setting) = found?;
            (pair, setting, start, end)
        };
        let values = &self.ts_task(task).values;
        let (name, node, spans) = (values[pair], values[pair + 1], values[CAPTURE_SPANS]);
        let overriding = i64::try_from(setting).ok().and_then(|i| self.vector_get(spans, Value::expect_fixnum(i)).ok())
            .and_then(|span| self.pair(span)).map_or(Value::NIL, |(_, o)| o);
        Some((name, node, overriding, start, end))
    }
    /// Whether a fontify TASK's match AT begins a setting after the one
    /// under way, whose captures must be applied first.
    fn ts_fontify_boundary(&self, task: Value, at: usize) -> bool {
        let s = self.ts_capture_state(task);
        s.fontify.as_ref().is_some_and(|f| at > f.batch && f.setting(s.matches[at].0) != f.setting(s.matches[f.batch].0))
    }
    /// The next setting of a fontify TASK whose captures are all applied:
    /// its predicates run, as `ts_capture_run` does; done with nil when no
    /// setting is left.
    pub(crate) fn ts_fontify_more(&mut self, task: Value) -> R<Next> {
        {
            let mut s = self.ts_capture_state(task);
            if s.at >= s.matches.len() {
                return Ok(Next::Done(Value::NIL));
            }
            let at = s.at;
            s.passed.clear();
            let f = s.fontify.as_mut().expect("a fontify task");
            (f.batch, f.next) = (at, (0, 0));
        }
        self.ts_capture_run(task)
    }

    fn ts_capture_with(&mut self, node: Value, query: Value, beg: Value, end: Value, flags: i64, fontify: Option<(ts::Fontify, Value)>) -> R<Next> {
        let n = self.ts_check_node(node)?;
        let (buffer, visible_beg) = self.ts_parser_buffer(n.parser);
        let beg = if beg == Value::NIL { None } else { Some(self.ts_position(beg, buffer)?) };
        let end = if end == Value::NIL { None } else { Some(self.ts_position(end, buffer)?) };
        let compiled = if matches!(self.ts(query), Some(ts::Object::Query(_))) {
            self.ts_ensure_compiled(query)?
        } else {
            let language = self.ts_parser(n.parser)?.native.borrow().language();
            self.ts_compile(language.ok_or_else(|| Fault::Error("parser has no language".into()))?, query)?
        };
        let range = match (beg, end) {
            (Some(b), Some(e)) => {
                let (b, e) = (self.ts_byte(buffer, b)?, self.ts_byte(buffer, e)?);
                if b == visible_beg && e == visible_beg {
                    return Ok(Next::Done(Value::NIL));
                }
                ((b - visible_beg) as u32, (e - visible_beg) as u32)
            }
            _ => (0, u32::MAX),
        };
        // A query stops consistently between matches: nothing is written
        // before it ends.
        let scan = |stop: &crate::quit::NativeStop| {
            compiled.query.matches(&n.tree, n.node, range, stop)
                .map_err(|_| Fault::Error("Invalid node for tree-sitter query".into()))
        };
        let found = self.quittable(|cx| {
            if let Some(found) = scan(&cx.native_stop())? { return Ok(found); }
            cx.native_poll()?;
            scan(&crate::quit::NativeStop::never())?
                .ok_or_else(|| Fault::Error("Uninterruptible tree-sitter query stopped".into()))
        })?;
        self.ts_capture_matches(n, compiled, found, flags, fontify)
    }

    fn ts_capture_matches(&mut self, n: ts::Node, compiled: std::sync::Arc<ts::Compiled>, found: Vec<native::Match>,
                          flags: i64, fontify: Option<(ts::Fontify, Value)>) -> R<Next> {
        let mut names: Vec<Option<Value>> = Vec::new();
        let (fontify, overriding) = fontify.map_or((None, Value::NIL), |(f, o)| (Some(f), o));
        let mut values = vec![n.parser, Value::NIL, overriding, Value::expect_fixnum(flags)];
        let mut matches = Vec::with_capacity(found.len());
        // The captures as Lisp: a query's, which writes nothing, stops anywhere.
        let mut steps = crate::quit::Steps::default();
        for m in found {
            if fontify.is_none() && steps.tick() { self.quittable(Leaf::native_poll)?; }
            let start = values.len();
            for &(node, index) in &m.captures {
                let index = index as usize;
                if names.len() <= index { names.resize(index + 1, None); }
                let name = match names[index] {
                    Some(name) => name,
                    None => {
                        let name = String::from_utf8_lossy(compiled.query.capture_name(index as u32)).into_owned();
                        let name = self.intern(&name);
                        names[index] = Some(name);
                        name
                    }
                };
                let node = self.ts_allocate(ts::Object::Node(ts::Node { node, ..n.clone() }));
                values.push(name);
                values.push(node);
            }
            matches.push((m.pattern, start, m.captures.len()));
        }
        let timestamp = self.ts_parser(n.parser)?.timestamp;
        if let Some(f) = &fontify {
            matches.sort_by_key(|&(pattern, _, _)| f.setting(pattern));
        }
        let state = ts::Capture { compiled, matches, at: 0, predicate: 0, passed: Vec::new(), timestamp, fontify };
        let task = self.ts_allocate(ts::Object::Task(ts::Task { values, state: Box::new(RefCell::new(ts::TaskState::Capture(state))) }));
        self.ts_capture_run(task)
    }

    /// Resume TASK with VALUE, the result of its `#pred?` call.
    pub(crate) fn ts_capture_resume(&mut self, task: Value, value: Value) -> R<Next> {
        let parser = self.ts_task(task).values[CAPTURE_PARSER];
        let timestamp = self.ts_capture_state(task).timestamp;
        if self.ts_parser(parser)?.timestamp != timestamp {
            let f = self.ts_task(task).values[CAPTURE_FN];
            return Err(self.ts_signal("treesit-query-error", &[f]));
        }
        {
            let mut state = self.ts_capture_state(task);
            if value == Value::NIL {
                state.at += 1;
                state.predicate = 0;
            } else {
                state.predicate += 1;
            }
        }
        self.ts_capture_run(task)
    }

    /// The node's internal bytes and original buffer offset. Only the
    /// text read is clipped to the buffer, never the offset for match data.
    fn ts_node_text(&self, node: Value) -> R<(Vec<u8>, (Value, usize))> {
        let n = self.ts_node(node).ok().expect("a node");
        let (buffer, beg) = self.ts_parser_buffer(n.parser);
        let text = self.ts_text(buffer)?;
        let start = (beg - 1 + i64::from(n.node.start())) as usize;
        let end = (beg - 1 + i64::from(n.node.end())) as usize;
        let s = start.min(text.len_bytes());
        let e = end.min(text.len_bytes()).max(s);
        let bytes = text.internal(ByteOffset(s)..ByteOffset(e)).map(std::borrow::Cow::into_owned).unwrap_or_default();
        Ok((bytes, (buffer, start)))
    }

    fn ts_missing_capture(&mut self, name: Value) -> Fault {
        let data = [
            self.string("Cannot find captured node"),
            name,
            self.string("A predicate can only refer to captured nodes in the same pattern"),
        ];
        self.ts_signal("treesit-query-error", &data)
    }

    /// The last capture named by INDEX among the match's PAIRS.
    fn ts_capture_node(&mut self, compiled: &ts::Compiled, pairs: &[Value], index: u32) -> R<Value> {
        let name = self.intern(&String::from_utf8_lossy(compiled.query.capture_name(index)));
        pairs.chunks(2).rev().find(|pair| pair[0] == name)
            .map(|pair| pair[1]).ok_or_else(|| self.ts_missing_capture(name))
    }

    /// Prepare a Lisp `#pred?` call with its captured node arguments.
    fn ts_predicate_call(&mut self, compiled: &ts::Compiled, args: &[ts::Arg], pairs: &[Value]) -> R<Verdict> {
        let f = match &args[0] {
            ts::Arg::String(name) => self.intern(&String::from_utf8_lossy(name)),
            // Fintern of a capture's symbol.
            ts::Arg::Capture(i) => {
                let symbol = self.intern(&String::from_utf8_lossy(compiled.query.capture_name(*i)));
                return Err(Fault::Wrong("stringp", symbol));
            }
        };
        let mut nodes = Vec::with_capacity(args.len() - 1);
        for arg in &args[1..] {
            match arg {
                ts::Arg::Capture(i) => nodes.push(self.ts_capture_node(compiled, pairs, *i)?),
                ts::Arg::String(s) => {
                    let name = self.ts_text_value(s);
                    return Err(self.ts_missing_capture(name));
                }
            }
        }
        Ok(Verdict::Call(f, nodes))
    }

    /// Predicate errors signal `treesit-query-error`. A regexp search's
    /// own error propagates unchanged.
    fn ts_predicate(&mut self, compiled: &ts::Compiled, predicate: &ts::Predicate, pairs: &[Value]) -> R<Verdict> {
        let args = predicate.args.as_slice();
        let count = Value::expect_fixnum(args.len());
        match predicate.name.as_slice() {
            b"eq?" => {
                let [left, right] = args else {
                    return Err(self.ts_message("treesit-query-error", "Predicate `equal' requires two arguments but got", &[count]));
                };
                let mut text = |arg: &ts::Arg| -> R<Vec<u8>> {
                    match arg {
                        ts::Arg::String(s) => Ok(s.clone()),
                        ts::Arg::Capture(i) => {
                            let node = self.ts_capture_node(compiled, pairs, *i)?;
                            Ok(self.ts_node_text(node)?.0)
                        }
                    }
                };
                Ok(if text(left)? == text(right)? { Verdict::Pass } else { Verdict::Fail })
            }
            b"match?" => {
                let [first, second] = args else {
                    return Err(self.ts_message("treesit-query-error", "Predicate `match?' requires two arguments but got", &[count]));
                };
                let (regexp, capture) = match (first, second) {
                    (ts::Arg::String(r), ts::Arg::Capture(c)) | (ts::Arg::Capture(c), ts::Arg::String(r)) => (r, *c),
                    _ => return Err(self.ts_message("treesit-query-error", "Predicate `match?' takes a regexp and a node capture (order doesn't matter), but got", &[count])),
                };
                let node = self.ts_capture_node(compiled, pairs, capture)?;
                let (text, span) = self.ts_node_text(node)?;
                let regexp = self.ts_text_value(regexp);
                Ok(if self.vm.bytes_search(regexp, &text, !text.is_ascii(), Some(span))? { Verdict::Pass } else { Verdict::Fail })
            }
            b"pred?" => {
                if args.len() < 2 {
                    return Err(self.ts_message("treesit-query-error", "Predicate `pred' requires at least two arguments, but only got", &[count]));
                }
                self.ts_predicate_call(compiled, args, pairs)
            }
            name => {
                let name = self.ts_text_value(name);
                let data = [self.string("Invalid predicate"), name, self.string("Currently Emacs only supports `equal', `match', and `pred' predicates")];
                Err(self.ts_signal("treesit-query-error", &data))
            }
        }
    }

    /// Run TASK's predicates from where it stopped.
    fn ts_capture_run(&mut self, task: Value) -> R<Next> {
        let compiled = self.ts_capture_state(task).compiled.clone();
        loop {
            let (at, predicate, matches_len) = { let s = self.ts_capture_state(task); (s.at, s.predicate, s.matches.len()) };
            if at >= matches_len || self.ts_fontify_boundary(task, at) {
                return self.ts_capture_finish(task);
            }
            let (pattern, start, count) = self.ts_capture_state(task).matches[at];
            let predicates = &compiled.predicates[pattern as usize];
            if predicate >= predicates.len() {
                let mut s = self.ts_capture_state(task);
                s.passed.push(at);
                s.at += 1;
                s.predicate = 0;
                continue;
            }
            let pairs: Vec<Value> = self.ts_task(task).values[start..start + 2 * count].to_vec();
            match self.ts_predicate(&compiled, &predicates[predicate], &pairs)? {
                Verdict::Pass => self.ts_capture_state(task).predicate += 1,
                Verdict::Fail => {
                    let mut s = self.ts_capture_state(task);
                    s.at += 1;
                    s.predicate = 0;
                }
                Verdict::Call(f, args) => return self.ts_capture_call(task, f, args),
            }
        }
    }

    /// Save the parser generation and run a predicate in its parser's buffer.
    fn ts_capture_call(&mut self, task: Value, f: Value, args: Vec<Value>) -> R<Next> {
        self.ts_task_mut(task).values[CAPTURE_FN] = f;
        let parser = self.ts_parser(self.ts_task(task).values[CAPTURE_PARSER])?;
        let (timestamp, buffer) = (parser.timestamp, parser.buffer);
        self.ts_capture_state(task).timestamp = timestamp;
        if self.current_buffer()? == buffer {
            return Ok(Next::Call { f, args, task });
        }
        let quote = self.intern("quote");
        let args = self.list(&args);
        let (f, args) = (self.list(&[quote, f]), self.list(&[quote, args]));
        let call = [self.intern("apply"), f, args];
        let call = self.list(&call);
        let switch = [self.intern("set-buffer"), buffer];
        let switch = self.list(&switch);
        let form = [self.intern("save-current-buffer"), switch, call];
        let form = self.list(&form);
        let eval = self.intern("eval");
        Ok(Next::Call { f: eval, args: vec![form, Value::TRUE], task })
    }

    fn ts_capture_finish(&mut self, task: Value) -> R<Next> {
        if self.ts_capture_state(task).fontify.is_some() {
            return Ok(Next::Done(task));
        }
        let flags = self.ts_task(task).values[CAPTURE_FLAGS].integer_value().unwrap_or(0);
        let (node_only, grouped) = (flags & 1 != 0, flags & 2 != 0);
        let (matches, passed) = {
            let s = self.ts_capture_state(task);
            (s.matches.clone(), s.passed.clone())
        };
        let values = self.ts_task(task).values.clone();
        let mut out = Vec::new();
        for i in passed {
            let (_, start, count) = matches[i];
            let mut items = Vec::with_capacity(count);
            for pair in values[start..start + 2 * count].chunks(2) {
                items.push(if node_only { pair[1] } else { self.cons(pair[0], pair[1]) });
            }
            if grouped {
                out.push(self.list(&items));
            } else {
                out.extend(items);
            }
        }
        Ok(Next::Done(self.list(&out)))
    }
}
