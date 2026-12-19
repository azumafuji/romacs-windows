//! GNU editfns.c user identity: uids and accounts from the C library
//! (`user_db`), names from the launch environment as getenv sees it.
use super::{Fault, Kind, Leaf, Out, Value, Vm};

use crate::user_db::{self, Account};

/// getenv: the launch environment, which Lisp's setenv does not change.
fn launch_env(vm: &mut Vm, name: &str) -> Option<Vec<u8>> {
    let slot = vm.slot("initial-environment");
    crate::host::lisp_env(crate::host::EnvList::Initial, name.as_bytes());
    let mut tail = vm.untracked(slot, |vm| vm.variable_value(slot)).ok()?;
    let prefix = format!("{name}=");
    while let Ok((entry, rest)) = vm.cons_pair(tail) {
        if let Some(entry) = vm.str_view(entry)
            && let Some(value) = entry.bytes().strip_prefix(prefix.as_bytes()) { return Some(value.to_vec()); }
        tail = rest;
    }
    None
}

/// `USER_FULL_NAME`'s gecos field up to the first comma, with `&` replaced by
/// the capitalized login name (`AMPERSAND_FULL_NAME`).
fn full_name(account: &Account) -> String {
    let gecos = account.gecos.split(',').next().unwrap_or("");
    let mut login = account.name.clone();
    if let Some(first) = login.get_mut(0..1) { first.make_ascii_uppercase(); }
    gecos.replace('&', &login)
}

fn string(vm: &mut Vm, bytes: Vec<u8>) -> Value {
    let multibyte = crate::environment::multibyte(&bytes);
    vm.make_lisp_string(bytes, multibyte)
}

/// `init_editfns` on Windows: the login is LOGNAME's, USER's or USERNAME's,
/// else the account's; the real login the account's; the full name NAME's,
/// else "unknown", as Windows keeps none where GNU reads one. These name
/// the user for people; who the user is, `romacs-user-id` tells.
#[cfg(windows)]
pub(crate) fn initial_value(vm: &mut Vm, variable: &str) -> Value {
    let account = crate::host::own_account().map_or_else(|_| "unknown".to_owned(), |account| account.name);
    let text = match variable {
        "user-real-login-name" => account.into_bytes(),
        "user-login-name" => ["LOGNAME", "USER", "USERNAME"].iter().find_map(|name| launch_env(vm, name)).unwrap_or_else(|| account.into_bytes()),
        _ => launch_env(vm, "NAME").unwrap_or_else(|| b"unknown".to_vec()),
    };
    string(vm, text)
}

/// The error a user or group number is answered with on Windows, which
/// has none: no number is made up for a user.
fn no_numbers() -> Fault {
    Fault::Error("Windows has no user or group numbers: `romacs-user-id' names the user".into())
}

/// Which of the process's numbers.
#[derive(Clone, Copy)]
enum Number { User, RealUser, Group, RealGroup }

/// The process's number WHICH, as GNU's getuid and its kin give it.
#[cfg(unix)]
fn number(_cx: &mut Leaf<'_>, which: Number) -> Out {
    let n = match which {
        Number::User => user_db::effective_uid(),
        Number::RealUser => user_db::real_uid(),
        Number::Group => user_db::effective_gid(),
        Number::RealGroup => user_db::real_gid(),
    };
    Ok(Value::expect_fixnum(n))
}

/// On Windows no number is given: an error says so (`no_numbers`).
#[cfg(windows)]
fn number(_: &mut Leaf<'_>, _: Number) -> Out {
    Err(no_numbers())
}

// (romacs-user-id): who this process acts as, to compare by `equal' with
// the owner `file-attributes' gives: on Unix the effective user's number,
// as `user-uid'; on Windows the user's SID as text, as an owner is given
// there. An error when it cannot be told, never a stand-in.
defsubr! { name = "romacs-user-id", gnu = "romacs:identity", effect = Reads,
fn romacs_user_id(cx) { user_id(cx) }}

#[cfg(unix)]
fn user_id(cx: &mut Leaf<'_>) -> Out {
    number(cx, Number::User)
}

#[cfg(windows)]
fn user_id(cx: &mut Leaf<'_>) -> Out {
    let me = crate::host::me().map_err(|e| Fault::Error(format!("Who this process acts as cannot be told: {e}")))?.to_string();
    // S-1-0-0 is how `file-attributes` gives an owner it cannot read: never a user.
    if me == "S-1-0-0" { return Err(Fault::Error("Who this process acts as cannot be told: no one".into())); }
    Ok(cx.string(&me))
}

/// `init_editfns` for user-login-name, user-real-login-name and user-full-name.
#[cfg(unix)]
pub(crate) fn initial_value(vm: &mut Vm, variable: &str) -> Value {
    let (real, effective) = (user_db::real_uid(), user_db::effective_uid());
    let real_name = user_db::by_uid(real).map_or_else(|| "unknown".into(), |a| a.name);
    let login = launch_env(vm, "LOGNAME").or_else(|| launch_env(vm, "USER"))
        .unwrap_or_else(|| user_db::by_uid(effective).map_or_else(|| "unknown".into(), |a| a.name).into_bytes());
    match variable {
        "user-real-login-name" => string(vm, real_name.into_bytes()),
        "user-login-name" => string(vm, login),
        _ => {
            if let Some(name) = launch_env(vm, "NAME") { return string(vm, name); }
            // The claimed login name selects the account when it matches the
            // real user; otherwise the effective uid does.
            let account = if login == real_name.as_bytes() { std::str::from_utf8(&login).ok().and_then(user_db::by_name) }
                else { user_db::by_uid(effective) };
            let full = account.as_ref().map_or_else(|| "unknown".into(), full_name);
            string(vm, full.into_bytes())
        }
    }
}

