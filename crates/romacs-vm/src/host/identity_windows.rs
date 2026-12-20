//! Windows's side: files by the numbers their volumes give them, and
//! accounts by their security identifiers.
//!
//! These name nothing of the VM but the sides beside them, so that a small
//! program can ask them on Windows.
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_NO_TOKEN, HANDLE, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
    SDDL_REVISION_1, SE_FILE_OBJECT, SetSecurityInfo,
};
use windows_sys::Win32::Security::{
    ACL, ACL_REVISION, AccessCheck, DACL_SECURITY_INFORMATION, DuplicateToken, InitializeAcl, GENERIC_MAPPING, GROUP_SECURITY_INFORMATION, GetKernelObjectSecurity,
    GetSecurityDescriptorControl, GetSecurityDescriptorLength,
    GetTokenInformation, LookupAccountSidW, OWNER_SECURITY_INFORMATION, PRIVILEGE_SET, PROTECTED_DACL_SECURITY_INFORMATION,
    PSECURITY_DESCRIPTOR, SE_DACL_AUTO_INHERIT_REQ, SE_DACL_AUTO_INHERITED, SecurityIdentification, SetKernelObjectSecurity,
    SetSecurityDescriptorControl, TOKEN_DUPLICATE, TOKEN_QUERY, TokenUser, UNPROTECTED_DACL_SECURITY_INFORMATION,
};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_APPEND_DATA, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_TAG_INFO, FILE_BASIC_INFO,
    FILE_EXECUTE, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
    FILE_ID_INFO, FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_STANDARD_INFO,
    FILE_WRITE_DATA, FileAttributeTagInfo, FileBasicInfo, FileIdInfo, FileStandardInfo,
    GetFileInformationByHandleEx, GetFinalPathNameByHandleW, READ_CONTROL, VOLUME_NAME_GUID,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentThread, OpenProcessToken, OpenThreadToken};

use super::rules::{self, Mode, Rules, Sid, Why, private_descriptor};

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

impl FileId {
    /// The serial number of the volume the file is on.
    // HOST(pure): reads a number in memory
    #[must_use]
    pub fn volume(&self) -> u64 {
        self.volume
    }

    /// The file's number on its volume, all 128 bits of it.
    // HOST(pure): reads a number in memory
    #[must_use]
    pub fn number(&self) -> u128 {
        u128::from_le_bytes(self.file)
    }
}

/// Which file FILE is.
///
/// # Errors
/// The call's, and `Unsupported` where the file system numbers no files.
// HOST(pure): a stat
pub fn file_id(file: &File) -> io::Result<FileId> {
    let mut id = FILE_ID_INFO::default();
    #[expect(clippy::cast_possible_truncation, reason = "FILE_ID_INFO is a small fixed Windows struct")]
    let info_size = size_of::<FILE_ID_INFO>() as u32;
    // UNSAFE(std's volume and file numbers are unstable, and the file's 64 bits of 128)
    // SAFETY: FILE keeps its handle open; ID is a live local of the size given, which the call fills.
    status(unsafe { GetFileInformationByHandleEx(file.as_raw_handle(), FileIdInfo, (&raw mut id).cast(), info_size) })?;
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
    std::ptr::without_provenance_mut((-6_isize).cast_unsigned())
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
    #[expect(clippy::cast_possible_truncation, reason = "user buffer is [u64; 16] (128 bytes)")]
    let user_size = size_of_val(&user) as u32;
    // UNSAFE(std has no user: GetTokenInformation is a system call)
    // SAFETY: the token is the pseudo handle above; USER is a live local, aligned as a pointer and of the size given, which the call fills.
    status(unsafe { GetTokenInformation(effective_token(), TokenUser, user.as_mut_ptr().cast(), user_size, &raw mut length) })?;
    #[expect(clippy::cast_possible_truncation, reason = "PSID pointer at offset 0 fits in usize")]
    let sid_ptr = user[0] as usize;
    let place = sid_ptr.checked_sub(user.as_ptr() as usize);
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
    let name = name_of(&sid).ok_or_else(|| damaged("a user's name"))?;
    Ok(Account { sid, name })
}

/// The name of the account SID, without its domain, as this machine looks
/// it up; None when it has none or cannot be found.
// HOST(block): a lookup of an account's name, which can wait on a domain's server
#[must_use]
pub fn name_of(sid: &Sid) -> Option<String> {
    let mut words = aligned(sid.bytes());
    let (mut name, mut domain) = (vec![0_u16; 257], vec![0_u16; 257]);
    let (mut length, mut domain_length, mut kind) = (u32::try_from(name.len()).ok()?, u32::try_from(domain.len()).ok()?, 0);
    // UNSAFE(std has no account names: LookupAccountSidW is a system call)
    // SAFETY: WORDS holds a whole identifier; the buffers are live and of the lengths given; null asks this machine.
    status(unsafe { LookupAccountSidW(std::ptr::null(), words.as_mut_ptr().cast(), name.as_mut_ptr(), &raw mut length, domain.as_mut_ptr(), &raw mut domain_length, &raw mut kind) }).ok()?;
    name.get(..length as usize).and_then(|units| String::from_utf16(units).ok()).filter(|name| !name.is_empty())
}

