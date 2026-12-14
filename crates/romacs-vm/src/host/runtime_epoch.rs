use sha2::{Digest, Sha256};
use std::{ffi::OsString, io};

pub const DIRECTORY: &str = "etc/romacs-runtime-epoch.d";

/// Hash the sorted runtime fragment names, with a NUL after each name.
///
/// # Errors
/// Propagates entry errors and returns `InvalidData` for
/// an empty fragment directory.
// HOST(pure): hashes runtime-epoch fragment names in memory: no host access
pub fn digest(names: impl Iterator<Item = io::Result<OsString>>) -> io::Result<String> {
    let mut names = names
        .map(|name| name.map(OsString::into_encoded_bytes))
        .collect::<io::Result<Vec<_>>>()?;
    if names.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "no epoch fragments"));
    }
    names.sort_unstable();
    let mut hash = Sha256::new();
    for name in names {
        hash.update(name);
        hash.update([0]);
    }
    Ok(data_encoding::HEXLOWER.encode(&hash.finalize()))
}
