//! Process file visits and startup switches in command-line order.
use romacs_vm::Vm;

/// Files named on the command line (`romacs FILE...`, the desktop entry's
/// `%F`), visited in order once the workspace exists; the last one is shown.
static FILES: std::sync::Mutex<Vec<std::path::PathBuf>> = std::sync::Mutex::new(Vec::new());

/// Queue FILE for the next workspace or session. Relative names stay relative: the
/// evaluator expands them against the current buffer's `default-directory`,
/// which starts as the process directory, where `romacs FILE` was typed.
///
/// # Panics
/// Panics if a thread has panicked while holding the file queue lock.
pub fn visit_at_startup(file: &str) {
    FILES.lock().unwrap().push(file.into());
}

/// Take every file [`visit_at_startup`] queued, leaving the queue empty.
pub(super) fn take_queued() -> Vec<std::path::PathBuf> {
    std::mem::take(&mut *FILES.lock().unwrap())
}

/// Visit FILES in order into the selected window with
/// `romacs-gui-visit-file` (startup.el). A file the evaluator refuses
/// (VM2-FILEIO1: not UTF-8, CRLF, ...) is reported in `*romacs visit errors*`
/// and the session continues; a missing file becomes an empty buffer visiting
/// it, as GNU's find-file does.
///
/// # Errors
/// Returns an error for an invalid switch argument, an unrepresentable
/// path, or a Lisp signal from a command, visit or position change.
pub fn visit_files(vm: &mut Vm, files: &[std::path::PathBuf]) -> Result<(), String> {
    visit_each(vm, files, true)
}

/// [`visit_files`] as startup.el's `process-file-arg` visits, for
/// --loadup: each buffer goes onto `romacs-gui-displayable-buffers` and
/// becomes current, and `romacs-gui-loadup-command-line-1` shows them.
pub(super) fn visit_startup_files(vm: &mut Vm, files: &[std::path::PathBuf]) -> Result<(), String> {
    visit_each(vm, files, false)
}

/// Visit FILES with their `+LINE[:COLUMN]` positions: into the selected
/// window when SELECT, by their true names, else with
/// `romacs-gui-visit-file-noselect`, which expands each name as GNU's
/// `process-file-arg' does and leaves the true name to `find-file-noselect'.
fn visit_each(vm: &mut Vm, files: &[std::path::PathBuf], select: bool) -> Result<(), String> {
    let mut position = None;
    let mut literal = false;
    let mut files = files.iter();
    while let Some(file) = files.next() {
        if !literal {
            if file == std::path::Path::new("--") {
                literal = true;
                continue;
            }
            if let Some(option) = file.to_str().and_then(StartupOption::parse) {
                let value = files.next().and_then(|v| v.to_str()).ok_or_else(|| format!("{} needs a UTF-8 argument", file.display()))?;
                vm.eval_source(&option.form(value)?)?;
                continue;
            }
            if let Some(value) = file.to_str().and_then(|s| s.strip_prefix('+')) {
                let parsed = value.split_once(':').map_or_else(
                    || parse_position_number(value).map(|line| (line, 0)),
                    |(line, column)| parse_position_number(line).zip(parse_position_number(column)),
                );
                if parsed.is_some() {
                    position = parsed;
                    continue;
                }
            }
        }
        if !select {
            let file = if file.is_absolute() { file.clone() } else { std::env::current_dir().map_err(|e| e.to_string())?.join(file) };
            let path = file.to_str().ok_or_else(|| format!("{}: file name is not UTF-8", file.display()))?;
            vm.eval_source(&format!("(romacs-gui-visit-file-noselect {})", lisp_string(path)))?;
            visit_position(vm, position.take(), false)?;
            continue;
        }
        let normalized = file.canonicalize().or_else(|_| {
            let absolute = if file.is_absolute() { file.clone() } else { std::env::current_dir()?.join(file) };
            Ok::<_, std::io::Error>(absolute.parent().and_then(|p| p.canonicalize().ok())
                .zip(absolute.file_name()).map(|(p, n)| p.join(n)).unwrap_or(absolute))
        }).map_err(|e| e.to_string())?;
        let file = &normalized;
        let name = file.file_name().map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.is_empty()).unwrap_or_else(|| file.to_string_lossy().into_owned());
        let path = romacs_vm::host::exact_text(file.as_os_str()).map_err(|_| format!("{}: file name is not UTF-8", file.display()))?;
        vm.eval_source(&format!("(romacs-gui-visit-file {} {})", lisp_string(&path), lisp_string(&name)))?;
        visit_position(vm, position.take(), true)?;
    }
    Ok(())
}

/// The command-line options startup.el `command-line-1' runs in order
/// with the file arguments (startup.el:2830-2905): `-l FILE', `-f
/// FUNCTION' and `--eval EXPRESSION', in their GNU spellings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartupOption { Load, Funcall, Eval, Restore }

