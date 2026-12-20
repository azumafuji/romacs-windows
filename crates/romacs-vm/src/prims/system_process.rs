//! GNU process.c list-system-processes and process-attributes, with
//! sysdep.c's /proc reading (the GNU/Linux branch). Reading is pure over the
//! files' bytes; the host boundary supplies them. macOS has no /proc: there
//! the kernel's process records answer, as sysdep.c's Darwin branch reads
//! them (`darwin`, from `host::process_record`). Windows has no /proc, and
//! nothing here asks it about its processes yet: both are errors there, as
//! nil would say that no process runs.
use super::{Fault, Integer, Kind, Leaf, Out, Step, Value};
#[cfg(target_os = "macos")]
use darwin::attributes;

defsubr! { name = "list-system-processes", gnu = "process.c:8524", effect = Global,
fn list_system_processes(cx) -> Next {
    let directory = cx.variable_or_nil("default-directory")?;
    if let Some(call) = super::fileio::handler(cx, directory, "list-system-processes", vec![])? { return call; }
    #[cfg(target_os = "linux")]
    let pids = process_ids(cx)?.into_iter().rev();
    // GNU conses the Darwin kernel's records in order, returning the reversed list.
    #[cfg(any(target_os = "macos", windows))]
    let pids = crate::host::process_ids().unwrap_or_default();
    let mut list = Value::NIL;
    for pid in pids { list = cx.cons(super::checked_fixnum(pid)?, list); }
    Ok(Step::Done(list))
}}

/// /proc's processes: `directory_files_internal`'s "[0-9]+" matches, in the
/// order read, each through string-to-number.
#[cfg(target_os = "linux")]
fn process_ids(cx: &mut Leaf<'_>) -> Result<Vec<i64>, Fault> {
    let entries = match crate::host::read_dir("/proc") {
        Ok(entries) => entries,
        Err(error) => {
            let proc = cx.string("/proc");
            let data = cx.cons(proc, Value::NIL);
            return Err(cx.file_errno_data("Opening directory", &error, data));
        }
    };
    Ok(entries.filter_map(Result::ok).map(|e| e.file_name())
        .filter_map(|name| name.to_str().filter(|n| n.bytes().any(|c| c.is_ascii_digit())).map(leading_number))
        .collect())
}

/// string-to-number of a /proc name: its leading decimal digits, else 0.
#[cfg(target_os = "linux")]
fn leading_number(name: &str) -> i64 {
    let digits = name.bytes().take_while(u8::is_ascii_digit).count();
    name[..digits].parse().unwrap_or(0)
}

defsubr! { name = "process-attributes", gnu = "process.c:8542", effect = Global,
fn process_attributes(cx, pid: Value) -> Next {
    let directory = cx.variable_or_nil("default-directory")?;
    if let Some(call) = super::fileio::handler(cx, directory, "process-attributes", vec![pid])? { return call; }
    let pid = process_id(cx, pid)?;
    #[cfg(windows)]
    let result = windows::attributes(cx, pid)?;
    #[cfg(not(windows))]
    let result = attributes(cx, pid)?;
    Ok(Step::Done(result))
}}

fn pid_range_error() -> Fault {
    Fault::Error("Not an in-range integer, integral float, or cons of integers".into())
}

/// Both process.c callers check `NUMBERP` before `CONS_TO_INTEGER`. Never
/// narrow a larger value to another process ID or round toward PID zero.
pub(super) fn process_id(cx: &Leaf<'_>, pid: Value) -> Result<i32, Fault> {
    match cx.kind(pid) {
        Kind::Integer => pid.integer_value().and_then(|n| i32::try_from(n).ok()).ok_or_else(pid_range_error),
        Kind::Float => {
            let n = cx.float_value(pid)?;
            let magnitude = crate::numbers::exact_unsigned(n.abs()).ok_or_else(pid_range_error)?;
            let signed = if n < 0.0 { -i128::from(magnitude) } else { i128::from(magnitude) };
            i32::try_from(signed).map_err(|_| pid_range_error())
        }
        Kind::Bignum => Err(pid_range_error()),
        _ => Err(Fault::Wrong("numberp", pid)),
    }
}