/// BYTES, of whole words, where Windows may read words.
fn aligned(bytes: &[u8]) -> Vec<u32> {
    bytes.chunks_exact(4).map(|word| u32::from_ne_bytes([word[0], word[1], word[2], word[3]])).collect()
}

// Whose.

/// FILE's owner and rules now. They are asked each time and kept nowhere:
/// either may change while the file is open.
fn rules(file: &File) -> io::Result<Rules> {
    Rules::read(&descriptor(file, OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION)?).ok_or_else(|| damaged("a file's access rules"))
}

/// FILE's security descriptor with the parts WHAT asks for, whole and
/// self-relative.
fn descriptor(file: &File, what: u32) -> io::Result<Vec<u8>> {
    let mut words = vec![0_u32; 128];
    loop {
        let size = u32::try_from(size_of_val(words.as_slice())).map_err(|_| damaged("a file's access rules"))?;
        let mut needed = 0;
        // UNSAFE(std has no owner or rules: GetKernelObjectSecurity is a system call)
        // SAFETY: FILE keeps its handle open; WORDS is a live buffer, aligned for a descriptor and of the size given.
        let told = status(unsafe {
            GetKernelObjectSecurity(file.as_raw_handle(), what, words.as_mut_ptr().cast(), size, &raw mut needed)
        });
        match told {
            // What it filled, and nothing of the buffer past it.
            Ok(()) if needed <= size => {
                return Ok(words.iter().flat_map(|word| word.to_ne_bytes()).take(needed as usize).collect());
            }
            Ok(()) => return Err(damaged("a file's access rules")),
            Err(error) if error.raw_os_error() == Some(ERROR_INSUFFICIENT_BUFFER.cast_signed()) && needed > size => words.resize(needed.div_ceil(4) as usize, 0),
            Err(error) => return Err(error),
        }
    }
}

/// What is not so of a file, as an error.
impl From<Why> for io::Error {
    // HOST(pure): makes an error in memory
    fn from(why: Why) -> Self {
        Self::new(io::ErrorKind::PermissionDenied, why.to_string())
    }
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
    Ok(rules(file)?.private_to(&me()?)?)
}

/// Whether the open FILE is this user's alone, as `private` asks: false
/// when its owner or rules say it is not.
///
/// # Errors
/// The calls', when the rules or the user cannot be read: never false then.
// HOST(pure): a stat
pub fn is_private(file: &File) -> io::Result<bool> {
    Ok(rules(file)?.private_to(&me()?).is_ok())
}

/// What a file mode says of everyone but its owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Others {
    Nothing,
    Read,
    Write,
}

/// Take from others, on the open FILE of this user, every right beyond what
/// OTHERS says they have, and let its list no longer follow its directory's,
/// which could give it back. Nobody is given any: when others have less than
/// it says, or this user may not read the file, nor write it when WRITES, it
/// is refused. What this user could do, he still can, be it as one of a group
/// that is cut; SYSTEM and Administrators too. FULL: it is a directory with
/// something in it, which keeps rules of its own and would stay as open as
/// it is: then nothing is taken from others. The file is asked again after,
/// and it is an error if it is not so.
///
/// Whoever opened the file before keeps what he opened it for.
// HOST(escape): changes a file's metadata others see
pub(in super::super) fn withhold(file: &File, others: Others, writes: bool, full: bool) -> io::Result<()> {
    let (keep, theirs) = match others {
        Others::Nothing => (0, 0),
        Others::Read => (rules::READING, rules::READ),
        Others::Write => (rules::ALL, rules::READ | rules::WRITE),
    };
    let mode = Mode { keep, others: theirs, owner: if writes { rules::READ | rules::WRITE } else { rules::READ } };
    let (me, token) = (me()?, token()?);
    let can = |question: Vec<u32>| may(&token, question);
    let before = rules(file)?;
    let Some(mut change) = before.withhold(&me, &mode, &can)? else { return Ok(()) };
    if change.takes && full {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "what is in the directory would stay open to others"));
    }
    set(file, change.descriptor.as_mut_ptr().cast(), PROTECTED_DACL_SECURITY_INFORMATION)?;
    let after = rules(file)?;
    after.withheld(&me, keep)?;
    if before.own(&me, &can)?.iter().zip(after.own(&me, &can)?).any(|(had, has)| had & !has != 0) {
        return Err(io::Error::other("its owner lost a right to the file"));
    }
    Ok(())
}

