//! The body of a printed Lisp value. Recursive elements go back through
//! `print_object` for graph labels, nesting and quit checks.
use super::{PrintFlag, PrintOptions, Unreadable};
use crate::{Result, Value, Vm, data, lstring};
use std::fmt::Write;

impl Vm {
    pub(super) fn print_body(&self, value: Value, quoted: bool, options: &PrintOptions, depth: usize) -> Result<String> {
        if depth > 100 { return Err("print nesting limit exceeded".into()); }
        if let Some(view) = self.str_view(value) {
            return self.print_string_body(value, view, quoted, options, depth);
        }
        if value.tag() == 3 {
            return self.print_list_body(value, quoted, options, depth);
        }
        if let Some(object @ (data::Object::Vector(values) | data::Object::Record(values))) = self.object_if(value) {
            let n = options.length.unwrap_or(values.len()).min(values.len());
            let mut parts = values[..n].iter().map(|&v| self.print_object(v, quoted, options, depth + 1)).collect::<Result<Vec<_>>>()?;
            if n < values.len() { parts.push("...".into()); }
            return Ok(if matches!(object, data::Object::Record(_)) {
                format!("#s({})", parts.join(" "))
            } else {
                format!("[{}]", parts.join(" "))
            });
        }
        if let Some(data::Object::HashTable(t)) = self.object_if(value) {
            return t.printed(options.length, |v| self.print_object(v, quoted, options, depth + 1));
        }
        self.print_atom(value, quoted, options, depth)
    }

    fn print_string_body(&self, value: Value, view: lstring::StrView<'_>, quoted: bool, options: &PrintOptions, depth: usize) -> Result<String> {
        let properties = if quoted { self.print_string_properties(value) } else { Vec::new() };
        let mut out = self.print_string_text(view, quoted, options)?;
        if !properties.is_empty() {
            out.insert_str(0, "#(");
            for (start, end, plist) in properties {
                let printed = if options.level.is_some_and(|n| depth + 2 > n) {
                    "...".to_owned()
                } else {
                    let count = plist.len() * 2;
                    let limit = options.length.unwrap_or(count).min(count);
                    let mut parts = Vec::with_capacity(limit);
                    for (key, v) in plist {
                        if parts.len() >= limit { break; }
                        parts.push(self.print_object(key.symbol(), true, options, depth + 2)?);
                        if parts.len() >= limit { break; }
                        parts.push(self.print_object(v, true, options, depth + 2)?);
                    }
                    if limit < count { parts.push("...".into()); }
                    format!("({})", parts.join(" "))
                };
                write!(out, " {start} {end} {printed}").unwrap();
            }
            out.push(')');
        }
        Ok(out)
    }

    fn print_list_body(&self, value: Value, quoted: bool, options: &PrintOptions, depth: usize) -> Result<String> {
        if options.level.is_some_and(|n| depth + 1 > n) { return Ok("...".into()); }
        let (mut car, mut cdr) = self.cons_pair(value)?;
        if options.enabled(PrintFlag::Quoted) && let Some((arg, Value::NIL)) = self.cons_pair_if(cdr)
            && let Some(printed) = self.print_shorthand(car, arg, quoted, options, depth) { return printed; }
        if options.length == Some(0) { return Ok("(...)".into()); }
        let circle = options.enabled(PrintFlag::Circle);
        let (mut tortoise, mut offset) = (value, 0);
        let mut out = String::new();
        out.push('(');
        for count in 1usize.. {
            out.push_str(&self.print_object(car, quoted, options, depth + 1)?);
            if cdr == Value::NIL { break; }
            out.push(' ');
            if !cdr.tag_is(3) || (circle && options.graph.borrow().shared((0, cdr.0))) {
                out.push_str(". ");
                out.push_str(&self.print_object(cdr, quoted, options, depth + 1)?);
                break;
            }
            if options.length == Some(count) { out.push_str("..."); break; }
            // print.c moves the tortoise at offsets 0, 2, 6, 14, ... before
            // checking for a repeat. The offset itself is what Lisp sees.
            if (count + 2).is_power_of_two() {
                (tortoise, offset) = (cdr, count);
            } else if cdr == tortoise {
                let _ = write!(out, ". #{offset}");
                break;
            }
            (car, cdr) = self.cons_pair(cdr)?;
        }
        out.push(')');
        Ok(out)
    }

