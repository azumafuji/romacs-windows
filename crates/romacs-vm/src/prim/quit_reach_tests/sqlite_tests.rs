use super::*;

#[test]
fn sqlite_interrupts_a_long_statement() {
    let setup = "(setq db (sqlite-open))";
    let query = "\"WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM c WHERE x<200000) SELECT count(*) FROM c\"";
    reaches("sqlite-select", setup, &format!("(list db {query})"), "t");
    reaches("sqlite-execute", setup, &format!("(list db {query})"), "t");
    // A statement that writes and returns rows: its quit rolls the write
    // back, and the table holds none of its rows.
    let setup = "(progn (setq db (sqlite-open)) (sqlite-execute db \"CREATE TABLE t (x)\"))";
    let insert = "\"WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM c WHERE x<200000) INSERT INTO t SELECT x FROM c RETURNING x\"";
    reaches("sqlite-execute", setup, &format!("(list db {insert})"), "(equal (sqlite-select db \"SELECT count(*) FROM t\") '((0)))");
    // The same through sqlite-select, whose rows are polled only for a
    // statement that writes nothing: it quits, and the table holds none of
    // its rows, never both a quit and a committed write.
    reaches("sqlite-select", setup, &format!("(list db {insert})"), "(equal (sqlite-select db \"SELECT count(*) FROM t\") '((0)))");
    // A set's interrupted step ends the set: the next call does not start
    // it over from its first row.
    let setup = format!("(setq db (sqlite-open) set (sqlite-select db {query} nil 'set))");
    reaches("sqlite-next", &setup, "(list set)", "(and (null (sqlite-next set)) (null (sqlite-more-p set)))");
}

#[test]
fn sqlite_quits_before_loading_an_extension() {
    let (mut vm, signal) = busy_vm();
    eval(&mut vm, "(setq db (sqlite-open))");
    let path = std::env::temp_dir().join(format!("romacs-missing-extension-{}", std::process::id())).join("rot13.so");
    let call = prepare(&mut vm, "sqlite-load-extension", &format!("(list db {:?})", path.to_str().unwrap()));
    assert!(signal.interrupt());
    let outcome = invoke(&mut vm, call);
    assert!(quit_signalled(&mut vm, &outcome), "quit before entering the extension loader");
    assert!(!signal.due());
}

#[test]
fn sqlite_extension_cancel_reverts_the_loading_flag() {
    let (mut vm, _) = busy_vm();
    let db = eval(&mut vm, "(setq db (sqlite-open))");
    let conn = Leaf::new(&mut vm).sqlite_connection_of(db).unwrap_or_else(|_| panic!("open connection"));
    let path = std::env::temp_dir().join(format!("romacs-missing-extension-{}", std::process::id())).join("rot13.so");
    let args = format!("(list db {:?})", path.to_str().unwrap());
    let call = prepare(&mut vm, "sqlite-load-extension", &args);
    assert!(matches!(invoke(&mut vm, call), Ok(Value::NIL)), "a missing extension fails normally");
    assert!(!conn.extension_loading_enabled(), "a normal load attempt leaves loading disabled");

    for enabled in [false, true] {
        conn.set_extension_loading_for_test(enabled);
        let call = prepare(&mut vm, "sqlite-load-extension", &args);
        let (outcome, polls) = crate::quit::query_polls::count_once(2, || invoke(&mut vm, call));
        assert_eq!(conn.extension_loading_enabled(), enabled, "a canceled load restores the prior flag");
        assert_eq!(polls, 2, "the loader checks quit after enabling extension loading");
        assert!(outcome.is_err(), "the second check prevents entering the loader");
    }
}

/// sqlite-select polls between rows only a statement that writes nothing:
/// `SQLite` says which, once the statement is prepared.
#[test]
fn sqlite_select_tells_a_read_from_a_write() {
    let db = crate::sqlite::Connection::open(b":memory:", false, false, true).expect("an in-memory database");
    assert!(matches!(db.exec(b"CREATE TABLE t (x)", &crate::quit::NativeStop::never()), crate::sqlite::Step::Done));
    let readonly = |sql: &[u8]| db.prepare(sql).unwrap_or_else(|_| panic!("{} prepares", String::from_utf8_lossy(sql))).readonly();
    assert!(readonly(b"SELECT x FROM t"), "a select writes nothing");
    assert!(!readonly(b"INSERT INTO t VALUES (1) RETURNING x"), "an insert returning rows writes");
    assert!(readonly(b"EXPLAIN INSERT INTO t VALUES (1) RETURNING x"), "an EXPLAIN writes nothing");
}