/// The user the calling thread acts as, with the groups Windows counts for
/// him: a token to ask `may` with, which can do nothing else.
fn token() -> io::Result<OwnedHandle> {
    let (mut acting, mut asking) = (std::ptr::null_mut(), std::ptr::null_mut());
    let rights = TOKEN_QUERY | TOKEN_DUPLICATE;
    // UNSAFE(std has no tokens: OpenThreadToken is a system call)
    // SAFETY: the pseudo handle names this thread; ACTING is a live local the call fills.
    if let Err(error) = status(unsafe { OpenThreadToken(GetCurrentThread(), rights, 1, &raw mut acting) }) {
        // The thread acts as nobody else: as its process.
        if error.raw_os_error() != Some(ERROR_NO_TOKEN.cast_signed()) { return Err(error); }
        // UNSAFE(std has no tokens: OpenProcessToken is a system call)
        // SAFETY: the pseudo handle names this process; ACTING is a live local the call fills.
        status(unsafe { OpenProcessToken(GetCurrentProcess(), rights, &raw mut acting) })?;
    }
    // UNSAFE(a handle Windows returned is owned by what from_raw_handle makes of it)
    // SAFETY: ACTING was just opened, and nothing else owns it.
    let acting = unsafe { OwnedHandle::from_raw_handle(acting) };
    // UNSAFE(std has no tokens: DuplicateToken is a system call)
    // SAFETY: ACTING keeps its handle open; ASKING is a live local the call fills.
    status(unsafe { DuplicateToken(acting.as_raw_handle(), SecurityIdentification, &raw mut asking) })?;
    // UNSAFE(a handle Windows returned is owned by what from_raw_handle makes of it)
    // SAFETY: ASKING was just opened, and nothing else owns it.
    Ok(unsafe { OwnedHandle::from_raw_handle(asking) })
}

/// Every right to a file that the descriptor QUESTION gives TOKEN's user, as
/// Windows judges it when a file is opened.
fn may(token: &OwnedHandle, mut question: Vec<u32>) -> io::Result<u32> {
    /// Ask for every right there is, and be told which (`MAXIMUM_ALLOWED`).
    const EVERY: u32 = 0x0200_0000;
    let general = GENERIC_MAPPING {
        GenericRead: FILE_GENERIC_READ, GenericWrite: FILE_GENERIC_WRITE, GenericExecute: FILE_GENERIC_EXECUTE, GenericAll: rules::ALL,
    };
    #[expect(clippy::cast_possible_truncation, reason = "PRIVILEGE_SET is a small fixed Windows struct")]
    let mut length = size_of::<PRIVILEGE_SET>() as u32;
    let (mut used, mut granted, mut any) = (PRIVILEGE_SET::default(), 0, 0);
    // UNSAFE(std has no access rules: AccessCheck is a system call)
    // SAFETY: QUESTION is a whole descriptor, with an owner and a group; TOKEN keeps its handle open; the rest are live locals, USED of the length given.
    status(unsafe { AccessCheck(question.as_mut_ptr().cast(), token.as_raw_handle(), EVERY, &raw const general, &raw mut used, &raw mut length, &raw mut granted, &raw mut any) })?;
    Ok(if any == 0 { 0 } else { granted })
}

/// Give FILE the list of DESCRIPTOR, itself alone, and have it follow the
/// directory's or not, by FOLLOWS.
fn set(file: &File, descriptor: PSECURITY_DESCRIPTOR, follows: u32) -> io::Result<()> {
    // UNSAFE(std has no access rules: SetKernelObjectSecurity is a system call)
    // SAFETY: FILE keeps its handle open; DESCRIPTOR is a whole one, its caller's, which outlives the call.
    status(unsafe { SetKernelObjectSecurity(file.as_raw_handle(), DACL_SECURITY_INFORMATION | follows, descriptor) })
}

/// A descriptor or a text Windows allocated, freed with it.
struct Allocated(*mut core::ffi::c_void);

impl Drop for Allocated {
    // HOST(pure): frees memory of this process
    fn drop(&mut self) {
        // UNSAFE(memory the next calls allocate is freed by LocalFree alone)
        // SAFETY: the pointer is one of theirs, freed here once.
        unsafe { LocalFree(self.0) };
    }
}

