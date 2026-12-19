//! Measurement adapter only: a fresh VM per process, no subject changes.
//!
//! Two modes, and every report says which one produced it (R210):
//!
//! * COLD (default): `romacs-vm-census FILE LOADPATH...`. Nothing is
//!   preloaded; the raw-capability diagnostic the census has always measured.
//! * WARM: `romacs-vm-census --preload LINK ... -- FILE LOADPATH...`. Romacs's
//!   built-in Lisp prelude is installed, then each bootstrap-chain LINK (GNU
//!   `lisp/loadup.el` order) is loaded, stopping at the first link that fails,
//!   exactly as far as the chain reaches. Only then is FILE measured. The
//!   chain's steps and counters are cut from the report so they can never be
//!   counted as the target's progress, even when FILE is itself a chain link.
use romacs_vm::{LoadStep, LoadStepStatus, Vm};
use serde_json::{Value as Json, json};
use std::collections::{BTreeSet, HashMap};
use std::io::Write;
use std::path::{Path, PathBuf};

enum Link<'a> {
    File(&'a str),
    Form(&'a str),
}

fn options(mut args: &[String]) -> (Vec<Link<'_>>, bool, &[String]) {
    let mut links = Vec::new();
    let mut eager = false;
    loop {
        match args {
            [flag, input, rest @ ..] if flag == "--preload" => {
                links.push(Link::File(input));
                args = rest;
            }
            [flag, input, rest @ ..] if flag == "--preload-form" => {
                links.push(Link::Form(input));
                args = rest;
            }
            [flag, rest @ ..] if flag == "--eager-target" => {
                eager = true;
                args = rest;
            }
            [flag, rest @ ..] if flag == "--" => return (links, eager, rest),
            _ => return (links, eager, args),
        }
    }
}

fn file_entry(vm: &Vm, path: &Path, steps: &[LoadStep], failed: bool) -> Json {
    let mut own = steps.iter().filter(|step| vm.load_step_file(step).as_os_str() == path.as_os_str());
    let completed = own.clone().filter(|step| step.status == LoadStepStatus::Ok).count();
    let mut entry = json!({"file": path, "forms_completed": completed});
    if failed && let Some(step) = own.find(|step| step.status != LoadStepStatus::Ok) {
        entry["frontier"] = json!({
            "ordinal": step.ordinal, "line": step.line, "error": step.error,
            "source": step.source.as_deref().unwrap_or("").chars().take(200).collect::<String>(),
        });
    }
    entry
}

/// A form may load the same file several times. Combine its counts in
/// order of first appearance and keep failures even if the form caught them.
fn form_entry(vm: &Vm, form: &str, steps: &[LoadStep]) -> Json {
    let mut files = Vec::new();
    let mut counts = HashMap::new();
    let mut completed = 0_usize;
    for step in steps {
        let path = vm.load_step_file(step);
        let (forms, failed) = counts.entry(path.as_os_str()).or_insert_with(|| {
            files.push(path);
            (0_usize, false)
        });
        if step.status == LoadStepStatus::Ok {
            *forms += 1;
            completed += 1;
        } else {
            *failed = true;
        }
    }
    let loads: Vec<_> = files.into_iter().map(|path| {
        let (forms, failed) = counts[path.as_os_str()];
        json!({"file": path, "forms_completed": forms, "failed": failed})
    }).collect();
    let mut entry = json!({
        "file": "<preload form>", "kind": "form", "form": form,
        "forms_completed": completed, "executed_loads": loads,
    });
    if let Some(step) = steps.iter().find(|step| step.status != LoadStepStatus::Ok) {
        entry["frontier"] = json!({
            "file": vm.load_step_file(step), "ordinal": step.ordinal, "line": step.line, "error": step.error,
        });
    }
    entry
}

#[derive(Default)]
struct Chain {
    entries: Vec<Json>,
    panicked: bool,
}

impl Chain {
    fn bootstrap(vm: &mut Vm, links: &[Link<'_>]) -> Self {
        let mut chain = Self::default();
        if links.is_empty() { return chain; }

        // The prelude implements primitives GNU has before loadup.el.
        let prelude = vm.catching(|vm| vm.install_lisp_prelude().map(|_| ()));
        if matches!(prelude, Ok(Ok(()))) {
            for link in links {
                if !chain.load(vm, link) { break; }
            }
        } else {
            chain.panicked = prelude.is_err();
            chain.entries.push(json!({"file": "<vm2 lisp prelude>", "loaded": false, "forms_completed": 0}));
        }
        chain
    }

    fn load(&mut self, vm: &mut Vm, link: &Link<'_>) -> bool {
        let from = vm.load_steps().len();
        let (loaded, mut entry) = match link {
            Link::File(input) => {
                // HOST(std::fs, pure): bin adapter that builds no worlds
                let path = std::fs::canonicalize(input).unwrap_or_else(|_| PathBuf::from(input));
                let loaded = vm.catching(|vm| vm.load_file(&path).map(|_| ()));
                let failed = !matches!(loaded, Ok(Ok(())));
                (loaded, file_entry(vm, &path, &vm.load_steps()[from..], failed))
            }
            Link::Form(input) => {
                let loaded = vm.catching(|vm| vm.eval_source(input).map(|_| ()));
                (loaded, form_entry(vm, input, &vm.load_steps()[from..]))
            }
        };
        self.panicked = loaded.is_err();
        let result = loaded.unwrap_or_else(|_| Err("panic while loading bootstrap chain".into()));
        let ok = result.is_ok();
        entry["loaded"] = ok.into();
        if let Err(error) = result {
            entry["error"] = error.chars().take(400).collect::<String>().into();
        }
        self.entries.push(entry);
        ok
    }
}

fn steps(report: &Json) -> &[Json] {
    report["steps"].as_array().map_or(&[], Vec::as_slice)
}

fn measure(vm: &mut Vm, file: &Path, chain: Chain, eager: bool) -> Json {
    if eager && !chain.panicked {
        vm.eval_source("(fset 'internal-macroexpand-for-load (lambda (form &rest ignored) form))")
            .expect("install census-only eager counterfactual identity after bootstrap");
    }
    let warm = !chain.entries.is_empty();
    let before = warm.then(|| vm.load_report());
    // Use the real loader so reader and compiler error text survives.
    // A VM that panicked during bootstrap is never measured.
    let result = if chain.panicked { None } else {
        vm.catching(|vm| vm.load_file(file).map(|_| ())).ok()
    };
    let mut report = vm.load_report();
    if let Some(before) = before {
        if let Some(target) = report["steps"].as_array_mut() {
            target.drain(..steps(&before).len().min(target.len()));
        }
        for counter in ["completed_forms", "completed_files"] {
            let count = report[counter].as_u64().unwrap_or(0);
            report[counter] = count.saturating_sub(before[counter].as_u64().unwrap_or(0)).into();
        }
        report["chain"] = Json::Array(chain.entries);
    }
    report["mode"] = if warm { "warm" } else { "cold" }.into();
    if eager {
        report["eager_target"] = true.into();
        report["measurement_regime"] = "eager_counterfactual".into();
    }
    report["file"] = file.to_string_lossy().into_owned().into();
    report["ok"] = matches!(result, Some(Ok(()))).into();
    match result {
        Some(Ok(())) => {}
        Some(Err(error)) => report["error"] = error.into(),
        None => report["panic"] = true.into(),
    }
    report["measurement"] = true.into();
    report
}

/// Follow the target's first failure through any nested loads it names.
fn diagnostic_source(report: &Json) -> Option<&str> {
    let mut failed = steps(report).iter().filter(|step| step["status"] != "ok");
    let mut cause = failed.find(|step| step["file"] == report["file"])?;
    for step in failed {
        let prefix = format!("{}: line {} form {}:", step["file"].as_str().unwrap_or(""), step["line"], step["ordinal"]);
        if cause["error"].as_str().unwrap_or("").contains(&prefix) { cause = step; }
    }
    cause["source"].as_str()
}

/// Completed steps keep no text. Scan every file a step was read from
/// for candidate ASCII symbol names, whatever the file's coding.
fn candidates(report: &Json) -> BTreeSet<String> {
    let files: BTreeSet<_> = steps(report).iter().filter_map(|step| step["file"].as_str()).collect();
    let mut tokens = BTreeSet::new();
    for file in files {
        let bytes = romacs_vm::host::read_file(file).unwrap_or_default();
        let text = String::from_utf8_lossy(&bytes);
        for token in text.split(|c: char| !c.is_ascii_alphanumeric() && !"-+*/<>=!?_:".contains(c)) {
            if token.as_bytes().first().is_some_and(u8::is_ascii_alphabetic) {
                tokens.insert(token.to_owned());
            }
        }
    }
    tokens
}

fn replay(vm: &mut Vm, form: &str) -> Option<String> {
    let result = vm.catching(|vm| vm.eval_source(form).and_then(romacs_vm::Local::display)).ok()?;
    Some(result.unwrap_or_else(|error| error))
}

fn diagnose(vm: &mut Vm, report: &mut Json) {
    if report["ok"] != false { return; }
    let Some(source) = diagnostic_source(report) else { return };
    let form = format!("(condition-case census--replay {source} (error census--replay))");
    let Some(text) = replay(vm, &form) else { return };
    let missing = matches!(text.as_str(), "(void-function)" | "void or non-function");
    report["diagnostic_condition"] = text.into();
    if !missing { return; }

    // Sentinels can change fboundp-sensitive behavior. Python treats this
    // second replay as a candidate, never a confirmed missing symbol.
    for token in candidates(report) {
        let marker = Json::String(format!("CENSUS-MISSING-FUNCTION:{token}"));
        let name = Json::String(token);
        let stub = format!("(let ((s (intern {name}))) (unless (fboundp s) (fset s (lambda (&rest census--args) (error {marker})))))");
        let _ = vm.eval_source(&stub);
    }
    if let Some(result) = replay(vm, &form) {
        report["candidate_replay"] = result.into();
    }
}

/// A VM that records its load steps in the GNU census oracle's batch regime.
fn census_vm() -> Vm {
    let mut vm = Vm::new();
    vm.record_load_steps(true);
    vm.eval_source("(setq noninteractive t)").unwrap();
    vm
}

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let (links, eager, args) = options(&args);
    // HOST(std::fs, pure): bin adapter that builds no worlds
    let file = std::fs::canonicalize(&args[0]).unwrap();
    let mut vm = census_vm();
    let paths = args[1..].iter().map(PathBuf::from).collect::<Vec<_>>();
    vm.set_load_path(&paths).unwrap();
    let chain = Chain::bootstrap(&mut vm, &links);
    let mut report = measure(&mut vm, &file, chain, eager);
    // Flush the measured verdict and counters before any diagnostic replay.
    // HOST(escape): stdout and stderr are sends another process reads
    println!("{report}");
    // HOST(escape): stdout and stderr are sends another process reads
    std::io::stdout().flush().unwrap();
    diagnose(&mut vm, &mut report);
    // HOST(escape): stdout and stderr are sends another process reads
    println!("{report}");
}