impl StartupOption {
    #[must_use]
    pub fn parse(arg: &str) -> Option<Self> {
        match arg {
            "-l" | "-load" | "--load" => Some(Self::Load),
            "-f" | "-funcall" | "--funcall" | "-e" => Some(Self::Funcall),
            "-eval" | "--eval" | "-execute" | "--execute" => Some(Self::Eval),
            "--restore" => Some(Self::Restore),
            _ => None,
        }
    }

    /// Keep a switch and its operand together while routing a launch or
    /// ordering batch actions.  Even in batch, startup.el consumes the
    /// operands in command-line-{x,ns}-option-alist before ignoring them.
    #[must_use]
    pub fn takes_operand(arg: &str) -> bool {
        Self::parse(arg).is_some() || matches!(arg,
            "-bw" | "-NSAutoLaunch" | "-L" | "-directory" | "--directory" | "-insert" | "--insert" | "-file" | "--file" |
            "-find-file" | "--find-file" | "-visit" | "--visit" | "-d" | "-display" | "-name" |
            "-title" | "-T" | "-fn" | "-font" | "-ib" | "-g" | "-lsp" | "-geometry" | "-fg" |
            "-foreground" | "-bg" | "-background" | "-ms" | "-xrm" | "-cr" | "-bd" |
            "--border-width" | "--display" | "--name" | "--title" | "--font" | "--internal-border" |
            "--geometry" | "--foreground-color" | "--background-color" | "--mouse-color" | "--xrm" |
            "--cursor-color" | "--line-spacing" | "--border-color" | "--smid" | "--parent-id" |
            "-NXAutoLaunch" | "-NSHost" | "-_NSMachLaunch" | "-MachLaunch" | "-NXOpen" | "-NSOpen" |
            "-NXOpenTemp" | "-NSOpenTemp" | "-GSFilePath")
    }

    /// The form `command-line-1' evaluates for this option with VALUE:
    /// `-l' loads the true name of FILE in the directory Romacs started in
    /// when it is a regular file there, else lets `load' search
    /// `load-path'; `-f' runs
    /// a command as a command; `--eval' evaluates the expression its text
    /// starts with.
    fn form(self, value: &str) -> Result<String, String> {
        let text = lisp_string(value);
        Ok(match self {
            Self::Load => {
                let here = std::env::current_dir().map_err(|e| e.to_string())?.join(value);
                let file = match here.canonicalize() {
                    Ok(truename) if truename.is_file() => lisp_string(&romacs_vm::host::exact_text(truename.as_os_str()).map_err(|_| "startup file name is not UTF-8")?),
                    _ => text,
                };
                format!("(load {file} nil t)")
            }
            // Both say the startup screen is not wanted.
            Self::Funcall => format!("(let ((f (intern {text}))) (setq inhibit-startup-screen t) (if (commandp f) (command-execute f) (funcall f)))"),
            // GNU's check for text after the expression matches anywhere
            // (startup.el:2877), so any is ignored.
            Self::Eval => format!("(progn (setq inhibit-startup-screen t) (eval (car (read-from-string {text})) t))"),
            // A session image (lisp/session/restart/warm-restart.el), restored over what the
            // init made. A failure is reported and keeps the image; it never
            // ends the startup.
            Self::Restore => format!("(progn (setq inhibit-startup-screen t)
               (condition-case err (warm-restart-restore-image (expand-file-name {text} command-line-default-directory) t)
                 (error (message \"Session restore failed: %s; the image stays at %s\" (error-message-string err) {text}))))"),
        })
    }
}

/// Point to a `+LINE[:COLUMN]` POSITION in the visited buffer, and the
/// selected window's point with it when SELECT.
fn visit_position(vm: &mut Vm, position: Option<(u64, u64)>, select: bool) -> Result<(), String> {
    let Some((line, column)) = position else { return Ok(()) };
    if line > 0 {
        vm.eval_source(&format!("(goto-char (point-min)) (forward-line {})", line - 1))?;
    }
    if column > 0 { visit_column(vm, column - 1)?; }
    if select { vm.eval_source("(set-window-point (selected-window) (point))")?; }
    Ok(())
}

pub(super) fn parse_position_number(value: &str) -> Option<u64> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) { return None; }
    value.parse().ok()
}

/// startup.el's `(move-to-column (1- column))` for `+LINE:COLUMN`, whose
/// columns count as current-column's do (`width_rule.rs`).
fn visit_column(vm: &mut Vm, target: u64) -> Result<(), String> {
    vm.eval_source(&format!("(move-to-column {target})"))?;
    Ok(())
}

#[must_use]
pub fn lisp_string(text: &str) -> String {
    format!(
        "\"{}\"",
        text.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n")
            .replace('\r', "\\r")
            .replace('\t', "\\t")
    )
}