/// FILE's rules as Windows works them out: the kernel's do not say which
/// were inherited, so this looks at the directory too.
fn worked_out(file: &File) -> io::Result<Allocated> {
    let mut descriptor = Allocated(std::ptr::null_mut());
    let none: *mut core::ffi::c_void = std::ptr::null_mut();
    // UNSAFE(std has no access rules: GetSecurityInfo is a system call)
    // SAFETY: FILE keeps its handle open; null asks for no part alone; DESCRIPTOR is a live place, which owns what it is given.
    let told = unsafe {
        GetSecurityInfo(file.as_raw_handle(), SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, none.cast(), none.cast(), none.cast(), none.cast(), &raw mut descriptor.0)
    };
    if told == 0 { Ok(descriptor) } else { Err(io::Error::from_raw_os_error(told.cast_signed())) }
}

/// Whether FILE has rules of its own, which a copy made beside it would not
/// have. Yes when it cannot be told.
// HOST(pure): a stat, a listing or a path query
pub(in super::super) fn has_own_rules(file: &File) -> bool {
    rules_text(file).map_or(true, |text| {
        // `D:AI(A;ID;FA;;;SY)': a list that follows the directory's, of
        // entries each of which is inherited.
        let Some(list) = text.strip_prefix("D:") else { return true };
        let (flags, entries) = list.split_at(list.find('(').unwrap_or(list.len()));
        flags.contains('P') || entries.is_empty()
            || entries.split('(').skip(1).any(|entry| !entry.split(';').nth(1).is_some_and(|flags| flags.contains("ID")))
    })
}

/// FILE's access rules as text, which `set_rules_text` reads (SDDL): its
/// list alone, not its owner.
// HOST(pure): a stat, a listing or a path query
pub(in super::super) fn rules_text(file: &File) -> io::Result<String> {
    let descriptor = worked_out(file)?;
    let mut text = Allocated(std::ptr::null_mut());
    let mut length = 0;
    // UNSAFE(std has no access rules: the conversion is a system call)
    // SAFETY: DESCRIPTOR is a whole one; TEXT is a live place, which owns what it is given.
    status(unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(descriptor.0, SDDL_REVISION_1, DACL_SECURITY_INFORMATION, (&raw mut text.0).cast(), &raw mut length)
    })?;
    // UNSAFE(Windows gives the text as a pointer and a length)
    // SAFETY: TEXT holds LENGTH units, its NUL among them, and lives to the end of this function.
    let units = unsafe { std::slice::from_raw_parts(text.0.cast::<u16>(), length as usize) };
    String::from_utf16(units).map(|text| text.trim_end_matches('\0').to_owned()).map_err(|_| damaged("access rules as text"))
}

/// Give FILE the access rules TEXT, as `rules_text` wrote them, and ask
/// whether it has them. What was read off a file is put back as it was, so
/// this may let others in, as a mode never does; but a text with no list,
/// which lets everyone do everything, or of no file is refused. If the file
/// does not have just these after, it gets those it had, and it is an error.
/// Entries marked inherited stay as given, those of another folder too,
/// until the folder the file is in passes its own down again.
// HOST(escape): changes a file's metadata others see
pub(in super::super) fn set_rules_text(file: &File, text: &str) -> io::Result<()> {
    let wanted = described(text)?;
    // UNSAFE(the length of a descriptor Windows made is asked of Windows)
    // SAFETY: WANTED is a whole, self-relative one, so its length is the bytes it holds.
    rules::of_a_file(unsafe { std::slice::from_raw_parts(wanted.0.cast::<u8>(), GetSecurityDescriptorLength(wanted.0) as usize) })?;
    let before = rules_text(file)?;
    give(file, &wanted, text)?;
    if rules_text(file).is_ok_and(|now| now == text) { return Ok(()); }
    give(file, &described(&before)?, &before)?;
    Err(io::Error::other("the file was not given these access rules, and has its own"))
}

/// The descriptor TEXT writes.
fn described(text: &str) -> io::Result<Allocated> {
    let units: Vec<u16> = text.encode_utf16().chain([0]).collect();
    let mut descriptor = Allocated(std::ptr::null_mut());
    // UNSAFE(std has no access rules: the conversion is a system call)
    // SAFETY: UNITS ends in NUL; DESCRIPTOR is a live place, which owns what it is given.
    status(unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(units.as_ptr(), SDDL_REVISION_1, &raw mut descriptor.0, std::ptr::null_mut()) })?;
    Ok(descriptor)
}

/// Give FILE the list of DESCRIPTOR, which TEXT writes. A list that says it
/// follows its folder's by automatic inheritance (`D:AI`, as Windows gives
/// most files) keeps saying so only when DESCRIPTOR asks for it:
/// `SetKernelObjectSecurity` sets the entries as given but drops that mark,
/// and a list read back without it is not the one given.
fn give(file: &File, descriptor: &Allocated, text: &str) -> io::Result<()> {
    keep_auto_inherited(descriptor)?;
    set(file, descriptor.0, if text.starts_with("D:P") { PROTECTED_DACL_SECURITY_INFORMATION } else { UNPROTECTED_DACL_SECURITY_INFORMATION })
}