/// A press that comes as a writing statement halts, its write committed,
/// is not that statement's quit: the call returns, its rows kept, and the
/// press goes to the form after it. The progress handler's ask is placed
/// at the statement's last instruction (`sqlite::PROGRESS_PERIOD`), its
/// check after the halt, through sqlite-select, sqlite-execute and a batch.
/// One instruction earlier, before the halt, the press still stops the
/// statement, which `SQLite` rolls back: a quit, and no row kept.
#[test]
fn sqlite_never_quits_with_its_write_kept() {
    use crate::quit::NativeStop;
    use crate::sqlite::{Connection, PROGRESS_PERIOD, Step};
    let rows = 7;
    let make = format!("CREATE TABLE src (x); CREATE TABLE dst (x); \
        WITH RECURSIVE c(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM c WHERE i<{rows}) INSERT INTO src SELECT i FROM c");
    let (returning, clear, copy) = ("INSERT INTO dst SELECT x FROM src RETURNING x", "DELETE FROM dst", "INSERT INTO dst SELECT x FROM src");
    // Each statement's instructions, unwatched, on the same tables.
    let never = NativeStop::never();
    let db = Connection::open(b":memory:", false, false, true).expect("an in-memory database");
    assert!(matches!(db.exec(make.as_bytes(), &never), Step::Done));
    let instructions = |sql: &str| {
        let mut statement = db.prepare(sql.as_bytes()).unwrap_or_else(|_| panic!("{sql} prepares"));
        while matches!(statement.step(&never), Step::Row) {}
        i32::try_from(statement.instructions()).expect("a short statement")
    };
    // In the order each runs on an empty table: a plain insert counts the same over rows.
    let (cleared, whole, copied) = (instructions(clear), instructions(returning), instructions(copy));
    assert!(cleared < copied, "the batch's first statement ends before its last one's ask");
    let listed = format!("({})", (1..=rows).map(|i| format!("({i})")).collect::<Vec<_>>().join(" "));
    let batch = format!("\"{clear}; {copy}\"");
    let select = format!("(list db \"{returning}\")");
    for (name, args, period, value) in [
        ("sqlite-select", select.clone(), whole - 1, None),
        ("sqlite-execute", select.clone(), whole - 1, None),
        ("sqlite-select", select.clone(), whole, Some(listed.clone())),
        ("sqlite-execute", select.clone(), whole, Some(listed.clone())),
        ("sqlite-execute-batch", format!("(list db {batch})"), copied, Some("t".to_string())),
    ] {
        let (mut vm, signal) = busy_vm();
        eval(&mut vm, &format!("(progn (setq db (sqlite-open)) (sqlite-execute-batch db \"{make}\"))"));
        let call = prepare(&mut vm, name, &args);
        let period = PROGRESS_PERIOD.with(|p| p.replace(period));
        assert!(signal.interrupt(), "a busy evaluator takes the press");
        let outcome = invoke(&mut vm, call);
        PROGRESS_PERIOD.with(|p| p.set(period));
        let shown = outcome.as_ref().map(|v| vm.display(*v).unwrap_or_default()).map_err(|_| quit_signalled(&mut vm, &outcome));
        let Some(value) = value else {
            assert_eq!(shown, Err(true), "{name}, asked before the halt: it quits");
            assert!(!signal.due(), "{name}: the quit took the press");
            vm.mutator.quit_unwinding = false;
            vm.mutator.propagated_escape = None;
            assert_eq!(vm.eval_source("(equal (sqlite-select db \"SELECT count(*) FROM dst\") '((0)))").unwrap().display().unwrap(), "t", "{name}: the write was rolled back");
            continue;
        };
        assert_eq!(shown, Ok(value), "{name}: the call returns its rows (Err(true): it quit with them kept)");
        assert!(signal.due(), "{name}: the press waits for the next poll");
        assert!(vm.eval_source_raw("(sqlite-select db \"SELECT count(*) FROM dst\")").is_err(), "{name}: the form after the call quits");
        assert!(!signal.due(), "{name}: that form took the press");
        vm.mutator.quit_unwinding = false;
        vm.mutator.propagated_escape = None;
        assert_eq!(vm.eval_source(&format!("(equal (sqlite-select db \"SELECT count(*) FROM dst\") '(({rows})))")).unwrap().display().unwrap(), "t", "{name}: the write was kept");
    }
}

