//! Mirror the editor’s ping exchange on the relay connection.
//! `romacs-mcp--frame` in lisp/romacs/agents/romacs-mcp.el decodes the request.
//! `romacs-mcp--dispatch` in lisp/romacs/agents/romacs-mcp-protocol.el checks
//! its era and produces the reply. Leave an unconfirmed ping to the editor.
use super::id::Id;
use super::raw;
use serde_json::{Value as Json, json};
use std::collections::BTreeMap;

const MODERN: &str = "2026-07-28";
const SUPPORTED: [&str; 3] = [MODERN, "2025-11-25", "2025-06-18"];
const ERA_KEYS: [&str; 3] = ["io.modelcontextprotocol/protocolVersion", "io.modelcontextprotocol/clientCapabilities",
                             "io.modelcontextprotocol/clientInfo"];
/// The longest line the editor frames (`romacs-mcp--frame-limit`, its LF
/// aside); a longer one ends the connection.
pub(super) const FRAME_LIMIT: usize = 131_072;
/// The editor's handshake on one connection (its peer's `legacy`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Stage {
    Fresh,
    Initializing,
    Ready,
}

fn rpc_error(code: i64, message: &str, data: Option<Json>) -> Json {
    let mut error = json!({"code": code, "message": message});
    if let Some(data) = data { error["data"] = data; }
    error
}

/// LINE, MESSAGE parsed, is one the editor refuses as it frames it, never
/// answering under its id: over its line limit, with a CR (its UTF-8 check
/// decodes one as a line end and refuses the line as a parse error), not
/// JSON-RPC 2.0 with a method and object params if any, or an `Id::bad` id,
/// read as the editor reads it, from LINE.
pub(super) fn refused(line: &str, message: &Json) -> bool {
    line.len() > FRAME_LIMIT || line.contains('\r') || message.get("jsonrpc").and_then(Json::as_str) != Some("2.0")
        || !message.get("method").is_some_and(Json::is_string) || !message.get("params").is_none_or(Json::is_object)
        || (message.get("id").is_some() && Id::of(line).is_none_or(|id| id.bad()))
}

/// LINE, MESSAGE parsed, is a request the editor frames and admits as such:
/// not `refused`, and no id, or an `Id::plain` one. Anything else is the
/// editor's.
pub(super) fn framed(line: &str, message: &Json) -> bool {
    !refused(line, message) && (message.get("id").is_none() || Id::of(line).is_some_and(|id| id.plain()))
}

/// PARAMS name a protocol era: the editor validates them as modern,
/// whatever its handshake.
fn explicit(params: &Json) -> bool {
    params.get("_meta").and_then(Json::as_object).is_some_and(|meta| ERA_KEYS.iter().any(|key| meta.contains_key(*key)))
}

/// `romacs-mcp--modern-p`: the error the editor gives modern PARAMS, if any.
fn modern(params: &Json) -> Result<(), Json> {
    let meta = params.get("_meta").and_then(Json::as_object);
    let capabilities = meta.and_then(|meta| meta.get(ERA_KEYS[1])).is_some_and(Json::is_object);
    let Some(version) = meta.and_then(|meta| meta.get(ERA_KEYS[0])).and_then(Json::as_str).filter(|_| capabilities) else {
        return Err(rpc_error(-32602, "Required protocol metadata is missing", None));
    };
    if version != MODERN {
        return Err(rpc_error(-32022, "Unsupported protocol version", Some(json!({"supported": SUPPORTED, "requested": version}))));
    }
    Ok(())
}

/// The editor's answer to `ping` with PARAMS at STAGE, or None when that
/// depends on a stage not known.
pub(super) fn pong(params: &Json, stage: Option<Stage>) -> Option<Result<Json, Json>> {
    let complete = || json!({"resultType": "complete"});
    if explicit(params) { return Some(modern(params).map(|()| complete())); }
    Some(match stage? {
        Stage::Fresh => modern(params).map(|()| complete()),
        Stage::Initializing => Err(rpc_error(-32600, "Legacy initialization is incomplete", None)),
        Stage::Ready => Ok(json!({})),
    })
}