    fn print_atom(&self, value: Value, quoted: bool, options: &PrintOptions, depth: usize) -> Result<String> {
        if self.print_unreadable(value)
            && let Some(answer) = self.unreadable_answer(value, options, depth)? {
            return Ok(answer);
        }
        // Text from Lisp data joins output decoded as symbol keys (symkey.rs).
        if let Ok(state) = self.buffer_state(value) {
            return Ok(match &state.name {
                Some(name) if quoted => format!("#<buffer {}>", crate::symkey::escape_text(&crate::buffer::buffer_name_shown(name))),
                Some(name) => crate::symkey::escape_text(&crate::buffer::buffer_name_shown(name)).into_owned(),
                None => "#<killed buffer>".into(),
            });
        }
        if let Some(text) = self.marker_text(value, true) { return Ok(text); }
        if let Some(name) = value.index_if(7).and_then(|n| n.checked_sub(1)).and_then(|n| self.symbol_names.get(n)).map(|n| crate::symkey::lisp_text(n)) {
            let prefix = if options.enabled(PrintFlag::Gensym) && self.printed_as_gensym(value) { "#:" } else { "" };
            return Ok(symbol_text(&name, quoted, prefix));
        }
        if let Some(data::Object::Obarray(table)) = self.object_if(value) {
            return Ok(format!("#<obarray n={}>", self.obarray_count(table)));
        }
        if let Some(text) = self.print_positioned(value, quoted, options, depth)? { return Ok(text); }
        if let Some(text) = self.printed_process(value, quoted) { return Ok(text); }
        if let Some(data::Object::CharTable(table)) = self.object_if(value) {
            return self.print_char_table_slots("#^", &table.print_slots(), quoted, options, depth);
        }
        if let Some(data::Object::SubCharTable(node)) = self.object_if(value) {
            return self.print_sub_char_table_body(node, quoted, options, depth);
        }
        if let Some(text) = self.print_display_object(value, options, depth)? { return Ok(text); }
        if matches!(self.object_if(value), Some(data::Object::SyntaxTable(_))) {
            return Err("printing this object representation is not supported".into());
        }
        self.display(value).map(|text| crate::symkey::escape_text(&text).into_owned())
    }

    fn unreadable_answer(&self, value: Value, options: &PrintOptions, depth: usize) -> Result<Option<String>> {
        match &options.unreadable {
            Unreadable::Ignored => {}
            Unreadable::Met(objects) => objects.borrow_mut().push(value),
            Unreadable::Answered(answers, next) => {
                let answer = answers.get(next.get()).copied().unwrap_or(Value::NIL);
                next.set(next.get() + 1);
                if self.str_view(answer).is_some() { return self.print_body(answer, false, options, depth).map(Some); }
                if answer != Value::NIL { return Ok(Some(String::new())); }
            }
            Unreadable::Refused => return Err("Romacs VM print-unreadable-function from this printer is unsupported".into()),
        }
        Ok(None)
    }
}

fn symbol_text(name: &str, quoted: bool, prefix: &str) -> String {
    if name.is_empty() { return if prefix.is_empty() { "##" } else { prefix }.into(); }
    if !quoted { return format!("{prefix}{name}"); }
    let numeric = crate::reader::numeric_token(name);
    let confusing = numeric || name.starts_with('?') || (name.starts_with('.') && !name.chars().nth(1).is_some_and(char::is_alphabetic));
    let mut text = String::from(prefix);
    for (i, c) in name.chars().enumerate() {
        if (i == 0 && confusing) || c <= ' ' || c == '\u{a0}' || "\"\\';#(),`[]".contains(c) { text.push('\\'); }
        text.push(c);
    }
    text
}
