use super::leaf_scalars::number;
use super::Value;

defsubr! { name = "log", gnu = "floatfns.c:234", effect = Pure,
fn logarithm(cx, argument: Value; optional base: Value) {
    let value = number(cx, argument)?;
    let result = if base == Value::NIL { value.ln() } else {
        match number(cx, base)? {
            10.0 => value.log10(),
            2.0 => value.log2(),
            base => value.ln() / base.ln(),
        }
    };
    Ok(cx.float(result))
}}