/// A missing process name can be a decimal PID. Check the entire name
/// even if its numeric prefix already overflows.
pub(super) fn decimal_pid(name: &str) -> Result<Option<i32>, Fault> {
    let digits = name.strip_prefix(['+', '-']).unwrap_or(name);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) { return Ok(None); }
    name.parse().map(Some).map_err(|_| pid_range_error())
}

/// process.c's `check_integer_range` for a signal supplied as a fixnum.
pub(super) fn signal_code(Integer(n): Integer) -> Result<i32, Fault> {
    i32::try_from(n).map_err(|_| {
        Fault::Range3(Value::expect_fixnum(n), Value::expect_fixnum(i32::MIN), Value::expect_fixnum(i32::MAX))
    })
}

pub(super) fn signal_number(cx: &Leaf<'_>, code: Value) -> Result<i32, Fault> {
    if let Some(n) = code.integer_value() { return signal_code(Integer(n)); }
    if cx.kind(code) != Kind::Symbol { return Err(Fault::Wrong("symbolp", code)); }
    let name = cx.symbol_name_ref(code)?;
    crate::subprocess::signal_number(name).ok_or_else(|| Fault::Error(if cfg!(windows) { format!("Signal {name} is not available on Windows") } else { format!("Undefined signal name {name}") }))
}

/// The fields of /proc/PID/stat after the command name that GNU reads.
#[cfg(target_os = "linux")]
#[derive(Debug, PartialEq)]
struct Stat {
    state: u8,
    ppid: i64, pgrp: i64, sess: i64, tty: i32, tpgid: i64,
    minflt: u64, cminflt: u64, majflt: u64, cmajflt: u64,
    utime: u64, stime: u64, cutime: u64, cstime: u64,
    priority: i64, nice: i64, thcount: i64, start: u64, vsize: u64, rss: i64,
}

/// /proc/PID/stat's first 1024 bytes: the command name between the first
/// `(' and the last `)' ("???" without both), and the fields after it when
/// all twenty parse (sysdep.c's sscanf).
#[cfg(target_os = "linux")]
fn parse_stat(bytes: &[u8]) -> (Vec<u8>, Option<Stat>) {
    let bytes = &bytes[..bytes.len().min(1024)];
    let bytes = &bytes[..bytes.iter().position(|&c| c == 0).unwrap_or(bytes.len())];
    let Some(open) = bytes.iter().position(|&c| c == b'(') else { return (b"???".to_vec(), None) };
    let Some(close) = bytes[open + 1..].iter().rposition(|&c| c == b')').map(|i| open + 1 + i) else { return (b"???".to_vec(), None) };
    let comm = bytes[open + 1..close].to_vec();
    let rest = bytes.get(close + 2..).unwrap_or_default();
    (comm, stat_fields(rest))
}

#[cfg(target_os = "linux")]
fn stat_fields(rest: &[u8]) -> Option<Stat> {
    fn num<T: std::str::FromStr>(w: &mut std::str::SplitAsciiWhitespace<'_>) -> Option<T> {
        w.next()?.parse().ok()
    }
    let text = std::str::from_utf8(rest).ok()?;
    let state = *rest.first()?;
    let mut fields = text.get(1..)?.split_ascii_whitespace();
    let w = &mut fields;
    let (ppid, pgrp, sess, tty, tpgid) = (num(w)?, num(w)?, num(w)?, num(w)?, num(w)?);
    num::<u64>(w)?; // flags
    let (minflt, cminflt, majflt, cmajflt) = (num(w)?, num(w)?, num(w)?, num(w)?);
    let (utime, stime, cutime, child_system) = (num(w)?, num(w)?, num(w)?, num(w)?);
    let (priority, nice, thcount) = (num(w)?, num(w)?, num(w)?);
    num::<i64>(w)?; // itrealvalue
    Some(Stat {
        state, ppid, pgrp, sess, tty, tpgid, minflt, cminflt, majflt, cmajflt,
        utime, stime, cutime, cstime: child_system, priority, nice, thcount,
        start: num(w)?, vsize: num(w)?, rss: num(w)?,
    })
}

