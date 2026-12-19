//! GNU keymap.c:2092–2368: descriptions of character and symbolic events.
use super::{Fault, Kind, Leaf, Value, concat::Fragment};
use crate::lstring::char_string;

const ALT: i64 = 1 << 22;
const SUPER: i64 = 1 << 23;
const HYPER: i64 = 1 << 24;
const SHIFT: i64 = 1 << 25;
const CTRL: i64 = 1 << 26;
const META: i64 = 1 << 27;

fn modifiers(out: &mut Vec<u8>, bits: i64) {
    for (bit, label) in [(ALT, "A-"), (CTRL, "C-"), (HYPER, "H-"),
                         (META, "M-"), (SHIFT, "S-"), (SUPER, "s-")] {
        if bits & bit != 0 { out.extend_from_slice(label.as_bytes()); }
    }
}

fn character_description(c: i64) -> Vec<u8> {
    let base = crate::repr::low_word(c.cast_unsigned()) & crate::lstring::MAX_CHAR;
    let tab_as_ci = base == 9 && c & META != 0;
    let control = (base < 32 && !matches!(base, 9 | 13 | 27)) || tab_as_ci;
    let mut out = Vec::new();
    modifiers(&mut out, if control { c | CTRL } else { c });
    match base {
        27 => out.extend_from_slice(b"ESC"),
        9 if tab_as_ci => out.push(b'i'),
        9 => out.extend_from_slice(b"TAB"),
        13 => out.extend_from_slice(b"RET"),
        0..=31 => out.push(b"@abcdefghijklmnopqrstuvwxyz[\\]^_"[base as usize]),
        127 => out.extend_from_slice(b"DEL"),
        32 => out.extend_from_slice(b"SPC"),
        _ => {
            let mut bytes = [0; 5];
            let len = char_string(base, &mut bytes);
            out.extend_from_slice(&bytes[..len]);
        },
    }
    out
}

/// GNU checks both lengths (keys first) before reading events (prefix first).
/// Some objects have a length but cannot supply key events.
enum Keys {
    Events(Vec<Value>),
    Unsupported(Value),
}

impl Keys {
    fn read(cx: &mut Leaf<'_>, value: Value) -> Result<Self, Fault> {
        if value == Value::NIL || cx.pair(value).is_some() {
            return cx.list_elements(value).map(Self::Events);
        }
        if let Some(view) = cx.string_ref(value) {
            let events = view.chars().map(|code| {
                let c = i64::from(code);
                let key = if !view.is_multibyte() && c & 128 != 0 { c ^ (128 | META) } else { c };
                super::checked_fixnum(key)
            }).collect::<Result<_, _>>()?;
            return Ok(Self::Events(events));
        }
        match cx.kind(value) {
            Kind::Vector => cx.vector_values(value).map(Self::Events),
            Kind::BoolVector | Kind::CharTable | Kind::SyntaxTable | Kind::Closure | Kind::Record => Ok(Self::Unsupported(value)),
            _ => Err(Fault::Wrong("sequencep", value)),
        }
    }

    fn events(self) -> Result<Vec<Value>, Fault> {
        match self {
            Self::Events(values) => Ok(values),
            Self::Unsupported(value) => Err(Fault::Wrong("arrayp", value)),
        }
    }
}

/// A description's bytes, and whether GNU makes them a multibyte string.
type Described = (Vec<u8>, bool);

/// A single event copies a string or returns a bare symbol's own name.
/// In a sequence the final concatenation does the copying.
#[derive(Clone, Copy)]
enum Style { Single { bare: bool }, Sequence }

fn describe(cx: &mut Leaf<'_>, mut key: Value, style: Style) -> Result<Fragment, Fault> {
    let bare = matches!(style, Style::Single { bare: true });
    if let Some((head, tail)) = cx.pair(key) {
        if let (Some(first), Some(last)) = (head.integer_value(), tail.integer_value()) {
            let mut out = character_description(first);
            out.extend_from_slice(b"..");
            out.extend(character_description(last));
            return Ok(Fragment::Text((out, true)));
        }
        if let Some(described) = describe_modified(cx, key, bare)? { return Ok(Fragment::Text(described)); }
        key = head;
    }
    if let Some(c) = key.integer_value() { return Ok(Fragment::Text((character_description(c), true))); }
    if let Some(name) = cx.symbol_key(key) {
        if bare { return cx.symbol_name_value(key).map(Fragment::String); }
        return Ok(Fragment::Text(cx.read_symbol_name(key, name, |s| built(symbol_description(s.bytes())))));
    }
    if cx.is_string(key) {
        return match style {
            Style::Single { .. } => cx.substring(key, Value::NIL, Value::NIL).map(Fragment::String),
            Style::Sequence => Ok(Fragment::String(key)),
        };
    }
    Err(Fault::Error("KEY must be an integer, cons, symbol, or string".into()))
}

