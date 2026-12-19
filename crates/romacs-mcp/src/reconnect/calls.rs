//! The harness's calls the relay waits on, by the id the server knows each
//! by (its wire id) and by the harness's id: one call per id either way.
//! A call settled with the server's reply still to come leaves at once;
//! that reply finds no call and is dropped, and the calls after it go
//! under wire ids of the relay's (`Call::rewire`), so no reply is mistaken
//! for another's.
use super::id::Id;
use super::raw;
use serde_json::Value as Json;
use std::collections::HashMap;
use std::time::Instant;

/// Where a call is on its way to the server.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Place {
    /// Held for the next connection.
    Held,
    /// In a connection's queue: a withdrawn call is simply not sent.
    Queued,
    /// The writer has taken it: the server may have it.
    Written,
    /// Written to a server that went away, SINCE: the next is asked
    /// whether it ran (`outcome`), ASKED, on its connection.
    Lost { since: Instant, asked: Option<Instant> },
}

pub(super) struct Call {
    /// Its place in the order calls came; never changes.
    pub admission: u64,
    /// The harness's id, which the harness's answer carries.
    pub id: Id,
    /// The id the server knows it by.
    pub wire: Id,
    pub method: String,
    pub sent: Instant,
    /// The withdrawal sent for it, and when.
    pub cancel: Option<(Id, Instant)>,
    pub place: Place,
    /// What the writer knows it by on this connection.
    pub token: u64,
    /// `initialize`'s requested protocol version.
    pub version: Option<Json>,
    /// Its line, under its wire id, sent again when it is held.
    pub text: String,
    /// Its result says the server's legacy handshake is done.
    pub legacy: bool,
    /// Answered here before the writer took it (an initialize, which the
    /// server still gets): it leaves once sent.
    pub answered: bool,
}

impl Call {
    /// The harness's call ID, of METHOD, its LINE and MESSAGE.
    pub fn new(id: Id, method: String, line: &str, message: Option<&Json>) -> Self {
        // A string, as written: the editor refuses any other.
        let version = message.and_then(|m| m.pointer("/params/protocolVersion")).filter(|v| v.is_string()).cloned();
        let legacy = message.is_some_and(super::handshake::legacy);
        Call { admission: 0, wire: id.clone(), id, method, sent: Instant::now(), cancel: None, place: Place::Queued,
               token: 0, version, text: line.to_owned(), legacy, answered: false }
    }

    /// Send it to the server under WIRE instead of the harness's id, its
    /// line written anew, if that stays within LIMIT bytes.
    pub fn rewire(&mut self, wire: Id, limit: usize) {
        let Some(text) = raw::put(&self.text, &["id"], wire.as_str()) else { return };
        if text.len() <= limit { (self.text, self.wire) = (text, wire); }
    }

    pub fn written(&self) -> bool { self.place == Place::Written }

    pub fn held(&self) -> bool { self.place == Place::Held }

    pub fn lost(&self) -> bool { matches!(self.place, Place::Lost { .. }) }

    /// A call the relay can answer itself when the server is silent.
    pub fn discovery(&self) -> bool { matches!(self.method.as_str(), "initialize" | "tools/list") }
}

#[derive(Default)]
pub(super) struct Calls {
    by_wire: HashMap<Id, Call>,
    /// The harness's id to its call's wire id.
    by_harness: HashMap<Id, Id>,
}

impl Calls {
    pub fn insert(&mut self, call: Call) {
        self.by_harness.insert(call.id.clone(), call.wire.clone());
        self.by_wire.insert(call.wire.clone(), call);
    }

    pub fn get(&self, wire: &Id) -> Option<&Call> { self.by_wire.get(wire) }

    pub fn get_mut(&mut self, wire: &Id) -> Option<&mut Call> { self.by_wire.get_mut(wire) }

    pub fn remove(&mut self, wire: &Id) -> Option<Call> {
        let call = self.by_wire.remove(wire)?;
        if self.by_harness.get(&call.id).is_some_and(|w| w == wire) { self.by_harness.remove(&call.id); }
        Some(call)
    }

    /// The call under wire id WIRE, if it is admission ADMISSION, gone.
    pub fn take(&mut self, wire: &Id, admission: u64) -> Option<Call> {
        if self.by_wire.get(wire)?.admission != admission { return None; }
        self.remove(wire)
    }

    /// The call under the harness's ID, answered or not: its wire id.
    pub fn of(&self, id: &Id) -> Option<Id> {
        self.by_harness.get(id).filter(|wire| self.by_wire.contains_key(*wire)).cloned()
    }

