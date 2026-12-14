use romacs_vm::{Fixed, Form, Rooted, Vm};
use std::io::{BufRead, Read, Write};

fn main() {
    if let Err(e) = main_result() {
        // HOST(escape): stdout and stderr are sends another process reads
        eprintln!("romacs-vm: {e}");
        // HOST(escape): ends the process: its parent sees the status
        std::process::exit(1);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Output { Value, HeapStats, Ir }

fn main_result() -> Result<(), String> {
    let mut args: Vec<_> = std::env::args().skip(1).collect();
    let has = |option| args.iter().any(|arg| arg == option);
    let source = has("--source");
    let stream = has("--eval-stream");
    let session_stats = has("--session-stats");
    let output = if has("--dump-ir") { Output::Ir }
        else if has("--heap-stats") { Output::HeapStats }
        else { Output::Value };
    args.retain(|a| !matches!(a.as_str(), "--source" | "--eval-stream" | "--session-stats" | "--heap-stats" | "--dump-ir"));
    if source && stream {
        return Err(
            "--source and --eval-stream are exclusive; stream clients send {source: TEXT}".into(),
        );
    }
    if stream && output == Output::Ir {
        return Err("--eval-stream and --dump-ir are exclusive".into());
    }
    let mut vm = Vm::new();
    // Load the prelude before a low GC floor can slow it down. An IR
    // dump lists every function and should only contain the input's own.
    if source && output != Output::Ir { vm.install_lisp_prelude()?; }
    configure(&mut vm, &args)?;
    if stream { serve(&mut vm, output, session_stats) } else { run_once(&mut vm, source, output) }
}

fn configure(vm: &mut Vm, args: &[String]) -> Result<(), String> {
    for pair in args.chunks(2) {
        if pair.len() == 2 && pair[0] == "--gc-floor" {
            vm.set_collection_floor(pair[1].parse().map_err(|_| "invalid GC floor")?);
            continue;
        }
        if pair.len() != 2 || pair[0] != "--special" {
            return Err(
                "usage: romacs-vm [--source | --eval-stream | --dump-ir] [--heap-stats] [--session-stats] [--gc-floor OBJECTS] [--special NAME=INTEGER]... < already-read-form.json".into(),
            );
        }
        let (name, value) = pair[1]
            .split_once('=')
            .ok_or("special requires NAME=INTEGER")?;
        vm.declare_special(
            name,
            Fixed::integer(value.parse().map_err(|_| "invalid special integer")?)?,
        );
    }
    Ok(())
}

fn serve(vm: &mut Vm, mode: Output, session_stats: bool) -> Result<(), String> {
    // HOST(escape): stdout and stderr are sends another process reads
    let mut output = std::io::BufWriter::new(std::io::stdout().lock());
    // HOST(block): reads standard input, which waits on its writer
    for input in std::io::stdin().lock().lines() {
        let input = input.map_err(|e| e.to_string())?;
        let response = match respond(vm, &input, mode) {
            Ok(value) => value,
            Err(error) => serde_json::json!({"error": error}),
        };
        writeln!(output, "{response}").map_err(|e| e.to_string())?;
        // A control client must receive this reply before sending another
        // request; no EOF-dependent buffering or batch-only fast path.
        output.flush().map_err(|e| e.to_string())?;
    }
    if session_stats {
        let s = vm.heap_stats();
        // HOST(escape): stdout and stderr are sends another process reads
        eprintln!(
            "{}",
            serde_json::json!({"collections":s.collections,"allocations":s.allocations,"reclaimed":s.reclaimed,"live_objects":s.live_objects})
        );
    }
    Ok(())
}

fn respond(vm: &mut Vm, input: &str, mode: Output) -> Result<serde_json::Value, String> {
    let request: serde_json::Value = serde_json::from_str(input).map_err(|e| e.to_string())?;
    if request.is_object() && request.get("string").is_none() && request.get("vector").is_none() {
        return vm.submit(&request);
    }
    let value = evaluate(vm, request, mode)?;
    Ok(serde_json::json!({"value": value}))
}

fn run_once(vm: &mut Vm, source: bool, mode: Output) -> Result<(), String> {
    let mut input = String::new();
    // HOST(block): reads standard input, which waits on its writer
    std::io::stdin()
        .read_to_string(&mut input)
        .map_err(|e| e.to_string())?;
    let output = if source {
        evaluate_source(vm, &input, mode)?
    } else {
        evaluate(vm, serde_json::from_str(&input).map_err(|e| e.to_string())?, mode)?
    };
    if mode == Output::Ir {
        // HOST(escape): stdout and stderr are sends another process reads
        print!("{output}");
    } else {
        // HOST(escape): stdout and stderr are sends another process reads
        println!("{output}");
    }
    Ok(())
}

fn evaluate(vm: &mut Vm, request: serde_json::Value, mode: Output) -> Result<String, String> {
    if let Some(source) = request.get("source") {
        return evaluate_source(vm, source.as_str().ok_or("source must be a string")?, mode);
    }
    let form = Form::from_json(request)?;
    if mode == Output::Ir {
        let function = vm.compile(&form)?;
        return vm.dump_ir(function);
    }
    let value = vm.eval_form(&form)?.root();
    finish(vm, &value, mode)
}

fn evaluate_source(vm: &mut Vm, source: &str, mode: Output) -> Result<String, String> {
    if mode == Output::Ir {
        let function = vm.compile_source(source)?;
        return vm.dump_ir(function);
    }
    let value = vm.eval_source(source)?.root();
    finish(vm, &value, mode)
}

fn finish(vm: &mut Vm, value: &Rooted, mode: Output) -> Result<String, String> {
    let output = value.get(vm)?.display()?;
    if mode == Output::HeapStats {
        let allocated = vm.heap_stats();
        // The rooted result stays live through this collection, as before.
        vm.collect_garbage();
        let live = vm.heap_stats();
        // HOST(escape): stdout and stderr are sends another process reads
        eprintln!(
            "{{\"allocations\":{},\"collections_during_run\":{},\"reclaimed\":{},\"live_objects\":{},\"live_bytes\":{},\"capacity_bytes\":{}}}",
            allocated.allocations,
            allocated.collections,
            live.reclaimed,
            live.live_objects,
            live.live_bytes,
            live.capacity_bytes
        );
    }
    Ok(output)
}