/// MESSAGE is a request the editor answers with a result only once its
/// legacy handshake is done: `ping`, `tools/list` or `tools/call` naming no
/// era (no handler takes those methods).
pub(super) fn legacy(message: &Json) -> bool {
    matches!(message.get("method").and_then(Json::as_str), Some("ping" | "tools/list" | "tools/call"))
        && !message.get("params").is_some_and(explicit)
}

/// An `initialize` the editor accepts at a fresh stage.
fn valid_offer(message: &Json) -> bool {
    let params = message.get("params");
    params.and_then(|p| p.get("protocolVersion")).and_then(Json::as_str).is_some_and(|v| !v.is_empty())
        && params.and_then(|p| p.get("capabilities")).is_some_and(Json::is_object)
        && params.and_then(|p| p.get("clientInfo")).is_some_and(Json::is_object)
}

/// Whose offer a reply answers: one of the harness's calls, by its
/// admission, or the relay's replay.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Tag {
    Call(u64),
    Replay,
}

/// Which stored offer a replay is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Source {
    Accepted,
    Provisional,
}

/// The harness's handshake: what a new connection replays, and the
/// editor's stage on this one, known only from the editor's answers.
#[derive(Default)]
pub(super) struct Handshake {
    /// The offer the editor took: its line, as the harness wrote it.
    accepted: Option<String>,
    /// Until one is taken, the harness's first valid offer no editor
    /// refused, by its admission.
    provisional: Option<(u64, String)>,
    /// The harness's `notifications/initialized`, once it made an offer.
    initialized: Option<String>,
    /// None while unknown: an offer unanswered, no connection, a replay
    /// not yet answered, a step the editor may have taken since.
    stage: Option<Stage>,
    /// This connection's offers from the harness, unanswered, by
    /// admission: the id the editor answers each under, and the offer.
    pending: BTreeMap<u64, (Id, String)>,
    /// This connection's replay, unanswered: which offer, as sent.
    replay: Option<(Source, String)>,
    /// The stage when the first offer still unanswered went out.
    before: Option<Stage>,
    /// One of them was taken.
    taken: bool,
    /// Since the first of them went out, a line that may move the stage
    /// on did: `notifications/initialized`, or one not read here.
    moved: bool,
}

impl Handshake {
    pub(super) fn stage(&self) -> Option<Stage> { self.stage }

    fn awaiting(&self) -> bool { !self.pending.is_empty() || self.replay.is_some() }

    /// The harness's `initialize` LINE, MESSAGE parsed, its call's
    /// ADMISSION, under WIRE: QUEUED when it went to the editor. The editor
    /// answers whether it took it; one it refuses as framed is no offer,
    /// and one under an id it may echo otherwise, unknown here.
    pub(super) fn offered(&mut self, admission: u64, wire: &Id, line: &str, message: &Json, queued: bool) {
        if !valid_offer(message) || refused(line, message) { return; }
        let framed = framed(line, message);
        if self.accepted.is_none() && self.provisional.is_none() { self.provisional = Some((admission, line.to_owned())); }
        if !queued || self.stage == Some(Stage::Ready) { return; }
        if !framed { return self.unsure(); }
        if !self.awaiting() { (self.before, self.taken, self.moved) = (self.stage, false, false); }
        self.pending.insert(admission, (wire.clone(), line.to_owned()));
        self.stage = None;
    }

    /// The harness sent a line the editor may read as a handshake step:
    /// unknown until the editor's answers say.
    pub(super) fn unsure(&mut self) {
        if self.stage != Some(Stage::Ready) { (self.stage, self.moved) = (None, true); }
    }

    /// The harness's `notifications/initialized` LINE, MESSAGE parsed and
    /// framed: QUEUED when it went to the editor. Whether the editor took
    /// it only a later answer says (`confirmed`).
    pub(super) fn initialized(&mut self, line: &str, message: &Json, queued: bool) {
        let params = message.get("params").cloned().unwrap_or_else(|| json!({}));
        if message.get("id").is_some() || (explicit(&params) && modern(&params).is_err()) { return; }
        // Replayed after the offer a new connection replays.
        if self.accepted.is_some() || self.provisional.is_some() { self.initialized = Some(line.to_owned()); }
        if queued && matches!(self.stage, Some(Stage::Initializing) | None) { (self.stage, self.moved) = (None, true); }
    }