/// Have DESCRIPTOR, when its list is marked as inherited automatically, ask
/// that the mark be kept (`SE_DACL_AUTO_INHERIT_REQ`). The entries are set as
/// given either way, and what a folder holds keeps its own.
fn keep_auto_inherited(descriptor: &Allocated) -> io::Result<()> {
    let (mut control, mut revision) = (0, 0);
    // UNSAFE(std has no access rules: a descriptor's control bits are read by a system call)
    // SAFETY: DESCRIPTOR is a whole one Windows made; CONTROL and REVISION are live locals the call fills.
    status(unsafe { GetSecurityDescriptorControl(descriptor.0, &raw mut control, &raw mut revision) })?;
    if control & SE_DACL_AUTO_INHERITED == 0 { return Ok(()); }
    // UNSAFE(std has no access rules: a descriptor's control bits are set by a system call)
    // SAFETY: DESCRIPTOR is a whole one Windows made, which outlives the call; only the bit asked for changes.
    status(unsafe { SetSecurityDescriptorControl(descriptor.0, SE_DACL_AUTO_INHERIT_REQ, SE_DACL_AUTO_INHERIT_REQ) })
}

/// A directory checked and held (`hold_private_dir`). While it is held
/// nobody can rename or delete it, nor any directory above it.
#[derive(Debug)]
pub struct HeldDir {
    /// Open to the end: what holds it.
    _dir: File,
    path: PathBuf,
}

/// The directory's own path, asked of the open directory: from its volume,
/// with no link in it. The name it was given by may come to lead elsewhere
/// (a junction above it). Of this one no directory can be renamed while it
/// is held, nor be made a junction with something in it; and the directory
/// itself, which one who opened it before it was private could make one while
/// it is empty, is asked about by whatever opens a file by this path (`placed`).
impl std::ops::Deref for HeldDir {
    type Target = Path;
    // HOST(pure): a path in memory
    fn deref(&self) -> &Path {
        &self.path
    }
}

/// The directory DIR, open and held: a directory itself and no link, this
/// user's alone, which this user may read and make files in.
///
/// # Errors
/// `PermissionDenied`, with why, when it is none of these; the calls' own.
// HOST(acquisition): opens a directory, held until it is dropped
pub fn hold_private_dir(dir: &Path) -> io::Result<HeldDir> {
    on_disk(dir)?;
    let held = OpenOptions::new()
        // The rights to read and write it are what makes the sharing count:
        // a handle that only asks of it keeps nobody from renaming it.
        .access_mode(FILE_GENERIC_READ | FILE_GENERIC_WRITE)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(dir)?;
    itself(&held)?;
    private(&held)?;
    placed(&held, dir)?;
    Ok(HeldDir { path: own_path(&held)?, _dir: held })
}

