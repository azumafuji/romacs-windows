//! Background compiles of compiled Lisp (`crate::compiled_lisp`): what
//! lisp/romacs/session/romacs-precompile.el's switch asks.
use super::{Fault, Leaf, Value};

/// A delay past this (about 31 years, or infinity) is a delay never reached.
const MAX_DELAY: std::time::Duration = std::time::Duration::from_secs(1_000_000_000);

impl Leaf<'_> {
    pub(crate) fn compiled_lisp_background(&mut self, on: bool, delay: Value) -> crate::prim::Out {
        if !crate::compiled_lisp::compiles() {
            return Ok(Value::NIL);
        }
        if !on {
            crate::compiled_lisp::stop_background();
            return Ok(Value::TRUE);
        }
        let seconds = self.number_value(delay).ok_or_else(|| Fault::Wrong("floatp", delay))?;
        let load_path = self.vm.compile_load_path().map_err(Fault::Error)?;
        crate::compiled_lisp::start_background(load_path, std::time::Duration::try_from_secs_f64(seconds.max(0.0)).unwrap_or(MAX_DELAY).min(MAX_DELAY));
        Ok(Value::TRUE)
    }
}