    /// The editor answered offer TAG, taking it when TAKEN.
    pub(super) fn answered(&mut self, tag: Tag, taken: bool) {
        let offer = match tag {
            Tag::Call(admission) => {
                let offer = self.pending.remove(&admission).map(|(_, offer)| offer);
                if !taken { self.release(admission); }
                offer
            }
            Tag::Replay => self.replayed(taken),
        };
        let Some(offer) = offer else { return };
        if taken { (self.accepted, self.provisional, self.taken) = (Some(offer), None, true); }
        self.resolve();
    }

    /// The editor answered under WIRE, TAKEN or not, a call the relay let
    /// go: an offer still unanswered, if it was one.
    pub(super) fn answered_wire(&mut self, wire: &Id, taken: bool) {
        let admission = self.pending.iter().find(|(_, (w, _))| w == wire).map(|(admission, _)| *admission);
        if let Some(admission) = admission { self.answered(Tag::Call(admission), taken); }
    }

    /// The replay was answered, TAKEN or not: the offer it was, if any.
    fn replayed(&mut self, taken: bool) -> Option<String> {
        let (source, offer) = self.replay.take()?;
        // Refused on a fresh connection: never replayed again.
        if !taken && source == Source::Accepted { self.accepted = None; }
        if !taken && source == Source::Provisional && self.provisional.as_ref().is_some_and(|(_, o)| *o == offer) {
            self.provisional = None;
        }
        Some(offer)
    }

    /// The harness's offer ADMISSION will never be taken: the provisional
    /// offer, if it was, is the next unanswered one.
    fn release(&mut self, admission: u64) {
        if self.provisional.as_ref().is_some_and(|(a, _)| *a == admission) {
            self.provisional = self.pending.iter().next().map(|(a, (_, offer))| (*a, offer.clone()));
        }
    }

    /// The harness cancelled offer ADMISSION: before the editor had it,
    /// unless WRITTEN, when whether it took it is not known.
    pub(super) fn cancelled(&mut self, admission: u64, written: bool) {
        self.pending.remove(&admission);
        if written { self.unsure() } else { self.release(admission) }
        self.resolve();
    }

    /// With every offer answered, the stage they leave.
    fn resolve(&mut self) {
        if self.awaiting() || self.stage == Some(Stage::Ready) { return; }
        let stage = if self.taken { Some(Stage::Initializing) } else { self.before };
        self.stage = if self.moved { None } else { stage };
    }

    /// The editor gave a `legacy` request a result: its handshake is done,
    /// for as long as this connection lasts.
    pub(super) fn confirmed(&mut self) { self.stage = Some(Stage::Ready); }

    /// The connection ended.
    pub(super) fn lost(&mut self) {
        (self.stage, self.replay, self.taken, self.moved) = (None, None, false, false);
        self.pending.clear();
    }

    /// A connection begins: the handshake's lines to replay, the offer
    /// under ID, after which the editor's answer to it says its stage.
    pub(super) fn replay(&mut self, id: &Id) -> Vec<String> {
        let source = match (&self.accepted, &self.provisional) {
            (Some(offer), _) => (Source::Accepted, offer.clone()),
            (None, Some((_, offer))) => (Source::Provisional, offer.clone()),
            (None, None) => {
                self.stage = Some(Stage::Fresh);
                return Vec::new();
            }
        };
        let Some(offer) = raw::put(&source.1, &["id"], id.as_str()) else { return Vec::new() };
        self.replay = Some(source);
        (self.stage, self.before, self.taken, self.moved) = (None, Some(Stage::Fresh), false, self.initialized.is_some());
        std::iter::once(offer).chain(self.initialized.clone()).collect()
    }
}

#[cfg(test)]
mod tests;
