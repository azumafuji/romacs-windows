//! `romacs--loads-in-progress`: the loader's steps still under way.
use super::{Fault, Leaf, Value};
use crate::prim::Out;

impl Leaf<'_> {
    /// Each step the loader has entered and not finished, in entry order across turns,
    /// as (FILE LINE ORDINAL BYTE).
    pub(crate) fn loads_in_progress(&mut self) -> Out {
        let entered: Vec<(String, usize, usize, usize)> = self.vm.loads_entered()
            .map(|(file, line, ordinal, byte)| (crate::host::lisp_text(file.as_os_str()), line, ordinal, byte))
            .collect();
        let mut loads = Vec::with_capacity(entered.len());
        for (file, line, ordinal, byte) in entered {
            let file = self.string(&file);
            let int = |n: usize| Value::integer(n).map_err(Fault::Error);
            let fields = [file, int(line)?, int(ordinal)?, int(byte)?];
            loads.push(self.list(&fields));
        }
        Ok(self.list(&loads))
    }

    /// `lread.c` `build_load_history`: update `load-history` for FILENAME from
    /// `current-load-list`, replacing an old entry when ENTIRE else merging.
    /// Returns the values to write through `set` when `load-history` is watched.
    pub(crate) fn build_load_history(
        &mut self,
        filename: Value,
        entire: bool,
    ) -> std::result::Result<Vec<Value>, Fault> {
        self.quittable(|cx| {
            cx.vm.build_load_history(filename, entire).map_err(|err| {
                if cx.vm.mutator.propagated_escape.is_some() {
                    Fault::Escape
                } else {
                    Fault::Error(err)
                }
            })
        })
    }
}