    /// The harness's call ID waits for its answer.
    pub fn active(&self, id: &Id) -> bool {
        self.by_harness.get(id).and_then(|wire| self.by_wire.get(wire)).is_some_and(|call| !call.answered)
    }

    /// The calls KEEP selects, in the order they came: their wire ids.
    pub fn select(&self, keep: impl Fn(&Call) -> bool) -> Vec<Id> {
        let mut chosen: Vec<(u64, &Id)> =
            self.by_wire.iter().filter(|(_, call)| keep(call)).map(|(wire, call)| (call.admission, wire)).collect();
        chosen.sort_unstable_by_key(|(admission, _)| *admission);
        chosen.into_iter().map(|(_, wire)| wire.clone()).collect()
    }

    /// Every call, in the order they came, gone.
    pub fn take_all(&mut self) -> Vec<Call> {
        self.by_harness.clear();
        let mut calls: Vec<Call> = self.by_wire.drain().map(|(_, call)| call).collect();
        calls.sort_unstable_by_key(|call| call.admission);
        calls
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(token: &str) -> Id { Id::token(token) }

    fn call(admission: u64, token: &str) -> Call {
        let line = format!(r#"{{"jsonrpc":"2.0","id":{token},"method":"tools/call"}}"#);
        let mut call = Call::new(id(token), "tools/call".to_owned(), &line, None);
        call.admission = admission;
        call
    }

    #[test]
    fn a_call_under_a_wire_id_of_the_relay_s_is_the_harness_s() {
        let mut calls = Calls::default();
        let mut again = call(2, "1");
        again.rewire(Id::name("romacs-relay-u-2"), 1000);
        let sent: Json = serde_json::from_str(&again.text).unwrap();
        assert_eq!(sent["id"], "romacs-relay-u-2");
        calls.insert(again);
        assert!(calls.active(&id("1")) && calls.get(&id("1")).is_none());
        assert_eq!(calls.of(&id("1")), Some(Id::name("romacs-relay-u-2")));
        assert_eq!(calls.remove(&Id::name("romacs-relay-u-2")).unwrap().id, id("1"));
        assert!(!calls.active(&id("1")) && calls.of(&id("1")).is_none());
    }

    #[test]
    fn a_withdrawal_takes_only_the_call_it_withdrew() {
        // Sol's Round 5: call 1 answered, its id reused by call 2.
        let mut calls = Calls::default();
        calls.insert(call(2, "1"));
        assert!(calls.take(&id("1"), 1).is_none());
        assert_eq!(calls.take(&id("1"), 2).unwrap().admission, 2);
    }

    #[test]
    fn a_line_past_the_limit_keeps_its_own_id() {
        let mut long = call(1, "1");
        let text = long.text.clone();
        long.rewire(Id::name("romacs-relay-u-1"), text.len());
        assert_eq!((long.text, long.wire), (text, id("1")));
    }

    #[test]
    fn a_rewired_line_keeps_its_numbers_as_written() {
        let line = r#"{"jsonrpc":"2.0","id":18446744073709551617,"method":"tools/call","params":{"n":18446744073709551617}}"#;
        let mut call = Call::new(id("18446744073709551617"), "tools/call".to_owned(), line, None);
        call.rewire(Id::name("romacs-relay-u-1"), 1000);
        assert!(call.text.contains(r#""n":18446744073709551617"#) && call.text.contains(r#""id":"romacs-relay-u-1""#));
        assert_eq!(call.id, id("18446744073709551617"));
    }

    #[test]
    fn integers_past_64_bits_wait_as_calls_of_their_own() {
        // Sol's Round 7.
        let mut calls = Calls::default();
        calls.insert(call(1, "18446744073709551616"));
        assert!(!calls.active(&id("18446744073709551617")));
        calls.insert(call(2, "18446744073709551617"));
        assert_eq!(calls.remove(&id("18446744073709551617")).unwrap().admission, 2);
        assert!(calls.active(&id("18446744073709551616")));
    }

    #[test]
    fn an_answered_call_is_not_waiting_but_found() {
        let mut calls = Calls::default();
        let mut first = call(1, "7");
        first.answered = true;
        calls.insert(first);
        assert!(!calls.active(&id("7")));
        assert_eq!(calls.of(&id("7")), Some(id("7")));
    }

    #[test]
    fn calls_come_out_in_the_order_they_came() {
        let mut calls = Calls::default();
        for admission in [3, 1, 2] { calls.insert(call(admission, &admission.to_string())); }
        assert_eq!(calls.select(|_| true), [id("1"), id("2"), id("3")]);
        assert_eq!(calls.remove(&id("2")).unwrap().admission, 2);
        assert_eq!(calls.take_all().iter().map(|call| call.admission).collect::<Vec<_>>(), [1, 3]);
    }
}
