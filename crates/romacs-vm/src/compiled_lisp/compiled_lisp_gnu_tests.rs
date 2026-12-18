//! A closure a unit installs, as GNU's Lisp sees it (romacs#364): what
//! branches on compiled code takes the compiled branch, and what reads GNU
//! byte code (disassembly, `cl-print`'s compiled styles, help) never reads
//! its slots as such (ledger/divergences VM2-BYTECODE1).
use super::*;
use std::path::{Path, PathBuf};

/// A VM booted as GNU batch from source (`tests/support/gnu_lisp.rs`).
fn gnu_batch() -> crate::Result<Vm> {
    let lisp = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../lisp");
    let path = load_path(&lisp)?;
    let bootstrap = path.iter().map(|dir| dir.join("romacs-loadup-bootstrap.el")).find(|file| file.is_file())
        .ok_or_else(|| format!("no romacs-loadup-bootstrap.el on the load path {path:?}"))?;
    let mut vm = Vm::new();
    vm.eval_source("(setq noninteractive t)")?;
    vm.set_frame_geometry(80, 25, 1, 1)?;
    vm.set_load_path(&path)?;
    vm.install_lisp_prelude()?;
    vm.load_file(&bootstrap)?;
    Ok(vm)
}

/// The runtime tree's load path over LISP (lisp/bundled.json): LISP, its
/// directories in order, then each bundled package.
fn load_path(lisp: &Path) -> crate::Result<Vec<PathBuf>> {
    let file = lisp.join("bundled.json");
    let failed = |what: &dyn std::fmt::Display| format!("{}: {what}", file.display());
    let text = std::fs::read_to_string(&file).map_err(|e| failed(&e))?;
    let layout: serde_json::Value = serde_json::from_str(&text).map_err(|e| failed(&e))?;
    let packages = lisp.join(layout["packages"].as_str().ok_or_else(|| failed(&"no packages directory"))?);
    let directories = layout["directories"].as_array().ok_or_else(|| failed(&"no directories"))?.iter()
        .map(|name| name.as_str().map(|name| lisp.join(name)).ok_or_else(|| failed(&format!("directory {name} is not a name"))))
        .collect::<crate::Result<Vec<_>>>()?;
    let mut bundled: Vec<PathBuf> = std::fs::read_dir(&packages).into_iter().flatten().flatten()
        .map(|entry| entry.path()).filter(|dir| dir.is_dir()).collect();
    bundled.sort();
    Ok(std::iter::once(lisp.to_path_buf()).chain(directories).filter(|dir| dir.is_dir()).chain(bundled).collect())
}

fn eval(vm: &mut Vm, source: &str) -> String {
    match vm.eval_source(source) {
        Ok(value) => value.display().unwrap(),
        Err(error) => format!("ERROR {error}"),
    }
}

#[test]
fn gnu_lisp_takes_a_units_closures_as_compiled() -> crate::Result<()> {
    let mut vm = gnu_batch()?;
    super::through_unit(&mut vm, "'(defalias 'gt-f (lambda (n) \"Add one to N.\" (+ n 1)))");
    super::through_unit(&mut vm, "'(defalias 'gt-cmd (let ((spec-var 5)) (lambda (x) (interactive (list spec-var)) x)))");
    eval(&mut vm, "(setq gt (symbol-function 'gt-f))");
    assert_eq!(eval(&mut vm, "(list (gt-f 1) (compiled-function-p gt) (byte-code-function-p gt)
        (interpreted-function-p gt) (cl-typep gt 'compiled-function) (and (cl-functionp gt) t)
        (cl-typep gt 'compiled-closure) (cl-typep gt 'closure)
        (pcase gt ((pred byte-code-function-p) 'byte-code) ((pred subrp) 'subr)
          ((pred compiled-function-p) 'compiled) (_ 'other))
        (help-function-arglist gt t))"), "(2 t nil nil t t t t compiled (n))");
    eval(&mut vm, "(progn (cl-defgeneric gt-kind (f))
        (cl-defmethod gt-kind ((_ compiled-function)) 'compiled)
        (cl-defmethod gt-kind ((_ interpreted-function)) 'interpreted)
        (cl-defgeneric gt-closure (f))
        (cl-defmethod gt-closure ((_ closure)) 'closure))");
    assert_eq!(eval(&mut vm, "(list (gt-kind gt) (gt-kind (lambda () 1)) (gt-closure gt) (gt-closure (lambda () 1)))"),
               "(compiled interpreted closure closure)");
    // `cl-print' in each style, `disassemble' and `describe-function' read
    // no byte code from it.
    assert_eq!(eval(&mut vm, "(mapcar (lambda (style) (let ((cl-print-compiled style)) (cl-prin1-to-string gt)))
        '(nil static disassemble raw))"),
        r##"("#<compiled-closure>" "#<compiled-closure>" "#<compiled-closure>" "#<compiled-closure>")"##);
    assert_eq!(eval(&mut vm, "(with-temp-buffer (disassemble gt (current-buffer))
        (list (and (string-search \"args: (n)\" (buffer-string)) t) (and (string-search \"no byte code\" (buffer-string)) t)))"), "(t t)");
    assert_eq!(eval(&mut vm, "(progn (describe-function 'gt-f)
        (with-current-buffer (help-buffer) (and (string-search \"compiled-closure\" (buffer-string)) t)))"), "t");
    // `byte-compile' finds it compiled already; `oclosure--copy' takes
    // the interpreted branch and signals on slot 1.
    assert_eq!(eval(&mut vm, "(list (eq (byte-compile 'gt-f) gt) (condition-case nil (oclosure--copy gt nil) (error 'signalled)))"), "(t signalled)");
    // Advice runs its interactive spec where the closure captured it.
    assert_eq!(eval(&mut vm, "(progn (advice-add 'gt-cmd :around (lambda (f &rest args) (apply f args)))
        (call-interactively 'gt-cmd))"), "5");
    Ok(())
}
