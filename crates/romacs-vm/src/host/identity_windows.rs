//! Windows's side: files by the numbers their volumes give them, and
//! accounts by their security identifiers.
//!
//! These name nothing of the VM but the sides beside them, so that a small
//! program can ask them on Windows.
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, HANDLE};
use windows_sys::Win32::Security::{
    DACL_SECURITY_INFORMATION, GetKernelObjectSecurity, GetTokenInformation, LookupAccountSidW, OWNER_SECURITY_INFORMATION, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
    FILE_ID_INFO, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, FileIdInfo, GetFileInformationByHandleEx,
};

use super::rules::{Rules, Sid, private_descriptor};

/// A Windows call's nonzero-or-error result.
fn status(result: i32) -> io::Result<()> {
    if result == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

fn damaged(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("Windows gave {what} that cannot be read"))
}

// Which file.

/// Which file an open one is: its volume's number, and its own there. Two
/// files open at once are one exactly when these are equal, but for copies
/// of a whole volume mounted beside it, which share both. Not to be kept: a
/// number is given to another file once its own is gone, and some file
/// systems change it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileId {
    volume: u64,
    file: [u8; 16],
}

/// Which file FILE is.
///
/// # Errors
/// The call's, and `Unsupported` where the file system numbers no files.
// HOST(pure): a stat
pub fn file_id(file: &File) -> io::Result<FileId> {
    let mut id = FILE_ID_INFO::default();
    // UNSAFE(std's volume and file numbers are unstable, and the file's 64 bits of 128)
    // SAFETY: FILE keeps its handle open; ID is a live local of the size given, which the call fills.
    status(unsafe { GetFileInformationByHandleEx(file.as_raw_handle(), FileIdInfo, (&raw mut id).cast(), size_of::<FILE_ID_INFO>() as u32) })?;
    let number = id.FileId.Identifier;
    if number == [0; 16] || number == [0xFF; 16] {
        return Err(io::Error::new(io::ErrorKind::Unsupported, "This file system gives files no number"));
    }
    Ok(FileId { volume: id.VolumeSerialNumber, file: number })
}

/// Whether A and B, both open, are one file.
///
/// # Errors
/// What `file_id` gives: it cannot be told.
// HOST(pure): a stat
pub fn same_file(a: &File, b: &File) -> io::Result<bool> {
    Ok(file_id(a)? == file_id(b)?)
}

/// Whether the names A and B lead to one directory, through links.
// HOST(pure): a stat of each
pub(in super::super) fn same_directory(a: &Path, b: &Path) -> io::Result<bool> {
    let open = |path: &Path| OpenOptions::new().access_mode(FILE_READ_ATTRIBUTES).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(path);
    let (a, b) = (open(a)?, open(b)?);
    Ok(a.metadata()?.is_dir() && same_file(&a, &b)?)
}

// Who.

/// The token the calling thread acts by: its own while it acts for another
/// (impersonation), else its process's. A name for it, which is no handle and
/// is not closed (`GetCurrentThreadEffectiveToken`, an inline function of
/// Windows's headers).
fn effective_token() -> HANDLE {
    std::ptr::without_provenance_mut(-6_isize as usize)
}

/// The user the calling thread acts as, whom Windows asks when it opens a
/// file: Unix's effective user, as an identifier and never a number.
///
/// # Errors
/// The call's.
// HOST(pure): a process, user or system query
pub fn me() -> io::Result<Sid> {
    // TOKEN_USER: the identifier's place and its attributes, then the
    // identifier, of 68 bytes at most.
    let mut user = [0_u64; 16];
    let mut length = 0;
    // UNSAFE(std has no user: GetTokenInformation is a system call)
    // SAFETY: the token is the pseudo handle above; USER is a live local, aligned as a pointer and of the size given, which the call fills.
    status(unsafe { GetTokenInformation(effective_token(), TokenUser, user.as_mut_ptr().cast(), size_of_val(&user) as u32, &mut length) })?;
    let place = (user[0] as usize).checked_sub(user.as_ptr() as usize);
    let bytes: Vec<u8> = user.iter().flat_map(|word| word.to_ne_bytes()).collect();
    place.and_then(|place| Sid::read(bytes.get(place..)?)).ok_or_else(|| damaged("a user"))
}

/// The account this process acts as: its identifier, and its name without
/// the domain, as a login name.
#[derive(Clone, Debug)]
pub struct Account {
    pub sid: Sid,
    pub name: String,
}