/// A step that fails for its own reason with a press waiting is that error,
/// not the quit. On an empty `t (x UNIQUE)`, `INSERT OR FAIL ... (1), (1)`
/// keeps its first row, committed at the halt, and ends with the
/// constraint; the progress handler's ask is placed at the halt
/// (`sqlite::PROGRESS_PERIOD`). sqlite-execute signals the constraint,
/// sqlite-select ends its rows there and a batch returns nil: the row kept,
/// and the next form takes the press.
#[test]
fn a_sqlite_error_with_a_press_waiting_is_itself() {
    use crate::quit::NativeStop;
    use crate::sqlite::{Connection, PROGRESS_PERIOD, Step};
    let (make, insert) = ("CREATE TABLE t (x UNIQUE)", "INSERT OR FAIL INTO t VALUES (1), (1)");
    let never = NativeStop::never();
    let db = Connection::open(b":memory:", false, false, true).expect("an in-memory database");
    assert!(matches!(db.exec(make.as_bytes(), &never), Step::Done));
    let mut statement = db.prepare(insert.as_bytes()).unwrap_or_else(|_| panic!("{insert} prepares"));
    assert!(matches!(statement.step(&never), Step::Error(_)), "the second row conflicts");
    let whole = i32::try_from(statement.instructions()).expect("a short statement");
    drop(statement);
    for (name, ends) in [("sqlite-execute", None), ("sqlite-select", Some("nil")), ("sqlite-execute-batch", Some("nil"))] {
        let (mut vm, signal) = busy_vm();
        eval(&mut vm, &format!("(progn (setq db (sqlite-open)) (sqlite-execute db \"{make}\"))"));
        let call = prepare(&mut vm, name, &format!("(list db \"{insert}\")"));
        let period = PROGRESS_PERIOD.with(|p| p.replace(whole));
        assert!(signal.interrupt(), "a busy evaluator takes the press");
        let outcome = invoke(&mut vm, call);
        PROGRESS_PERIOD.with(|p| p.set(period));
        assert!(!quit_signalled(&mut vm, &outcome), "{name}: the constraint, not a quit");
        match ends {
            Some(value) => assert_eq!(outcome.as_ref().map(|v| vm.display(*v).unwrap_or_default()).ok().as_deref(), Some(value), "{name}"),
            None => assert!(matches!(outcome, Err(Fault::Signal(..))), "{name}: the constraint is signaled"),
        }
        assert!(signal.due(), "{name}: the press waits for the next poll");
        assert!(vm.eval_source_raw("(sqlite-select db \"SELECT count(*) FROM t\")").is_err(), "{name}: the form after the call quits");
        assert!(!signal.due(), "{name}: that form took the press");
        vm.mutator.quit_unwinding = false;
        vm.mutator.propagated_escape = None;
        assert_eq!(vm.eval_source("(equal (sqlite-select db \"SELECT count(*) FROM t\") '((1)))").unwrap().display().unwrap(), "t", "{name}: the first row was kept");
    }
}

/// A batch is prepared statement by statement from one buffer ended by a
/// NUL, which the library copies none of: running 20,000 statements raises
/// the most memory it has in use far less than the batch's size, where a
/// prepare given a length with no NUL would copy the rest of the batch for
/// each statement.
#[test]
fn a_sqlite_batch_is_not_copied_per_statement() {
    use crate::sqlite::{Connection, memory_highwater};
    if !crate::alone_tests::in_child() { return; }
    let db = Connection::open(b":memory:", false, false, true).expect("an in-memory database");
    let batch = "SELECT 1;".repeat(20_000);
    memory_highwater();
    let before = memory_highwater();
    assert!(matches!(db.exec(batch.as_bytes(), &crate::quit::NativeStop::never()), crate::sqlite::Step::Done));
    let peak = memory_highwater() - before;
    let bound = i64::try_from(batch.len() / 4).expect("a short batch");
    assert!(peak < bound, "SQLite's memory rose {peak} bytes over a batch of {}", batch.len());
}