/// A Lucid-style event list, modifier symbols and a final event, described
/// as `event-convert-list` makes it an event: a base symbol of one
/// character is that character, its name's first byte (SREF). None when
/// KEY is no such list.
fn describe_modified(cx: &mut Leaf<'_>, key: Value, no_angles: bool) -> Result<Option<Described>, Fault> {
    fn modifier(cx: &Leaf<'_>, v: Value) -> Option<i64> {
        match cx.symbol_name_ref(v).ok()? {
            "alt" => Some(ALT), "super" => Some(SUPER), "hyper" => Some(HYPER),
            "shift" => Some(SHIFT), "control" => Some(CTRL), "meta" => Some(META), _ => None,
        }
    }
    if cx.pair(key).is_none_or(|(head, _)| modifier(cx, head).is_none()) { return Ok(None); }
    let mut bits = 0;
    let mut base = None;
    for item in cx.list_elements(key)? {
        if let Some(bit) = modifier(cx, item) { bits |= bit; } else { base = Some(item); }
    }
    let Some(base) = base else { return Ok(None) };
    let name = match base.integer_value() {
        Some(c) => return Ok(Some((modified_character(c, bits), true))),
        None => symbol_name_text(cx, base).ok_or_else(|| Fault::Wrong("symbolp", base))?,
    };
    if name.chars == 1 { return Ok(Some((modified_character(i64::from(name.bytes[0]), bits), true))); }
    let mut bytes = Vec::new();
    modifiers(&mut bytes, bits);
    bytes.extend(name.bytes);
    Ok(Some(if no_angles { (bytes, name.multibyte) } else { built(symbol_description(&bytes)) }))
}

/// Character C under modifier BITS, described as `event-convert-list`
/// folds them: shift into an upper-case letter, control into a control
/// character.
fn modified_character(mut c: i64, mut bits: i64) -> Vec<u8> {
    if bits & SHIFT != 0 && (97..=122).contains(&c) { c -= 32; bits &= !SHIFT; }
    if bits & CTRL != 0 && (64..=95).contains(&c) {
        if (65..=90).contains(&c) { bits |= SHIFT; }
        c &= 31; bits &= !CTRL;
    } else if bits & CTRL != 0 && ((97..=122).contains(&c) || c < 32) {
        c &= 31; bits &= !CTRL;
    }
    character_description(c | bits)
}

/// Symbol V's name as `symbol-name` gives it (`Leaf::read_symbol_name`),
/// never its escaped key; None when V is no symbol.
fn symbol_name_text(cx: &Leaf<'_>, v: Value) -> Option<crate::lstring::OwnedStr> {
    let key = cx.symbol_key(v)?;
    Some(cx.read_symbol_name(v, key, crate::lstring::OwnedStr::copy))
}

/// BYTES as GNU's `build_string` makes them a string: multibyte only when
/// they hold a multibyte sequence and nothing a multibyte string could not
/// (a raw byte's own two-byte form reads as invalid there).
fn built(bytes: Vec<u8>) -> Described {
    let mut rest = &bytes[..];
    let mut multibyte = false;
    while let Some(&lead) = rest.first() {
        if lead < 0x80 { rest = &rest[1..]; continue; }
        match crate::lstring::decode_char(rest) {
            Some((_, width)) if lead > 0xc1 => { multibyte = true; rest = &rest[width..]; }
            _ => { multibyte = false; break; }
        }
    }
    (bytes, multibyte)
}

/// NAME, a symbol event, in angle brackets with its modifier prefix outside
/// them. GNU keeps a prefix inside when one character follows it (`<C-m>',
/// `C-<M-m>'), which `key-valid-p' refuses; here every prefix is outside
/// (`C-<m>', `C-M-<m>'), so a GUI key's description is what `keymap-set'
/// takes (ledger/divergences/VM2-GUI-KEYS).
fn symbol_description(bytes: &[u8]) -> Vec<u8> {
    let mut i = 0;
    while i + 2 < bytes.len() && bytes[i + 1] == b'-' && b"CMSsHA".contains(&bytes[i]) { i += 2; }
    let mut out = bytes[..i].to_vec();
    out.push(b'<'); out.extend_from_slice(&bytes[i..]); out.push(b'>'); out
}

defsubr! { name = "single-key-description", gnu = "keymap.c:2307", effect = Pure,
fn single_key_description(cx, key: Value; optional no_angles: Value) {
    match describe(cx, key, Style::Single { bare: no_angles != Value::NIL })? {
        Fragment::String(string) => Ok(string),
        Fragment::Text((bytes, multibyte)) => Ok(cx.make_string(bytes, multibyte)),
    }
}}

