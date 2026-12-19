//! minibuf.c `read_minibuf_noninteractive` (minibuf.c:308): the line a batch
//! read takes from stdin, for minibuf.el's `romacs--read-minibuf`. The line
//! source is the VM's attached batch input (`crate::batch_input`); a VM with
//! none reads end of file at once.
use super::{Fault, Step, Value};

defsubr! { name = "romacs--batch-read-line", gnu = "minibuf.c:308", effect = Global,
fn batch_read_line(cx, prompt: Value) -> Next {
    // The prompt's bytes as they are, as GNU's fwrite of SDATA.
    let prompt = cx.string_bytes(prompt)?;
    let hide = cx.intern("read-hide-char");
    let hide = cx.variable_value(hide)?.and_then(Value::integer_value)
        .filter(|&c| (0..=i64::from(crate::lstring::MAX_CHAR)).contains(&c))
        // GNU keeps the character in an unsigned char.
        .map(|c| c.to_le_bytes()[0]);
    let Some(line) = cx.quittable(|cx| cx.vm_mut().batch_read_line(&prompt, hide))? else {
        let message = cx.string("Error reading from stdin");
        let data = cx.cons(message, Value::NIL);
        return Err(Fault::Signal(cx.intern("end-of-file"), data));
    };
    // GNU make_string: multibyte only for valid non-ASCII text.
    let multibyte = crate::environment::multibyte(&line);
    Ok(Step::Done(cx.make_string(line, multibyte)))
}}