/// sysdep.c `procfs_ttyname`: the /proc/tty/drivers device whose major is
/// RDEV's and whose minor range holds its minor, with the minor appended;
/// "" when none does.
#[cfg(target_os = "linux")]
fn tty_name(drivers: &[u8], rdev: i32) -> Vec<u8> {
    let rdev = rdev.cast_unsigned();
    let (major, minor) = ((rdev >> 8) & 0xfff, u64::from((rdev & 0xff) | ((rdev & 0xfff0_0000) >> 12)));
    let words: Vec<&[u8]> = drivers.split(u8::is_ascii_whitespace).filter(|w| !w.is_empty()).collect();
    for line in words.chunks(5) {
        let [_, name, line_major, range, ..] = line else { break };
        if std::str::from_utf8(line_major).ok().and_then(|m| m.parse::<u32>().ok()) != Some(major) { continue; }
        let (low, rest) = strtoul(range);
        let high = match rest.first() {
            None => low,
            Some(b'-') => strtoul(&rest[1..]).0,
            Some(_) => continue,
        };
        if (low..=high).contains(&minor) {
            let mut name = name.to_vec();
            name.extend_from_slice(minor.to_string().as_bytes());
            return name;
        }
    }
    Vec::new()
}

/// strtoul with base 0: hexadecimal after 0x, octal after 0, else
/// decimal; the value and what follows it.
#[cfg(target_os = "linux")]
fn strtoul(s: &[u8]) -> (u64, &[u8]) {
    let (radix, digits) = match s {
        [b'0', b'x' | b'X', rest @ ..] if rest.first().is_some_and(u8::is_ascii_hexdigit) => (16, rest),
        [b'0', ..] => (8, s),
        _ => (10, s),
    };
    let n = digits.iter().take_while(|c| (**c as char).is_digit(radix)).count();
    let value = std::str::from_utf8(&digits[..n]).ok().and_then(|d| u64::from_str_radix(d, radix).ok()).unwrap_or(0);
    (value, &digits[n..])
}

/// sysdep.c `procfs_get_total_memory`: `MemTotal` in KiB, else 2 GiB.
#[cfg(target_os = "linux")]
fn total_memory(meminfo: &[u8]) -> u64 {
    meminfo.split(|&c| c == b'\n')
        .find_map(|line| line.strip_prefix(b"MemTotal:"))
        .and_then(|rest| std::str::from_utf8(rest).ok()?.split_ascii_whitespace().next()?.parse().ok())
        .unwrap_or(2 * 1024 * 1024)
}

/// /proc/PID/cmdline as GNU shows it: trailing NULs dropped, NULs as
/// spaces, whitespace and backslashes escaped with a backslash; when empty,
/// "[COMM]".
#[cfg(target_os = "linux")]
fn command_line(cmdline: &[u8], comm: &[u8]) -> Vec<u8> {
    let end = cmdline.iter().rposition(|&c| c != 0).map_or(0, |i| i + 1);
    let mut out = Vec::with_capacity(end);
    for &c in &cmdline[..end] {
        if matches!(c, b' ' | b'\t' | b'\n' | b'\x0b' | b'\x0c' | b'\r' | b'\\') { out.push(b'\\'); }
        out.push(if c == 0 { b' ' } else { c });
    }
    if out.is_empty() { [b"[", comm, b"]"].concat() } else { out }
}

