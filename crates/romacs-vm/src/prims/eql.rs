//! GNU numeric identity exposed through the existing equality substrate.
use super::Value;

defsubr! { name = "eql", gnu = "fns.c:2800", effect = Pure,
fn eql(cx, first: Value, second: Value) -> Value {
    if cx.eql(first, second) { Value::TRUE } else { Value::NIL }
}}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Vm, prim::Leaf};
    #[test]
    fn native_bignum_eql_is_exact() {
        let mut vm = Vm::new();
        let mut cx = Leaf::new(&mut vm);
        let n = num_bigint::BigInt::from(1u64) << 100usize;
        let a = cx.bigint(n.clone());
        let b = cx.bigint(n.clone());
        let c = cx.bigint(n + 1);
        assert_eq!(eql(&mut cx, a, b), Value::TRUE);
        assert_eq!(eql(&mut cx, a, c), Value::NIL);
    }
}
