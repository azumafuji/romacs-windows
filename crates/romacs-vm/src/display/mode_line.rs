//! Mode-line / header-line / frame-title evaluator (Step 2 of V21R): expands
//! the real-world Elisp subset of `mode-line-format` (`header-line-format`,
//! `frame-title-format`, `format-mode-line`), a pane header's segments
//! spliced in where a format names `romacs--pane-header-text`.
//! Unsupported `%`-constructs render as `""` and log once via `display_diagnostic`.
use crate::{coordinates::text_count, data::Object, width_rule::WidthRule, Form, Result, Value, Vm, prim};
use std::{borrow::Cow, ops::Range, sync::Arc};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Target { Display, Bar, String, NoProp }
impl Target { fn is_display(self) -> bool { matches!(self, Target::Display | Target::Bar) } }

const PROJECTED: [&str; 3] = ["local-map", "keymap", "help-echo"];
const BAND: [&str; 1] = ["display"];
const MAX_FIELD: i64 = 1 << 20;

pub(super) type Projected = Arc<Vec<(&'static str, Arc<Form>)>>;
type OwnRun = (Range<usize>, Option<String>, Option<Projected>);

#[derive(Clone, Default)]
pub(super) struct Propertize { face: Option<String>, projected: Projected }

/// One expanded band: text, face runs, projected properties, and element starts.
#[derive(Clone)]
pub(super) struct Band {
    pub text: String, pub runs: Vec<(Range<usize>, String)>, pub props: Vec<(Range<usize>, Projected)>,
    pub(super) projected: &'static [&'static str], pub target: Target, pub element_starts: Vec<usize>,
    cols: usize, max_cols: usize, pub(super) rule: WidthRule,
}

/// Snapshot of window/buffer state read once when an expansion starts (1-based chars).
pub(super) struct SpecState {
    pub buffer_name: String,
    pub start: usize, pub end: usize, pub begv: usize, pub zv: usize, pub z: usize,
    pub line: usize, pub column: usize, pub modified: bool,
    pub frame_cols: usize, pub command_loop_level: usize, pub clip: Option<usize>,
}

fn char_prefix(s: &str, max: i64) -> &str {
    // A nonpositive precision means the whole string. A precision past
    // the string's byte length cannot cut off a character.
    let Ok(max) = usize::try_from(max) else { return s };
    if max == 0 || max >= s.len() { return s; }
    s.char_indices().nth(max).map_or(s, |(at, _)| &s[..at])
}
fn is_nil(f: &Form) -> bool { matches!(f, Form::Sym(s) if s == "nil") }

/// GNU `pint2hrstr` (`xdisp.c:29234`): human-readable size (`1.7k`), right-justified.
pub(super) fn pint2hrstr(width: usize, size: i64) -> String {
    const POWER: [&str; 11] = ["", "k", "M", "G", "T", "P", "E", "Z", "Y", "R", "Q"];
    let mut whole = size.max(0);
    let mut remainder = 0;
    let mut exponent = 0;
    while whole >= 1000 {
        remainder = whole % 1000;
        whole /= 1000;
        exponent += 1;
    }
    let number = if exponent == 0 {
        whole.to_string()
    } else if whole < 10 {
        let tenths = whole * 10 + (remainder + 50) / 100;
        if tenths == 100 { "10".into() } else { format!("{}.{}", tenths / 10, tenths % 10) }
    } else if whole == 999 && remainder >= 500 {
        exponent += 1;
        "1.0".into()
    } else {
        (whole + i64::from(remainder >= 500)).to_string()
    };
    format!("{number:>width$}{}", POWER[exponent])
}

/// GNU `percent99`: round up and reserve 100 for the end of the buffer.
/// Even the largest buffer's character count times 100 fits in u128.
pub(super) fn percent99(n: usize, d: usize) -> u128 {
    if n == 0 { return 0; }
    if n >= d { return 99; }
    (100 * n as u128).div_ceil(d as u128).min(99)
}