/// `code_convert_string_norecord` (BYTES, `Vlocale_coding_system`, 0): decoded
/// without recording the coding system; as given when there is none.
#[cfg(unix)]
fn locale_decoded(cx: &mut Leaf<'_>, bytes: Vec<u8>) -> Out {
    let coding = cx.variable_or_nil("locale-coding-system")?;
    if coding == Value::NIL { return Ok(cx.make_string(bytes, false)); }
    let last = cx.intern("last-coding-system-used");
    let saved = cx.variable_value(last)?.unwrap_or(Value::NIL);
    let text = cx.decode_output(&bytes, coding);
    cx.store_variable(last, saved)?;
    text
}

/// An account name as `build_string` makes it.
#[cfg(unix)]
fn account_name(cx: &mut Leaf<'_>, name: Vec<u8>) -> Value {
    let multibyte = !name.is_ascii() && std::str::from_utf8(&name).is_ok();
    cx.make_string(name, multibyte)
}

/// sysdep.c `system_process_attributes` (GNU/Linux): nil when /proc/PID is
/// missing, else the alist in GNU's order.
#[cfg(target_os = "linux")]
fn attributes(cx: &mut Leaf<'_>, pid: i32) -> Out {
    use std::os::unix::fs::MetadataExt;
    let dir = format!("/proc/{pid}");
    let Ok(meta) = crate::host::metadata(&dir) else { return Ok(Value::NIL) };
    // The process may exit while it is read: read its files together first.
    let stat_bytes = crate::host::read_file(format!("{dir}/stat"));
    let cmdline = crate::host::read_file(format!("{dir}/cmdline"));
    let mut attrs = owner_attributes(cx, meta.uid(), meta.gid());
    let (comm, stat) = match stat_bytes {
        Ok(bytes) if !bytes.is_empty() => {
            let (comm, stat) = parse_stat(&bytes);
            let decoded = locale_decoded(cx, comm.clone())?;
            attrs.push(("comm", decoded));
            (comm, stat)
        }
        _ => (b"???".to_vec(), None),
    };
    if let Some(stat) = stat { stat_attributes(cx, &stat, &mut attrs)?; }
    if let Ok(cmdline) = cmdline {
        let args = locale_decoded(cx, command_line(&cmdline, &comm))?;
        attrs.push(("args", args));
    }
    Ok(attribute_list(cx, attrs))
}

#[cfg(unix)]
fn owner_attributes(cx: &mut Leaf<'_>, uid: u32, gid: u32) -> Vec<(&'static str, Value)> {
    let mut attrs = Vec::new();
    attrs.push(("euid", Value::expect_fixnum(uid)));
    if let Some(name) = crate::host::user_by_uid(uid, 16384).ok().and_then(|p| p.name) { attrs.push(("user", account_name(cx, name))); }
    attrs.push(("egid", Value::expect_fixnum(gid)));
    if let Ok(name) = crate::host::group_by_gid(gid, 16384) { attrs.push(("group", account_name(cx, name))); }
    attrs
}

fn attribute_list(cx: &mut Leaf<'_>, attrs: Vec<(&str, Value)>) -> Value {
    let mut list = Value::NIL;
    for (key, value) in attrs {
        let key = cx.intern(key);
        let pair = cx.cons(key, value);
        list = cx.cons(pair, list);
    }
    list
}

