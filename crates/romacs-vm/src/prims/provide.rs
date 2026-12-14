//! fns.c Fprovide: record FEATURE, then run its `after-load-alist` entry.
use super::{Step, Then, Value};

defsubr! { name = "provide", gnu = "fns.c:3735", effect = Global,
fn provide(cx, feature: Value; optional subfeatures: Value) -> Next {
    let given = feature;
    let feature = cx.sympos_bare(feature);
    cx.provide_feature(feature, subfeatures)?;
    let alist = cx.variable_or_nil("after-load-alist")?;
    Ok(Step::Call { f: cx.intern("assq"), args: vec![feature, alist], then: RUN_HOOKS, saved: vec![given] })
}}

// Fmapc (Qfuncall, XCDR (tem)) for an entry that is a cons.
const RUN_HOOKS: Then = |cx, entry, saved| {
    let Some((_, functions)) = cx.pair(entry) else { return Ok(Step::Done(saved[0])) };
    Ok(Step::Call { f: cx.intern("mapc"), args: vec![cx.intern("funcall"), functions], then: super::RETURN_SAVED, saved: cx.step_vec(saved) })
};
