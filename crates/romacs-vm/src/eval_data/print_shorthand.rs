//! print.c's reader shorthands under `print-quoted`: a two-element list
//! headed by `quote` or `function` prints as `'X` or `#'X`, one headed by
//! the backquote symbol as X after a backquote, and one headed by `,` or
//! `,@` as `,X` or `,@X` while inside a backquote.
use super::{PrintGraph, PrintOptions};
use crate::{Result, Value, Vm};

impl Vm {
    /// The list (CAR ARG) in its shorthand, or None when CAR (the interned
    /// symbol, not a namesake) takes none here.
    pub(super) fn print_shorthand(&self, car: Value, arg: Value, quoted: bool, options: &PrintOptions, depth: usize) -> Option<Result<String>> {
        let interned = |name: &str| self.names.get(name).is_some_and(|&slot| car == Value::reference(slot + 1, 7));
        let inside = options.graph.borrow().backquotes > 0;
        let (prefix, deeper) = if interned("quote") { ("'", None) }
            else if interned("function") { ("#'", None) }
            else if interned("`") { ("`", Some(true)) }
            else if inside && interned(",") { (",", Some(false)) }
            else if inside && interned(",@") { (",@", Some(false)) }
            else { return None };
        let printed = match deeper {
            None => self.print_quoted_tail(arg, quoted, options, depth),
            Some(deeper) => self.print_backquoted(arg, deeper, quoted, options, depth),
        };
        Some(printed.map(|printed| format!("{prefix}{printed}")))
    }

    /// print.c's quote shorthand is tail recursion: the quoted object takes
    /// this list's depth, so it is not on the path, and a quote cycle is
    /// bounded by depth.
    fn print_quoted_tail(&self, arg: Value, quoted: bool, options: &PrintOptions, depth: usize) -> Result<String> {
        let own = {
            let mut graph = options.graph.borrow_mut();
            graph.nesting -= 1;
            graph.quotes += 1;
            graph.path.pop()
        };
        let printed = self.print_object(arg, quoted, options, depth);
        let mut graph = options.graph.borrow_mut();
        graph.nesting += 1;
        graph.quotes -= 1;
        graph.path.extend(own);
        printed
    }

    /// ARG one level deeper, as print.c prints a backquote's or a comma's
    /// object (a call, unlike quote's): inside one more backquote when
    /// DEEPER, else one fewer (`new_backquote_output`).
    fn print_backquoted(&self, arg: Value, deeper: bool, quoted: bool, options: &PrintOptions, depth: usize) -> Result<String> {
        let step = |graph: &mut PrintGraph, entering: bool| {
            if entering == deeper { graph.backquotes += 1 } else { graph.backquotes -= 1 }
        };
        step(&mut options.graph.borrow_mut(), true);
        let printed = self.print_object(arg, quoted, options, depth + 1);
        step(&mut options.graph.borrow_mut(), false);
        printed
    }
}