#[cfg(target_os = "linux")]
fn stat_attributes(cx: &mut Leaf<'_>, stat: &Stat, attrs: &mut Vec<(&'static str, Value)>) -> std::result::Result<(), Fault> {
    let state = cx.make_string(vec![stat.state], false);
    attrs.push(("state", state));
    attrs.push(("ppid", attribute_integer(stat.ppid)?));
    attrs.push(("pgrp", attribute_integer(stat.pgrp)?));
    attrs.push(("sess", attribute_integer(stat.sess)?));
    let tty = tty_name(&crate::host::read_file("/proc/tty/drivers").unwrap_or_default(), stat.tty);
    attrs.push(("ttname", cx.make_string(tty, false)));
    attrs.push(("tpgid", attribute_integer(stat.tpgid)?));
    attrs.push(("minflt", attribute_integer(stat.minflt)?));
    attrs.push(("majflt", attribute_integer(stat.majflt)?));
    attrs.push(("cminflt", attribute_integer(stat.cminflt)?));
    attrs.push(("cmajflt", attribute_integer(stat.cmajflt)?));
    cpu_attributes(cx, stat, attrs)?;
    attrs.push(("pri", attribute_integer(stat.priority)?));
    attrs.push(("nice", attribute_integer(stat.nice)?));
    attrs.push(("thcount", attribute_integer(stat.thcount)?));
    attrs.push(("vsize", attribute_integer(stat.vsize / 1024)?));
    let rss = stat.rss.cast_unsigned().wrapping_mul(crate::host::page_size() >> 10);
    attrs.push(("rss", attribute_integer(rss)?));
    let total = total_memory(&crate::host::read_file("/proc/meminfo").unwrap_or_default());
    attrs.push(("pmem", cx.float((100.0 * counter(rss) / counter(total)).min(100.0))));
    Ok(())
}

/// GNU sysdep.c converts the native counters to double before computing
/// pcpu and pmem. Keep that rounding order, even for large counters.
#[expect(clippy::cast_precision_loss, reason = "process percentages use double-precision samples of native counters")]
fn counter(n: impl Into<i128>) -> f64 {
    n.into() as f64
}

#[cfg(target_os = "linux")]
fn cpu_attributes(cx: &mut Leaf<'_>, stat: &Stat, attrs: &mut Vec<(&'static str, Value)>) -> Result<(), Fault> {
    let hz = crate::host::clock_ticks_per_second().cast_signed();
    for (name, ticks) in [
        ("utime", stat.utime), ("stime", stat.stime), ("time", stat.stime + stat.utime),
        ("cutime", stat.cutime), ("cstime", stat.cstime), ("ctime", stat.cstime + stat.cutime),
    ] {
        attrs.push((name, super::time::ticks_time(cx, ticks.into(), hz)?));
    }
    let Some(uptime) = crate::host::boot_clock() else { return Ok(()); };
    // Each in ticks of HZ, as GNU converts them before its arithmetic.
    let at_hz = |nanos: i128| (nanos * i128::from(hz)).div_euclid(1_000_000_000);
    let uptime = at_hz(uptime.as_nanos().cast_signed());
    let boot = at_hz(super::time_value::now_nanos()) - uptime;
    let start_ticks = i128::from(stat.start);
    let elapsed = uptime - start_ticks;
    attrs.push(("start", super::time::ticks_time(cx, boot + start_ticks, hz)?));
    attrs.push(("etime", super::time::ticks_time(cx, elapsed, hz)?));
    let rate = counter(hz);
    let pcpu = 100.0 * counter(stat.stime + stat.utime) / (rate * (counter(elapsed) / rate));
    attrs.push(("pcpu", cx.float(pcpu)));
    Ok(())
}

#[cfg(target_os = "linux")]
fn attribute_integer(n: impl TryInto<i64>) -> Out {
    Value::fixnum(n)
        .ok_or_else(|| Fault::Error("Romacs VM process attribute requiring a bignum is unsupported".into()))
}

/// sysdep.c's Darwin branch of `system_process_attributes`, over the
/// kernel records that `host::process_record` reads.
#[cfg(target_os = "macos")]
mod darwin {
    use super::{Fault, Leaf, Out, Value, attribute_list, counter, locale_decoded, owner_attributes};
    use super::super::{checked_fixnum, time::ticks_time, time_value::now_nanos};
    use crate::host::Usage;

