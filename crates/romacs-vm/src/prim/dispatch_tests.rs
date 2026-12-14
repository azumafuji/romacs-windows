use super::dispatch::no_collection;
use super::*;

#[test]
fn typed_faults_preserve_gnu_condition_and_data() {
    let mut vm = Vm::new();
    let symbol = vm.intern("fault-test-symbol");
    let other = vm.intern("fault-test-other");
    let count = Value::integer(3).unwrap();
    // GNU xsignal1/2/3 construct list1/2/3 (eval.c:2084-2098).
    // Distinct, nontrivial payloads detect omission, reordering or wrapping.
    let function = vm.list_value(&[symbol, other]);
    let cases = [
        (
            Fault::Wrong("integerp", symbol),
            "wrong-type-argument",
            vec![vm.intern("integerp"), symbol],
        ),
        (Fault::Circular(function), "circular-list", vec![function]),
        (
            Fault::Range(function, other),
            "args-out-of-range",
            vec![function, other],
        ),
        (
            Fault::Range3(function, other, count),
            "args-out-of-range",
            vec![function, other, count],
        ),
        (
            Fault::VoidFunction(function),
            "void-function",
            vec![function],
        ),
        (Fault::VoidVariable(symbol), "void-variable", vec![symbol]),
        (
            Fault::CyclicFunctionIndirection(symbol),
            "cyclic-function-indirection",
            vec![symbol],
        ),
        (
            Fault::WrongNumberOfArguments(function, count),
            "wrong-number-of-arguments",
            vec![function, count],
        ),
        (
            Fault::SettingConstant(Value::NIL),
            "setting-constant",
            vec![Value::NIL],
        ),
    ];
    // `(error MESSAGE)` carries a fresh string, so compare its text.
    let (condition, data) = vm.fault(Fault::Error("Marker does not point anywhere".into()));
    assert_eq!(condition, vm.intern("error"));
    let (message, tail) = vm.cons_pair(data).expect("proper condition data");
    assert_eq!(tail, Value::NIL, "extra condition data for error");
    assert_eq!(vm.source_string(message).unwrap(), "Marker does not point anywhere");
    for (fault, name, expected) in cases {
        let (condition, mut data) = vm.fault(fault);
        assert_eq!(condition, vm.intern(name), "condition for {name}");
        for value in expected {
            let (actual, tail) = vm.cons_pair(data).expect("proper condition data");
            assert_eq!(actual, value, "data element for {name}");
            data = tail;
        }
        assert_eq!(data, Value::NIL, "extra condition data for {name}");
    }
}

#[test]
fn fault_surface_has_typed_gnu_conditions() {
    // Keep additions representable as typed faults, not string diagnostics.
    let source = include_str!("../prim.rs");
    let faults = source
        .split("pub(crate) enum Fault {")
        .nth(1)
        .unwrap()
        .split("\n}")
        .next()
        .unwrap();
    for variant in [
        "VoidFunction",
        "VoidVariable",
        "CyclicFunctionIndirection",
        "Range3",
        "WrongNumberOfArguments",
        "SettingConstant",
    ] {
        assert!(
            faults.contains(&format!("{variant}(")),
            "missing typed Fault::{variant}"
        );
    }
}

defsubr! { name = "romacs--zero-arity-test", gnu = "data.c:688", effect = Pure,
fn zero_arity(cx) -> Value { Value::NIL }}

#[test]
fn zero_argument_declarations_count_only_lisp_parameters() {
    assert_eq!(zero_arity::DESC.min, 0);
    assert_eq!(zero_arity::DESC.max, Some(0));
    let mut vm = Vm::new();
    let Body::Leaf(body) = zero_arity::DESC.body else {
        panic!("expected leaf")
    };
    assert!(matches!(body(&mut Leaf::new(&mut vm), &[]), Ok(Value::NIL)));
}