defsubr! { name = "key-description", gnu = "keymap.c:2092", effect = Reads,
fn key_description(cx, keys: Value; optional prefix: Value) {
    let keys = Keys::read(cx, keys)?;
    let prefix = Keys::read(cx, prefix)?.events()?;
    let events = prefix.into_iter().chain(keys.events()?);
    let meta_symbol = cx.intern("meta-prefix-char");
    let meta = cx.variable_value(meta_symbol)?.unwrap_or(Value::expect_fixnum(27));
    let mut parts = Vec::new();
    let mut pending = false;
    for (index, key) in events.enumerate() {
        if index != 0 && index.is_multiple_of(crate::quit::POLL_STEPS as usize) {
            cx.quittable(Leaf::native_poll)?;
        }
        if pending {
            if key != meta && let Some(c) = key.integer_value().filter(|c| c & META == 0) {
                parts.push(Fragment::Text((character_description(c | META), true)));
                pending = false;
                continue;
            }
            parts.push(describe(cx, meta, Style::Sequence)?);
        }
        pending = key == meta;
        if !pending { parts.push(describe(cx, key, Style::Sequence)?); }
    }
    if pending { parts.push(describe(cx, meta, Style::Sequence)?); }
    super::concat::join(cx, &parts, b" ")
}}

#[cfg(test)]
mod tests {
    use crate::{Value, Vm};
    #[test]
    fn key_description_gnu_oracle() {
        let cases = [
            "(key-description nil)", "(key-description [24 108])",
            "(key-description [97] [24])", "(key-description [97] [27])",
            "(key-description [27 27 97])", "(key-description [27 f1])",
            "(key-description [27 134217825])", "(key-description [27])",
            "(key-description [0 9 13 27 32 127 233])",
            "(key-description [1 26 28 29 30 31])",
            "(key-description (unibyte-string 225))",
            "(key-description '(24 108))", "(single-key-description 'C-M-f1)",
            "(single-key-description 'C-M-f1 t)", "(single-key-description '(mouse-1 (1 2)))",
            "(single-key-description '(1 . 26))", "(single-key-description '(control meta a))",
            "(single-key-description '(shift 97))", "(single-key-description 134217737)",
            "(single-key-description 264241249)", "(single-key-description nil)",
            "(let ((meta-prefix-char 24)) (key-description [24 97]))",
            "(let ((meta-prefix-char nil)) (key-description [27 97]))",
            "(single-key-description '(meta shift control a))",
            "(single-key-description '(control 63))",
            "(condition-case e (key-description 42) (error e))",
            "(condition-case e (key-description '(1 . 2)) (error e))",
            "(condition-case e (single-key-description []) (error e))",
            r#"(let* ((s (propertize "λ" 'mark t)) (d (single-key-description s))) (list (eq s d) (equal-including-properties s d)))"#,
            r#"(let* ((s (propertize "x" 'mark t)) (d (single-key-description (cons s '(1 2)) t))) (get-text-property 0 'mark d))"#,
            r#"(let* ((s (propertize "λ" 'mark 'a)) (b (propertize (unibyte-string 255) 'mark 'b)) (d (key-description (vector s b) [24]))) (list (vconcat d) (get-text-property 4 'mark d) (get-text-property 5 'mark d) (get-text-property 6 'mark d)))"#,
            r"(let ((v (make-bool-vector 2 nil))) (condition-case e (key-description v) (wrong-type-argument (list (car (cdr e)) (eq v (car (cdr (cdr e))))))))",
            r"(let ((v (make-bool-vector 0 nil))) (condition-case e (key-description nil v) (wrong-type-argument (list (car (cdr e)) (eq v (car (cdr (cdr e))))))))",
            r"(condition-case e (key-description 42 'invalid-prefix) (wrong-type-argument e))",
            r"(condition-case e (key-description (make-bool-vector 2 t) 'invalid-prefix) (wrong-type-argument e))",
            r"(condition-case e (key-description (make-char-table nil)) (wrong-type-argument (car (cdr e))))",
        ];
        let oracle = std::env::var("ROMACS_GNU_ORACLE").expect("set ROMACS_GNU_ORACLE to the pinned GNU Emacs");
        let mut vm = Vm::new();
        vm.eval_source("(defvar meta-prefix-char 27)").unwrap();
        for form in cases {
            let output = std::process::Command::new(&oracle).args(["--batch", "-Q", "--eval", &format!("(prin1 {form})")]).output().unwrap();
            assert!(output.status.success(), "{form}: {output:?}");
            let expected = String::from_utf8(output.stdout).unwrap();
            let check = format!("(equal {form} '{expected})");
            assert_eq!(vm.eval_source_raw(&check).unwrap(), Value::TRUE, "{form}: {expected}");
        }
    }

    /// A symbol event with one character after its modifiers keeps them
    /// outside the brackets, where GNU writes `<C-m>' and `C-<M-m>'.
    #[test]
    fn gui_key_descriptions_keep_modifiers_outside() {
        let mut vm = Vm::new();
        vm.eval_source("(defvar meta-prefix-char 27)").unwrap();
        let described = vm.eval_source("(list (key-description [C-m C-M-m C-\\[ C-S-i]) (single-key-description 'C-M-f1) (single-key-description 'C-m t) (single-key-description 'x))")
            .unwrap().display().unwrap();
        assert_eq!(described, "(\"C-<m> C-M-<m> C-<[> C-S-<i>\" \"C-M-<f1>\" \"C-m\" \"<x>\")");
    }
}
