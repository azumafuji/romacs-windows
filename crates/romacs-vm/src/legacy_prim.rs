//! Legacy kernels, selected once for each cached call site.
//! The evaluator can propagate a quit at kernel entry. Native calls keep
//! the caller's quit scope. The primitive and its argument bounds are the
//! same on both paths (see `registry`).
pub(crate) mod registry;

use crate::{Primitive, Result, Value, Vm, char_table, data::Object, prim, prim_call::Kernel, tails::TailEnd};
use Primitive as Op;
use std::cmp::Ordering;

impl Primitive {
    pub(crate) fn kernel<const ENGINE: bool>(self) -> Kernel {
        match self {
            Op::DeepEqual => equal::<ENGINE>,
            Op::Min => |vm, _, start, n| vm.min_max::<ENGINE>(start, n, Ordering::Less),
            Op::Max => |vm, _, start, n| vm.min_max::<ENGINE>(start, n, Ordering::Greater),
            Op::Append => |vm, _, start, n| vm.append_values::<ENGINE>(start, n),
            Op::Format => format::<ENGINE>,
            Op::Nreverse => nreverse::<ENGINE>,
            Op::EncodeUtf8 => string_as_unibyte::<ENGINE>,
            Op::CopySequence => Vm::copy_sequence::<ENGINE>,
            Op::Add => Vm::add_primitive,
            Op::Sub | Op::Mul | Op::Div | Op::Abs | Op::Less | Op::Equal | Op::Inc | Op::Dec => Vm::numeric_primitive,
            Op::Vector | Op::Aref | Op::Aset => Vm::data_primitive,
            Op::Car | Op::Cdr | Op::Null | Op::Eq | Op::Memq | Op::Assq | Op::Nth | Op::Setcar | Op::Setcdr => Vm::traversal_primitive,
            Op::Cons => cons,
            Op::Length => length,
            Op::Consp | Op::CarSafe | Op::Symbolp | Op::Integerp | Op::Fixnump | Op::Bignump => Vm::surface_primitive,
            Op::List | Op::Member | Op::Stringp | Op::Nconc | Op::ExpandFileName | Op::FileDirectoryP
            | Op::Boundp | Op::Defalias | Op::BareSymbol | Op::Fset => Vm::bootstrap_primitive,
            Op::ClosureMetadata | Op::ClosureDocument | Op::MakeInterpretedClosure => Vm::interpreted_closure_primitive,
            Op::MakeObsolete | Op::MakeObsoleteVariable | Op::SetAdvertisedCallingConvention => Vm::metadata_primitive,
            Op::SymbolValue | Op::SpecialVariableP | Op::MakeVariableBufferLocal | Op::CustomVariableP
            | Op::DefvarBoundp | Op::DefvarSetDefault | Op::DefvarFileLocal | Op::Fboundp | Op::Set
            | Op::Makunbound | Op::MakeLocalVariable => Vm::variable_primitive,
            Op::Provide | Op::Featurep => feature,
            Op::CacheStats | Op::CacheClear | Op::CacheEntries => |vm, p, _, n| vm.cache_primitive(p, n),
            Op::ProcessLines => |vm, _, start, n| vm.process_lines(start, n),
            Op::Message => message,
            Op::Apply | Op::Throw | Op::Signal => |_, _, _, _| Err("primitive requires executor adapter".into()),
            Op::Load | Op::Require | Op::Eval | Op::Macroexpand | Op::AutoloadDoLoad | Op::ReadHostEvent
            | Op::FormatModeLine | Op::EvalToplevel => borrowed,
            p if crate::hash::is_hash_primitive(p) => Vm::hash_primitive_result,
            p if crate::regexp::is_regexp_primitive(p) => Vm::regexp_primitive_result,
            p => editor_kernel(p),
        }
    }
}

fn editor_kernel(p: Op) -> Kernel {
    match p {
        Op::TempBuffer | Op::GetBuffer | Op::SwitchToBuffer | Op::EmacsLispMode | Op::MenuBarMode
        | Op::ForceModeLineUpdate | Op::LocateLibrary | Op::Daemonp | Op::DaemonInitialized => Vm::eval_buffer_primitive,
        Op::DefineKey | Op::MakeSparseKeymap | Op::Keymapp | Op::LookupKey | Op::GlobalSetKey
        | Op::CurrentGlobalMap | Op::UseLocalMap | Op::Kbd => Vm::keymap_primitive,
        Op::Get | Op::Put | Op::RawPropertiesAt | Op::GetCharProperty | Op::BufferSubstring
        | Op::InsertInherit | Op::KillNew | Op::CurrentKill | Op::YankPart | Op::YankFinalize
        | Op::YankPropertyRun | Op::YankFontLockFace | Op::YankCategory | Op::GetProperty
        | Op::MakeMarker | Op::SetMarker | Op::CopyMarker | Op::MarkerPosition | Op::MarkerBuffer
        | Op::MarkerInsertionType | Op::SetMarkerInsertionType | Op::InsertBeforeMarkers
        | Op::MakeOverlay | Op::MoveOverlay | Op::DeleteOverlay | Op::OverlayStart | Op::OverlayEnd
        | Op::OverlayGet | Op::OverlayPut | Op::OverlaysAt | Op::OverlaysIn | Op::NextOverlayChange
        | Op::RemoveOverlays => Vm::annotation_primitive,
        Op::Insert | Op::DeleteRegion | Op::Substring | Op::Narrow | Op::Widen | Op::CharToByte
        | Op::ByteToChar | Op::SetMultibyte | Op::BufferString | Op::ByteString | Op::DecodeUtf8
        | Op::StringToBytes | Op::IsMultibyte | Op::InsertFileBytes | Op::EncodeBufferUtf8
        | Op::DecodeBufferUtf8 => Vm::buffer_primitive,
        Op::DefineError | Op::ErrorMessage => |_, _, _, _| Err("wrong primitive arity".into()),
        Op::DisplayDefineFace | Op::SelectedFrame | Op::FramePixelWidth | Op::FramePixelHeight
        | Op::WindowVscroll | Op::SetWindowVscroll | Op::DisplayError => Vm::display_primitive,
        Op::SelectedWindow | Op::WindowBuffer | Op::WindowStart | Op::WindowPoint | Op::DeleteWindowInternal
        | Op::FrameSelectedWindow | Op::MinibufferWindow | Op::SetWindowMargins | Op::SetWindowParameter
        | Op::SetWindowPoint | Op::SetWindowStart | Op::WindowTotalHeight | Op::SplitWindowInternal
        | Op::WindowResizeApply | Op::SetWindowNewPixel | Op::WindowNewPixel | Op::WindowParent
        | Op::WindowNextSibling | Op::WindowPrevSibling | Op::WindowChild | Op::FrameRootWindow
        | Op::Windowp | Op::WindowLiveP | Op::WindowParameter | Op::WindowParameters | Op::WindowMargins
        | Op::WindowPixelWidth | Op::WindowPixelHeight | Op::WindowTotalWidth => Vm::window_primitive,
        _ => unreachable!("not an editor primitive: {p:?}"),
    }
}