/// `CHECK_LIST`: nil or a cons.
pub(crate) struct List(Value);
impl Arg for List {
    fn check(_: &Leaf<'_>, v: Value) -> std::result::Result<Self, Fault> {
        if v == Value::NIL || v.tag() == 3 { Ok(List(v)) } else { Err(Fault::Wrong("listp", v)) }
    }
}

defsubr! { name = "romacs--optional-leaf-test", gnu = "data.c:1", effect = Pure,
fn optional_leaf(cx, required: Integer; optional first: Value, second: List) -> Value {
    let tail = cx.cons(first, second.0);
    cx.cons(Value::expect_fixnum(required.0), tail)
}}
defsubr! { name = "romacs--many-leaf-test", gnu = "data.c:1", effect = Pure,
fn many_leaf(cx; rest args) -> Value { Value::expect_fixnum(args.len()) }}
defsubr! { name = "romacs--optional-call-test", gnu = "data.c:1", effect = Pure,
fn optional_call(cx, required: Integer; optional extra: Value) -> Step {
    Step::Done(extra)
}}
defsubr! { name = "romacs--many-call-test", gnu = "data.c:1", effect = Pure,
fn many_call(cx, required: Integer; rest args) -> Step {
    Step::Done(Value::integer(args.len()).unwrap())
}}
defsubr! { name = "romacs--mixed-leaf-test", gnu = "data.c:1", effect = Pure,
fn mixed_leaf(cx; optional extra: Value; rest args) -> Value {
    cx.cons(extra, Value::expect_fixnum(args.len()))
}}
defsubr! { name = "romacs--mixed-call-test", gnu = "data.c:1", effect = Pure,
fn mixed_call(cx; optional extra: Value; rest args) -> Step {
    Step::Done(cx.cons(extra, Value::integer(args.len()).unwrap()))
}}

fn arity_result(
    vm: &mut Vm,
    d: &PrimDesc,
    args: &[Value],
) -> std::result::Result<Value, Fault> {
    let mut cx = Leaf::new(vm);
    match d.body {
        Body::Leaf(f) => f(&mut cx, args),
        Body::Reader(_) => unreachable!("the arity fixtures declare no reading primitive"),
        Body::Call(f) => match f(&mut cx, args)? {
            Step::Done(v) => Ok(v),
            Step::Call { .. } | Step::Protected { .. } | Step::Again { .. } | Step::Handle { .. } | Step::Park { .. } | Step::Collect | Step::CollectIdle | Step::Safepoint | Step::ResumeLoad { .. } | Step::RetryLoad => panic!("expected immediate test result"),
        },
    }
}

#[test]
fn generated_arity_covers_optional_and_rest_arguments() {
    let optional = &optional_leaf::DESC;
    assert!(!optional.accepts(0));
    assert!(optional.accepts(1));
    assert!(optional.accepts(3));
    assert!(!optional.accepts(4));
    let rest = &many_call::DESC;
    assert!(!rest.accepts(0));
    assert!(rest.accepts(1));
    assert!(rest.accepts(usize::MAX));
}

#[test]
fn watcher_and_ordinary_calls_report_the_target_and_argument_count() {
    let mut vm = Vm::new();
    let subr = subr_named("identity").unwrap();
    let watcher = vm.intern("identity");
    let wrong_arity = vm.intern("wrong-number-of-arguments");
    let Err(Some(generated)) = vm.call_generated(subr, 0, 0) else {
        panic!("identity requires one argument");
    };
    assert!(call_native_watcher(&mut vm, watcher, &[Value::NIL, Value::TRUE]).is_err());
    let Some(crate::threaded::Escape::Signal(condition, data)) = vm.mutator.propagated_escape.take() else {
        panic!("missing watcher signal");
    };
    for ((signal, data), target, count) in [(generated, subr, 0), ((condition, data), watcher, 2)] {
        assert_eq!(signal, wrong_arity);
        let (function, tail) = vm.cons_pair(data).unwrap();
        assert_eq!(function, target);
        assert_eq!(vm.cons_pair(tail), Ok((Value::integer(count).unwrap(), Value::NIL)));
    }
}

