//! String and stream readers and conversion between Lisp objects and forms.
use super::{Fault, Form, Leaf, Value, data};

impl Leaf<'_> {
    /// `read-from-string`'s START and END over STRING, as character indexes.
    pub(crate) fn read_range(&mut self, string: Value, start: Value, end: Value) -> std::result::Result<(usize, usize), Fault> {
        let (chars, _) = self.string_shape(string)?;
        let len = crate::coordinates::text_count(chars);
        let index = |v: Value, default| {
            if v == Value::NIL { Ok(default) }
            else { v.integer_value().ok_or_else(|| Fault::Wrong("integerp", v)) }
        };
        // Both argument types are checked before either range.
        let a = index(start, 0)?;
        let b = index(end, len)?;
        let offset = |n: i64| usize::try_from(if n < 0 { len + n } else { n });
        match (offset(a), offset(b)) {
            (Ok(a), Ok(b)) if a <= b && b <= chars => Ok((a, b)),
            _ => Err(Fault::Range3(string, start, end)),
        }
    }
    /// What `read-from-string` returns for READ, begun at character
    /// START: (OBJECT . POSITION).
    pub(crate) fn string_read(&mut self, read: crate::reader::Read, start: usize) -> std::result::Result<Value, Fault> {
        let (value, end) = read.map_err(|(message, signal)| {
            if let Some((condition, data)) = signal { Fault::Signal(condition, data) }
            else if message.starts_with("end-of-file") { Fault::EndOfFile }
            else { Fault::ReadSyntax(message) }
        })?.map(|(value, _, end)| (value, end)).ok_or_else(|| Fault::EndOfFile)?;
        let position = Value::integer(start + end).map_err(Fault::Error)?;
        Ok(self.cons(value, position))
    }
    /// `read-from-string' with no permission, so calling no Lisp: no
    /// `\N{NAME}' by name. For leaves reading Romacs's own constant Lisp.
    pub fn read_from_string(&mut self, string: Value, start: Value, end: Value) -> std::result::Result<Value, Fault> {
        let (a, b) = self.read_range(string, start, end)?;
        let read = self.vm.read_string_unlent(string, a, b);
        self.string_read(read, a)
    }
    /// `read`'s STREAM: itself, or `standard-input`'s value for nil. Over
    /// attached batch input (`Vm::batch_input_attached`), t and `read-char`
    /// are t, which `read` reads through `read-minibuffer` (lread.c:2472).
    pub(crate) fn read_stream(&mut self, stream: Value) -> std::result::Result<Value, Fault> {
        let stream = if stream == Value::NIL {
            let symbol = self.intern("standard-input");
            self.variable_value(symbol)?.unwrap_or(Value::TRUE)
        } else { stream };
        if self.is_symbol(stream) && self.vm.batch_input_attached()
            && (stream == Value::TRUE || stream == self.intern("read-char")) {
            return Ok(Value::TRUE);
        }
        if stream == Value::TRUE {
            return Err(self.read_error("Reader interactive stdin is not wired"));
        }
        Ok(stream)
    }
    /// What `read` returns for READ from STREAM.
    pub(crate) fn stream_read(&mut self, read: crate::reader::Read, stream: Value) -> std::result::Result<Value, Fault> {
        let result = read.map_err(|(message, signal)| {
            if let Some((condition, data)) = signal { Fault::Signal(condition, data) }
            else if message.starts_with("end-of-file") { self.read_eof(stream) }
            else if message.starts_with("Reader ") || message.contains("stream is not wired") { self.read_error(&message) }
            else { Fault::ReadSyntax(message) }
        })?;
        match result {
            Some((value, _, _)) => Ok(value),
            None => Err(self.read_eof(stream)),
        }
    }
    fn read_error(&mut self, message: &str) -> Fault {
        let condition=self.vm.intern("error");
        let text=self.vm.make_lisp_string(message.as_bytes().to_vec(),true);
        let data=self.vm.list_value(&[text]);
        Fault::Signal(condition,data)
    }
    fn read_eof(&mut self, stream: Value) -> Fault {
        if matches!(self.vm.object_if(stream),Some(data::Object::Buffer(_)|data::Object::ByteBuffer(_))) {
            let condition=self.vm.intern("end-of-file");
            let data=self.vm.list_value(&[stream]);
            Fault::Signal(condition,data)
        }else{Fault::EndOfFile}
    }

    /// VALUE as the compiler reads a macro's expansion.
    pub fn expansion_datum(&self, value: Value) -> std::result::Result<Form, Fault> {
        self.vm.expansion_form(value, 0).map_err(Fault::Error)
    }
    /// FORM as a Lisp object.
    pub fn form_value(&mut self, form: &Form) -> std::result::Result<Value, Fault> {
        self.vm.literal(form).map_err(Fault::Error)
    }
}
