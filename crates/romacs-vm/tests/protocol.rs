use romacs_vm::Vm;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
#[test]
fn typed_results_and_batches_preserve_errors_and_order() {
    let mut vm = Vm::new();
    let reply=vm.submit(&json!({"batch":[{"source":"(setq answer 7)"},{"source":"("},{"source":"(+ answer 2.5)"},{"source":"'[a 2]"}]})).unwrap();
    assert_eq!(
        reply["results"][0]["result"],
        json!({"type":"integer","value":7})
    );
    assert!(reply["results"][1]["error"].is_string());
    assert_eq!(reply["results"][2]["result"]["type"], "float");
    assert_eq!(reply["results"][2]["result"]["value"], 9.5);
    assert_eq!(
        reply["results"][3]["result"]["value"][0],
        json!({"type":"symbol","value":"a"})
    );
}
#[test]
fn identity_bearing_anchor_results_are_bare_opaque_tags() {
    let mut vm = Vm::new();
    for (source, expected) in [
        ("(make-marker)", json!({"type":"marker"})),
        ("(copy-marker 1)", json!({"type":"marker"})),
        ("(make-overlay 1 1)", json!({"type":"overlay"})),
        ("(current-buffer)", json!({"type":"buffer"})),
    ] {
        let reply = vm.submit(&json!({"source":source})).unwrap();
        assert_eq!(reply["result"], expected, "{source}: {reply}");
    }
}
#[test]
fn real_stream_registers_named_calls_invokes_and_exposes_ir() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_romacs-vm"))
        .arg("--eval-stream")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut send = |value: Value| -> Value {
        writeln!(input, "{value}").unwrap();
        input.flush().unwrap();
        let mut line = String::new();
        output.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    };
    assert_eq!(send(json!({"string": "abc"})), json!({"value": "\"abc\""}));
    assert_eq!(send(json!({"vector": [1, 2]})), json!({"value": "[1 2]"}));
    assert!(send(Value::Null)["error"].is_string());
    assert_eq!(send(json!(42)), json!({"value": "42"}));
    assert_eq!(send(json!({"source":"(defun named (x y) (+ x y))"}))["value"], "named");
    let handle = send(json!({"prepare":"named","arity":2}))["handle"].as_u64().unwrap();
    assert_eq!(
        send(json!({"invoke":handle,"args":[20,22]}))["result"],
        json!({"type":"integer","value":42})
    );
    send(json!({"source":"(defun named (x y) (- x y))"}));
    assert_eq!(send(json!({"invoke":handle,"args":[20,22]}))["result"]["value"], -2);
    assert!(send(json!({"ir_handle":handle}))["ir"].as_str().unwrap().contains("return r"));
    assert!(send(json!({"invoke":999_999,"args":[]}))["error"].is_string());
    drop(input);
    assert!(child.wait().unwrap().success());
}

#[test]
fn batch_messages_preserve_raw_octets_and_extended_characters() {
    let source = r#"(progn
        (setq message-log-max nil noninteractive t)
        (message "%s" "λ")
        (message "%s" (unibyte-string 192 193 255))
        (message "%s" (concat "λ" (unibyte-string 255)))
        (message "%s" (string #x110000))
        t)"#;
    let oracle = std::env::var("ROMACS_GNU_ORACLE").expect("pinned GNU oracle");
    let expected = Command::new(oracle)
        .args(["-Q", "--batch", "--eval", source])
        .output()
        .unwrap();
    assert!(expected.status.success(), "{expected:?}");
    assert_eq!(expected.stderr, b"\xce\xbb\n\xc0\xc1\xff\n\xce\xbb\xff\n\xf4\x90\x80\x80\n");

    let mut child = Command::new(env!("CARGO_BIN_EXE_romacs-vm"))
        .arg("--source")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(source.as_bytes()).unwrap();
    let actual = child.wait_with_output().unwrap();
    assert!(actual.status.success(), "{actual:?}");
    assert_eq!(actual.stdout, b"t\n");
    assert_eq!(actual.stderr, expected.stderr);
}