#[test]
fn widened_arity_optional_defaults_and_checks_follow_parameter_order() {
    let mut vm = Vm::new();
    let one = Value::integer(1).unwrap();
    assert_eq!(
        (optional_leaf::DESC.min, optional_leaf::DESC.max),
        (1, Some(3))
    );
    for (args, expected) in [
        (vec![one], "(1 nil)"),
        (vec![one, one], "(1 1)"),
        (vec![one, one, Value::NIL], "(1 1)"),
    ] {
        let result = arity_result(&mut vm, &optional_leaf::DESC, &args);
        let Ok(value) = result else {
            panic!("optional leaf failed")
        };
        assert_eq!(vm.display(value).unwrap(), expected);
    }
    assert!(matches!(
        arity_result(&mut vm, &optional_leaf::DESC, &[Value::NIL, one, one]),
        Err(Fault::Wrong("integerp", Value::NIL))
    ));
    assert!(
        matches!(arity_result(&mut vm, &optional_leaf::DESC, &[one, one, one]),
        Err(Fault::Wrong("listp", v)) if v == one)
    );
    assert_eq!(
        (optional_call::DESC.min, optional_call::DESC.max),
        (1, Some(2))
    );
    assert!(matches!(
        arity_result(&mut vm, &optional_call::DESC, &[one]),
        Ok(Value::NIL)
    ));
    assert!(
        matches!(arity_result(&mut vm, &optional_call::DESC, &[one, one]), Ok(v) if v == one)
    );
}

#[test]
fn widened_arity_many_and_optional_many_work_for_both_tiers() {
    let mut vm = Vm::new();
    let one = Value::integer(1).unwrap();
    for (d, required) in [(&many_leaf::DESC, 0), (&many_call::DESC, 1)] {
        assert_eq!((d.min, d.max), (required, None));
        for count in [0, 1, 32] {
            let args = vec![one; required + count];
            assert!(
                matches!(arity_result(&mut vm, d, &args), Ok(v) if v.index_value() == Some(count))
            );
        }
    }
    for d in [&mixed_leaf::DESC, &mixed_call::DESC] {
        assert_eq!((d.min, d.max), (0, None));
        for (args, expected) in [
            (vec![], "(nil . 0)"),
            (vec![one], "(1 . 0)"),
            (vec![one; 4], "(1 . 3)"),
        ] {
            let Ok(v) = arity_result(&mut vm, d, &args) else {
                panic!("mixed arity failed")
            };
            assert_eq!(vm.display(v).unwrap(), expected);
        }
    }
}

// Exercise the build-time declaration parser with the same runtime harness.
mod arity_registry {
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/build/registry.rs"));

    /// A site leaf has no activation. A primitive that reads the stack
    /// must keep its frame with a callback, whether fallible or infallible.
    fn check_stack_readers(path: &Path, text: &str) {
        let ts = tokens(path, text);
        for (i, pair) in ts.windows(2).enumerate() {
            if pair[0].text != "defsubr" || pair[1].text != "!" { continue; }
            let row = declaration(path, &ts, i, "", "");
            let quiet = matches!(row.effect.as_str(), "Pure" | "Reads")
                || crate::prim::SITE_WRITERS.contains(&row.name.as_str());
            if !quiet { continue; }

            let mut group = Header { tokens: &ts, pos: i + 2, path, line: row.line };
            group.group();
            let form = &ts[i + 3..group.pos];
            let reads_stack = form.windows(2).any(|p| p[0].text == "."
                && (p[1].text.starts_with("backtrace") || p[1].text == "inspect_frames"));
            if !reads_stack { continue; }

            let result = form.iter().take_while(|t| t.text != "{").last().map(|t| t.text);
            assert!(matches!(result, Some("Step" | "Next")),
                "{}:{}: stack reader {} must be a Step primitive", path.display(), row.line, row.name);
            let descriptor = crate::prim::GENERATED.iter().find(|d| d.name == row.name);
            assert!(descriptor.is_some_and(|d| matches!(d.body, crate::prim::Body::Call(_))),
                "{}:{}: stack reader {} compiled without a call frame", path.display(), row.line, row.name);
        }
    }

