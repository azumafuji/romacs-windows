//! Entry points for process commands and formatting on the VM stack.
use crate::{Form, Result, Value, Vm};

impl Vm {
    /// Whether an owned background command completed since the last drain.
    pub fn background_processes_ready(&self) -> bool { self.process_jobs.has_ready() }

    /// Call WAKE, from another thread, whenever an owned background command
    /// completes: the embedder's wait blocks instead of polling for them.
    pub fn set_background_wake(&mut self, wake: std::sync::Arc<dyn Fn() + Send + Sync>) { self.process_jobs.set_wake(wake) }

    /// Cancel and settle background children before the native window shuts down.
    ///
    /// # Errors
    /// Returns an error if a background worker is still running one second after cancellation.
    pub fn shutdown_background_processes(&mut self) -> Result<()> { self.process_jobs.shutdown() }

    pub(super) fn process_lines(&mut self, start: usize, n: usize) -> Result<Value> {
        if n == 0 {
            return Err("wrong primitive arity".into());
        }
        let args = self.mutator.stack[start..start + n]
            .iter()
            .map(|v| {
                self.str_view(*v)
                    .ok_or("string required")?
                    .as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| "not-unicode-string".into())
            })
            .collect::<Result<Vec<_>>>()?;
        let output = crate::host::command(&args[0])
            // HOST(acquisition): runs a child and reads its output (rule 1: acquisition first)
            .and_then(|mut command| command.args(&args[1..]).stdin(std::process::Stdio::null()).output())
            .map_err(|e| e.to_string())?;
        if !output.status.success() {
            return Err(format!(
                "process-lines: {} exited {}",
                args[0], output.status
            ));
        }
        let text =
            String::from_utf8(output.stdout).map_err(|_| "process-lines requires UTF-8 output")?;
        let mut lines = vec![];
        for line in text.split_terminator('\n') {
            lines.push(self.literal(&Form::String(line.to_owned()))?);
        }
        Ok(self.list_value(&lines))
    }

    /// The `format` primitive: its `%S` prints poll as GNU's `print_object`
    /// does, before any text is made, so a quit leaves nothing behind;
    /// inside the scope the engine's call target grants, so only the
    /// primitive: `message` and `error` format with `format_string`.
    pub(super) fn format_polled(&mut self, start: usize, n: usize) -> Result<Value> {
        let formatted = self.format_string(start, n);
        if formatted.as_ref().is_err_and(|error| error == crate::eval_data::PRINT_STOPPED) {
            return self.native_poll_text().and_then(|()| self.format_string(start, n));
        }
        formatted
    }
    pub(super) fn format_string(&mut self, start: usize, n: usize) -> Result<Value> {
        if n == 0 {
            return Err("wrong primitive arity".into());
        }
        // Copied out: `format_values' takes the whole VM.
        let mut short = [Value::NIL; 8];
        if n <= short.len() {
            short[..n].copy_from_slice(&self.mutator.stack[start..start + n]);
            return self.format_values(&short[..n], None);
        }
        let arguments = self.mutator.stack[start..start + n].to_vec();
        self.format_values(&arguments, None)
    }
}