/// Whether ATTRIBUTES are of something that stands for another file: a
/// link, a junction, or any other reparse point.
// HOST(pure): reads a stat in memory
pub(in super::super) fn is_link(attributes: &std::fs::Metadata) -> bool {
    attributes.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

/// The path of the open FILE from its volume's own name, `\\?\Volume{..}\`.
fn own_path(file: &File) -> io::Result<PathBuf> {
    let mut units = vec![0_u16; 512];
    loop {
        let capacity = u32::try_from(units.len()).map_err(|_| damaged("a path"))?;
        // UNSAFE(std has no path of a handle: GetFinalPathNameByHandleW is a system call)
        // SAFETY: FILE keeps its handle open; UNITS is a live buffer of the length given.
        let length = unsafe { GetFinalPathNameByHandleW(file.as_raw_handle(), units.as_mut_ptr(), capacity, VOLUME_NAME_GUID) } as usize;
        // The path's length, or, when it does not fit, the room it needs.
        match length {
            0 => return Err(io::Error::last_os_error()),
            length if length < units.len() => return Ok(std::ffi::OsString::from_wide(&units[..length]).into()),
            length => units.resize(length, 0),
        }
    }
}

/// What a path that a held directory gave begins with (`own_path`).
const HELD: &[u8] = br"\\?\Volume{";

/// Whether the open FILE is the one PATH says, when PATH begins at a held
/// directory: an error when a link on the way led elsewhere. While FILE is
/// open its directory is not empty, so that none comes there after.
///
/// The paths are compared exactly: a directory may tell names apart by
/// case, and there `sub` and `SUB` are two places. A path held names are
/// joined to comes from Windows (`own_path`) and the names are Romacs's
/// own, so a difference in case alone is refused, never taken for the
/// same file.
// HOST(pure): a stat, a listing or a path query
pub(in super::super) fn placed(file: &File, path: &Path) -> io::Result<()> {
    if !crate::host::os_bytes(path.as_os_str()).starts_with(HELD) || own_path(file)?.as_os_str() == path.as_os_str() {
        return Ok(());
    }
    Err(io::Error::new(io::ErrorKind::PermissionDenied, "not in the directory that was checked (a link?)"))
}

/// A file made at PATH, where nothing may be, this user's alone from the
/// start: no moment passes in which others could open it. It is open for
/// RIGHTS, others having SHARE meanwhile. It is asked whether it is private,
/// and where it should be; when it is not, as on a disk that keeps no rules,
/// it is deleted again, itself and not what has its name by then, and
/// refused: the directory's rules never stand in for these.
// HOST(acquisition): makes a file or directory name
pub(in super::super) fn make_private(path: &Path, rights: u32, share: u32) -> io::Result<File> {
    use super::super::sys;
    on_disk(path)?;
    let file = sys::create_new(path, rights | READ_CONTROL | DELETE, share, &mut private_rules(false)?)?;
    if let Err(why) = private(&file).and_then(|()| placed(&file, path)) {
        let _ = sys::delete(&file);
        return Err(why);
    }
    Ok(file)
}

/// A directory made at PATH, where nothing may be, with the rules
/// `make_private` gives a file; what is made in it is this user's alone too.
///
/// Windows makes a directory by its name and gives no handle to it, so what
/// is asked after is the directory that has the name then: whether it is
/// this user's alone, none of its own and no link, and where PATH says. That
/// it is the one made cannot be told, and is not claimed. So nothing is
/// deleted when it is not so: it may be another's. An empty directory may be
/// left, and the error says what is wrong with it.
// HOST(acquisition): makes a file or directory name
pub(in super::super) fn make_private_dir(path: &Path) -> io::Result<()> {
    on_disk(path)?;
    super::super::sys::create_dir(path, &mut private_rules(true)?)?;
    private_dir_at(path)
}

/// An error unless PATH names a file on a disk: a drive's, a share's or a
/// held volume's path, or a relative one, with no stream (`name:stream`)
/// and no device. Private files are only ever such files.
fn on_disk(path: &Path) -> io::Result<()> {
    use crate::host::file_names::{Kind, forward, kind, root_length, wtf8};
    let name = forward(&wtf8(&path.as_os_str().encode_wide().collect::<Vec<_>>()));
    let plain = match kind(&name) {
        Kind::Device => name.starts_with(b"//?/Volume{"),
        Kind::Drive | Kind::Unc | Kind::VerbatimDrive | Kind::VerbatimUnc | Kind::Relative => true,
        Kind::DriveRelative | Kind::RootRelative | Kind::Home => false,
    };
    if plain && !name[root_length(&name)..].contains(&b':') { return Ok(()); }
    Err(io::Error::new(io::ErrorKind::PermissionDenied, "a private file is only made on a disk, with no stream and no device"))
}

/// Whether the directory at PATH is a directory itself, this user's alone,
/// and where PATH says.
// HOST(pure): a stat, a listing or a path query
pub(in super::super) fn private_dir_at(path: &Path) -> io::Result<()> {
    let dir = OpenOptions::new().access_mode(READ_CONTROL | FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).open(path)?;
    itself(&dir)?;
    private(&dir)?;
    placed(&dir, path)
}

/// An error unless the open DIR is a directory, and no link to one.
fn itself(dir: &File) -> io::Result<()> {
    let attributes = dir.metadata()?;
    if attributes.is_dir() && !is_link(&attributes) { return Ok(()); }
    Err(io::Error::new(io::ErrorKind::PermissionDenied, "not a directory of its own (a link?)"))
}

/// The rules of a file or, for CHILDREN, a directory that is to be this
/// user's alone, as Windows takes them when it makes one: a security
/// descriptor. Given at the making, so that there is no moment it is open.
fn private_rules(children: bool) -> io::Result<Vec<u32>> {
    Ok(private_descriptor(&me()?, children)?)
}

// What a file is.

/// `IO_REPARSE_TAG_AF_UNIX` (winnt.h): NTFS reparse point tag for Unix domain sockets.
const IO_REPARSE_TAG_AF_UNIX: u32 = 0x8000_0023;

/// Whether the open FILE is a Windows `AF_UNIX` socket reparse point.
// HOST(pure): reads the reparse tag of an open handle
pub(in super::super) fn is_af_unix(file: &File) -> bool {
    by_handle::<FILE_ATTRIBUTE_TAG_INFO>(file, FileAttributeTagInfo)
        .is_ok_and(|t| t.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 && t.ReparseTag == IO_REPARSE_TAG_AF_UNIX)
}

/// Which kind of file `file-attributes` reports on Windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    Directory,
    /// A symbolic link or a junction: a reparse point that stands for a name.
    Link,
    /// A Windows `AF_UNIX` domain socket reparse point.
    Socket,
    File,
}

