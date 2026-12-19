//! Batch GNU's stdin for the minibuffer: minibuf.c `read_minibuf_noninteractive`
//! (minibuf.c:308). A VM reads lines only from the source its embedder
//! attached ([`Vm::set_batch_input`]); with none, a read ends at once with
//! GNU's end of file. Workers, isolates and live sessions attach none, so no
//! VM takes the process's stdin implicitly.
//!
//! The source is read only when a prompt asks, never on attach, so a batch
//! session that never prompts never touches stdin.
use crate::{Vm, prim::Fault};
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};

/// Only one buffer may read ahead of the VM's descriptor wait.  Going
/// through `Stdin::read` would leave a second buffer behind it.
struct RawStdin(std::io::Stdin);

impl Read for RawStdin {
    fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
        #[cfg(unix)]
        {
            // HOST(block): stdin is ready after the batch reader's VM wait.
            Ok(rustix::io::read(&self.0, bytes)?)
        }
        #[cfg(windows)]
        {
            self.0.read(bytes)
        }
    }
}

enum Source {
    Stdin(BufReader<RawStdin>),
    Ready(Box<dyn BufRead>),
}


/// A batch session's input lines and the stream its prompts go to.
pub struct BatchInput {
    input: Source,
    prompts: Box<dyn Write>,
}

impl BatchInput {
    /// Lines from INPUT, prompts to PROMPTS.
    #[must_use]
    pub fn new(input: Box<dyn BufRead>, prompts: Box<dyn Write>) -> Self {
        Self { input: Source::Ready(input), prompts }
    }

    /// The process's stdin, prompts on stdout, unless stdin is a terminal.
    /// A terminal stays unread: a launch with no input piped in keeps ending
    /// a prompt at once instead of waiting on (or echoing to) the terminal.
    #[must_use]
    pub fn stdin() -> Option<Self> {
        use std::io::IsTerminal;
        // HOST(block): the batch session's lines, read only when a prompt asks
        let stdin = std::io::stdin();
        if stdin.is_terminal() { return None; }
        // HOST(escape): prompts on stdout, beside what `princ' prints there
        let prompts = std::io::stdout();
        Some(Self { input: Source::Stdin(BufReader::new(RawStdin(stdin))), prompts: Box::new(prompts) })
    }

    /// PROMPT written and flushed, then one line: its bytes without the
    /// `\n` or `\r` that ends it. None at end of input with nothing read.
    /// HIDE, `read-hide-char`'s byte, is echoed once per byte read and a
    /// newline after, as GNU echoes it.
    fn read_line(&mut self, vm: &mut Vm, prompt: &[u8], hide: Option<u8>) -> Result<Option<Vec<u8>>, Fault> {
        // HOST(escape): batch prompts on stdout, as GNU's fwrite
        let _ = self.prompts.write_all(prompt).and_then(|()| self.prompts.flush());
        let line = read_line(vm, &mut self.input)?;
        if let Some(hide) = hide {
            let echo = line.as_ref().map_or(0, Vec::len);
            let mut shown = vec![hide; echo];
            shown.push(b'\n');
            // HOST(escape): the hidden input's echo on stdout, as GNU's putchar
            let _ = self.prompts.write_all(&shown).and_then(|()| self.prompts.flush());
        }
        Ok(line)
    }
}

/// GNU's `getchar` loop: bytes up to `\n` or `\r`, which it drops. An
/// interrupted read retries; another error ends input as EOF does.
fn read_line(vm: &mut Vm, source: &mut Source) -> Result<Option<Vec<u8>>, Fault> {
    let mut line = Vec::new();
    loop {
        vm.native_poll()?;
        let input: &mut dyn BufRead = match source {
            Source::Ready(reader) => reader.as_mut(),
            Source::Stdin(reader) => {
                #[cfg(unix)]
                if reader.buffer().is_empty() {
                    let wait = crate::quit::WaitRecord::input(vec![(libc::STDIN_FILENO, libc::POLLIN)], None).at("batch-stdin");
                    match vm.block(&wait) {
                        Ok(events) if events[0] == 0 => continue,
                        Err(_) => break,
                        _ => {}
                    }
                }
                reader
            }
        };
        let buffer = match input.fill_buf() {
            Ok([]) => break,
            Ok(buffer) => buffer,
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        if let Some(end) = buffer.iter().position(|&b| b == b'\n' || b == b'\r') {
            line.extend_from_slice(&buffer[..end]);
            input.consume(end + 1);
            return Ok(Some(line));
        }
        let taken = buffer.len();
        line.extend_from_slice(buffer);
        input.consume(taken);
    }
    Ok((!line.is_empty()).then_some(line))
}

impl Vm {
    /// Attach (Some) or detach (None) the lines a batch session's
    /// minibuffer reads ([`BatchInput`]).
    pub fn set_batch_input(&mut self, input: Option<BatchInput>) {
        self.ui.set(input, |ui| &mut ui.batch_input);
    }

    /// Whether a batch input is attached: `read` from t then reads it as GNU
    /// does, through `read-minibuffer` (lread.c:2473).
    pub(crate) fn batch_input_attached(&self) -> bool {
        self.ui.read(|ui| ui.batch_input.is_some()).unwrap_or(false)
    }

    /// Discard any read-ahead on close.  A later file could reuse fd 0.
    pub(crate) fn batch_stdin_closed(&mut self) {
        self.ui.with(|ui| {
            if let Some(input) = &mut ui.batch_input && matches!(input.input, Source::Stdin(_)) {
                input.input = Source::Ready(Box::new(std::io::empty()));
            }
        });
    }

    /// Keep the attachment slot free during the VM wait, including on quit.
    pub(crate) fn batch_read_line(&mut self, prompt: &[u8], hide: Option<u8>) -> Result<Option<Vec<u8>>, Fault> {
        let Some(mut input) = self.ui.with(|ui| ui.batch_input.take()).flatten() else { return Ok(None) };
        let result = input.read_line(self, prompt, hide);
        self.set_batch_input(Some(input));
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(input: &[u8]) -> Vec<Option<Vec<u8>>> {
        let mut vm = Vm::new();
        let mut input = Source::Ready(Box::new(std::io::Cursor::new(input.to_vec())));
        (0..4).map(|_| read_line(&mut vm, &mut input).unwrap_or_else(|_| panic!("unexpected quit"))).collect()
    }

    #[test]
    fn lines_end_at_newline_or_return_and_eof() {
        // GNU: printf 'x\r\ny' gives "x", "", "y", then end of file.
        assert_eq!(lines(b"x\r\ny"), [Some(b"x".to_vec()), Some(vec![]), Some(b"y".to_vec()), None]);
        assert_eq!(lines(b""), [None, None, None, None]);
        assert_eq!(lines(b"\n"), [Some(vec![]), None, None, None]);
    }
}
