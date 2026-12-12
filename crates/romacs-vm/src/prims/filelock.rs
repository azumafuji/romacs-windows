//! Native GNU interlocking protocol (src/filelock.c), with traced T2 callbacks.
//! On Windows a lock is a file whose host is `NAME.windows`, made whole, and
//! read, judged and removed through one handle (the `cfg(windows)` functions):
//! this process's only when it made that very file, and never removed by
//! itself, as its host and number do not tell which process made it.
use super::*;
use crate::forwarded::VisitedModtime;
#[cfg(unix)]
use std::io::Write;
use crate::host;
#[cfg(unix)]
use std::os::unix::{ffi::OsStrExt, fs::PermissionsExt};
use std::path::Path;

fn variable(cx: &mut Leaf<'_>, name: &str) -> Out {
    let symbol = cx.intern(name);
    Ok(cx.variable_value(symbol)?.unwrap_or(Value::NIL))
}
fn nil_done(_: &mut Leaf<'_>, _: Value, _: &[Value]) -> Next { Ok(Step::Done(Value::NIL)) }
fn call(cx: &mut Leaf<'_>, name: &str, args: Vec<Value>, then: crate::prim::Then, saved: Vec<Value>) -> Next {
    Ok(Step::Call { f: cx.intern(name), args, then, saved })
}
fn io_fault(cx: &mut Leaf<'_>, operation: &str, file: Value, e: std::io::Error) -> Fault {
    let message = host::words(&e);
    let tail = cx.cons(file, Value::NIL);
    let message = cx.string(&message);
    let tail = cx.cons(message, tail);
    let operation = cx.string(operation);
    let data = cx.cons(operation, tail);
    let kind = match host::c_number(&e) { Some(libc::ENOENT) => "file-missing", Some(libc::EACCES) => "permission-denied", _ => "file-error" };
    Fault::Signal(cx.intern(kind), data)
}
#[cfg(unix)]
fn errno(n: i32) -> std::io::Error { std::io::Error::from_raw_os_error(n) }
#[cfg(unix)]
fn host(cx: &mut Leaf<'_>) -> std::result::Result<Vec<u8>, Fault> {
    let name = variable(cx, "system-name")?;
    if name == Value::NIL { return Ok(Vec::new()); }
    Ok(cx.string_bytes(name)?.into_iter().map(|c| if c == b'@' { b'-' } else { c }).collect())
}
fn login(cx: &mut Leaf<'_>) -> std::result::Result<Vec<u8>, Fault> {
    let name = variable(cx, "user-login-name")?;
    if name != Value::NIL { return Ok(cx.string_bytes(name).unwrap_or_default()); }
    if let Some(name) = host::getenv("LOGNAME").or_else(|| host::getenv("USER")) {
        return Ok(host::os_bytes(&name));
    }
    Ok(cx.filelock_login_name())
}
/// LOGIN@HOST.PID: the text of this process's locks.
fn identity(cx: &mut Leaf<'_>, host: &[u8]) -> std::result::Result<Vec<u8>, Fault> {
    let mut id = login(cx)?; id.push(b'@'); id.extend(host);
    id.extend(format!(".{}", host::pid()).bytes());
    // GNU accepts legacy identities without a boot field. Do not publish a
    // /proc/stat timestamp: it differs from GNU gnulib boot-time on this host.
    Ok(id)
}
#[cfg(unix)]
#[derive(Debug)]
enum Owner { Free, Ours, Other { user: Vec<u8>, diagnostic: Vec<u8> } }
#[cfg(unix)]
fn read_lock(path: &Path) -> std::io::Result<Vec<u8>> {
    loop {
        match host::read_link(path) {
            Ok(target) => return Ok(target.as_os_str().as_bytes().to_vec()),
            Err(e) if e.raw_os_error() == Some(libc::EINVAL) => {
                match host::open_input(path, libc::O_NOFOLLOW | libc::O_NONBLOCK) {
                    Ok(mut file) => {
                        // GNU can block on a FIFO. Refuse nonregular lock files.
                        if !file.stat()?.file_type().is_file() { return Err(errno(libc::EINVAL)); }
                        let read = file.read_range(0, 8193);
                        file.close()?;
                        return read;
                    }
                    Err(e) if e.raw_os_error() == Some(libc::ELOOP) => continue,
                    Err(e) => return Err(e),
                }
            }
            Err(e) => return Err(e),
        }
    }
}
fn decimal(bytes: &[u8]) -> Option<(i64, usize)> {
    let start = usize::from(bytes.first() == Some(&b'-'));
    let end = start + bytes[start..].iter().take_while(|b| b.is_ascii_digit()).count();
    if end == start { return None; }
    Some((std::str::from_utf8(&bytes[..end]).ok()?.parse().unwrap_or(if start == 1 { i64::MIN } else { i64::MAX }), end))
}
/// A lock's text, read as GNU's `current_lock_owner` reads it.
struct Lock<'a> { text: &'a [u8], at: usize, dot: usize, pid: i64, digits: usize }
impl Lock<'_> {
    fn user(&self) -> &[u8] { &self.text[..self.at] }
    fn host(&self) -> &[u8] { &self.text[self.at + 1..self.dot] }
    /// USER@HOST (pid PID), as the user is told who holds it.
    fn diagnostic(&self) -> Vec<u8> {
        let mut diagnostic = self.text[..self.dot].to_vec(); diagnostic.extend(b" (pid ");
        diagnostic.extend(&self.text[self.dot + 1..self.dot + 1 + self.digits]); diagnostic.push(b')');
        diagnostic
    }
}
/// BYTES as USER@HOST.PID: USER before the last `@`, HOST to the last `.`
/// after it, a decimal PID, then nothing, or `:BOOT` (or U+F022 and BOOT) in
/// decimal, which nothing here judges by. None when they are no such text.
fn parse(bytes: &[u8]) -> Option<Lock<'_>> {
    let at = bytes.iter().rposition(|b| *b == b'@')?;
    let dot = bytes[at..].iter().rposition(|b| *b == b'.').map(|i| at + i)?;
    let (pid, digits) = decimal(&bytes[dot+1..])?;
    let rest = &bytes[dot+1+digits..];
    if !rest.is_empty() {
        let text = rest.strip_prefix(b":").or_else(|| rest.strip_prefix(b"\xef\x80\xa2"))?;
        let (_boot, n) = decimal(text)?;
        if n != text.len() { return None; }
    }
    Some(Lock { text: bytes, at, dot, pid, digits })
}
#[cfg(unix)]
fn owner(cx: &mut Leaf<'_>, path: &Path, local_host: &[u8]) -> std::io::Result<Owner> {
    let bytes = match read_lock(path) {
        Ok(bytes) => bytes,
        Err(e) if matches!(e.raw_os_error(), Some(libc::ENOENT | libc::ENOTDIR)) => return Ok(Owner::Free),
        Err(e) => return Err(e),
    };
    if bytes.len() > 8192 { return Err(errno(libc::ENAMETOOLONG)); }
    if !bytes.is_empty() {
        let lock = parse(&bytes).ok_or_else(|| errno(libc::EINVAL))?;
        let local = lock.host() == local_host;
        if local && lock.pid == i64::from(host::pid()) { return Ok(Owner::Ours); }
        let alive = if local && lock.pid > 0 && lock.pid <= i64::from(i32::MAX) {
            // kill(pid, 0) probes existence/permission only; sends no signal.
            cx.filelock_process_exists(lock.pid as i32)
        } else { false };
        // Conservatively retain any live local process lock. Reboot/PID reuse
        // disambiguation is withheld until GNU-compatible boot identity exists.
        if !local || alive {
            return Ok(Owner::Other { user: lock.user().to_vec(), diagnostic: lock.diagnostic() });
        }
    }
    match host::remove_file(path) { Ok(()) => Ok(Owner::Free), Err(e) if e.raw_os_error() == Some(libc::ENOENT) => Ok(Owner::Free), Err(e) => Err(e) }
}
/// Make PATH's lock naming IDENTITY, taking over another's with FORCE.
#[cfg(unix)]
fn create(cx: &mut Leaf<'_>, path: &Path, identity: &[u8], force: bool) -> std::io::Result<()> {
    if identity.len() > 8192 { return Err(errno(libc::ENAMETOOLONG)); }
    let target = std::ffi::OsStr::from_bytes(identity);
    let mut result = host::symlink(target, path);
    if force && result.as_ref().is_err_and(|e| e.raw_os_error() == Some(libc::EEXIST)) {
        let _ = host::remove_file(path);
        result = host::symlink(target, path);
    }
    if !result.as_ref().is_err_and(|e| matches!(e.raw_os_error(), Some(libc::ENOSYS | libc::EPERM | libc::ENAMETOOLONG))) { return result; }
    let (nonce, mut file) = cx.filelock_create_nonce(path)?;
    // HOST(escape): writes a lock file's owner and mode, which others read
    let result = file.write_all(identity).and_then(|()| file.set_permissions(std::fs::Permissions::from_mode(0o644)))
        .and_then(|()| cx.fileio_close_output(file))
        .and_then(|()| if force {
            host::rename(&nonce, path)
        } else {
            host::hard_link(&nonce, path)
        });
    let _ = host::remove_file(&nonce);
    result
}