/// What `file-attributes` reads of a file on Windows, all of it asked of
/// one open file. What cannot be told is None or `?`, never made up.
#[derive(Debug)]
pub struct Facts {
    pub kind: FileKind,
    pub links: u32,
    pub size: u64,
    /// Last access, last write and last change of its data or facts, each
    /// in seconds and nanoseconds since 1970.
    pub times: [(i64, i64); 3],
    pub id: Option<FileId>,
    pub owner: Option<Sid>,
    pub group: Option<Sid>,
    /// `-rwxr-xr-x` as `modes` makes it.
    pub modes: String,
}

/// The facts of what is at PATH, a link itself and not what it names. Who
/// owns it and who may use it come from its rules when this user may read
/// them; otherwise they are not told.
///
/// # Errors
/// The open's, as a missing file's; the queries'.
// HOST(pure): a stat of one open file
pub fn facts(path: &Path) -> io::Result<Facts> {
    let open = |rights| OpenOptions::new().access_mode(rights).share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).open(path);
    let (file, readable) = match open(FILE_READ_ATTRIBUTES | READ_CONTROL) {
        Ok(file) => (file, true),
        Err(_) => (open(FILE_READ_ATTRIBUTES)?, false),
    };
    let basic: FILE_BASIC_INFO = by_handle(&file, FileBasicInfo)?;
    let standard: FILE_STANDARD_INFO = by_handle(&file, FileStandardInfo)?;
    let tag: FILE_ATTRIBUTE_TAG_INFO = by_handle(&file, FileAttributeTagInfo)?;
    // A name surrogate (bit 29 of the tag) stands for another name: a link or a junction.
    let reparse = tag.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0;
    let kind = if reparse && tag.ReparseTag == IO_REPARSE_TAG_AF_UNIX { FileKind::Socket }
        else if reparse && tag.ReparseTag & 0x2000_0000 != 0 { FileKind::Link }
        else if basic.FileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0 { FileKind::Directory }
        else { FileKind::File };
    let descriptor = if readable { descriptor(&file, OWNER_SECURITY_INFORMATION | GROUP_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION).ok() } else { None };
    let rules = descriptor.as_deref().and_then(Rules::read);
    let since_1970 = |ticks: i64| {
        let ticks = ticks - 116_444_736_000_000_000;
        (ticks.div_euclid(10_000_000), ticks.rem_euclid(10_000_000) * 100)
    };
    Ok(Facts {
        kind,
        links: standard.NumberOfLinks,
        size: u64::try_from(standard.EndOfFile).unwrap_or(0),
        times: [since_1970(basic.LastAccessTime), since_1970(basic.LastWriteTime), since_1970(basic.ChangeTime)],
        id: file_id(&file).ok(),
        group: descriptor.as_deref().and_then(rules::group_of),
        modes: modes(kind, basic.FileAttributes, rules.as_ref(), path)?,
        owner: rules.map(|rules| rules.owner),
    })
}

/// `file-modes` on Windows: the open FILE's MODES (`modes`), named PATH, as
/// a number. An error, never a guess, where a right cannot be told.
///
/// # Errors
/// The queries', and `PermissionDenied` where its rules cannot be read.
// HOST(pure): a stat of one open file
pub fn mode_of(file: &File, path: &Path) -> io::Result<u32> {
    let basic: FILE_BASIC_INFO = by_handle(file, FileBasicInfo)?;
    let kind = if basic.FileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0 { FileKind::Directory } else { FileKind::File };
    let rules = Rules::read(&descriptor(file, OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION)?);
    let letters = modes(kind, basic.FileAttributes, rules.as_ref(), path)?;
    let bits = letters.bytes().skip(1).try_fold(0, |bits, letter| match letter {
        b'-' => Some(bits << 1),
        b'r' | b'w' | b'x' => Some(bits << 1 | 1),
        _ => None,
    });
    bits.ok_or_else(|| io::Error::new(io::ErrorKind::PermissionDenied, "this file's access rules cannot be read"))
}

/// Whether the read-only mark of FILE may be cleared, as a mode that lets its
/// owner write asks: FILE is this user's, its rules let this user write it,
/// and they let nobody else write it, so that the mark kept nobody but its
/// owner out (SYSTEM and Administrators aside, who may clear it anyway).
///
/// # Errors
/// `PermissionDenied`, saying which does not hold; the queries'.
// HOST(pure): a stat of one open file
pub(in super::super) fn may_clear_read_only(file: &File) -> io::Result<()> {
    let (me, token, rules) = (me()?, token()?, rules(file)?);
    let refused = |why: &str| Err(io::Error::new(io::ErrorKind::PermissionDenied, format!("its read-only mark stays: {why}")));
    if rules.owner != me { return refused("the file is not this user's"); }
    let can = |question: Vec<u32>| may(&token, question);
    if rules.own(&me, &can)?[0] & FILE_WRITE_DATA == 0 { return refused("its rules do not let this user write it"); }
    if rules.others(&me)? & (FILE_WRITE_DATA | FILE_APPEND_DATA) != 0 { return refused("its rules let others write it, as the mark kept them from"); }
    Ok(())
}