fn mode_spec_percent(c: char, s: &SpecState) -> String {
    let (top, bot, begv, zv) = (s.start, s.end, s.begv, s.zv);
    match c {
        'o' | 'p' => if bot >= zv { if top <= begv { "All" } else { "Bottom" }.into() }
            else if top <= begv { "Top".into() }
            else { format!("{:2}%", percent99(top - begv, if c == 'o' { (top - begv) + (zv - bot) } else { zv - begv })) },
        'P' => if bot >= zv { if top <= begv { "All" } else { "Bottom" }.into() }
            else { let p = percent99(bot - begv, zv - begv); if begv < top { format!("{p:2}%") } else { format!("Top{p:2}%") } },
        _ => if top <= begv && bot >= zv { "All   ".into() } else {
            let t = if top <= begv { 0 } else { percent99(top - begv, zv - begv) };
            let b = if bot >= zv { 100 } else { percent99(bot - begv, zv - begv) };
            if t == b { format!("{t}%") } else { format!("{t}-{b}%") }
        },
    }
}

fn split(form: Form) -> Option<(Form, Form)> {
    match form {
        Form::List(mut xs) if !xs.is_empty() => Some((xs.remove(0), if xs.is_empty() { Form::Sym("nil".into()) } else { Form::List(xs) })),
        Form::Dotted(mut xs, tail) if !xs.is_empty() => Some((xs.remove(0), if xs.is_empty() { *tail } else { Form::Dotted(xs, tail) })),
        _ => None,
    }
}

fn propertize_of(plist: &Form, names: &'static [&'static str]) -> Option<Propertize> {
    let Form::List(items) = plist else { return None };
    let (mut face, mut projected) = (None, Vec::new());
    for p in items.chunks(2) {
        let (Form::Sym(k), Some(v)) = (&p[0], p.get(1)) else { continue };
        if k == "face" && face.is_none() {
            face = match v {
                Form::Sym(s) if s != "nil" => Some(s.clone()),
                Form::List(fs) => fs.iter().find_map(|f| match f { Form::Sym(s) if s != "nil" && !s.starts_with(':') => Some(s.clone()), _ => None }),
                _ => None,
            };
        } else if !is_nil(v) && let Some(&n) = names.iter().find(|n| **n == k) {
            projected.push((n, Arc::new(v.clone())));
        }
    }
    (face.is_some() || !projected.is_empty()).then(|| Propertize { face, projected: Arc::new(projected) })
}

fn merge_projected(outer: Option<&Projected>, own: Option<&Projected>) -> Option<Projected> {
    match (outer.filter(|p| !p.is_empty()), own.filter(|p| !p.is_empty())) {
        (None, None) => None,
        (Some(p), None) | (None, Some(p)) => Some(p.clone()),
        (Some(o), Some(i)) => Some(Arc::new(o.iter().cloned().chain(i.iter().filter(|(k, _)| !o.iter().any(|(ok, _)| ok == k)).cloned()).collect())),
    }
}

fn own_at(runs: &[OwnRun], byte: usize) -> (Option<&String>, Option<&Projected>) {
    match runs.get(runs.partition_point(|(r, _, _)| r.end <= byte)) {
        Some((r, f, p)) if r.start <= byte => (f.as_ref(), p.as_ref()),
        _ => (None, None),
    }
}