/// data.c `cons_to_unsigned` into `uid_t`: on Windows no number is accepted.
fn uid_argument(cx: &Leaf<'_>, uid: Value) -> std::result::Result<u32, Fault> {
    if cfg!(windows) { return Err(no_numbers()); }
    cx.cons_to_u32(uid)
}

defsubr! { name = "user-login-name", gnu = "editfns.c:1115", effect = Reads,
fn user_login_name(cx; optional uid: Value) {
    if uid == Value::NIL {
        let symbol = cx.intern("user-login-name");
        return Ok(cx.variable_value(symbol)?.unwrap_or(Value::NIL));
    }
    let uid = uid_argument(cx, uid)?;
    Ok(user_db::by_uid(uid).map_or(Value::NIL, |a| cx.string(&a.name)))
}}

defsubr! { name = "user-real-login-name", gnu = "editfns.c:1144", effect = Reads,
fn user_real_login_name(cx) {
    let symbol = cx.intern("user-real-login-name");
    Ok(cx.variable_value(symbol)?.unwrap_or(Value::NIL))
}}

defsubr! { name = "user-uid", gnu = "editfns.c:1159", effect = Reads,
fn user_uid(cx) { number(cx, Number::User) }}

defsubr! { name = "user-real-uid", gnu = "editfns.c:1167", effect = Reads,
fn user_real_uid(cx) { number(cx, Number::RealUser) }}

defsubr! { name = "group-gid", gnu = "editfns.c:1193", effect = Reads,
fn group_gid(cx) { number(cx, Number::Group) }}

defsubr! { name = "group-real-gid", gnu = "editfns.c:1201", effect = Reads,
fn group_real_gid(cx) { number(cx, Number::RealGroup) }}

// group-name refuses anything but a number or cons before CONS_TO_INTEGER.
defsubr! { name = "group-name", gnu = "editfns.c:1175", effect = Reads,
fn group_name(cx, gid: Value) {
    if !matches!(cx.kind(gid), Kind::Integer | Kind::Bignum | Kind::Float | Kind::Cons) { return Err(Fault::Error("Invalid GID specification".into())); }
    let gid = uid_argument(cx, gid)?;
    Ok(crate::host::group_by_gid(gid, 16 * 1024).map_or(Value::NIL, |name| {
        let multibyte = crate::environment::multibyte(&name);
        cx.make_string(name, multibyte)
    }))
}}

defsubr! { name = "user-full-name", gnu = "editfns.c:1209", effect = Reads,
fn user_full_name(cx; optional uid: Value) {
    if uid == Value::NIL {
        let symbol = cx.intern("user-full-name");
        return Ok(cx.variable_value(symbol)?.unwrap_or(Value::NIL));
    }
    let account = match cx.kind(uid) {
        Kind::String | Kind::Bytes => user_db::by_name(&cx.string_text(uid)?),
        Kind::Integer | Kind::Bignum | Kind::Float => user_db::by_uid(uid_argument(cx, uid)?),
        _ => return Err(Fault::Error("Invalid UID specification".into())),
    };
    Ok(account.map_or(Value::NIL, |a| cx.string(&full_name(&a))))
}}

/// dired.c `Fsystem_users` and `Fsystem_groups`: the database's names, consed
/// as they are read, so last first.
fn account_names(cx: &mut Leaf<'_>, groups: bool) -> Value {
    crate::host::account_names(groups).into_iter().fold(Value::NIL, |list, name| {
        let multibyte = crate::environment::multibyte(&name);
        let name = cx.make_string(name, multibyte);
        cx.cons(name, list)
    })
}

defsubr! { name = "system-users", gnu = "dired.c:1147", effect = Reads,
fn system_users(cx) {
    let users = account_names(cx, false);
    if users != Value::NIL { return Ok(users); }
    // At least the current user is always known.
    let symbol = cx.intern("user-real-login-name");
    let name = cx.variable_value(symbol)?.unwrap_or(Value::NIL);
    Ok(cx.cons(name, Value::NIL))
}}

defsubr! { name = "system-groups", gnu = "dired.c:1168", effect = Reads,
fn system_groups(cx) -> Value { account_names(cx, true) }}

#[cfg(unix)]
#[test]
fn legacy_ids_share_unsigned_conversion_but_keep_their_own_type_checks() {
    let source = r"(list (equal (user-login-name 0) (user-login-name '(0 . 0)))
                         (equal (user-login-name 0) (user-login-name '(0 0 . 0)))
                         (equal (group-name 0) (group-name '(0 0 . -1)))
                         (equal (user-login-name 0) (user-login-name 0.0))
                         (condition-case e (user-login-name '(1 0 . 0)) (error (car e)))
                         (condition-case e (user-login-name 4294967296.0) (error (car e)))
                         (condition-case e (user-login-name 0.5) (error (car e)))
                         (condition-case e (group-name 'bad) (error e))
                         (condition-case e (user-full-name '(0 . 0)) (error e)))";
    let result = Vm::new().eval_source(source).and_then(crate::Local::display);
    assert_eq!(result.as_deref(), Ok(r#"(t t t t error error error (error "Invalid GID specification") (error "Invalid UID specification"))"#));
}
