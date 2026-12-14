//! GNU ccl.c's program registry: `register-ccl-program` (ccl.c:2245) with
//! `resolve_symbol_ccl_program` (ccl.c:1885). Programs register as GNU
//! records them; running them (`ccl-execute`, `ccl-execute-on-string`) is
//! not implemented (ledger/divergences VM2-CCL1).
use super::Value;

defsubr! { name = "ccl-program-p", gnu = "ccl.c:2029", effect = Reads,
fn ccl_program_p(cx, object: Value) { cx.ccl_program_p(object).map(Value::from_bool) }}

defsubr! { name = "register-ccl-program", gnu = "ccl.c:2245", effect = Global,
fn register_ccl_program(cx, name: Value, ccl_prog: Value) { cx.register_ccl_program(name, ccl_prog) }}
