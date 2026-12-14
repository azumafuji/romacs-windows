//! Recover a legacy primitive's typed fault from its diagnostic while
//! the original arguments are still in their registers. No Lisp allocation.
use crate::{Primitive, Value, Vm, data::Object, prim::Fault};

/// `CHECK_CHARACTER_CDR` (keymap.c:1158) names the end of the first character range.
pub(super) fn key_range_end(vm: &Vm, sequence: Value) -> Option<Value> {
    let Some(Object::Vector(events)) = vm.object_if(sequence) else { return None };
    events.iter().find_map(|&event| {
        let (from, end) = vm.cons_pair(event).ok()?;
        from.integer_value().map(|_| end)
    })
}

/// The specific diagnostics take precedence over substring matches.
pub(super) fn classify(
    vm: &Vm, p: Primitive, start: usize, argc: usize, [x, y]: [Value; 2], error: &str,
) -> Option<Fault> {
    use Primitive::*;
    Some(match (p, error) {
        (_, "Marker does not point anywhere" | "Stack overflow in equal"
            | "Attempt to store non-byte value into unibyte string") => Fault::Error(error.into()),
        (_, text) if text.starts_with("Cannot convert character at index") => Fault::Error(error.into()),
        (Provide, "provide subfeatures list required") => Fault::Wrong("listp", y),
        (_, text) if text.starts_with("not-unicode-string") => Fault::NotUnicode(x),
        (Fset, "fset cyclic function indirection")
        | (Defalias, "defalias cyclic function indirection") => Fault::CyclicFunctionIndirection(x),
        (Fset, "fset setting constant")
        | (Set | Makunbound | MakeLocalVariable, "setting constant") => Fault::SettingConstant(x),
        (Fset, "fset symbol required") => Fault::Wrong("symbolp", x),
        (SymbolValue, "unbound variable") => Fault::VoidVariable(x),
        (Aset, "character required") => Fault::Wrong("characterp", vm.mutator.stack[start + 2]),
        (_, text) if text.contains("index out of range") => match p {
            // validate_interval_range uses the position as both ends.
            GetProperty | RawPropertiesAt => Fault::Range(x, x),
            // get_char_property_and_overlay signals with the position alone.
            GetCharProperty => Fault::Range1(x),
            _ => Fault::Range(x, y),
        },
        (_, text) if text.contains("required") || text.contains("value type") => {
            required_argument(vm, p, start, argc, [x, y], text)
        }
        _ => return None,
    })
}

/// Recover the predicate and the first offending argument for a type error.
fn required_argument(
    vm: &Vm, p: Primitive, start: usize, argc: usize, [x, y]: [Value; 2], error: &str,
) -> Fault {
    use Primitive::*;
    let (predicate, value) = match p {
        Load => ("stringp", x),
        Require | Provide | Featurep => ("symbolp", x),
        Car | Cdr => ("listp", x),
        Memq | Assq | Member => ("listp", y),
        Nth if vm.bigint_value(x).is_none() => ("integerp", x),
        Nth => ("listp", nth_list_error_argument(vm, x, y)),
        Setcar | Setcdr => ("consp", x),
        Length | Nreverse | CopySequence => ("sequencep", x),
        Aref | Aset if vm.object_if(x).is_none() => ("arrayp", x),
        Aref | Aset if error == "character index required" => ("characterp", y),
        Aref | Aset => ("fixnump", y),
        OverlaysAt | NextOverlayChange => ("integer-or-marker-p", x),
        OverlaysIn => ("integer-or-marker-p", if vm.scalar_position(x).is_ok() { y } else { x }),
        Add | Sub | Mul | Div | Abs | Less | Equal | Inc | Dec | Min | Max => {
            let markers = p != Abs;
            let value = vm.mutator.stack[start..start + argc]
                .iter()
                .copied()
                .find(|&v| vm.coerce_number(v, markers).is_err())
                .unwrap_or(x);
            (if markers { "number-or-marker-p" } else { "numberp" }, value)
        }
        _ => ("listp", x),
    };
    Fault::Wrong(predicate, value)
}

/// On an nthcdr error, blame the original list; when the final car
/// fails, blame the atom reached. Only the error path repeats the walk.
fn nth_list_error_argument(vm: &Vm, index: Value, list: Value) -> Value {
    let count = index.integer_value().map_or(usize::MAX, |n| n.max(0) as usize);
    let mut tail = list;
    for _ in 0..count {
        let Ok((_, next)) = vm.cons_pair(tail) else { return list };
        tail = next;
    }
    tail
}