impl Band {
    pub(super) fn new(target: Target, projected: &'static [&'static str], max_cols: usize, rule: WidthRule) -> Band {
        Band { text: String::new(), runs: vec![], props: vec![], projected, target, element_starts: vec![], cols: 0, max_cols, rule }
    }
    fn pad(&mut self, n: i64, face: Option<&String>) {
        let count = usize::try_from(n).unwrap_or(0).min(self.max_cols.saturating_sub(self.cols));
        if count > 0 { self.push(&" ".repeat(count), face, None); }
    }
    fn push(&mut self, s: &str, face: Option<&String>, projected: Option<&Projected>) {
        let begin = self.text.len();
        if self.target.is_display() {
            for c in s.chars() {
                let (ctl, w) = match c { '\u{0}'..='\u{1f}' | '\u{7f}' => (true, 2), _ => (false, self.rule.width(c as u32)) };
                if self.cols + w > self.max_cols { self.cols = self.max_cols; break; }
                self.cols += w;
                if ctl { self.text.push('^'); self.text.push(char::from((c as u8) ^ 0x40)); } else { self.text.push(c); }
            }
        } else { self.text.push_str(s); }
        if self.text.len() == begin || self.target == Target::NoProp { return; }
        if let Some(f) = face { self.runs.push((begin..self.text.len(), f.clone())); }
        if let Some(p) = projected { self.props.push((begin..self.text.len(), p.clone())); }
    }
    pub(super) fn push_spliced(&mut self, s: &str, outer: Option<&Propertize>, face: Option<&String>, own_props: Option<&Projected>) {
        self.push(s, outer.and_then(|o| o.face.as_ref()).or(face), merge_projected(outer.map(|o| &o.projected), own_props).as_ref());
    }
    fn push_slice(&mut self, slice: &str, base: usize, runs: &[OwnRun], outer: Option<&Propertize>) {
        if runs.is_empty() { self.push_spliced(slice, outer, None, None); return; }
        let (end, mut cur, mut idx) = (base + slice.len(), base, runs.partition_point(|(r, _, _)| r.end <= base));
        while cur < end {
            let Some((r, f, p)) = runs.get(idx).filter(|(r, _, _)| r.start < end) else {
                self.push_spliced(&slice[cur - base..], outer, None, None); break;
            };
            if cur < r.start { self.push_spliced(&slice[cur - base..r.start - base], outer, None, None); cur = r.start; }
            let hi = r.end.min(end);
            self.push_spliced(&slice[cur - base..hi - base], outer, f.as_ref(), p.as_ref());
            cur = hi; idx += 1;
        }
    }
}

enum Step { Done(i64), Tail(Form) }

/// A mode line element inherits the enclosing field and properties. A
/// child's width, precision and trust changes stay local to that child.
#[derive(Clone, Copy, Default)]
struct Element<'a> {
    depth: usize,
    field_width: i64,
    precision: i64,
    props: Option<&'a Propertize>,
    risky: bool,
}

impl Element<'_> {
    fn limit(&mut self, n: i64) {
        let n = n.clamp(-MAX_FIELD, MAX_FIELD);
        if n < 0 {
            self.precision = if self.precision > 0 { self.precision.min(-n) } else { -n };
        } else if n > 0 {
            self.field_width = self.field_width.max(if self.precision > 0 { self.precision.min(n) } else { n });
        }
    }
}

impl Vm {
    pub(super) fn mode_line_form(&self, value: Value) -> Form { self.expansion_form(value, 0).unwrap_or(Form::Vector(vec![])) }

    fn ml_symbol_value(&mut self, sym: &Form) -> Result<Option<Form>> {
        let slot = match sym {
            Form::Sym(n) if n == "nil" || n == "t" || n.starts_with(':') => return Ok(Some(sym.clone())),
            Form::Sym(n) => self.slot(n),
            Form::Generated(id) => self.generated_symbol(*id).index(7)? - 1,
            _ => return Ok(None),
        };
        let v = self.variable_value(slot)?;
        Ok((v != Value::UNBOUND).then(|| self.mode_line_form(v)))
    }

    fn ml_named(&mut self, name: &str) -> Result<Option<Value>> {
        let slot = self.slot(name);
        let v = self.variable_value(slot)?;
        Ok((v != Value::UNBOUND).then_some(v))
    }

    /// Whether EXPR, an `:eval` form, is the pane header's marker:
    /// `(romacs--pane-header-text)`, alone or as `(or ... "")`.
    fn is_pane_header_marker_eval(&self, expr: &Form) -> Result<bool> {
        let call = |f: &Form| matches!(f, Form::List(xs) if xs.len() == 1 && matches!(&xs[0], Form::Sym(s) if s == "romacs--pane-header-text"));
        Ok(call(expr) || matches!(expr, Form::List(xs) if xs.len() == 3 && matches!(&xs[0], Form::Sym(s) if s == "or")
            && call(&xs[1]) && self.ml_string(&xs[2])?.is_some_and(|s| s.is_empty())))
    }