/// The account of `me`.
///
/// # Errors
/// The calls', one of which asks a domain's server for a domain's user.
// HOST(block): a lookup of the user's name, which can wait on a domain's server
pub fn own_account() -> io::Result<Account> {
    let sid = me()?;
    let mut words = aligned(sid.bytes());
    let (mut name, mut domain) = (vec![0_u16; 257], vec![0_u16; 257]);
    let (mut length, mut domain_length, mut kind) = (name.len() as u32, domain.len() as u32, 0);
    // UNSAFE(std has no account names: LookupAccountSidW is a system call)
    // SAFETY: WORDS holds a whole identifier; the buffers are live and of the lengths given; null asks this machine.
    status(unsafe { LookupAccountSidW(std::ptr::null(), words.as_mut_ptr().cast(), name.as_mut_ptr(), &mut length, domain.as_mut_ptr(), &mut domain_length, &mut kind) })?;
    let name = name.get(..length as usize).and_then(|units| String::from_utf16(units).ok()).filter(|name| !name.is_empty());
    Ok(Account { sid, name: name.ok_or_else(|| damaged("a user's name"))? })
}

/// BYTES, of whole words, where Windows may read words.
fn aligned(bytes: &[u8]) -> Vec<u32> {
    bytes.chunks_exact(4).map(|word| u32::from_ne_bytes([word[0], word[1], word[2], word[3]])).collect()
}

// Whose.

/// FILE's owner and rules now. They are asked each time and kept nowhere:
/// either may change while the file is open.
fn rules(file: &File) -> io::Result<Rules> {
    let mut words = vec![0_u32; 128];
    loop {
        let (size, mut needed) = (size_of_val(words.as_slice()) as u32, 0);
        // UNSAFE(std has no owner or rules: GetKernelObjectSecurity is a system call)
        // SAFETY: FILE keeps its handle open; WORDS is a live buffer, aligned for a descriptor and of the size given.
        let told = status(unsafe {
            GetKernelObjectSecurity(file.as_raw_handle(), OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION, words.as_mut_ptr().cast(), size, &mut needed)
        });
        match told {
            Ok(()) => break,
            Err(error) if error.raw_os_error() == Some(ERROR_INSUFFICIENT_BUFFER as i32) && needed > size => words.resize(needed.div_ceil(4) as usize, 0),
            Err(error) => return Err(error),
        }
    }
    let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_ne_bytes()).collect();
    Rules::read(&bytes).ok_or_else(|| damaged("a file's access rules"))
}

/// FILE's owner, which alone says nothing of who else may read it.
///
/// # Errors
/// The call's: FILE was opened without the right to ask, or cannot be asked.
// HOST(pure): a stat
pub fn owner(file: &File) -> io::Result<Sid> {
    rules(file).map(|rules| rules.owner)
}

/// FILE, open, is this user's alone: the user owns it, and its rules let in
/// nobody else but SYSTEM and Administrators, who may take any file anyway.
/// Asked of the open file, so it holds of what is then read from it, and of
/// no other file that has its name later. It says nothing of the files in a
/// directory: Windows lets through a directory whoever knows a name in it,
/// so each is asked itself.
///
/// # Errors
/// `PermissionDenied`, with why, when it is not; the calls' own when it
/// cannot be told.
// HOST(pure): a stat
pub fn private(file: &File) -> io::Result<()> {
    rules(file)?.private_to(&me()?).map_err(|why| io::Error::new(io::ErrorKind::PermissionDenied, why.to_string()))
}

/// The directory DIR, open and held: a directory itself and no link, this
/// user's alone, which this user may read and make files in. While it is
/// held nobody can rename or delete it, so its name leads to what was looked
/// at.
///
/// # Errors
/// `PermissionDenied`, with why, when it is none of these; the calls' own.
// HOST(acquisition): opens a directory, held until it is dropped
pub fn hold_private_dir(dir: &Path) -> io::Result<File> {
    let held = OpenOptions::new()
        // The rights to read and write it are what makes the sharing count:
        // a handle that only asks of it keeps nobody from renaming it.
        .access_mode(FILE_GENERIC_READ | FILE_GENERIC_WRITE)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(dir)?;
    let attributes = held.metadata()?;
    if attributes.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 || !attributes.is_dir() {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "not a directory of its own (a link?)"));
    }
    private(&held)?;
    Ok(held)
}

/// The rules of a file or, for CHILDREN, a directory that is to be this
/// user's alone, as Windows takes them when it makes one: a security
/// descriptor. Given at the making, so that there is no moment it is open.
///
/// # Errors
/// What `me` gives.
// HOST(pure): a process, user or system query
pub fn private_rules(children: bool) -> io::Result<Vec<u32>> {
    me().map(|me| private_descriptor(&me, children))
}
