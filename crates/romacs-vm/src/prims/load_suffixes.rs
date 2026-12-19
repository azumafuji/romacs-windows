//! Load suffixes in lookup order, including file representation suffixes.
use super::{Fault, HashSet, Leaf, Value, concat::concat};

defsubr! { name = "get-load-suffixes", gnu = "lread.c:961", effect = Reads,
fn get_load_suffixes(cx) {
    let load = cx.intern("load-suffixes");
    let reps = cx.intern("load-file-rep-suffixes");
    let suffixes = cx.variable_value(load)?.ok_or_else(|| Fault::VoidVariable(load))?;
    let exts = cx.variable_value(reps)?.ok_or_else(|| Fault::VoidVariable(reps))?;
    let mut out = Vec::new();
    let mut suffix_tail = suffixes;
    let mut seen_suffixes = HashSet::default();
    while let Some((suffix, next_suffix)) = cx.pair(suffix_tail) {
        if !seen_suffixes.insert(suffix_tail.0) { return Err(Fault::Circular(suffixes)); }
        let mut ext_tail = exts;
        let mut seen_exts = HashSet::default();
        while let Some((ext, next_ext)) = cx.pair(ext_tail) {
            if !seen_exts.insert(ext_tail.0) { return Err(Fault::Circular(exts)); }
            ext_tail = next_ext;
            if cx.string_bytes(ext).is_ok_and(|b| !b.is_empty())
                && cx.string_bytes(suffix).is_ok_and(|b| b.ends_with(b".so"))
            {
                let jka = cx.intern("jka-compr-load-suffixes");
                let list = cx.variable_value(jka)?.ok_or_else(|| Fault::VoidVariable(jka))?;
                if suffix_member(cx, ext, list)? { continue; }
            }
            out.push(concat(cx, &[suffix, ext])?);
        }
        suffix_tail = next_suffix;
    }
    Ok(out.iter().rev().fold(Value::NIL, |tail, &v| cx.cons(v, tail)))
}}

fn suffix_member(cx: &Leaf<'_>, needle: Value, list: Value) -> std::result::Result<bool, Fault> {
    let mut seen = HashSet::default();
    let mut tail = list;
    while let Some((item, next)) = cx.pair(tail) {
        if !seen.insert(tail.0) { return Err(Fault::Circular(list)); }
        let same = cx.equal(needle, item).map_err(|e| match e {
            crate::hash::HashFault::Wrong(p, v) => Fault::Wrong(p, v),
            crate::hash::HashFault::Error("circular-list", Some(v)) => Fault::Circular(v),
            crate::hash::HashFault::Error(m, _) => Fault::Error(m.into()),
            _ => Fault::Error("equal failed".into()),
        })?;
        if same { return Ok(true); }
        tail = next;
    }
    if tail != Value::NIL { return Err(Fault::Wrong("listp", list)); }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::super::printed;

    #[test]
    fn get_load_suffixes_rejects_gnu_crashing_rep_suffix() {
        assert_eq!(printed("(condition-case e (progn (setq load-file-rep-suffixes (list 42)) (get-load-suffixes)) (error e))"), "(wrong-type-argument sequencep 42)");
    }

    #[test]
    fn get_load_suffixes_empty_does_not_walk_representations() {
        assert_eq!(printed("(condition-case e (let ((load-suffixes nil) (load-file-rep-suffixes (let ((x (list \"\"))) (setcdr x x) x))) (get-load-suffixes)) (error (car e)))"), "nil");
    }

    #[test]
    fn get_load_suffixes_membership_checks_malformed_lists() {
        for (members, expected) in [
            ("7", "(wrong-type-argument listp 7)"),
            ("(cons \"other\" 7)", "(wrong-type-argument listp (\"other\" . 7))"),
        ] {
            assert_eq!(printed(&format!("(condition-case e (progn (setq jka-compr-load-suffixes {members} load-suffixes (list \".so\") load-file-rep-suffixes (list \".gz\")) (get-load-suffixes)) (error e))")), expected);
        }
    }

    #[test]
    fn get_load_suffixes_membership_short_circuits() {
        for members in ["(cons \".gz\" 7)", "(let ((x (list \".gz\"))) (setcdr x x) x)"] {
            assert_eq!(printed(&format!("(condition-case e (progn (setq jka-compr-load-suffixes {members} load-suffixes (list \".so\") load-file-rep-suffixes (list \".gz\")) (get-load-suffixes)) (error (car e)))")), "nil");
        }
    }
}