    fn ml_string<'a>(&self, elt: &'a Form) -> Result<Option<Cow<'a, str>>> {
        Ok(match elt {
            Form::String(s) => Some(Cow::Borrowed(s)),
            Form::Bytes(b) => Some(String::from_utf8_lossy(b)),
            // Expansion can run Lisp. Never keep a borrowed heap string
            // across a subsequent :eval or property lookup.
            Form::Object(obj) => match self.object_if(obj.value(self)?) {
                Some(Object::String(s)) => Some(Cow::Owned(s.as_str().to_owned())),
                _ => None,
            },
            _ => None,
        })
    }

    fn ml_string_runs(&mut self, elt: &Form, outer: Option<&Propertize>, risky: bool, names: &'static [&'static str]) -> Result<Vec<OwnRun>> {
        if risky || (names.is_empty() && outer.is_some_and(|p| p.face.is_some())) { return Ok(vec![]); }
        let Form::Object(obj) = elt else { return Ok(vec![]) };
        let val = obj.value(self)?;
        let Some(Object::String(s)) = self.object_if(val) else { return Ok(vec![]) };
        if !s.properties.has_intervals() || std::str::from_utf8(s.bytes()).is_err() { return Ok(vec![]); }
        let raw: Vec<(Range<usize>, crate::properties::PropList)> = s.properties.runs().iter(0..s.bytes().len())
            .map(|(r, set)| (r, set.props().iter().map(|p| (crate::store_val::key_from_store(p.key), self.store_pool.resolve(&p.value))).collect()))
            .collect();
        let face_sym = self.intern("face");
        let keys: Vec<_> = names.iter().map(|&n| (n, self.intern(n))).collect();
        let mut out = Vec::new();
        for (r, vals) in raw {
            let face_v = self.annotation_resolve(&vals, face_sym)?;
            let face = (face_v != Value::NIL).then(|| self.ml_face_name(face_v)).flatten();
            let mut proj = Vec::new();
            for &(name, key) in &keys {
                let v = self.annotation_resolve(&vals, key)?;
                if v != Value::NIL { proj.push((name, Arc::new(Form::Object(crate::handle::FormObject::new(self, v))))); }
            }
            if face.is_some() || !proj.is_empty() { out.push((r, face, (!proj.is_empty()).then(|| Arc::new(proj)))); }
        }
        Ok(out)
    }

    pub(crate) fn ml_face_name(&self, value: Value) -> Option<String> {
        let name = |v: Value| (v.tag() == 7 && v != Value::NIL).then(|| v.index(7).ok()).flatten()
            .and_then(|i| self.symbol_names.get(i.saturating_sub(1)).cloned()).filter(|n| !n.starts_with(':'));
        if value.tag() != 3 { return name(value); }
        let mut tail = value;
        while let Ok((head, rest)) = self.cons_pair(tail) { if let Some(f) = name(head) { return Some(f); } tail = rest; }
        None
    }

    fn ml_risky_marked(&mut self, sym: &Form) -> bool {
        let s = match sym { Form::Sym(n) => self.intern(n), Form::Generated(id) => self.generated_symbol(*id), _ => return false };
        let key = self.intern("risky-local-variable");
        self.symbol_property(s, key).is_ok_and(|v| v != Value::NIL)
    }

    pub(super) fn mode_line_expand(&mut self, format: &Form, state: &SpecState, target: Target) -> Result<Band> {
        if target.is_display() { self.display_state.stats.bands += 1; }
        let cols = 4 * state.clip.unwrap_or(state.frame_cols);
        let (projected, max_cols): (&'static [&'static str], usize) = match target {
            Target::Display => (&BAND, cols), Target::Bar => (&PROJECTED, cols),
            Target::String => (&PROJECTED, usize::MAX), Target::NoProp => (&[], usize::MAX),
        };
        let mut band = Band::new(target, projected, max_cols, self.width_rule()?);
        self.mode_line_element(&mut band, state, format.clone(), Element::default())?;
        Ok(band)
    }

    fn ml_expand_string(&mut self, band: &mut Band, state: &SpecState, s: &str, elt: &Form,
                        literal: bool, element: &Element<'_>) -> Result<i64> {
        let Element { field_width, precision, props: outer, risky, .. } = *element;
        let start = band.text.len();
        let seated = band.element_starts.last() != Some(&start);
        if seated { band.element_starts.push(start); }
        let runs = self.ml_string_runs(elt, outer, risky, if band.target == Target::NoProp { &[] } else { band.projected })?;
        let (mut n, mut pos) = (0i64, 0usize);
        if literal {
            let shown = char_prefix(s, precision);
            n = text_count(shown.chars().count());
            band.push_slice(shown, 0, &runs, outer);
        } else {
            while (precision <= 0 || n < precision) && pos < s.len() {
                let rest = &s[pos..];
                if !rest.starts_with('%') {
                    let end = rest.find('%').unwrap_or(rest.len());
                    let shown = char_prefix(&rest[..end], if precision > 0 { precision - n } else { 0 });
                    n += text_count(shown.chars().count());
                    band.push_slice(shown, pos, &runs, outer);
                    pos += end;
                    continue;
                }
                let (own_f, own_p) = own_at(&runs, pos);
                let face = outer.and_then(|o| o.face.as_ref()).or(own_f);
                pos += 1;
                let digits = s[pos..].bytes().take_while(u8::is_ascii_digit).count();
                let mut field = if digits == 0 { 0 } else { s[pos..pos + digits].parse::<i64>().unwrap_or(MAX_FIELD).min(MAX_FIELD) };
                pos += digits;
                if field_width - n > 0 && field > field_width - n { field = field_width - n; }
                let Some(c) = s[pos..].chars().next() else { break };
                pos += c.len_utf8();
                let spec = self.decode_mode_spec(state, c, field, band.target)?;
                let shown = char_prefix(&spec, precision - n);
                let mut written = text_count(shown.chars().count());
                band.push_spliced(shown, outer, own_f, own_p);
                if field > written { band.pad(field - written, face); written = field; }
                n += written;
            }
        }
        if seated && band.text.len() == start { band.element_starts.pop(); }
        Ok(n)
    }

    fn mode_line_list(&mut self, band: &mut Band, state: &SpecState, car: Form, cdr: Form,
                      element: &mut Element<'_>) -> Result<Step> {
        Ok(match car {
            Form::Sym(s) if s == ":eval" => {
                if element.risky { return Ok(Step::Done(0)); }
                let Some((expr, _)) = split(cdr) else { return Ok(Step::Done(0)) };
                if self.is_pane_header_marker_eval(&expr)? {
                    return Ok(Step::Done(self.splice_native_bar(band, state, element.precision, element.props)?));
                }
                self.display_state.mode_line_evals += 1;
                // REENTRY(eval_datum_raw, rooted): forms hold rooted objects; window and buffer are #: slots (display.rs)
                let spec = match self.eval_datum_raw(&expr) {
                    Ok(v) => self.mode_line_form(v),
                    Err(e) => { self.display_diagnostic(format!(":eval: {e}")); Form::Sym("nil".into()) }
                };
                Step::Done(self.mode_line_element(band, state, spec, *element)?)
            }
            Form::Sym(s) if s == ":propertize" => {
                if element.risky { return Ok(Step::Done(0)); }
                let Some((inner, plist)) = split(cdr) else { return Ok(Step::Done(0)) };
                let props = propertize_of(&plist, band.projected);
                let child = Element { props: props.as_ref(), ..*element };
                Step::Done(self.mode_line_element(band, state, inner, child)?)
            }
            sym @ (Form::Sym(_) | Form::Generated(_)) => {
                let truthy = self.ml_symbol_value(&sym)?.is_some_and(|v| !is_nil(&v));
                match split(cdr) {
                    Some((then, _)) if truthy => Step::Tail(then),
                    Some((_, rest)) if is_nil(&rest) => Step::Done(0),
                    Some((_, rest)) => Step::Tail(split(rest).map_or_else(|| Form::String("*invalid*".into()), |(o, _)| o)),
                    None => Step::Tail(Form::String("*invalid*".into())),
                }
            }
            Form::Int(n) => {
                element.limit(n);
                Step::Tail(cdr)
            }
            car if matches!(&car, Form::String(_) | Form::Bytes(_) | Form::List(_) | Form::Dotted(..)) || self.ml_string(&car)?.is_some() => {
                let rest = match cdr { Form::List(items) | Form::Dotted(items, _) => items, _ => Vec::new() };
                let last = rest.len();
                let mut n = 0;
                for (i, item) in std::iter::once(car).chain(rest).enumerate() {
                    if element.precision > 0 && element.precision <= n { break; }
                    let field_width = if i == last { element.field_width - n } else { 0 };
                    let child = Element { field_width, precision: element.precision - n, ..*element };
                    n += self.mode_line_element(band, state, item, child)?;
                }
                Step::Done(n)
            }
            _ => Step::Done(0),
        })
    }

    fn mode_line_element(&mut self, band: &mut Band, state: &SpecState, mut elt: Form, mut element: Element<'_>) -> Result<i64> {
        if band.text.len() > 1 << 16 { return Err("mode-line expansion limit".into()); }
        let mut literal = false;
        let written = loop {
            if element.depth > 100 { elt = Form::String("*too-deep*".into()); }
            element.depth += 1;
            if let Some(s) = self.ml_string(&elt)? {
                break self.ml_expand_string(band, state, &s, &elt, literal, &element)?;
            }
            // Only a string directly produced by a symbol is literal.
            literal = matches!(&elt, Form::Sym(_) | Form::Generated(_));
            elt = match elt {
                sym @ (Form::Sym(_) | Form::Generated(_)) => {
                    if !element.risky && !self.ml_risky_marked(&sym) { element.risky = true; }
                    let Some(val) = self.ml_symbol_value(&sym)? else { break 0 };
                    if val.name().ok().is_some_and(|name| sym.name().ok() == Some(name)) { break 0; }
                    val
                }
                form @ (Form::List(_) | Form::Dotted(..)) if matches!(&form, Form::List(xs) | Form::Dotted(xs, _) if !xs.is_empty()) => {
                    let Some((car, cdr)) = split(form) else { break 0 };
                    match self.mode_line_list(band, state, car, cdr, &mut element)? {
                        Step::Done(added) => break added,
                        Step::Tail(next) => next,
                    }
                }
                _ => Form::String("*invalid*".into()),
            };
        };
        if written < element.field_width { band.pad(element.field_width - written, None); }
        Ok(written.max(element.field_width))
    }

    fn decode_mode_spec(&mut self, state: &SpecState, c: char, field: i64, target: Target) -> Result<String> {
        let w = usize::try_from(field).unwrap_or(0).min(state.frame_cols.saturating_mul(4));
        let (begv, zv) = (state.begv, state.zv);
        Ok(match c {
            '%' => "%".into(), 'b' => state.buffer_name.clone(), 'e' => String::new(),
            '*' => if self.ml_named("buffer-read-only")?.is_some_and(|v| v != Value::NIL) { "%" } else if state.modified { "*" } else { "-" }.into(),
            '+' => if state.modified { "*" } else if self.ml_named("buffer-read-only")?.is_some_and(|v| v != Value::NIL) { "%" } else { "-" }.into(),
            '@' => {
                let form = Form::List(vec![
                    Form::Sym("and".into()),
                    Form::List(vec![Form::Sym("stringp".into()), Form::Sym("default-directory".into())]),
                    Form::List(vec![Form::Sym("fboundp".into()), Form::List(vec![Form::Sym("quote".into()), Form::Sym("file-remote-p".into())])]),
                    Form::List(vec![Form::Sym("file-remote-p".into()), Form::Sym("default-directory".into())]),
                ]);
                self.display_state.mode_line_evals += 1;
                // REENTRY(eval_datum_raw, clean): constant form (%@); window and buffer are #: slots (display.rs)
                if self.eval_datum_raw(&form).is_ok_and(|v| v != Value::NIL) { "@" } else { "-" }.into()
            }
            'l' => format!("{:>w$}", state.line), 'c' => format!("{:>w$}", state.column), 'C' => format!("{:>w$}", state.column + 1),
            'o' | 'p' | 'P' | 'q' => mode_spec_percent(c, state),
            'I' => pint2hrstr(w, text_count(zv - begv)), 'i' => format!("{:>w$}", zv - begv),
            'n' => if begv > 1 || zv < state.z { " Narrow" } else { "" }.into(),
            's' => {
                let buf = self.buffer_cell();
                let proc = crate::prim::Leaf::new(self).buffer_process(buf);
                if proc != Value::NIL && let Ok(st) = crate::prim::Leaf::new(self).process_status(proc)
                    && let Some(idx) = st.index_if(7).and_then(|i| i.checked_sub(1))
                    && let Some(name) = self.symbol_names.get(idx)
                { name.clone() } else { "no process".into() }
            }
            '[' => if state.command_loop_level > 5 { "[[[... ".into() } else { "[".repeat(state.command_loop_level) },
            ']' => if state.command_loop_level > 5 { " ...]]]".into() } else { "]".repeat(state.command_loop_level) },
            'm' => self.ml_named("mode-name")?.and_then(|v| self.str_view(v).map(|s| String::from_utf8_lossy(s.bytes()).into_owned())).unwrap_or_default(),
            '-' => if !target.is_display() { "--".into() } else if state.clip.is_some() { String::new() } else { "-".repeat((4 * state.frame_cols).saturating_sub(1)) },
            'z' if self.frame_type() != Value::TRUE => {
                let multibyte = !matches!(self.object_if(self.buffer_cell()), Some(Object::ByteBuffer(_)));
                let coding = self.ml_named("buffer-file-coding-system")?.unwrap_or(Value::NIL);
                let mnemonic = prim::Leaf::new(self).coding_mnemonic(coding)?;
                if multibyte { mnemonic.unwrap_or('-') } else { ' ' }.to_string()
            }
            'z' => "-".into(),
            _ => {
                let code = u32::from(c);
                if !self.display_state.unsupported_mode_specs.contains(&code) {
                    self.display_state.unsupported_mode_specs.push(code);
                    self.display_diagnostic(format!("mode-line: unsupported construct %{c}"));
                }
                String::new()
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{char_prefix, percent99, pint2hrstr};

    #[test]
    fn percentage_rounds_up_but_reserves_the_end_marker() {
        assert_eq!(percent99(0, 0), 0);
        assert_eq!(percent99(3, 10), 30);
        assert_eq!(percent99(1, 3), 34);
        assert_eq!(percent99(usize::MAX - 1, usize::MAX), 99);
    }

    #[test]
    fn sizes_carry_rounded_tenths_and_change_suffix_at_one_thousand() {
        for (size, written) in [(999, "999"), (1_049, "1.0k"), (1_050, "1.1k"),
                                (9_950, "10k"), (999_499, "999k"), (999_500, "1.0M")] {
            assert_eq!(pint2hrstr(0, size), written);
        }
        assert_eq!(pint2hrstr(6, 1_700), "   1.7k");
    }

    #[test]
    fn a_field_limits_characters_while_keeping_utf8_boundaries() {
        assert_eq!(char_prefix("λx😀", 2), "λx");
        assert_eq!(char_prefix("λx😀", i64::MAX), "λx😀");
        assert_eq!(char_prefix("λx😀", 0), "λx😀");
    }
}
