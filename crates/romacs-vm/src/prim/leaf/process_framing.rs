//! `set-process-framing`: a process's output split into whole frames in
//! the read itself (`crate::framing`), so its filter is called once a read
//! with the messages it completed, and the size of what it holds unsent.
use super::{Fault, Leaf, Value};
use crate::framing::{Frame, Kind};
use crate::prim::Out;
use crate::subprocess::Slot;

type Result<T> = std::result::Result<T, Fault>;

fn fixnum(n: usize) -> Result<Value> {
    Value::integer(n).map_err(Fault::Error)
}

impl Leaf<'_> {
    /// Frame PROC's output by KIND (`lines', `content-length', or nil for
    /// none), each frame at most LIMIT bytes (nil: no limit).  The same
    /// kind again only changes the limit.  Otherwise bytes read but not yet
    /// given to Lisp move between the framer and the decoder's carryover,
    /// so turning framing on or off loses none but a frame being skipped.
    pub(crate) fn process_set_framing(&mut self, proc: Value, kind: Value, limit: Value) -> Out {
        let kind = match kind {
            Value::NIL => None,
            _ if kind == self.intern("lines") => Some(Kind::Lines),
            _ if kind == self.intern("content-length") => Some(Kind::ContentLength),
            _ => return Err(Fault::Error(format!("Unknown process framing: {}", self.symbol_name(kind).unwrap_or_default()))),
        };
        let limit = match limit.integer_value().map(usize::try_from) {
            _ if limit == Value::NIL => None,
            Some(Ok(n)) => Some(n),
            _ => return Err(Fault::Wrong("natnump", limit)),
        };
        let process = self.process(proc)?;
        let name = self.string_text(process.get(Slot::Name))?;
        // Nil on an unframed process, live or gone, changes nothing.
        if kind.is_none() && self.channel(proc).is_none_or(|c| c.framer.is_none()) {
            return Ok(Value::NIL);
        }
        // A pty ends with EIO, not end of file, and may be reopened: no
        // protocol client reads one, so framing it is refused, not handled.
        if (process.pty_in || process.pty_out) && kind.is_some() {
            return Err(Fault::Error(format!("Process {name} reads a pty, which cannot be framed: make it with :connection-type 'pipe")));
        }
        let Some(channel) = self.channel_mut(proc) else {
            return Err(Fault::Error(format!("Process {name} has no output to frame")));
        };
        channel.set_framing(kind, limit);
        Ok(Value::NIL)
    }

    /// PROC's framing: (KIND . LIMIT), or nil.
    pub(crate) fn process_framing(&mut self, proc: Value) -> Out {
        self.process(proc)?;
        let Some((kind, limit)) = self.channel(proc).and_then(|c| c.framer.as_ref()).map(|f| (f.kind(), f.limit())) else {
            return Ok(Value::NIL);
        };
        let kind = self.intern(match kind { Kind::Lines => "lines", Kind::ContentLength => "content-length" });
        let limit = limit.map_or(Ok(Value::NIL), fixnum)?;
        Ok(self.cons(kind, limit))
    }

    /// The bytes PROC's channel holds unsent, written as its peer reads:
    /// its own queue, not the records a TLS session holds for the socket.
    pub(crate) fn process_unsent(&mut self, proc: Value) -> Out {
        self.process(proc)?;
        fixnum(self.channel(proc).map_or(0, |c| c.pending.len()))
    }

    /// FRAMES as Lisp, in order.
    pub(super) fn frames_list(&mut self, proc: Value, frames: Vec<Frame>) -> Out {
        if frames.is_empty() {
            return Ok(Value::NIL);
        }
        let coding = self.process(proc)?.get(Slot::Decode);
        let raw = self.coding_raw(coding)?;
        let mut items = Vec::with_capacity(frames.len());
        for frame in frames {
            items.push(match frame {
                Frame::Bytes(bytes) if raw => self.make_string(bytes, false),
                Frame::Bytes(bytes) => self.decode_output(&bytes, coding)?,
                Frame::Over => self.intern("over"),
                Frame::Malformed => self.intern("malformed"),
            });
        }
        Ok(self.list(&items))
    }

    /// Whether CODING leaves bytes as they are: nil, or raw text with Unix
    /// line ends (`no-conversion`, `binary`).
    fn coding_raw(&mut self, coding: Value) -> Result<bool> {
        if coding == Value::NIL {
            return Ok(true);
        }
        let spec = self.coding_spec_checked(coding)?;
        let attrs = self.vector_get(spec, fixnum(0)?)?;
        let kind = self.vector_get(attrs, fixnum(3)?)?;
        let eol = self.vector_get(spec, fixnum(2)?)?;
        Ok(kind == self.intern("raw-text") && eol == self.intern("unix"))
    }
}
