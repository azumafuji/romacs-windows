//! Legacy `Primitive`-enum dispatcher (`Vm::primitive`).
//! New primitives are declared with `defsubr!` in `crates/romacs-vm/src/prims/`.
pub(crate) mod registry;
use crate::{Primitive, Result, Value, Vm, char_table, data, hash, prim, regexp, tails};

impl Vm {
    // SMELL(long-function): an arm for each Object variant, each kind one decision a reader checks in place.
    #[inline(never)]
    pub(crate) fn primitive(&mut self, p: Primitive, start: usize, n: usize) -> Result<Value> {
        use Primitive as Op;
        if matches!(p, Op::ClosureMetadata | Op::ClosureDocument | Op::MakeInterpretedClosure) { return self.interpreted_closure_primitive(p, start, n); }
        if p == Op::TempBuffer { return self.eval_buffer_primitive(p, start, n); }
        if matches!(p, Op::DeepEqual | Op::Min | Op::Append) { return self.eval_data_primitive(p, start, n); }
        if matches!(p, Op::GetBuffer | Op::SwitchToBuffer | Op::EmacsLispMode | Op::MenuBarMode | Op::ForceModeLineUpdate | Op::LocateLibrary | Op::Daemonp | Op::DaemonInitialized) { return self.eval_buffer_primitive(p, start, n); }
        if (p as usize) >= Op::SymbolValue as usize {
            return self.variable_primitive(p, start, n);
        }
        if matches!(p, Op::MakeObsolete | Op::MakeObsoleteVariable | Op::SetAdvertisedCallingConvention) {
            return self.metadata_primitive(p, start, n);
        }
        if (p as usize) >= Op::DefineKey as usize {
            return self.keymap_primitive(p, start, n);
        }
        if matches!(p, Op::Consp | Op::CarSafe | Op::Symbolp | Op::Integerp | Op::Fixnump | Op::Bignump) {
            return self.surface_primitive(p, start, n);
        }
        if regexp::is_regexp_primitive(p) {
            return self.regexp_primitive_result(p, start, n);
        }
        if hash::is_hash_primitive(p) {
            return self.hash_primitive_result(p, start, n);
        }
        if matches!(
            p,
            Op::KillNew
                | Op::CurrentKill
                | Op::YankPart
                | Op::YankFinalize
                | Op::YankPropertyRun
                | Op::YankFontLockFace
                | Op::YankCategory
                | Op::InsertInherit
                | Op::Get
                | Op::Put
                | Op::RawPropertiesAt
                | Op::GetProperty
                | Op::GetCharProperty
                | Op::BufferSubstring
        ) {
            return self.annotation_primitive(p, start, n);
        }
        if matches!(
            p,
            Op::Car | Op::Cdr | Op::Null | Op::Eq | Op::Memq | Op::Assq | Op::Nth | Op::Setcar | Op::Setcdr
        ) {
            return self.traversal_primitive(p, start, n);
        }
        if matches!(p, Op::Add | Op::Sub | Op::Mul | Op::Div | Op::Abs | Op::Less | Op::Equal | Op::Inc | Op::Dec) {
            return self.numeric_primitive(p, start, n);
        }
        if matches!(p, Op::CacheStats | Op::CacheClear | Op::CacheEntries) {
            return self.cache_primitive(p, n);
        }
        // The other loader primitives are lent from the engine (`loader_body`).
        if matches!(p, Op::Provide | Op::Featurep) {
            let args = self.mutator.stack[start..start + n].to_vec();
            return self.feature_primitive(p, &args);
        }
        if matches!(p, Op::Load | Op::Require | Op::Eval | Op::Macroexpand | Op::AutoloadDoLoad | Op::ReadHostEvent | Op::FormatModeLine | Op::EvalToplevel) {
            return Err("a loader primitive is lent from its engine (`loader_body`), never called here".into());
        }
        if p == Op::Message {
            // The echo area holds the last message; (message nil) clears it.
            let echo = self.slot(prim::ECHO_AREA_MESSAGE);
            if n >= 1 && self.mutator.stack[start] == Value::NIL {
                self.set_var(echo, Value::NIL);
                return Ok(Value::NIL);
            }
            let value = self.format_string(start, n)?;
            self.set_var(echo, value);
            // GNU writes the bytes it formatted: a unibyte string's as they
            // are, a raw-byte character as its byte.
            let view = self.str_view(value).ok_or("message: format made no string")?;
            let mut line = Vec::with_capacity(view.bytes().len() + 1);
            if view.is_multibyte() {
                for code in view.chars() {
                    match char::from_u32(code) {
                        Some(c) => line.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
                        None => line.push(code as u8),
                    }
                }
            } else {
                line.extend_from_slice(view.bytes());
            }
            line.push(b'\n');
            // HOST(escape): stdout and stderr are sends another process reads
            let _ = std::io::Write::write_all(&mut std::io::stderr().lock(), &line);
            return Ok(value);
        }
        if p == Op::Fset || (Op::List as usize..=Op::Memq as usize).contains(&(p as usize)) {
            return self.bootstrap_primitive(p, start, n);
        }
        if p == Op::ProcessLines {
            return self.process_lines(start, n);
        }
        if p == Op::Format {
            return self.format_polled(start, n);
        }
        if matches!(
            p,
            Op::Vector | Op::Aref | Op::Aset | Op::CopySequence | Op::Assq | Op::Setcar | Op::Setcdr
        ) {
            return self.data_primitive(p, start, n);
        }
        if (p as usize) >= Primitive::DisplayDefineFace as usize {
            return self.display_primitive(p, start, n);
        }
        if (p as usize) >= Primitive::Insert as usize {
            return self.buffer_primitive(p, start, n);
        }
        let a = &self.mutator.stack[start..start + n];
        let arity = match p {
            Op::Inc | Op::Dec | Op::Car | Op::Cdr | Op::Length | Op::Nreverse => Some(1),
            Op::Cons => Some(2),
            _ => None,
        };
        if arity.is_some_and(|arity| n != arity) || matches!(p, Op::Sub | Op::Less | Op::Equal) && n == 0 {
            return Err("wrong primitive arity".into());
        }
        match p {
            Op::Cons => {
                Ok(self.alloc_cons(a[0], a[1]))
            }
            Op::Length if a[0].tag() == 4 => Value::integer(self.closure_length(a[0])? as i64),
            Op::Length => {
                if a[0] != Value::NIL && a[0].tag() == 0 {
                    // Heap and frozen strings/vectors and byte strings. Text
                    // counts scalars; byte strings count octets. Buffers are
                    // not sequences.
                    return Value::integer(match self.object(a[0])? {
                        data::Object::String(s) | data::Object::RawString(s) => s.len(),
                        data::Object::Vector(v) | data::Object::Record(v) => v.len(),
                        data::Object::BoolVector(v) => v.len,
                        data::Object::CharTable(_) => char_table::CharTable::LEN,
                        data::Object::Bytes(v) => v.len(),
                        data::Object::SubCharTable(_)
                        | data::Object::Float(_)
                        | data::Object::Bignum(_)
                        | data::Object::Buffer(_)
                        | data::Object::ByteBuffer(_)
                        | data::Object::Marker(_)
                        | data::Object::Overlay(_)
                        | data::Object::SyntaxTable(_)
                        | data::Object::Window(_)
                        | data::Object::Obarray(_)
                        | data::Object::Free
                        | data::Object::Frame(_)
                        | data::Object::Terminal(_)
                        | data::Object::WindowConfiguration(_)
                        | data::Object::Sqlite(_)
                        | data::Object::Treesit(_)
                        | data::Object::Finalizer(_) | data::Object::SymbolWithPos(..)
                        | data::Object::Backing(_)
                        | data::Object::FileChunks(_)
                        | data::Object::Process(_)
                        | data::Object::HashTable(_) => {
                            return Err("sequence required".into());
                        }
                    } as i64);
                }
                // fns.c list_length: GNU's FOR_EACH_TAIL; data.rs maps the
                // failure to GNU's condition (tails.rs core_condition).
                match self.gnu_tails(a[0]) {
                    tails::TailEnd::Proper(len) => Value::integer(len as i64),
                    tails::TailEnd::Dotted(_) => Err("list required".into()),
                    tails::TailEnd::Circular(_) => Err("circular list".into()),
                }
            }
            Op::Nreverse => self.core_nreverse::<false>(a[0]),
            _ => Err("primitive requires executor adapter".into()),
        }
    }
}