/// An `SQLITE_INTERRUPT` the progress handler did not ask for (an SQL
/// function's own result code) is the statement's error, not the quit, with
/// a press waiting: sqlite-execute signals it and a batch returns nil, and
/// the next form takes the press.
#[test]
fn a_sqlite_interrupt_not_the_handler_s_is_an_error() {
    for (name, args, ends) in [("sqlite-execute", "(list db \"SELECT interrupt_itself()\")", None),
                               ("sqlite-execute-batch", "(list db \"SELECT 1; SELECT interrupt_itself();\")", Some("nil"))] {
        let (mut vm, signal) = busy_vm();
        let db = eval(&mut vm, "(setq db (sqlite-open))");
        Leaf::new(&mut vm).sqlite_connection_of(db).unwrap_or_else(|_| panic!("a database")).define_interrupt_itself();
        let call = prepare(&mut vm, name, args);
        assert!(signal.interrupt(), "a busy evaluator takes the press");
        let outcome = invoke(&mut vm, call);
        assert!(!quit_signalled(&mut vm, &outcome), "{name}: the function's interrupt, not a quit");
        match ends {
            Some(value) => assert_eq!(outcome.as_ref().map(|v| vm.display(*v).unwrap_or_default()).ok().as_deref(), Some(value), "{name}"),
            None => assert!(matches!(outcome, Err(Fault::Signal(..))), "{name}: the error is signaled"),
        }
        assert!(signal.due(), "{name}: the press waits for the next poll");
        assert!(vm.eval_source_raw("(sqlite-select db \"SELECT 1\")").is_err(), "{name}: the form after the call quits");
        vm.mutator.quit_unwinding = false;
        vm.mutator.propagated_escape = None;
    }
}

/// A batch steps past the blanks `sqlite3_exec` skips after a statement,
/// a vertical tab among them, before it prepares the next: both statements
/// run, through sqlite-execute-batch and sqlite-pragma.
#[test]
fn a_sqlite_batch_skips_the_blanks_sqlite3_exec_skips() {
    let (mut vm, _signal) = busy_vm();
    let form = "(let ((db (sqlite-open)) (vt (string 11)))
                  (list (sqlite-execute-batch db (concat \"SELECT 1;\" vt \"SELECT 2;\"))
                        (sqlite-pragma db (concat \"user_version = 7;\" vt \"SELECT 2;\"))
                        (sqlite-execute-batch db (concat \"CREATE TABLE a (x);\" vt \"CREATE TABLE b (x);\" vt))
                        (sqlite-select db \"SELECT count(*) FROM sqlite_master\")
                        (sqlite-select db \"PRAGMA user_version\")))";
    assert_eq!(vm.eval_source(form).unwrap().display().unwrap(), "(t t t ((2)) ((7)))");
}

/// A stop in a nested query recovered by the first step cannot turn a
/// later step's own `SQLITE_INTERRUPT` into a quit. The batch reports failure;
/// callers materializing a SELECT retain the row already delivered.
#[test]
fn a_sqlite_batch_s_stop_is_each_step_s_own() {
    let rows = "SELECT recover_nested() UNION ALL SELECT interrupt_itself()";
    let recovered = format!("(({}))", crate::sqlite::INTERRUPT);
    for (name, sql, expected) in [
        ("sqlite-execute-batch", "SELECT recover_nested(); SELECT interrupt_itself();", "nil"),
        ("sqlite-execute", rows, recovered.as_str()),
        ("sqlite-select", rows, recovered.as_str()),
    ] {
        let (mut vm, signal) = busy_vm();
        let db = eval(&mut vm, "(setq db (sqlite-open))");
        let connection = Leaf::new(&mut vm).sqlite_connection_of(db).unwrap_or_else(|_| panic!("a database"));
        connection.define_recover_nested();
        connection.define_interrupt_itself();
        let call = prepare(&mut vm, name, &format!(r#"(list db "{sql}")"#));
        assert!(signal.interrupt(), "a busy evaluator takes the press");
        let outcome = invoke(&mut vm, call);
        assert!(!quit_signalled(&mut vm, &outcome), "{name}: the later step's own interrupt");
        assert_eq!(outcome.as_ref().map(|v| vm.display(*v).unwrap_or_default()).ok().as_deref(), Some(expected), "{name}");
        assert!(signal.due(), "{name}: the press waits for the next form");
        vm.mutator.quit_unwinding = false;
    }
}