    /// Nil when the kernel has no process PID, else the alist in GNU's order.
    pub(super) fn attributes(cx: &mut Leaf<'_>, pid: i32) -> Out {
        let Some(record) = crate::host::process_record(pid) else { return Ok(Value::NIL) };
        let mut attrs = owner_attributes(cx, record.euid, record.egid);
        attrs.push(("comm", locale_decoded(cx, record.comm)?));
        attrs.push(("state", cx.make_string(record.state, false)));
        attrs.push(("ppid", checked_fixnum(record.ppid)?));
        attrs.push(("pgrp", checked_fixnum(record.pgrp)?));
        if let Some(name) = record.ttname { attrs.push(("ttname", cx.make_string(name, false))); }
        attrs.push(("tpgid", checked_fixnum(record.tpgid)?));
        times(cx, record.usage.as_ref(), record.nice, record.start, &mut attrs)?;
        if let Some(task) = record.task {
            attrs.push(("vsize", checked_fixnum(task.virtual_size / 1024)?));
            attrs.push(("rss", checked_fixnum(task.resident_size / 1024)?));
            attrs.push(("thcount", checked_fixnum(task.threads)?));
            if let Some(total) = task.physical_memory {
                let pmem = 100.0 * counter(task.resident_size / 1024) / (counter(total) / 1024.0);
                attrs.push(("pmem", cx.float(pmem.min(100.0))));
            }
        }
        if let Some(args) = record.args { attrs.push(("args", locale_decoded(cx, args)?)); }
        Ok(attribute_list(cx, attrs))
    }

    /// The CPU times and page-ins, the nice value, the start, the time since
    /// it, and the CPU share over that time.
    fn times(
        cx: &mut Leaf<'_>, usage: Option<&Usage>, nice: i64, start: i128, attrs: &mut Vec<(&'static str, Value)>,
    ) -> Result<(), Fault> {
        if let Some(usage) = usage {
            attrs.push(("utime", cx.lisp_time(usage.user)?));
            attrs.push(("stime", cx.lisp_time(usage.system)?));
            attrs.push(("time", cx.lisp_time(usage.user + usage.system)?));
            attrs.push(("majflt", checked_fixnum(usage.pageins)?));
        }
        attrs.push(("nice", checked_fixnum(nice)?));
        attrs.push(("start", cx.lisp_time(start)?));
        // Ftime_convert of now, in microseconds, less the start.
        let elapsed = now_nanos() / 1000 - start / 1000;
        attrs.push(("etime", ticks_time(cx, elapsed, 1_000_000)?));
        if let Some(usage) = usage.filter(|_| elapsed > 0) {
            let pcpu = 100.0 * (counter(usage.user + usage.system) / 1e9) / (counter(elapsed) / 1e6);
            attrs.push(("pcpu", cx.float(pcpu)));
        }
        Ok(())
    }
}

#[cfg(windows)]
mod windows {
    use super::super::{checked_fixnum, time::ticks_time, time_value::now_nanos};
    use super::{Fault, Leaf, Out, Value, attribute_list, counter};

    /// Nil when Windows has no live process PID, else the alist in GNU's order.
    pub(super) fn attributes(cx: &mut Leaf<'_>, pid: i32) -> Out {
        let Some(record) = crate::host::process_record(pid) else { return Ok(Value::NIL) };
        let mut attrs = Vec::new();
        if let Some(euid) = record.euid { attrs.push(("euid", Value::expect_fixnum(euid))); }
        if let Some(user) = &record.user { attrs.push(("user", cx.string(user))); }
        if let Some(egid) = record.egid { attrs.push(("egid", Value::expect_fixnum(egid))); }
        if let Some(group) = &record.group { attrs.push(("group", cx.string(group))); }
        attrs.push(("comm", cx.string(&record.comm)));
        attrs.push(("state", cx.string(record.state)));
        attrs.push(("ppid", checked_fixnum(record.ppid)?));
        attrs.push(("thcount", checked_fixnum(record.thcount)?));
        attrs.push(("pri", checked_fixnum(record.pri)?));
        push_times(cx, &record, &mut attrs)?;
        push_memory(cx, &record, &mut attrs)?;
        if let Some(args) = &record.args { attrs.push(("args", cx.string(args))); }
        Ok(attribute_list(cx, attrs))
    }

