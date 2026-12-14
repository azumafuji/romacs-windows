//! Places the bare VM can expand before GNU gv and subr.el have loaded.
//! Leave other places as calls. They fail only if execution reaches them.
use super::{Form, Result, binding, call, l, progn, temporary};

struct Place {
    bindings: Vec<Form>,
    read: Form,
    store: Form,
    value: Form,
}

impl Place {
    fn update(mut self, compute: impl FnOnce(Form) -> Form) -> Form {
        self.bindings.push(l(vec![self.value, compute(self.read)]));
        call("let*", vec![l(self.bindings), self.store])
    }
}

/// Bind every subform once in source order. The reader and setter can
/// then use the same arguments even when the new value runs arbitrary Lisp.
fn place(form: &Form) -> Result<Option<Place>> {
    let value = temporary();
    if matches!(form, Form::Sym(_) | Form::Generated(_)) {
        return Ok(Some(Place {
            bindings: vec![],
            read: form.clone(),
            store: call("setq", vec![form.clone(), value.clone()]),
            value,
        }));
    }
    let (head, args) = form.list()?.split_first().ok_or("empty place")?;
    let head = head.sym()?;
    let setter = match (head, args.len()) {
        ("car", 1) => "setcar",
        ("cdr", 1) => "setcdr",
        ("aref", 2) => "aset",
        ("gethash", 2 | 3) => "puthash",
        _ => return Ok(None),
    };
    let mut bindings = Vec::with_capacity(args.len() + 1);
    let mut temps = Vec::with_capacity(args.len() + 1);
    for arg in args {
        let temp = temporary();
        bindings.push(l(vec![temp.clone(), arg.clone()]));
        temps.push(temp);
    }
    let read = call(head, temps.clone());
    if head == "gethash" {
        // GNU gv passes DEFAULT only to the reader. The setter takes KEY VALUE TABLE.
        temps.truncate(2);
        temps.insert(1, value.clone());
    } else {
        temps.push(value.clone());
    }
    Ok(Some(Place { bindings, read, store: call(setter, temps), value }))
}

pub(super) fn push(args: &[Form]) -> Result<Option<Form>> {
    let [item, target] = args else { return Err("push needs value and place".into()) };
    if matches!(target, Form::Sym(_) | Form::Generated(_)) {
        let update = call("cons", vec![item.clone(), target.clone()]);
        return Ok(Some(call("setq", vec![target.clone(), update])));
    }
    let saved = temporary();
    let Some(place) = place(target)? else { return Ok(None) };
    let update = place.update(|old| call("cons", vec![saved.clone(), old]));
    Ok(Some(binding(saved, item.clone(), update)))
}

pub(super) fn pop(args: &[Form]) -> Result<Option<Form>> {
    let [target] = args else { return Err("pop needs a place".into()) };
    if matches!(target, Form::Sym(_) | Form::Generated(_)) {
        let update = call("setq", vec![target.clone(), call("cdr", vec![target.clone()])]);
        return Ok(Some(call("prog1", vec![call("car", vec![target.clone()]), update])));
    }
    let saved = temporary();
    let Some(mut place) = place(target)? else { return Ok(None) };
    place.bindings.push(l(vec![saved.clone(), place.read]));
    place.bindings.push(l(vec![place.value, call("cdr", vec![saved.clone()])]));
    Ok(Some(call("let*", vec![l(place.bindings), place.store, call("car", vec![saved])])))
}

pub(super) fn setf(args: &[Form]) -> Result<Option<Form>> {
    let (pairs, rest) = args.as_chunks::<2>();
    if !rest.is_empty() { return Err("setf needs place/value pairs".into()); }
    let mut forms = Vec::with_capacity(pairs.len());
    for [target, value] in pairs {
        let Some(place) = place(target)? else { return Ok(None) };
        forms.push(place.update(|_| value.clone()));
    }
    Ok(Some(progn(forms)))
}

pub(super) fn increment(head: &str, args: &[Form]) -> Result<Option<Form>> {
    if !(1..=2).contains(&args.len()) { return Err(format!("bad {head} arguments")); }
    let Some(place) = place(&args[0])? else { return Ok(None) };
    let delta = args.get(1).cloned().unwrap_or(Form::Int(1));
    let op = if head == "cl-incf" { "+" } else { "-" };
    Ok(Some(place.update(|old| call(op, vec![old, delta]))))
}