    #[test]
    fn stack_readers_keep_their_frame() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/prims");
        for path in rust_files(&dir) {
            check_stack_readers(&path, &fs::read_to_string(&path).unwrap());
        }
    }

    #[test]
    #[should_panic(expected = "stack reader probe must be a Step primitive")]
    fn a_stack_reader_in_a_leaf_is_rejected() {
        check_stack_readers(Path::new("probe.rs"), r#"defsubr! {
            name = "probe", gnu = "eval.c:1", effect = Reads,
            fn probe(context) { Ok(context.inspect_frames()) }
        }"#);
    }

    #[test]
    #[should_panic(expected = "stack reader probe must be a Step primitive")]
    fn a_stack_reader_in_an_infallible_leaf_is_rejected() {
        check_stack_readers(Path::new("probe.rs"), r#"defsubr! {
            name = "probe", gnu = "eval.c:1", effect = Reads,
            fn probe(context) -> Value { context.inspect_frames() }
        }"#);
    }

    #[test]
    fn widened_arity_registry_accepts_optional_and_many() {
        for (signature, min, max) in [
            ("cx", 0, Some(0)),
            ("cx, required: Value; optional extra: Value", 1, Some(2)),
            ("cx, required: Value; rest args", 1, None),
            (
                "cx, required: Value; optional extra: Value; rest args",
                1,
                None,
            ),
            ("cx; optional first: List, second: Value,", 0, Some(2)),
            ("cx; rest args,", 0, None),
        ] {
            let source = format!(
                "defsubr! {{ name = \"arity-probe\", gnu = \"data.c:1\", effect = Pure, fn probe({signature}) {{ Ok(Value::NIL) }} }}"
            );
            let path = std::path::Path::new("arity-probe.rs");
            let ts = tokens(path, &source);
            let parsed = std::panic::catch_unwind(|| {
                declaration(path, &ts, 0, "probe", "arity-probe.rs")
            });
            assert!(
                parsed.is_ok(),
                "widened arity declaration must be accepted: {signature}"
            );
            let row = parsed.unwrap();
            assert_eq!(
                (row.arity, row.max),
                (min, max),
                "derived arity for {signature}"
            );
        }
    }

    #[test]
    fn widened_arity_registry_rejects_malformed_suffixes() {
        for signature in [
            "cx; optional",
            "cx; optional a: Value; optional b: Value",
            "cx; rest args; optional a: Value",
            "cx, a: Value; rest a",
        ] {
            let source = format!(
                "defsubr! {{ name = \"arity-probe\", gnu = \"data.c:1\", effect = Pure, fn probe({signature}) {{ Ok(Value::NIL) }} }}"
            );
            let path = std::path::Path::new("arity-probe.rs");
            let ts = tokens(path, &source);
            assert!(
                std::panic::catch_unwind(|| declaration(
                    path,
                    &ts,
                    0,
                    "probe",
                    "arity-probe.rs"
                ))
                .is_err(),
                "malformed signature accepted: {signature}"
            );
        }
    }
}

#[test]
#[cfg(debug_assertions)]
#[should_panic(expected = "a primitive leaf reached a collection point")]
fn leaf_guard_rejects_a_collection() {
    let mut vm = Vm::new();
    no_collection(&mut vm, |vm| vm.collect(&mut []));
}

#[test]
fn installed_prelude_defines_mapcar() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude_raw().unwrap();
    let v = vm
        .eval_source_raw("(mapcar (lambda (x) (* x x)) '(1 2 3))")
        .unwrap();
    assert_eq!(vm.display(v).unwrap(), "(1 4 9)");
}

#[test]
fn leaf_guard_passes_allocation() {
    let mut vm = Vm::new();
    let v = no_collection(&mut vm, |vm| Leaf::new(vm).cons(Value::NIL, Value::NIL));
    assert_eq!(vm.display(v).unwrap(), "(nil)");
}
