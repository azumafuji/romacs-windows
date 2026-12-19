//! OBJ geometry for the native model view.
//!
//! Parsing itself lives in [`romacs_model::obj`] so both
//! the GPU renderer and `romacs-vm`'s Gnosis scene validator share one parser
//! with zero duplication. This module adds file-backed streaming reads with
//! SHA-256 verification and loader phase probes.

use std::io::Read;
use std::path::Path;

pub use romacs_model::obj::{
    MAX_OBJ_FILE_BYTES, ObjError, ObjLimits, ObjMesh, ObjParser, READ_CHUNK,
};
#[cfg(test)]
pub(crate) use romacs_model::obj::{
    MAX_SIGNIFICANT, SCAN_WINDOW, parse_number, parse_obj, parse_obj_cancellable,
};

/// Read and parse the OBJ file at `path`.
pub(crate) fn read_obj_file(
    path: &Path,
    sha256: Option<&[u8; 32]>,
    limits: ObjLimits,
    cancelled: &dyn Fn() -> bool,
) -> Result<ObjMesh, ObjError> {
    read_obj_file_within(path, sha256, limits, MAX_OBJ_FILE_BYTES, cancelled).map(|(mesh, _)| mesh)
}

fn open_regular_obj(path: &Path, max_bytes: u64) -> Result<std::fs::File, ObjError> {
    let mut options = std::fs::File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // A FIFO (including a symlink to one) must not block the open.
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options
        .open(path)
        .map_err(|e| ObjError::Io(e.to_string()))?;
    let meta = file.metadata().map_err(|e| ObjError::Io(e.to_string()))?;
    if !meta.is_file() {
        return Err(ObjError::NotRegular);
    }
    if meta.len() > max_bytes {
        return Err(ObjError::TooLarge);
    }
    Ok(file)
}

/// [`read_obj_file`] reading at most `max_bytes` (itself capped at
/// [`MAX_OBJ_FILE_BYTES`]). Returns the mesh and the bytes read.
pub(crate) fn read_obj_file_within(
    path: &Path,
    sha256: Option<&[u8; 32]>,
    limits: ObjLimits,
    max_bytes: u64,
    cancelled: &dyn Fn() -> bool,
) -> Result<(ObjMesh, u64), ObjError> {
    use sha2::Digest;
    let max_bytes = max_bytes.min(MAX_OBJ_FILE_BYTES);
    let file = open_regular_obj(path, max_bytes)?;
    let mut reader = file.take(max_bytes + 1);
    let mut hasher = sha256.map(|_| sha2::Sha256::new());
    let mut parser = ObjParser::new(limits);
    let mut read = 0u64;
    let mut chunk = vec![0u8; READ_CHUNK];
    let parse_poll = || {
        super::loader::probe("parse", path);
        cancelled()
    };
    loop {
        if cancelled() {
            return Err(ObjError::Cancelled);
        }
        let n = reader
            .read(&mut chunk)
            .map_err(|e| ObjError::Io(e.to_string()))?;
        if n == 0 {
            break;
        }
        read += n as u64;
        if read > max_bytes {
            return Err(ObjError::TooLarge);
        }
        if let Some(hasher) = hasher.as_mut() {
            hasher.update(&chunk[..n]);
        }
        parser.feed(&chunk[..n], &parse_poll)?;
    }
    if let (Some(expected), Some(hasher)) = (sha256, hasher)
        && hasher.finalize().as_slice() != expected.as_slice()
    {
        return Err(ObjError::DigestMismatch);
    }
    if cancelled() {
        return Err(ObjError::Cancelled);
    }
    parser.finish(&parse_poll).map(|mesh| (mesh, read))
}

#[cfg(test)]
mod tests;
