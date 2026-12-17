//! Skip long runs of private keymap pairs for a symbol event. Keep the
//! original scan in charge of the matching cell and all special entries.
use super::{Kind, Stamp, Watch};
use crate::{Value, Vm};
use rustc_hash::FxHashMap;

const _: () = assert!((Kind::Keymap as usize) < crate::table::watch::KINDS);
const MAX_PAIRS: usize = 65_536;

struct Run {
    first: FxHashMap<u64, (Value, usize)>,
    stop: (Value, usize),
    extend: bool,
}

#[derive(Default)]
pub(crate) struct KeymapIndexes {
    stamp: Stamp,
    runs: FxHashMap<u64, Run>,
    watched: Vec<Value>,
}

impl Vm {
    /// Only private pairs that the tight symbol loop can skip. Stop at
    /// defaults, embedded maps and non-pair entries, including parents.
    fn extend_keymap_run(&self, run: &mut Run, event: Value, keymap: Value, limit: usize) -> Vec<Value> {
        let mut watched = Vec::new();
        run.extend = false;
        while run.stop.1 < limit.min(MAX_PAIRS) {
            let (tail, count) = run.stop;
            let Some((entry, next)) = self.private_cons(tail) else { break };
            let Some((key, _)) = self.private_cons(entry) else { break };
            if key == keymap || key == Value::TRUE { break; }
            if key.tag_is(7) { run.first.entry(key.0).or_insert(run.stop); }
            watched.extend([tail, entry]);
            run.stop = (next, count + 1);
            if key == event {
                run.extend = true;
                break;
            }
        }
        watched
    }

    /// Cache only the first long run of a frame, never a continuation
    /// after a callback. Collection or a store invalidates all runs together
    /// because maps may share their spines and binding conses.
    pub(crate) fn skip_keymap_pairs(&mut self, head: Value, event: Value, keymap: Value, limit: usize) -> (Value, usize) {
        let stamp = self.list_stamp(Kind::Keymap);
        let indexes = &self.list_indexes.keymap;
        if indexes.stamp == stamp && let Some(run) = indexes.runs.get(&head.0) {
            if let Some(&hit) = run.first.get(&event.0) { return hit; }
            if !run.extend { return run.stop; }
        }
        if indexes.stamp != stamp || indexes.watched.len() >= 2 * MAX_PAIRS {
            let old = std::mem::take(&mut self.list_indexes.keymap);
            self.change_watches(Kind::Keymap, old.watched, Watch::unwatch);
        }
        let mut run = self.list_indexes.keymap.runs.remove(&head.0)
            .unwrap_or_else(|| Run { first: FxHashMap::default(), stop: (head, 0), extend: true });
        let remaining = MAX_PAIRS - self.list_indexes.keymap.watched.len() / 2;
        let end = limit.min(run.stop.1 + remaining);
        let watched = self.extend_keymap_run(&mut run, event, keymap, end);
        let skip = run.first.get(&event.0).copied().unwrap_or(run.stop);
        if run.stop.1 == 0 { return skip; }
        self.change_watches(Kind::Keymap, watched.iter().copied(), Watch::watch);
        let indexes = &mut self.list_indexes.keymap;
        indexes.stamp = stamp;
        indexes.watched.extend(watched);
        indexes.runs.insert(head.0, run);
        skip
    }
}

#[cfg(test)]
mod tests {
    use crate::Vm;

    #[test]
    fn early_hit_does_not_index_the_tail_after_each_edit() -> crate::Result<()> {
        let mut vm = Vm::new();
        vm.install_lisp_prelude_raw()?;
        vm.eval_source_raw(r#"(setq km (list 'keymap))
            (dotimes (i 500)
              (setcdr km (cons (cons (intern (format "item%d" i)) 'ignore) (cdr km))))"#)?;
        for _ in 0..4 {
            vm.eval_source_raw("(setcdr (nth 33 km) 'edited) (lookup-key km [item467])")?;
            assert_eq!(vm.list_indexes.keymap.watched.len(), 2);
        }
        let value = vm.eval_source_raw("(lookup-key km [item0])")?;
        assert_eq!(vm.display(value)?, "ignore");
        assert_eq!(vm.list_indexes.keymap.watched.len(), 2 * (500 - 32));
        Ok(())
    }

    #[test]
    fn sparse_symbol_index_follows_raw_stores_and_collection() -> crate::Result<()> {
        let mut vm = Vm::new();
        vm.install_lisp_prelude_raw()?;
        vm.eval_source_raw(r#"(setq km-last (cons 'target 'first)
                    km-tail (list km-last (cons 'target 'second))
                    km (cons 'keymap km-tail))
            (dotimes (i 80)
              (setcdr km (cons (cons (intern (format "item%d" i)) 'ignore) (cdr km))))
            (lookup-key km [missing])"#)?;
        assert!(!vm.list_indexes.keymap.runs.is_empty());
        for (expr, expected) in [
            ("(lookup-key km [target])", "first"),
            ("(setcdr km-last 'edited) (lookup-key km [target])", "edited"),
            ("(setcar km-last 'renamed) (lookup-key km [target])", "second"),
            ("(setcdr km-tail nil) (lookup-key km [target])", "nil"),
            ("(nconc km (list (cons 'target 'back))) (lookup-key km [target])", "back"),
            ("(garbage-collect) (lookup-key km [renamed])", "edited"),
            ("(setcar km-tail (cons t 'fallback)) (lookup-key km [missing] t)", "fallback"),
        ] {
            let value = vm.eval_source_raw(expr)?;
            assert_eq!(vm.display(value)?, expected, "{expr}");
        }
        Ok(())
    }
}