impl Vm {
    pub(crate) fn primitive(&mut self, p: Op, start: usize, n: usize) -> Result<Value> {
        p.kernel::<false>()(self, p, start, n)
    }
}

fn borrowed(_: &mut Vm, _: Op, _: usize, _: usize) -> Result<Value> {
    Err("a loader primitive is lent from its engine (`loader_body`), never called here".into())
}

fn equal<const ENGINE: bool>(vm: &mut Vm, _: Op, start: usize, n: usize) -> Result<Value> {
    if ENGINE {
        vm.inside_quit_scope(|vm| vm.equal_call(start, n))
    } else {
        vm.equal_call(start, n)
    }
}

fn format<const ENGINE: bool>(vm: &mut Vm, _: Op, start: usize, n: usize) -> Result<Value> {
    if ENGINE {
        vm.inside_quit_scope(|vm| vm.format_polled(start, n))
    } else {
        vm.format_polled(start, n)
    }
}

fn nreverse<const ENGINE: bool>(vm: &mut Vm, _: Op, start: usize, n: usize) -> Result<Value> {
    if n != 1 { return Err("wrong primitive arity".into()); }
    vm.core_nreverse::<ENGINE>(vm.mutator.stack[start])
}

fn string_as_unibyte<const ENGINE: bool>(vm: &mut Vm, _: Op, start: usize, n: usize) -> Result<Value> {
    if n != 1 { return Err("wrong primitive arity".into()); }
    vm.string_as_unibyte::<ENGINE>(vm.mutator.stack[start])
}

fn feature(vm: &mut Vm, p: Op, start: usize, n: usize) -> Result<Value> {
    match vm.mutator.stack[start..start + n] {
        [feature] => vm.feature_primitive(p, &[feature]),
        [feature, subfeature] => vm.feature_primitive(p, &[feature, subfeature]),
        _ => Err("wrong primitive arity".into()),
    }
}

fn cons(vm: &mut Vm, _: Op, start: usize, n: usize) -> Result<Value> {
    if n != 2 { return Err("wrong primitive arity".into()); }
    Ok(vm.alloc_cons(vm.mutator.stack[start], vm.mutator.stack[start + 1]))
}

fn length(vm: &mut Vm, _: Op, start: usize, n: usize) -> Result<Value> {
    if n != 1 { return Err("wrong primitive arity".into()); }
    let value = vm.mutator.stack[start];
    let len = match value.tag() {
        4 => vm.closure_length(value)?,
        0 if value != Value::NIL => object_length(vm.object(value)?)?,
        _ => match vm.gnu_tails(value) {
            TailEnd::Proper(len) => len,
            TailEnd::Dotted(_) => return Err("list required".into()),
            TailEnd::Circular(_) => return Err("circular list".into()),
        },
    };
    Value::integer(len)
}

fn object_length(object: &Object) -> Result<usize> {
    match object {
        Object::String(s) | Object::RawString(s) => Ok(s.len()),
        Object::Vector(v) | Object::Record(v) => Ok(v.len()),
        Object::BoolVector(v) => Ok(v.len),
        Object::CharTable(_) => Ok(char_table::CharTable::LEN),
        Object::Bytes(v) => Ok(v.len()),
        _ => Err("sequence required".into()),
    }
}

/// The legacy image entry writes the same octets GNU writes to stderr.
fn message(vm: &mut Vm, _: Op, start: usize, n: usize) -> Result<Value> {
    let echo = vm.slot(prim::ECHO_AREA_MESSAGE);
    if n != 0 && vm.mutator.stack[start] == Value::NIL {
        vm.set_var(echo, Value::NIL);
        return Ok(Value::NIL);
    }
    let value = vm.format_string(start, n)?;
    vm.set_var(echo, value);
    let view = vm.str_view(value).ok_or("message: format made no string")?;
    let mut line = Vec::with_capacity(view.bytes().len() + 1);
    if view.is_multibyte() {
        for code in view.chars() {
            match char::from_u32(code) {
                Some(c) => line.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
                None => line.push(crate::lstring::low_byte(code)),
            }
        }
    } else {
        line.extend_from_slice(view.bytes());
    }
    line.push(b'\n');
    // HOST(escape): stdout and stderr are sends another process reads
    let _ = std::io::Write::write_all(&mut std::io::stderr().lock(), &line);
    Ok(value)
}
