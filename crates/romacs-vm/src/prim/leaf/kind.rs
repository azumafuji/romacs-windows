//! The storage kind of a Value (`Leaf::kind`), and the type `type-of`
//! names for it.

use super::{Leaf, Value, data};

/// Storage kinds, including VM-internal cells and the unbound sentinel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Symbol,
    Integer,
    Bignum,
    Cons,
    Closure,
    Cell,
    Subr,
    Unbound,
    Float,
    String,
    Bytes,
    Vector,
    BoolVector,
    Record,
    Buffer,
    Marker,
    Overlay,
    ByteBuffer,
    HashTable,
    Obarray,
    SyntaxTable,
    CharTable,
    SubCharTable,
    Window,
    Frame,
    Terminal,
    WindowConfiguration,
    Sqlite,
    Process,
    Finalizer,
    SymbolWithPos,
    Backing,
    TreesitParser,
    TreesitNode,
    TreesitQuery,
    Invalid,
}
impl Kind {
    /// What `type-of` names a value of this kind: None for a record,
    /// whose type is its own slot, and for what is no Lisp object.
    pub(crate) fn type_name(self) -> Option<crate::known::Known> {
        use crate::known::Known as T;
        Some(match self {
            Kind::Integer | Kind::Bignum => T::Integer,
            Kind::Symbol => T::Symbol,
            Kind::Float => T::Float,
            Kind::Cons => T::Cons,
            Kind::String | Kind::Bytes => T::String,
            Kind::Vector => T::Vector,
            Kind::BoolVector => T::BoolVector,
            Kind::Buffer | Kind::ByteBuffer => T::Buffer,
            Kind::Marker => T::Marker,
            Kind::Overlay => T::Overlay,
            Kind::HashTable => T::HashTable,
            Kind::Obarray => T::Obarray,
            Kind::SyntaxTable | Kind::CharTable => T::CharTable,
            Kind::SubCharTable => T::SubCharTable,
            Kind::Window => T::Window,
            Kind::Frame => T::Frame,
            Kind::Terminal => T::Terminal,
            Kind::WindowConfiguration => T::WindowConfiguration,
            Kind::Sqlite => T::Sqlite,
            Kind::Process => T::Process,
            Kind::Finalizer => T::Finalizer,
            Kind::SymbolWithPos => T::SymbolWithPos,
            Kind::Backing => T::Backing,
            Kind::TreesitParser => T::TreesitParser,
            Kind::TreesitNode => T::TreesitNode,
            Kind::TreesitQuery => T::TreesitQuery,
            Kind::Subr => T::Subr,
            Kind::Closure => T::InterpretedFunction,
            Kind::Record | Kind::Cell | Kind::Unbound | Kind::Invalid => return None,
        })
    }
}

impl Leaf<'_> {
    /// The diagnostic type name for V, using the storage kind for records.
    pub(crate) fn type_name(&self, v: Value) -> &'static str {
        let kind = self.kind(v);
        kind.type_name().map_or(if kind == Kind::Record { "record" } else { "object" }, crate::known::Known::name)
    }

    /// `symbolp`: exactly where `kind` answers Symbol, without the
    /// object classification `kind` runs first.
    pub fn is_symbol(&self, v: Value) -> bool {
        v == Value::NIL || v == Value::TRUE || self.symbol_index(v).is_some()
    }
    /// `stringp`: exactly where `kind` answers String or Bytes (a unibyte
    /// string with octets above 127 is `Bytes`), by `kind`'s own arms.
    pub fn is_string(&self, v: Value) -> bool {
        matches!(
            self.vm.object_if(v),
            Some(data::Object::String(_) | data::Object::RawString(_) | data::Object::Bytes(_))
        )
    }
    pub fn kind(&self, v: Value) -> Kind {
        if v == Value::NIL || v == Value::TRUE {
            return Kind::Symbol;
        }
        if v == Value::UNBOUND {
            return Kind::Unbound;
        }
        match v.tag() {
            1 => Kind::Integer,
            3 if self.pair(v).is_some() => Kind::Cons,
            4 if (v.payload() as usize) < self.vm.closures.len() => Kind::Closure,
            5 if (v.payload() as usize) < self.vm.cells.len() => Kind::Cell,
            6 if crate::prim::descriptor(v.payload() as usize).is_some() => Kind::Subr,
            7 if self.symbol_index(v).is_some() => Kind::Symbol,
            // A private object first: an executable-image string is past
            // the private table, so `object_if' answers None for it.
            0 => self.object_kind(v),
            _ => Kind::Invalid,
        }
    }
    /// The kind of the object V names, a private one or an
    /// executable-image string.
    #[inline]
    fn object_kind(&self, v: Value) -> Kind {
        match self.vm.object_if(v) {
            Some(data::Object::Float(_)) => Kind::Float,
            Some(data::Object::Bignum(_)) => Kind::Bignum,
            Some(data::Object::String(_) | data::Object::RawString(_)) => Kind::String,
            Some(data::Object::Bytes(_)) => Kind::Bytes,
            Some(data::Object::Vector(_)) => Kind::Vector,
            Some(data::Object::BoolVector(_)) => Kind::BoolVector,
            Some(data::Object::Record(_)) => Kind::Record,
            Some(data::Object::Buffer(_)) => Kind::Buffer,
            Some(data::Object::Marker(_)) => Kind::Marker,
            Some(data::Object::Overlay(_)) => Kind::Overlay,
            Some(data::Object::ByteBuffer(_)) => Kind::ByteBuffer,
            Some(data::Object::HashTable(_)) => Kind::HashTable,
            Some(data::Object::Obarray(_)) => Kind::Obarray,
            Some(data::Object::Free) => Kind::Invalid,
            Some(data::Object::SyntaxTable(_)) => Kind::SyntaxTable,
            Some(data::Object::CharTable(_)) => Kind::CharTable,
            Some(data::Object::SubCharTable(_)) => Kind::SubCharTable,
            Some(data::Object::Window(_)) => Kind::Window,
            Some(data::Object::Frame(_)) => Kind::Frame,
            Some(data::Object::Terminal(_)) => Kind::Terminal,
            Some(data::Object::WindowConfiguration(_)) => Kind::WindowConfiguration,
            Some(data::Object::Sqlite(_)) => Kind::Sqlite,
            Some(data::Object::Process(_)) => Kind::Process,
            Some(data::Object::Finalizer(_)) => Kind::Finalizer,
            Some(data::Object::SymbolWithPos(..)) => Kind::SymbolWithPos,
            Some(data::Object::Backing(_)) => Kind::Backing,
            Some(data::Object::FileChunks(_)) => Kind::Invalid,
            Some(data::Object::Treesit(t)) => match &**t {
                crate::treesit::Object::Parser(_) => Kind::TreesitParser,
                crate::treesit::Object::Node(_) => Kind::TreesitNode,
                crate::treesit::Object::Query(_) => Kind::TreesitQuery,
                crate::treesit::Object::Task(_) => Kind::Invalid,
            },
            None => Kind::Invalid,
        }
    }

    /// OBJECT is a closure of code loaded from a compiled-Lisp artifact
    /// (`Function::artifact`): a compiled function, as GNU's from a `.elc`
    /// file is, where one read from source is its interpreted function.
    pub(crate) fn artifact_closure(&self, object: crate::Value) -> bool {
        object.index_if(4)
            .and_then(|index| self.vm.closures.get(index))
            .and_then(|closure| self.vm.functions.get(closure.function))
            .is_some_and(|function| function.artifact)
    }
}