    fn push_times(
        cx: &mut Leaf<'_>, record: &crate::host::WindowsProcessRecord, attrs: &mut Vec<(&'static str, Value)>,
    ) -> Result<(), Fault> {
        if let (Some(utime), Some(stime)) = (record.utime_nanos, record.stime_nanos) {
            attrs.push(("utime", cx.lisp_time(utime)?));
            attrs.push(("stime", cx.lisp_time(stime)?));
            attrs.push(("time", cx.lisp_time(utime + stime)?));
        }
        if let Some(start) = record.start_nanos {
            attrs.push(("start", cx.lisp_time(start)?));
            let elapsed_us = (now_nanos() / 1000 - start / 1000).max(0);
            attrs.push(("etime", ticks_time(cx, elapsed_us, 1_000_000)?));
            if let (Some(utime), Some(stime)) = (record.utime_nanos, record.stime_nanos)
                && elapsed_us > 0
            {
                let pcpu = 100.0 * (counter(utime + stime) / 1e9) / (counter(elapsed_us) / 1e6);
                attrs.push(("pcpu", cx.float(pcpu)));
            }
        }
        Ok(())
    }

    fn push_memory(
        cx: &mut Leaf<'_>, record: &crate::host::WindowsProcessRecord, attrs: &mut Vec<(&'static str, Value)>,
    ) -> Result<(), Fault> {
        if let Some(majflt) = record.majflt { attrs.push(("majflt", checked_fixnum(majflt)?)); }
        if let Some(vsize) = record.vsize_kb { attrs.push(("vsize", checked_fixnum(vsize)?)); }
        if let Some(rss) = record.rss_kb {
            attrs.push(("rss", checked_fixnum(rss)?));
            if let Some(total) = record.total_mem_kb.filter(|&t| t > 0) {
                let pmem = (100.0 * counter(rss) / counter(total)).min(100.0);
                attrs.push(("pmem", cx.float(pmem)));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_ids_and_signal_numbers_must_fit_the_host() {
        let mut vm = crate::Vm::new();
        let mut cx = Leaf::new(&mut vm);
        for n in [i32::MIN, -1, 0, 1, 2, 3, 9, 18, 20, i32::MAX] {
            let code = Value::expect_fixnum(n);
            let float = cx.float(f64::from(n));
            assert_eq!(process_id(&cx, code).ok(), Some(n));
            assert_eq!(process_id(&cx, float).ok(), Some(n));
            assert!(matches!(decimal_pid(&n.to_string()), Ok(Some(id)) if id == n));
            assert_eq!(signal_number(&cx, code).ok(), Some(n));
        }
        for n in [-2_147_483_649, 2_147_483_648, 4_294_967_296, 4_294_967_297, 4_294_967_305_i64] {
            let code = Value::expect_fixnum(n);
            assert!(matches!(process_id(&cx, code), Err(Fault::Error(_))));
            assert!(matches!(decimal_pid(&n.to_string()), Err(Fault::Error(_))));
            assert!(matches!(signal_number(&cx, code), Err(Fault::Range3(value, min, max))
                if value == code && min == Value::expect_fixnum(i32::MIN)
                                 && max == Value::expect_fixnum(i32::MAX)));
        }
        for n in [-2_147_483_649.0, 2_147_483_648.0, -3.2, 0.5, f64::NAN, f64::INFINITY] {
            let float = cx.float(n);
            assert!(matches!(process_id(&cx, float), Err(Fault::Error(_))));
        }
        let huge = cx.bigint(u128::MAX.into());
        assert!(matches!(process_id(&cx, huge), Err(Fault::Error(_))));
        assert!(matches!(signal_number(&cx, huge), Err(Fault::Wrong("symbolp", _))));
        assert!(matches!(decimal_pid("4294967296x"), Ok(None)));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn stat_line_fields() {
        let line = b"123 (a (b) c) S 1 123 123 0 -1 4194560 10 20 3 4 5 6 7 8 20 0 1 0 999 4096 50 18446744073709551615";
        let (comm, stat) = parse_stat(line);
        assert_eq!(comm, b"a (b) c");
        let stat = stat.unwrap();
        assert_eq!((stat.state, stat.ppid, stat.tty, stat.minflt, stat.cminflt, stat.utime, stat.start, stat.vsize, stat.rss),
                   (b'S', 1, 0, 10, 20, 5, 999, 4096, 50));
        assert_eq!(parse_stat(b"1 no-paren"), (b"???".to_vec(), None));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn tty_names_and_command_lines() {
        let drivers = b"/dev/tty /dev/tty 5 0 system:/dev/tty\npty_slave /dev/pts 136 0-1048575 pty:slave\nserial /dev/ttyS 4 064-0111 serial\n";
        assert_eq!(tty_name(drivers, (136 << 8) | 3), b"/dev/pts3");
        assert_eq!(tty_name(drivers, (4 << 8) | 0o70), b"/dev/ttyS56");
        assert_eq!(tty_name(drivers, 0), b"");
        assert_eq!(command_line(b"emacs\0-Q\0a b\\c\0\0", b"emacs"), b"emacs -Q a\\ b\\\\c");
        assert_eq!(command_line(b"", b"kworker"), b"[kworker]");
        assert_eq!(total_memory(b"MemTotal:       16000 kB\nMemFree: 1 kB\n"), 16000);
        assert_eq!(total_memory(b""), 2 * 1024 * 1024);
    }

    #[cfg(windows)]
    #[test]
    fn windows_list_and_attributes_work_from_lisp() {
        let mut vm = crate::Vm::new();
        let pid = std::process::id();
        let eval = |vm: &mut crate::Vm, src: &str| vm.eval_source_raw(src).and_then(|v| vm.display(v)).unwrap();
        assert_eq!(eval(&mut vm, &format!("(not (null (memq {pid} (list-system-processes))))")), "t");
        assert_eq!(eval(&mut vm, &format!("(cdr (assq 'state (process-attributes {pid})))")), "\"R\"");
        assert_eq!(eval(&mut vm, "(process-attributes -1)"), "nil");
        assert_eq!(eval(&mut vm, &format!("(internal-default-signal-process {pid} 0)")), "0");
        assert_ne!(eval(&mut vm, "(internal-default-signal-process -1 0)"), "0");
    }

    #[cfg(windows)]
    #[test]
    fn windows_signal_terminates_external_process() {
        let mut child = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", "Start-Sleep -Seconds 30"])
            .spawn()
            .unwrap();
        let pid = child.id();
        let pid_i32 = i32::try_from(pid).unwrap();
        assert!(crate::host::process_record(pid_i32).is_some());
        crate::subprocess::signal(pid_i32, crate::subprocess::signal_number("TERM").unwrap()).unwrap();
        let _ = child.wait().unwrap();
        assert!(crate::host::process_record(pid_i32).is_none());
    }
}

// fns.c:3688: getloadavg's averages, times 100 and truncated unless
// USE-FLOATS.
defsubr! { name = "load-average", gnu = "fns.c:3688", effect = Reads,
fn load_average(cx; optional use_floats: Value) {
    let loads = crate::host::load_average()
        .ok_or_else(|| Fault::Error("load-average not implemented for this operating system".into()))?;
    let mut list = Value::NIL;
    for load in loads.into_iter().rev() {
        let value = if use_floats == Value::NIL {
            // sysinfo gives a nonnegative fixed-point load with 16 fraction bits.
            let hundredths = crate::numbers::exact_unsigned((100.0 * load).trunc())
                .ok_or_else(|| Fault::Error("Invalid system load".into()))?;
            Value::expect_fixnum(hundredths)
        } else { cx.float(load) };
        list = cx.cons(value, list);
    }
    Ok(list)
}}
