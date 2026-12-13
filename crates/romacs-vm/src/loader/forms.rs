//! One file's read-eval loop. Both source and compiled files advance
//! one top-level form at a time and finish the same load report entry.
use super::{Gc, Mx, Out, Path, Result, RootFrame, Vm, decode_source, eval_toplevel, finished_form};
use crate::compiled_lisp::Compiled;
use std::sync::Arc;

pub(super) enum Input {
    Source(Vec<u8>),
    Compiled(Box<Compiled>, Arc<Vec<usize>>),
}

struct File {
    input: Input,
    report: usize,
    index: usize,
    // Source line at the last form's start. Count each newline only once.
    line: usize,
    byte: usize,
    end: usize,
}

struct Position {
    ordinal: usize,
    byte: usize,
    end: usize,
    line: usize,
}

enum Form<'a> {
    Source(RootFrame),
    Unit(&'a Compiled, &'a Arc<Vec<usize>>, usize),
}

pub(super) fn run<'b>(m: &mut Mx<'_, 'b, Vm>, mut gc: Gc<'_, 'b>, path: &Path, input: Input, history_slot: usize, out: Out<'_>) -> Result<()> {
    let report = m.leaf(path, |vm, path| vm.loader.file_index(path));
    let mut file = File { input, report, index: 0, line: 1, byte: 0, end: 0 };
    while let Some((form, position)) = file.read(m, gc.by_ref(), path)? {
        let step = position.enter(m, report);
        let evaluated = match form {
            Form::Source(form) => {
                let site = crate::host::enter_site(|| crate::host::Site {
                    file: path.to_string_lossy().into_owned(), line: position.line,
                    head: file.text(path, &position).trim_start().lines().next().unwrap_or("").chars().take(80).collect(),
                });
                let evaluated = eval_toplevel(m, gc.by_ref(), (&form, 0), true, out);
                m.leaf(form, Vm::drop_frame);
                let evaluated = m.leaf(evaluated, Vm::world_form_finished);
                drop(site);
                evaluated
            }
            Form::Unit(compiled, slots, index) => {
                let entry = m.leaf((compiled, slots, index), |vm, (compiled, slots, index)| vm.install_compiled_unit(compiled, slots, index));
                entry.and_then(|entry| {
                    m.leaf((), |vm, ()| vm.mutator.propagate_next |= vm.loader.propagate != 0);
                    crate::threaded::run_function(m, gc.by_ref(), entry, (entry, out), finished_form)
                })
            }
        };
        match evaluated {
            Ok(()) => m.leaf(step, |vm, step| vm.loader.step_ok(step)),
            Err(e) => return Err(file.failed(m, path, &position, step, e)),
        }
    }
    m.leaf(history_slot, |vm, history_slot| {
        vm.loader.completed_files += 1;
        vm.build_load_history(history_slot)
    })
}

impl Position {
    fn enter(&self, m: &mut Mx<'_, '_, Vm>, file: usize) -> usize {
        m.leaf((file, self.ordinal, self.byte, self.line), |vm, (file, ordinal, byte, line)| vm.loader.enter_step(file, ordinal, byte, line))
    }
}

impl File {
    fn read<'b>(&mut self, m: &mut Mx<'_, 'b, Vm>, gc: Gc<'_, 'b>, path: &Path) -> Result<Option<(Form<'_>, Position)>> {
        let index = self.index;
        let source = match &self.input {
            Input::Source(source) => source,
            Input::Compiled(compiled, slots) => {
                let Some((ordinal, byte, end, line)) = compiled.unit(index) else { return Ok(None) };
                m.leaf((), |vm, ()| vm.poll_quit())?;
                self.index += 1;
                return Ok(Some((Form::Unit(compiled, slots, index), Position { ordinal, byte, end, line })));
            }
        };
        // readevalloop's maybe_quit between forms, even for forms that
        // reach no safepoint of their own.
        m.leaf((), |vm, ()| vm.poll_quit())?;
        let at = self.end;
        let ordinal = index + 1;
        let read = crate::reader::read_next(m, gc, &source[at..], (), |vm, (), read| {
            read.map(|read| read.map(|(value, begin, used)| (vm.root_frame(&[value]), begin, used)))
        });
        let Some((form, begin, used)) = read.map_err(|(e, begin)| read_failed(m, self.report, path, source, at + begin, ordinal, e))?
        else { return Ok(None) };
        let byte = at + begin;
        self.line += source[self.byte..byte].iter().filter(|b| **b == b'\n').count();
        self.byte = byte;
        self.end = at + used;
        self.index += 1;
        Ok(Some((Form::Source(form), Position { ordinal, byte, end: self.end, line: self.line })))
    }

    /// The form's text is needed only for a build's site or a failure.
    fn text(&self, path: &Path, pos: &Position) -> String {
        let range = pos.byte..pos.end;
        match &self.input {
            Input::Source(bytes) => String::from_utf8_lossy(&bytes[range]).into_owned(),
            Input::Compiled(..) => crate::host::read_file(path).ok()
                .and_then(|bytes| decode_source(&bytes).ok().flatten())
                .and_then(|source| source.get(range).map(|b| String::from_utf8_lossy(b).into_owned()))
                .unwrap_or_default(),
        }
    }

    fn failed(&self, m: &mut Mx<'_, '_, Vm>, path: &Path, pos: &Position, step: usize, error: String) -> String {
        let text = self.text(path, pos);
        let message = format!("{}: line {} form {}: {}: {error}", path.display(), pos.line, pos.ordinal,
                              text.trim().chars().take(180).collect::<String>());
        m.leaf((step, error, text), |vm, (step, error, text)| vm.loader.step_failed(step, error, text));
        message
    }
}

/// The ORDINAL-th form of PATH, at byte AT of SOURCE, that the reader could
/// not read (ERROR): a step that failed, where a report finds its file,
/// line and form as it finds an evaluated form's; and the load's error.
fn read_failed(m: &mut Mx<'_, '_, Vm>, file: usize, path: &Path, source: &[u8], at: usize, ordinal: usize, error: impl std::fmt::Display) -> String {
    let line = source[..at].iter().filter(|b| **b == b'\n').count() + 1;
    m.leaf(((file, ordinal), at, line, format!("reader: {error}")), |vm, ((file, ordinal), byte, line, error)| {
        let step = vm.loader.enter_step(file, ordinal, byte, line);
        vm.loader.step_failed(step, error, String::new());
    });
    format!("{}: line {line} form {ordinal}: reader: {error}", path.display())
}
