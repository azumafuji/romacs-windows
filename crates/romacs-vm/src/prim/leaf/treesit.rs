//! Tree-sitter objects at the Lisp boundary. Native parsers, trees and
//! worker jobs belong to `crate::treesit`. Each primitive that calls Lisp
//! keeps its values in a traced task or saved registers until the
//! continuation in `prims/treesit.rs` resumes it.
use super::{Fault, Kind, Leaf, Out, Value, data};
use crate::treesit::{self as ts, native};
use std::cell::RefCell;

mod buffer;
mod capture;
mod grammar;
mod node;
mod parser;
mod query;
mod reparse;
mod search;

type R<T> = std::result::Result<T, Fault>;

/// treesit.c's recursion limit for searches and sparse trees.
const RECURSION_LIMIT: i64 = 1000;

/// What a suspendable primitive asks next: its value, or a Lisp call whose
/// value resumes TASK.
pub(crate) enum Next {
    Done(Value),
    Call { f: Value, args: Vec<Value>, task: Value },
}

fn fixnum(n: i64) -> Value {
    Value::integer(n).expect("fixnum")
}
/// GNU's C `ptrdiff_t -> uint32_t` offset conversion (treesit.c:3406, 3445):
/// negative offsets before `visible_beg` wrap modulo 2^32 rather than clamping to 0.
#[expect(clippy::cast_possible_truncation, reason = "matches GNU C ptrdiff_t-to-uint32_t wrap in treesit.c")]
#[expect(clippy::cast_sign_loss, reason = "matches GNU C ptrdiff_t-to-uint32_t wrap in treesit.c")]
fn ts_byte_offset(delta: i64) -> u32 {
    delta as u32
}

impl Leaf<'_> {
    pub(crate) fn ts(&self, v: Value) -> Option<&ts::Object> {
        match self.vm.object_if(v) {
            Some(data::Object::Treesit(t)) => Some(t),
            _ => None,
        }
    }
    fn ts_mut(&mut self, v: Value) -> &mut ts::Object {
        let index = v.index(0).expect("checked treesit object") - 1;
        match self.vm.objects.entry_mut(index) {
            data::Object::Treesit(t) => t,
            _ => unreachable!("checked treesit object"),
        }
    }
    pub(crate) fn ts_parser(&self, v: Value) -> R<&ts::Parser> {
        match self.ts(v) {
            Some(ts::Object::Parser(p)) => Ok(p),
            _ => Err(Fault::Wrong("treesit-parser-p", v)),
        }
    }
    fn ts_parser_mut(&mut self, v: Value) -> &mut ts::Parser {
        match self.ts_mut(v) {
            ts::Object::Parser(p) => p,
            _ => unreachable!("checked parser"),
        }
    }
    fn ts_node(&self, v: Value) -> R<&ts::Node> {
        match self.ts(v) {
            Some(ts::Object::Node(n)) => Ok(n),
            _ => Err(Fault::Wrong("treesit-node-p", v)),
        }
    }
    fn ts_query(&self, v: Value) -> R<&ts::Query> {
        match self.ts(v) {
            Some(ts::Object::Query(q)) => Ok(q),
            _ => Err(Fault::Wrong("treesit-compiled-query-p", v)),
        }
    }
    fn ts_task(&self, v: Value) -> &ts::Task {
        match self.ts(v) {
            Some(ts::Object::Task(t)) => t,
            _ => unreachable!("a treesit task"),
        }
    }
    fn ts_task_mut(&mut self, v: Value) -> &mut ts::Task {
        match self.ts_mut(v) {
            ts::Object::Task(t) => t,
            _ => unreachable!("a treesit task"),
        }
    }
    fn ts_allocate(&mut self, object: ts::Object) -> Value {
        self.vm.allocate_object(data::Object::Treesit(Box::new(object)))
    }
    /// The condition CONDITION with DATA.
    pub(crate) fn ts_signal(&mut self, condition: &str, data: &[Value]) -> Fault {
        let condition = self.intern(condition);
        let data = self.list(data);
        Fault::Signal(condition, data)
    }
    fn ts_message(&mut self, condition: &str, message: &str, rest: &[Value]) -> Fault {
        let mut data = vec![self.string(message)];
        data.extend_from_slice(rest);
        self.ts_signal(condition, &data)
    }
    fn ts_wrong(&mut self, predicate: Value, value: Value) -> Fault {
        self.ts_signal("wrong-type-argument", &[predicate, value])
    }
    /// build_string: unibyte when ASCII.
    fn ts_text_value(&mut self, bytes: &[u8]) -> Value {
        self.make_string(bytes.to_vec(), !bytes.is_ascii())
    }
    fn ts_symbol(&self, v: Value) -> R<()> {
        if self.kind(v) == Kind::Symbol { Ok(()) } else { Err(Fault::Wrong("symbolp", v)) }
    }
    fn ts_value(&mut self, name: &str) -> R<Value> {
        let symbol = self.intern(name);
        Ok(self.variable_value(symbol)?.unwrap_or(Value::NIL))
    }
    fn ts_list_values(&self, mut list: Value) -> Vec<Value> {
        let mut out = Vec::new();
        while let Some((car, cdr)) = self.pair(list) {
            out.push(car);
            list = cdr;
        }
        out
    }

    pub(crate) fn ts_proper_list(&self, list: Value) -> R<Vec<Value>> {
        let mut out = Vec::new();
        let mut tail = list;
        while tail != Value::NIL {
            let Some((car, cdr)) = self.pair(tail) else { return Err(Fault::Wrong("listp", tail)) };
            out.push(car);
            tail = cdr;
        }
        Ok(out)
    }

    /// One Brent cycle-checked tail step (`FOR_EACH_TAIL`), polling quit periodically.
    fn ts_tail_step(&mut self, tail: Value, tortoise: &mut Value, steps: &mut u64) -> R<Value> {
        let next = self.pair(tail).map_or(Value::NIL, |(_, cdr)| cdr);
        if next == *tortoise { return Err(Fault::Circular(next)); }
        *steps += 1;
        if (*steps).is_multiple_of(4096) {
            self.quittable(Leaf::native_poll)?;
            if steps.is_power_of_two() { *tortoise = next; }
        }
        Ok(next)
    }
    /// assq that ignores non-cons elements, stops on cycles, and polls quit.
    fn ts_assq(&mut self, key: Value, mut list: Value) -> R<Option<Value>> {
        let (mut tortoise, mut steps) = (list, 0u64);
        while let Some((car, _)) = self.pair(list) {
            if self.pair(car).is_some_and(|(k, _)| k == key) { return Ok(Some(car)); }
            match self.ts_tail_step(list, &mut tortoise, &mut steps) {
                Ok(next) => list = next,
                Err(Fault::Circular(_)) => return Ok(None),
                Err(err) => return Err(err),
            }
        }
        Ok(None)
    }
}
