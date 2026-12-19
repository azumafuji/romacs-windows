//! GNU inotify.c's descriptor from a leaf: one inotify instance per VM,
//! made by the first watch and closed when Lisp drops the last
//! (lisp/vm/inotify.el keeps GNU's watch list). The keyboard waits poll it
//! (`Vm::keyboard_notifications`); the records are read only when Lisp asks, so the
//! kernel's queue is GNU's keyboard buffer for these events.
use super::{Fault, Leaf, Out, Value, io_text};
use crate::subprocess::endpoint::Held;

/// One `struct inotify_event`: its descriptor, mask, cookie and name bytes
/// (empty for an event on the watched file itself).
#[derive(Debug, PartialEq)]
pub(crate) struct Record {
    pub wd: i32,
    pub mask: u32,
    pub cookie: u32,
    pub name: Vec<u8>,
}

/// The records in BYTES, as read(2) returned them from an inotify
/// descriptor: each a fixed header and LEN bytes of NUL-padded name.
pub(crate) fn records(bytes: &[u8]) -> Vec<Record> {
    const HEADER: usize = 16;
    let word = |at: usize| u32::from_ne_bytes(bytes[at..at + 4].try_into().expect("four bytes"));
    let mut out = Vec::new();
    let mut at = 0;
    while at + HEADER <= bytes.len() {
        let len = word(at + 12) as usize;
        let end = (at + HEADER + len).min(bytes.len());
        let name = &bytes[at + HEADER..end];
        let name = &name[..name.iter().position(|&b| b == 0).unwrap_or(name.len())];
        out.push(Record { wd: word(at).cast_signed(), mask: word(at + 4), cookie: word(at + 8), name: name.to_vec() });
        at = end;
    }
    out
}

impl Leaf<'_> {
    /// `report_file_notify_error`: (file-notify-error STRING ERRNO-TEXT . DATA).
    pub(super) fn file_notify_error(&mut self, what: &str, error: &std::io::Error, data: Value) -> Fault {
        let data = if data == Value::NIL || self.pair(data).is_some() { data } else { self.cons(data, Value::NIL) };
        let text = self.string(&io_text(error));
        let data = self.cons(text, data);
        let what = self.string(what);
        let data = self.cons(what, data);
        Fault::Signal(self.intern("file-notify-error"), data)
    }

    /// `inotify_add_watch` on FILE with MASK (`IN_MASK_ADD` and `IN_EXCL_UNLINK`
    /// already in it), making the instance first: the watch descriptor.
    pub(crate) fn inotify_add_watch(&mut self, file: Value, mask: u32) -> Out {
        let name = std::ffi::CString::new(self.file_name_bytes(file)?)
            .map_err(|_| Fault::Wrong("filenamep", file))?;
        if self.vm.inotify.is_none() {
            let fd = crate::host::inotify_init()
                .map_err(|e| self.file_notify_error("File watching is not available", &e, Value::NIL))?;
            self.vm.inotify = Some(fd);
        }
        let fd = self.vm.inotify.as_ref().expect("made above").lend();
        match crate::host::inotify_add_watch(fd, &name, mask) {
            Ok(wd) => Ok(Value::expect_fixnum(wd)),
            Err(e) => Err(self.file_notify_error("Could not add watch for file", &e, file)),
        }
    }

    /// `inotify_rm_watch` of WD.
    pub(crate) fn inotify_rm_watch(&mut self, wd: i64) -> Out {
        let Some(fd) = self.vm.inotify.as_ref() else { return Ok(Value::NIL) };
        // The system call takes a C int. Keep the full Lisp value in the error.
        let descriptor = crate::repr::low_word(wd.cast_unsigned()).cast_signed();
        match crate::host::inotify_rm_watch(fd.lend(), descriptor) {
            Ok(()) => Ok(Value::TRUE),
            Err(e) => {
                let wd = Value::integer(wd).map_err(Fault::Error)?;
                Err(self.file_notify_error("Could not rm watch", &e, wd))
            }
        }
    }

    /// The queued events as ((WD MASK COOKIE NAME) ...), NAME the decoded
    /// file name or nil; nil when none is queued or no watch is left.
    pub(crate) fn inotify_read(&mut self) -> Out {
        let Some(fd) = self.vm.inotify.as_ref() else { return Ok(Value::NIL) };
        let bytes = crate::host::inotify_read(fd.lend())
            .map_err(|e| self.file_notify_error("Error while reading file system events", &e, Value::NIL))?;
        let mut events = Vec::new();
        for record in records(&bytes) {
            let name = if record.name.is_empty() { Value::NIL } else { self.file_name_value(record.name) };
            let fields = [
                Value::expect_fixnum(record.wd),
                Value::expect_fixnum(record.mask),
                Value::expect_fixnum(record.cookie),
                name,
            ];
            events.push(self.vm.list_value(&fields));
        }
        Ok(self.vm.list_value(&events))
    }

    /// Close the instance: GNU's when the watch list empties.
    pub(crate) fn inotify_close(&mut self) {
        self.vm.inotify = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(wd: i32, mask: u32, cookie: u32, name: &[u8], pad: usize) -> Result<Vec<u8>, std::num::TryFromIntError> {
        let mut bytes = Vec::new();
        for word in [wd.cast_unsigned(), mask, cookie, u32::try_from(name.len() + pad)?] {
            bytes.extend(word.to_ne_bytes());
        }
        bytes.extend(name);
        bytes.extend(std::iter::repeat_n(0, pad));
        Ok(bytes)
    }

    #[test]
    fn records_split_headers_and_trim_name_padding() -> Result<(), std::num::TryFromIntError> {
        let mut bytes = record(1, 2, 0, b"", 0)?;
        bytes.extend(record(3, 0x40, 77, b"a.txt", 11)?);
        assert_eq!(records(&bytes), vec![
            Record { wd: 1, mask: 2, cookie: 0, name: vec![] },
            Record { wd: 3, mask: 0x40, cookie: 77, name: b"a.txt".to_vec() },
        ]);
        Ok(())
    }
}