/// Give FILE, which this process made private and moved into its place, the
/// rules a file made there gets: none of its own, each its directory's to
/// give, as `SetSecurityInfo` works them out. Where the directory gives
/// none, FILE keeps what it had: never a list that lets nobody in.
// HOST(escape): changes a file's metadata others see
pub(in super::super) fn take_folder_rules(file: &File) -> io::Result<()> {
    let before = rules_text(file)?;
    let mut empty = ACL::default();
    #[expect(clippy::cast_possible_truncation, reason = "ACL header is a small fixed Windows struct")]
    let acl_size = size_of::<ACL>() as u32;
    // UNSAFE(std has no access rules: InitializeAcl is a system call)
    // SAFETY: EMPTY is a live ACL of the size given, which the call fills.
    status(unsafe { InitializeAcl(&raw mut empty, acl_size, ACL_REVISION) })?;
    let (follow, none) = (DACL_SECURITY_INFORMATION | UNPROTECTED_DACL_SECURITY_INFORMATION, std::ptr::null_mut());
    // UNSAFE(only SetSecurityInfo works out what a directory gives a file: a system call)
    // SAFETY: FILE keeps its handle open; EMPTY outlives the call; the parts not set are null.
    let told = unsafe { SetSecurityInfo(file.as_raw_handle(), SE_FILE_OBJECT, follow, none, none, &raw const empty, std::ptr::null()) };
    if told != 0 { return Err(io::Error::from_raw_os_error(told.cast_signed())); }
    if has_own_rules(file) { set_rules_text(file, &before)?; }
    Ok(())
}

/// What Windows says of the open FILE in CLASS, a struct of type T.
fn by_handle<T: Default>(file: &File, class: i32) -> io::Result<T> {
    let mut info = T::default();
    let size = u32::try_from(size_of::<T>()).map_err(|_| damaged("file information"))?;
    // UNSAFE(std has no change time, link count or reparse tag of a file: GetFileInformationByHandleEx is a system call)
    // SAFETY: FILE keeps its handle open; INFO is a live T of the size given, and CLASS is the class T answers.
    status(unsafe { GetFileInformationByHandleEx(file.as_raw_handle(), class, (&raw mut info).cast(), size) })?;
    Ok(info)
}

/// `file-attributes`' MODES on Windows. Its kind, then three rights: what
/// this user may do, for Windows names no rights of an owner's own; then
/// twice what anyone but this user, SYSTEM and Administrators is let do.
/// Writing is gone under the read-only mark; running is a directory's
/// passing, or a file's whose name ends as a program's (`runs_by_name`).
/// A right the rules cannot tell is `?`, as `ls` shows it.
fn modes(kind: FileKind, attributes: u32, rules: Option<&Rules>, path: &Path) -> io::Result<String> {
    let (me, token) = (me()?, token()?);
    let can = |question: Vec<u32>| may(&token, question);
    let mine = rules.map(|rules| rules.own(&me, &can)).transpose()?.map(|rights| rights[0]);
    let others = rules.and_then(|rules| rules.others(&me).ok());
    let runs = kind == FileKind::Directory || runs_by_name(path);
    let unwritable = attributes & FILE_ATTRIBUTE_READONLY != 0 && kind != FileKind::Directory;
    let three = |rights: Option<u32>| match rights {
        None => "???".to_owned(),
        Some(rights) => [(FILE_READ_DATA, 'r', true), (FILE_WRITE_DATA, 'w', !unwritable), (FILE_EXECUTE, 'x', runs)].iter()
            .map(|&(right, letter, may)| if rights & right != 0 && may { letter } else { '-' }).collect(),
    };
    let letter = match kind { FileKind::Directory => 'd', FileKind::Link => 'l', FileKind::Socket => 's', FileKind::File => '-' };
    Ok(format!("{letter}{}{}{}", three(mine), three(others), three(others)))
}

/// Whether PATH's name ends as a program's does on Windows: `.exe`, `.com`,
/// `.bat` or `.cmd`, in any case, as GNU's `is_exec` there has it.
// HOST(pure): reads a path in memory
#[must_use]
pub fn runs_by_name(path: &Path) -> bool {
    path.extension().and_then(|end| end.to_str()).is_some_and(|end| ["exe", "com", "bat", "cmd"].iter().any(|program| end.eq_ignore_ascii_case(program)))
}
