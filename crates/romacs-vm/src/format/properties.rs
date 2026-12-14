//! Move text properties from the template and its %s fields to the
//! formatted string, as GNU `styled_format` does in editfns.c.
use crate::{Value, Vm, data::{Object, StringProperties}, lstring, store_val::StoreVal};
use std::ops::Range;

pub(super) struct Placement {
    template: Vec<usize>,
    fields: Vec<(Range<usize>, Value)>,
}

impl Placement {
    pub(super) fn new(chars: usize, styled: bool) -> Self {
        Self {
            template: if styled { vec![0; chars + 1] } else { Vec::new() },
            fields: Vec::new(),
        }
    }

    pub(super) fn land(&mut self, range: Range<usize>, at: usize) {
        if !self.template.is_empty() {
            self.template[range].fill(at);
        }
    }

    pub(super) fn field(&mut self, mut span: Range<usize>, padding: usize, value: Value) {
        // With a styled template, left padding inherits the argument's properties too.
        if self.template.is_empty() { span.start += padding; }
        self.fields.push((span, value));
    }

    /// The two sets of boundaries are independently in output order.
    /// Advance each cursor once, without an offset table for every byte.
    pub(super) fn shifter(&mut self) -> impl FnMut(usize, usize) + '_ {
        let mut template = self.template.iter_mut().peekable();
        let mut fields = self.fields.iter_mut()
            .flat_map(|(range, _)| [&mut range.start, &mut range.end]).peekable();
        move |through, extra| {
            while let Some(at) = template.next_if(|at| **at <= through) {
                *at += extra;
            }
            while let Some(at) = fields.next_if(|at| **at <= through) {
                *at += extra;
            }
        }
    }
}

fn starts(bytes: &[u8], multibyte: bool) -> Vec<usize> {
    if !multibyte { return (0..=bytes.len()).collect(); }
    let mut starts = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        starts.push(at);
        at += lstring::string_char(&bytes[at..]).1;
    }
    starts.push(bytes.len());
    starts
}

fn put_set(dst: &mut StringProperties, len: usize, span: Range<usize>, set: &romacs_store::PropSet<StoreVal>, uninterned: bool) {
    if span.is_empty() || set.is_empty() { return; }
    let pairs: Vec<_> = set.props().iter().map(|p| (p.key, p.value.clone(), p.typed.clone())).collect();
    dst.put_pairs(len, span, &pairs, uninterned);
}

impl Vm {
    pub(super) fn format_style(&self, value: Value) -> Option<&StringProperties> {
        let (Object::String(s) | Object::RawString(s)) = self.object_if(value)? else { return None };
        (!s.properties.is_empty()).then_some(&s.properties)
    }

    fn format_properties(&self, format: Value, placement: &Placement, out: &[u8], multibyte: bool) -> StringProperties {
        let mut properties = StringProperties::default();
        if let (Some(own), Some(view)) = (self.format_style(format), self.str_view(format)) {
            let offsets = starts(view.bytes(), view.is_multibyte());
            let landing = |byte| placement.template[offsets.partition_point(|&b| b < byte)];
            for (range, set) in own.runs().iter(0..view.bytes().len()) {
                let span = landing(range.start)..landing(range.end);
                put_set(&mut properties, out.len(), span, set, own.has_uninterned_key());
            }
        }
        if placement.fields.is_empty() { return properties; }
        let offsets = starts(out, multibyte);
        for (field, argument) in &placement.fields {
            let (Some(own), Some(view)) = (self.format_style(*argument), self.str_view(*argument)) else { continue };
            let source = starts(view.bytes(), view.is_multibyte());
            let char_of = |byte| source.partition_point(|&b| b < byte);
            let first = offsets.partition_point(|&b| b < field.start);
            let len = offsets.partition_point(|&b| b < field.end) - first;
            for (range, set) in own.runs().iter(0..view.bytes().len()) {
                let begin = char_of(range.start);
                if begin >= len || set.is_empty() { continue; }
                // A property reaching the argument's end extends over right padding.
                let end = if range.end == view.bytes().len() { len } else { char_of(range.end).min(len) };
                let span = offsets[first + begin]..offsets[first + end];
                put_set(&mut properties, out.len(), span, set, own.has_uninterned_key());
            }
        }
        properties
    }

    pub(super) fn formatted_string(&mut self, template: Value, bytes: Vec<u8>, multibyte: bool, placement: &Placement) -> Value {
        let properties = self.format_properties(template, placement, &bytes, multibyte);
        if properties.is_empty() { return self.make_lisp_string(bytes, multibyte); }
        let mut string = crate::data::LispString::from_bytes(bytes, multibyte);
        let len = string.bytes().len();
        string.properties = properties.into_for_len(len);
        let object = self.string_object(string);
        self.allocate_object(object)
    }
}