// MODE: query 0, lock 1, unlock 2; HANDLED returns from FILE's handler.
// All Lisp values crossing callbacks are saved.
fn dispatch(cx: &mut Leaf<'_>, file: Value, mode: i64, handled: crate::prim::Then) -> Next {
    let operation = cx.intern(match mode { 0 => "file-locked-p", 1 => "lock-file", _ => "unlock-file" });
    let handler = super::fileio::find_file_name_handler(cx, file, operation)?;
    if handler != Value::NIL {
        return Ok(Step::Call { f: handler, args: vec![operation, file], then: handled, saved: vec![] });
    }
    if mode == 1 && variable(cx, "create-lockfiles")? == Value::NIL {
        return supersession(cx, Value::NIL, &[file, Value::NIL]);
    }
    // make_lock_file_name: Fexpand_file_name, then the Lisp naming.
    super::fileio::expanding(cx, file, lock_name_expanded, vec![file, Value::integer(mode).unwrap()])
}
fn lock_name_expanded(cx: &mut Leaf<'_>, name: Value, saved: &[Value]) -> Next {
    // Bootstrap regime: before files.el defines the naming, a file has no
    // lock name, as when make-lock-file-name returns nil.
    let naming = cx.intern("make-lock-file-name");
    if !cx.fboundp(naming) { return got_lock_name(cx, Value::NIL, saved); }
    call(cx, "make-lock-file-name", vec![name], got_lock_name, saved.to_vec())
}
fn query_done(_: &mut Leaf<'_>, result: Value, _: &[Value]) -> Next { Ok(Step::Done(result)) }
fn got_lock_name(cx: &mut Leaf<'_>, lock: Value, saved: &[Value]) -> Next {
    let mode = saved[1].integer_value().unwrap();
    if lock == Value::NIL { return Ok(Step::Done(Value::NIL)); }
    let path = super::fileio::file_name_path(cx, lock)?;
    if path.as_os_str().as_encoded_bytes().contains(&0) { return Err(Fault::Wrong("filenamep", lock)); }
    #[cfg(unix)]
    let host = host(cx)?;
    #[cfg(unix)]
    let ours = host.as_slice();
    #[cfg(windows)]
    let host = lock_host();
    #[cfg(windows)]
    let ours = host.as_deref();
    match mode {
        0 => query(cx, &path, ours, saved[0]),
        2 => release(cx, &path, ours, saved[0]),
        _ => supersession(cx, lock, &[saved[0], lock]),
    }
}
#[cfg(unix)]
fn query(cx: &mut Leaf<'_>, path: &Path, local_host: &[u8], file: Value) -> Next {
    match owner(cx, path, local_host) {
        Ok(Owner::Free) => Ok(Step::Done(Value::NIL)), Ok(Owner::Ours) => Ok(Step::Done(Value::TRUE)),
        Ok(Owner::Other { user, .. }) => Ok(Step::Done(cx.make_string(user, false))),
        Err(e) => Err(io_fault(cx, "Testing file lock", file, e)),
    }
}
#[cfg(unix)]
fn release(cx: &mut Leaf<'_>, path: &Path, local_host: &[u8], file: Value) -> Next {
    let result = match owner(cx, path, local_host) {
        Ok(Owner::Ours) => host::remove_file(path),
        other => other.map(drop),
    };
    unlocked(cx, file, result)
}
/// After unlocking FILE: an error but "missing" goes to `userlock--handle-unlock-error`.
fn unlocked(cx: &mut Leaf<'_>, file: Value, result: std::io::Result<()>) -> Next {
    if let Err(e) = result {
        if host::c_number(&e) != Some(libc::ENOENT) {
            let Fault::Signal(condition, data) = io_fault(cx, "Unlocking file", file, e) else { unreachable!() };
            let error = cx.cons(condition, data);
            return call(cx, "userlock--handle-unlock-error", vec![error], nil_done, vec![]);
        }
    }
    Ok(Step::Done(Value::NIL))
}
fn supersession(cx: &mut Leaf<'_>, _: Value, saved: &[Value]) -> Next {
    let name = super::fileio::file_name_path(cx, saved[0])?;
    let state = match cx.visit_with_truename(&name) {
        Some(buffer) => Some(cx.fileio_modtime(buffer)?.0),
        None => None,
    };
    let threatened = state.is_some_and(|state| match state {
        VisitedModtime::Unknown => false,
        VisitedModtime::Missing => host::metadata(&name).is_ok(),
        VisitedModtime::Known { seconds, nanos, size } => {
            host::metadata(&name).is_ok_and(|m| host::modified_time(&m) != (seconds, nanos) || size.is_some_and(|s| s != m.len()))
        }
    });
    let ours = if saved[1] == Value::NIL { false } else {
        let path = super::fileio::file_name_path(cx, saved[1])?;
        held_by_us(cx, &path)?
    };
    if threatened && !ours {
        return call(cx, "userlock--ask-user-about-supersession-threat", vec![saved[0]], acquire, saved.to_vec());
    }
    acquire(cx, Value::NIL, saved)
}
#[cfg(unix)]
fn held_by_us(cx: &mut Leaf<'_>, path: &Path) -> std::result::Result<bool, Fault> {
    let local_host = host(cx)?;
    Ok(matches!(owner(cx, path, &local_host), Ok(Owner::Ours)))
}
#[cfg(unix)]
fn acquire(cx: &mut Leaf<'_>, _: Value, saved: &[Value]) -> Next {
    if saved[1] == Value::NIL { return Ok(Step::Done(Value::NIL)); }
    let path = super::fileio::file_name_path(cx, saved[1])?;
    let local_host = host(cx)?; let identity = identity(cx, &local_host)?;
    loop {
        match create(cx, &path, &identity, false) {
            Ok(()) => return Ok(Step::Done(Value::NIL)),
            Err(e) if e.raw_os_error() == Some(libc::EEXIST) => match owner(cx, &path, &local_host) {
                Ok(Owner::Free) => continue, Ok(Owner::Ours) => return Ok(Step::Done(Value::NIL)),
                Ok(Owner::Other { diagnostic, .. }) => {
                    let who = cx.make_string(diagnostic, false);
                    return call(cx, "ask-user-about-lock", vec![saved[0], who], attack, vec![saved[1]]);
                }
                Err(_) => return Ok(Step::Done(Value::NIL)),
            },
            Err(_) => return Ok(Step::Done(Value::NIL)),
        }
    }
}
#[cfg(unix)]
fn attack(cx: &mut Leaf<'_>, result: Value, saved: &[Value]) -> Next {
    if result != Value::NIL {
        let path = super::fileio::file_name_path(cx, saved[0])?;
        let local_host = host(cx)?; let identity = identity(cx, &local_host)?;
        let _ = create(cx, &path, &identity, true);
    }
    Ok(Step::Done(Value::NIL))
}

/// Windows: the host in this machine's locks, `NAME.windows`, NAME the
/// machine's own name from Windows (`host::machine_name`): never
/// `system-name`'s value, which a user may set, nor a cluster's virtual
/// name, nor a stand-in for none. WSL shares NAME and keeps its own list of
/// process numbers, so a lock that says NAME alone is never judged here, nor
/// one of ours by WSL. None when Windows gives no name: then no lock is
/// made, and none is judged ours.
#[cfg(windows)]
fn lock_host() -> Option<Vec<u8>> {
    let name = host::machine_name().ok()?;
    let name = name.strip_suffix('\n').unwrap_or(&name).replace([' ', '\t', '@'], "-");
    Some(format!("{name}.windows").into_bytes())
}
/// Windows: who holds a lock, as `judge` finds it.
#[cfg(windows)]
#[derive(Debug)]
enum Seen {
    /// None there.
    Free,
    /// The very file this process made there, with its text (`made_here`), held.
    Ours(host::HeldLock),
    /// Somebody else's, kept: USER when its text names one; what the user is
    /// told; and which file it was, with what in it (`shown`), for a steal
    /// to check it is still the lock the user was shown.
    Other { user: Option<Vec<u8>>, diagnostic: Vec<u8>, shown: Option<Vec<u8>> },
}
/// Windows: the lock at PATH, read and judged through one handle: held so
/// that no one changes it meanwhile when REMOVING (`hold_lock`),
/// else only looked at, never keeping its owner from removing it
/// (`read_lock`). This process's only when it is the very file this process
/// made, with the text it wrote (`made_here`): never by its host and number,
/// which another machine of this name, or an earlier process of this number,
/// writes too. Any other is kept, never removed here, whatever its host or
/// number says: a dead one's is left to the user (`attack`). OURS, this
/// machine's lock host, says only what the user is told of one (`told`).
#[cfg(windows)]
fn judge(path: &Path, ours: Option<&[u8]>, removing: bool) -> std::io::Result<Seen> {
    let held = if removing { host::hold_lock(path)? } else { host::read_lock(path)? };
    let Some(held) = held else { return Ok(Seen::Free) };
    let text = match held.text(8192)? {
        host::LockText::Text(text) if text.len() > 8192 => return Err(host::c_error(libc::ENAMETOOLONG)),
        host::LockText::Text(text) => text,
        host::LockText::Link => return Ok(Seen::Other { user: None, diagnostic: b"an unreadable lock".to_vec(), shown: shown(&held, b"L") }),
        host::LockText::Directory => return Err(host::c_error(libc::EINVAL)),
    };
    if held.made_here(&text) { return Ok(Seen::Ours(held)); }
    let seen = shown(&held, &[&b"T"[..], &text].concat());
    let Some(lock) = parse(&text) else {
        let what: &[u8] = if text.is_empty() { b"an empty lock" } else { b"a malformed lock" };
        return Ok(Seen::Other { user: None, diagnostic: what.to_vec(), shown: seen });
    };
    let diagnostic = if ours.is_some_and(|ours| lock.host() == ours) { told(&lock) } else { lock.diagnostic() };
    Ok(Seen::Other { user: Some(lock.user().to_vec()), diagnostic, shown: seen })
}
/// Windows: who holds LOCK, of this machine's lock host and not this
/// process's, as the user is told: with what this Windows says of its number
/// (`process_state`), which lets nothing go, as another machine of this name
/// numbers its own processes. USER@HOST (pid PID; WHAT).
#[cfg(windows)]
fn told(lock: &Lock<'_>) -> Vec<u8> {
    let what: &[u8] = if lock.pid == i64::from(host::pid()) { b"this process's number, but not a lock this process holds" } else {
        match host::process_state(lock.pid) {
            host::Liveness::Dead => b"no process on this computer has that number",
            host::Liveness::Alive | host::Liveness::Denied => b"a process on this computer has that number",
            host::Liveness::Unknown | host::Liveness::Unsupported => return lock.diagnostic(),
        }
    };
    let mut told = lock.diagnostic();
    told.pop();
    told.extend(b"; ");
    told.extend(what);
    told.push(b')');
    told
}
/// Windows: which file HELD is, and WHAT it held, as one text; None where
/// its file system numbers no files.
#[cfg(windows)]
fn shown(held: &host::HeldLock, what: &[u8]) -> Option<Vec<u8>> {
    let id = held.id()?;
    let mut shown = format!("{:016x}{:032x}", id.volume(), id.number()).into_bytes();
    shown.extend(what);
    Some(shown)
}
/// Windows: the lock at PATH, held, if it is still the file and the text
/// SHOWN (`shown`); None when it is gone, or another.
#[cfg(windows)]
fn still(path: &Path, shown_then: &[u8]) -> std::io::Result<Option<host::HeldLock>> {
    let Some(held) = host::hold_lock(path)? else { return Ok(None) };
    let what = match held.text(8192)? {
        host::LockText::Text(text) => [&b"T"[..], &text].concat(),
        host::LockText::Link => b"L".to_vec(),
        host::LockText::Directory => return Ok(None),
    };
    Ok((shown(&held, &what).as_deref() == Some(shown_then)).then_some(held))
}
#[cfg(windows)]
fn query(cx: &mut Leaf<'_>, path: &Path, ours: Option<&[u8]>, file: Value) -> Next {
    match judge(path, ours, false) {
        Ok(Seen::Free) => Ok(Step::Done(Value::NIL)),
        Ok(Seen::Ours(_)) => Ok(Step::Done(Value::TRUE)),
        Ok(Seen::Other { user: Some(user), .. }) => Ok(Step::Done(cx.make_string(user, false))),
        // Whose it is cannot be told: an error, as for a lock Linux cannot parse.
        Ok(Seen::Other { user: None, .. }) => Err(io_fault(cx, "Testing file lock", file, host::c_error(libc::EINVAL))),
        Err(e) => Err(io_fault(cx, "Testing file lock", file, e)),
    }
}
#[cfg(windows)]
fn release(cx: &mut Leaf<'_>, path: &Path, _: Option<&[u8]>, file: Value) -> Next {
    // A network name not reached is no missing lock: said, not passed over.
    let result = let_go(path).map_err(|e| {
        let unreached = e.raw_os_error().is_some_and(|n| n != 2 && n != 3) && host::c_number(&e) == Some(libc::ENOENT);
        if unreached { std::io::Error::other(host::words(&e)) } else { e }
    });
    unlocked(cx, file, result)
}
/// Windows: this process's lock at PATH removed (`judge`), and no other: one
/// put in its place, or rewritten, is left, and this process then holds none
/// there. Where which file is there cannot be told, this process's record
/// of its own is kept, and an error says so.
#[cfg(windows)]
fn let_go(path: &Path) -> std::io::Result<()> {
    let made = host::lock_made_at(path);
    match judge(path, None, true)? {
        Seen::Ours(held) => held.remove(),
        Seen::Free | Seen::Other { shown: Some(_), .. } => {
            host::lock_gone(&made);
            Ok(())
        }
        Seen::Other { shown: None, .. } if !made.is_empty() => Err(std::io::Error::other("which file its lock is cannot be told, so it is left")),
        Seen::Other { shown: None, .. } => Ok(()),
    }
}
#[cfg(windows)]
fn held_by_us(_: &mut Leaf<'_>, path: &Path) -> std::result::Result<bool, Fault> {
    Ok(matches!(judge(path, None, false), Ok(Seen::Ours(_))))
}
/// Windows: lock FILE (SAVED[0]) at its lock name (SAVED[1]): made whole,
/// never over another; one there judged (`judge`), and somebody else's asked
/// about (`ask-user-about-lock`). When none can be made, one message
/// (`not_locked`), and editing goes on, as in GNU; one that says, when
/// SAVED[2] is t, that the lock the user chose to take is already removed.
#[cfg(windows)]
fn acquire(cx: &mut Leaf<'_>, _: Value, saved: &[Value]) -> Next {
    if saved[1] == Value::NIL { return Ok(Step::Done(Value::NIL)); }
    let path = super::fileio::file_name_path(cx, saved[1])?;
    let taken = saved.get(2).copied().unwrap_or(Value::NIL);
    let not_locked = |cx: &mut Leaf<'_>, why: &str| not_locked(cx, saved[0], &why_not(taken == Value::TRUE, why));
    let Some(ours) = lock_host() else { return not_locked(cx, "Windows gives this computer no name") };
    let identity = identity(cx, &ours)?;
    // Longer, it could not be read back (`judge`), so never released.
    if identity.len() > 8192 { return not_locked(cx, "its owner's name is too long for a lock"); }
    // A lock there, then gone or removed, is tried again; not forever.
    for _ in 0..8 {
        let Err(made) = host::make_lock(&path, &identity) else { return Ok(Step::Done(Value::NIL)) };
        // Whatever kept it from being made (no right to make the file beside
        // it, too, may come first), a lock there is judged and asked about.
        let there = host::c_number(&made) == Some(libc::EEXIST);
        let (diagnostic, shown) = match judge(&path, Some(&ours), false) {
            Ok(Seen::Free) if there => continue,
            Ok(Seen::Free) => return not_locked(cx, &host::words(&made)),
            Err(_) if !there => return not_locked(cx, &host::words(&made)),
            Ok(Seen::Ours(_)) => return Ok(Step::Done(Value::NIL)),
            Ok(Seen::Other { diagnostic, shown, .. }) => (diagnostic, shown),
            Err(e) if host::c_number(&e) == Some(libc::EBUSY) => (b"a lock in use".to_vec(), None),
            Err(_) => (b"an unreadable lock".to_vec(), None),
        };
        let who = cx.make_string(diagnostic, false);
        let shown = shown.map_or(Value::NIL, |shown| cx.make_string(shown, false));
        // Ours could not be made for another reason: a steal would leave no lock at all.
        let cannot = if there { Value::NIL } else { cx.string(&host::words(&made)) };
        return call(cx, "ask-user-about-lock", vec![saved[0], who], attack, vec![saved[1], saved[0], shown, cannot, taken]);
    }
    not_locked(cx, "its lock kept changing")
}
/// Windows: what `ask-user-about-lock` said, RESULT, of the lock at SAVED[0]
/// of the file SAVED[1], as it was shown (SAVED[2], `shown`): nil edits on
/// without a lock; t takes it, removing it only while it is still the file
/// and text shown, then locks as before. One changed meanwhile is asked about
/// again; one that could not be read is not taken; nor one whose place ours
/// could not take (SAVED[3], why ours could not be made), which would leave
/// no lock at all. No exchange at once: between the removal and the making,
/// another may make one, which is asked about, never overwritten. Every
/// message after a removal the user chose (SAVED[4] t) says it was done.
#[cfg(windows)]
fn attack(cx: &mut Leaf<'_>, result: Value, saved: &[Value]) -> Next {
    let taken = saved[4] == Value::TRUE;
    let not_locked = |cx: &mut Leaf<'_>, why: &str| not_locked(cx, saved[1], &why_not(taken, why));
    if result == Value::NIL {
        return if taken { not_locked(cx, "the lock made there since is kept, as you chose") } else { Ok(Step::Done(Value::NIL)) };
    }
    if saved[3] != Value::NIL {
        let why = String::from_utf8_lossy(&cx.string_bytes(saved[3])?).into_owned();
        return not_locked(cx, &format!("{why}; the other lock is left, as ours could not take its place"));
    }
    if saved[2] == Value::NIL { return not_locked(cx, "its lock cannot be shown to be the one you were asked about, so it is not taken"); }
    let path = super::fileio::file_name_path(cx, saved[0])?;
    let shown_then = cx.string_bytes(saved[2])?;
    // Gone or changed since it was shown: nothing removed, and locking asks again.
    let removed = match still(&path, &shown_then) {
        Ok(Some(held)) => match held.remove() {
            Ok(()) => true,
            Err(e) => return not_locked(cx, &host::words(&e)),
        },
        Ok(None) => false,
        Err(e) => return not_locked(cx, &host::words(&e)),
    };
    let taken = if taken || removed { Value::TRUE } else { Value::NIL };
    acquire(cx, Value::NIL, &[saved[1], saved[0], taken])
}
/// Windows: why no lock was made, WHY, as the user is told: first, when
/// TAKEN, that the lock they chose to take is already removed, as it is.
#[cfg(windows)]
fn why_not(taken: bool, why: &str) -> String {
    if taken { format!("the lock you chose to take was removed, but ours was not made in its place: {why}") } else { why.to_owned() }
}
/// Windows: no lock made for FILE, as WHY says: one message (decision 4),
/// and editing goes on without a lock, as in GNU, which says nothing.
#[cfg(windows)]
fn not_locked(cx: &mut Leaf<'_>, file: Value, why: &str) -> Next {
    let format = cx.string("Could not lock %s, so other editors are not warned: %s");
    let why = cx.string(why);
    call(cx, "message", vec![format, file, why], nil_done, vec![])
}

fn current_truename(cx: &mut Leaf<'_>) -> Out {
    let current = cx.current_buffer()?;
    Ok(cx.visit_truename(current).map_or(Value::NIL, |name| match std::str::from_utf8(&name) {
            // The truename a buffer records is a string, as bset_current recorded it.
            Ok(text) => cx.string(text),
            Err(_) => super::fileio::file_name_value(cx, &name),
        }))
}

defsubr! { name = "lock-buffer", gnu = "filelock.c:725", effect = Global,
fn lock_buffer(cx; optional file: Value) -> Step {
    let file = if file == Value::NIL { current_truename(cx)? } else { cx.string_view(file)?; file };
    let state = cx.buffer_modification(Value::NIL)?;
    if file == Value::NIL || state.modiff <= state.save_modiff { return Ok(Step::Done(Value::NIL)); }
    dispatch(cx, file, 1, nil_done)
}}
defsubr! { name = "unlock-buffer", gnu = "filelock.c:744", effect = Global,
fn unlock_buffer(cx) -> Step {
    let state = cx.buffer_modification(Value::NIL)?;
    if state.modiff <= state.save_modiff { return Ok(Step::Done(Value::NIL)); }
    let file = current_truename(cx)?;
    if file == Value::NIL { return Ok(Step::Done(Value::NIL)); }
    dispatch(cx, file, 2, nil_done)
}}
defsubr! { name = "lock-file", gnu = "filelock.c:677", effect = Global,
fn lock_file(cx, file: Value) -> Step {
    cx.string_view(file)?;
    dispatch(cx, file, 1, query_done)
}}
defsubr! { name = "unlock-file", gnu = "filelock.c:700", effect = Global,
fn unlock_file(cx, file: Value) -> Step {
    cx.string_view(file)?;
    dispatch(cx, file, 2, nil_done)
}}
defsubr! { name = "file-locked-p", gnu = "filelock.c:770", effect = Global,
fn file_locked_p(cx, filename: Value) -> Step { dispatch(cx, filename, 0, query_done) }}

fn default_lock_path(path: &Path) -> std::io::Result<std::path::PathBuf> {
    let name = path.file_name().ok_or_else(|| host::c_error(libc::EINVAL))?;
    let mut lock_name = std::ffi::OsString::from(".");
    lock_name.push(name);
    lock_name.push(".lock");
    Ok(path.parent().unwrap_or_else(|| Path::new(".")).join(lock_name))
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    use std::fmt::Write as _;
    let mut hex = String::with_capacity(64);
    for b in sha2::Sha256::digest(bytes) {
        let _ = write!(hex, "{b:02x}");
    }
    hex
}

fn replace_with_lock(cx: &mut Leaf<'_>, lock: Value, saved: &[Value]) -> Next {
    let file = saved[0];
    let file_path = super::fileio::file_name_path(cx, file)?;
    let temp_path = super::fileio::file_name_path(cx, saved[1])?;
    let expected = cx.string_bytes(saved[2])?;
    let lock_path = if lock == Value::NIL {
        default_lock_path(&file_path).map_err(|e| io_fault(cx, "Locking file", file, e))?
    } else {
        super::fileio::file_name_path(cx, lock)?
    };
    let mut options = host::OpenOptions::new();
    options.read(true).write(true).create(true);
    let lock_file = host::open_output(&lock_path, &options)
        .map_err(|e| io_fault(cx, "Opening lock file", file, e))?;
    let _ = host::close_on_exec(&lock_file);
    let acquired = host::lock(&lock_file, host::Flock::TryExclusive)
        .map_err(|e| io_fault(cx, "Locking file", file, e))?;
    if !acquired {
        return Ok(Step::Done(cx.intern("locked")));
    }
    let current = match host::read_file(&file_path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(io_fault(cx, "Reading file", file, e)),
    };
    if sha256_hex(&current).as_bytes() != expected.as_slice() {
        return Ok(Step::Done(cx.intern("mismatch")));
    }
    host::rename(&temp_path, &file_path)
        .map_err(|e| io_fault(cx, "Renaming file", file, e))?;
    Ok(Step::Done(cx.intern("t")))
}

fn replace_temp_expanded(cx: &mut Leaf<'_>, temp: Value, saved: &[Value]) -> Next {
    let lock = saved[2];
    if lock == Value::NIL {
        replace_with_lock(cx, Value::NIL, &[saved[0], temp, saved[1]])
    } else {
        super::fileio::expanding(cx, lock, replace_with_lock, vec![saved[0], temp, saved[1]])
    }
}

fn replace_file_expanded(cx: &mut Leaf<'_>, file: Value, saved: &[Value]) -> Next {
    super::fileio::expanding(cx, saved[0], replace_temp_expanded, vec![file, saved[1], saved[2]])
}

// Atomically replace FILE with TEMP if FILE's raw bytes hash to EXPECTED-SHA256,
// expanding relative paths against `default-directory' and serializing the
// read-hash-check and rename under a non-blocking kernel flock(2) on optional
// LOCK (defaulting to sibling .<basename>.lock).  Return t on success,
// `mismatch' when FILE changed, or `locked' when another live process holds LOCK.
defsubr! { name = "romacs-file-replace-if-unchanged", gnu = "romacs:filelock", effect = Global,
fn romacs_file_replace_if_unchanged(
    cx, file: Value, temp: Value, expected_sha256: Value; optional lock: Value
) -> Step {
    cx.string_bytes(expected_sha256)?;
    super::fileio::expanding(cx, file, replace_file_expanded, vec![temp, expected_sha256, lock])
}}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn a_lock_text_reads_as_gnu_reads_it() {
        let lock = parse(b"alice@PC.windows.123").unwrap();
        assert_eq!((lock.user(), lock.host(), lock.pid), (&b"alice"[..], &b"PC.windows"[..], 123));
        assert_eq!(lock.diagnostic(), b"alice@PC.windows (pid 123)");
        let lock = parse(b"a@b@host.example.-7:1797017902").unwrap();
        assert_eq!((lock.user(), lock.host(), lock.pid), (&b"a@b"[..], &b"host.example"[..], -7));
        assert!(parse("u@h.9\u{f022}5".as_bytes()).is_some());
        for bad in [&b""[..], b"garbage", b"u@host", b"u@host.x", b"u@host.12:x", b"u@host.12:3x", b"u@host.12 "] {
            assert!(parse(bad).is_none(), "{}", String::from_utf8_lossy(bad));
        }
    }
}
