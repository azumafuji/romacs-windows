//! The unsafe half of foreign functions: libraries, calls and memory.
//!
//! These are safe to call from the rest of the VM because the contract is
//! the Lisp program's: it names the signature and the addresses, as a C
//! caller does, and Romacs promises nothing about a wrong one.
//!
//! On Windows a library is found without the current folder or PATH
//! (`load`), and "the process itself" is its program and the modules it has
//! loaded (`windows::process_symbol`), as Linux's global names are.
use super::{Datum, Kept, Type, decode, encode};
use libffi::middle::{Arg, Cif, CodePtr, Ret, Type as CType};
#[cfg(unix)]
pub(crate) use libloading::os::unix::Library;
#[cfg(unix)]
use libloading::os::unix::{RTLD_GLOBAL, RTLD_LAZY};
#[cfg(windows)]
pub(crate) use libloading::os::windows::Library;
use std::collections::HashMap;
#[cfg(unix)]
use std::ffi::OsStr;
use std::ffi::{CStr, c_char, c_void};
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
use std::sync::{Mutex, OnceLock, PoisonError};

type OpenLibraries = HashMap<Option<Vec<u8>>, &'static Library>;

/// The process's open libraries by the name they were asked for, None the
/// process itself. None is ever closed, so every address found in one stays
/// good. They are the process's, not the heap's: an image holds none, and a
/// binding opens its library again where it next runs.
fn libraries() -> &'static Mutex<OpenLibraries> {
    static OPEN: OnceLock<Mutex<OpenLibraries>> = OnceLock::new();
    OPEN.get_or_init(Mutex::default)
}

fn library(name: Option<&[u8]>) -> Result<&'static Library, String> {
    let mut open = libraries().lock().unwrap_or_else(PoisonError::into_inner);
    let key = name.map(<[u8]>::to_vec);
    if let Some(library) = open.get(&key) { return Ok(library); }
    #[cfg(unix)]
    // UNSAFE(libloading's open is an unsafe fn: a library's initializers run)
    // SAFETY: the Lisp program asked for this library's code to be loaded.
    let opened = unsafe { Library::open(name.map(OsStr::from_bytes), RTLD_LAZY | RTLD_GLOBAL) }.map_err(|e| e.to_string());
    #[cfg(windows)]
    let opened = name.map_or_else(|| Library::this().map_err(|e| e.to_string()), load);
    let library: &'static Library = Box::leak(Box::new(opened?));
    open.insert(key, library);
    Ok(library)
}

/// The first of NAMES that opens, or every one's error.
fn first_library(names: &[Vec<u8>]) -> Result<&'static Library, String> {
    let mut errors = vec![];
    for name in names {
        match library(Some(name)) {
            Ok(opened) => return Ok(opened),
            Err(error) => errors.push(error),
        }
    }
    Err(errors.join("; "))
}

/// The address of SYMBOL in the first of NAMES that opens; in the process
/// itself when there are none.
pub(crate) fn symbol(names: &[Vec<u8>], symbol: &[u8]) -> Result<usize, String> {
    #[cfg(windows)]
    {
        if names.is_empty() { return windows::process_symbol(symbol); }
    }
    let library = if names.is_empty() { library(None)? } else { first_library(names)? };
    // UNSAFE(libloading's symbol lookup is an unsafe fn)
    // SAFETY: the symbol is read as an address only.
    let found = unsafe { library.get::<*mut c_void>(symbol) }.map_err(|e| symbol_error(&e, symbol))?;
    let at = found.as_raw_ptr().expose_provenance();
    // Windows: a forwarded export's code is in another module than the library's, kept too.
    #[cfg(windows)]
    keep(at)?;
    Ok(at)
}

/// A failed lookup of SYMBOL, in words: on Windows "the procedure could not
/// be found" (127) said as Linux's dlerror says it.
fn symbol_error(error: &libloading::Error, symbol: &[u8]) -> String {
    #[cfg(windows)]
    {
        if os_code(error) == Some(127) { return format!("undefined symbol: {}", String::from_utf8_lossy(symbol)); }
    }
    #[cfg(unix)]
    let _ = symbol;
    error.to_string()
}

fn c_type(ty: &Type) -> CType {
    match ty {
        Type::Void => CType::void(),
        Type::Integer { bytes: 1, signed: true } => CType::i8(),
        Type::Integer { bytes: 1, signed: false } => CType::u8(),
        Type::Integer { bytes: 2, signed: true } => CType::i16(),
        Type::Integer { bytes: 2, signed: false } => CType::u16(),
        Type::Integer { bytes: 4, signed: true } => CType::i32(),
        Type::Integer { bytes: 4, signed: false } => CType::u32(),
        Type::Integer { signed: true, .. } => CType::i64(),
        Type::Integer { signed: false, .. } => CType::u64(),
        Type::Float => CType::f32(),
        Type::Double => CType::f64(),
        Type::Pointer | Type::Text | Type::Bytes => CType::pointer(),
        Type::Struct(fields) => CType::structure(fields.iter().map(c_type)),
    }
}

/// A C function's type: the result's, the arguments', and how many of them
/// come before its `...`, if it has one.
pub(crate) struct Signature {
    pub result: Type,
    pub arguments: Vec<Type>,
    pub fixed: Option<usize>,
}

/// BYTES in storage aligned for any C type of a signature.
fn aligned(bytes: &[u8]) -> Vec<u128> {
    let mut words = vec![0u128; bytes.len().div_ceil(size_of::<u128>()).max(1)];
    bytemuck::cast_slice_mut(&mut words)[..bytes.len()].copy_from_slice(bytes);
    words
}

/// What calling ADDRESS as SIGNATURE with ARGUMENTS gives, and the errno it
/// left: on Windows, Windows's last error (`GetLastError`), the error its
/// own functions leave, not the C library's `errno`.
pub(crate) fn call(address: usize, signature: &Signature, arguments: &[Datum]) -> Result<(Datum, i32), String> {
    if address == 0 { return Err("A foreign call to a null address".into()); }
    if arguments.len() != signature.arguments.len() { return Err(format!("{} arguments for {} types", arguments.len(), signature.arguments.len())); }
    let mut kept = Kept::new();
    let encoded = signature.arguments.iter().zip(arguments)
        .map(|(ty, datum)| encode(ty, datum, &mut kept).map(|bytes| aligned(&bytes)))
        .collect::<Result<Vec<_>, _>>()?;
    let types = signature.arguments.iter().map(c_type);
    let result = c_type(&signature.result);
    let cif = match signature.fixed {
        Some(fixed) => Cif::try_new_variadic(types, fixed, result),
        None => Cif::try_new(types, result),
    }.map_err(|e| format!("A signature C cannot call: {e:?}"))?;
    let pointers: Vec<Arg> = encoded.iter().map(|words| Arg::new(words.as_slice())).collect();
    let mut out = aligned(&vec![0; signature.result.size()]);
    let code = CodePtr::from_ptr(std::ptr::with_exposed_provenance(address));
    // UNSAFE(a call through a C signature known only at run time: no crate can check it)
    // SAFETY: the arguments and the result have the signature's layout and
    // outlive the call; that ADDRESS is a function of SIGNATURE is the Lisp
    // program's contract.
    unsafe { cif.call_return_into(code, &pointers, Ret::new(out.as_mut_slice())) };
    let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
    drop(kept);
    Ok((texts(&signature.result, decode(&signature.result, &bytemuck::cast_slice(&out)[..signature.result.size()])), errno))
}

/// DATUM of type TY with each `char *`'s address replaced by its text.
fn texts(ty: &Type, datum: Datum) -> Datum {
    match (ty, datum) {
        (Type::Text, Datum::Integer(address)) => usize::try_from(address).map_or(Datum::Nil, |at| Datum::Bytes(text(at))),
        (Type::Struct(fields), Datum::List(values)) => Datum::List(fields.iter().zip(values).map(|(field, value)| texts(field, value)).collect()),
        (_, datum) => datum,
    }
}

fn text(address: usize) -> Vec<u8> {
    // UNSAFE(a C string at an address Lisp names)
    // SAFETY: the Lisp program's contract: a NUL-terminated string is there.
    unsafe { CStr::from_ptr(std::ptr::with_exposed_provenance::<c_char>(address)) }.to_bytes().to_vec()
}

/// LENGTH bytes at ADDRESS.
pub(crate) fn read_bytes(address: usize, length: usize) -> Vec<u8> {
    if length == 0 { return vec![]; }
    let mut out = vec![0u8; length];
    // UNSAFE(memory at an address Lisp names)
    // SAFETY: the Lisp program's contract: LENGTH bytes can be read there;
    // OUT is fresh storage of that length.
    unsafe { std::ptr::copy(std::ptr::with_exposed_provenance::<u8>(address), out.as_mut_ptr(), length) };
    out
}

/// BYTES written at ADDRESS.
pub(crate) fn write_bytes(address: usize, bytes: &[u8]) {
    // UNSAFE(memory at an address Lisp names)
    // SAFETY: the Lisp program's contract: BYTES' length can be written there.
    unsafe { std::ptr::copy(bytes.as_ptr(), std::ptr::with_exposed_provenance_mut::<u8>(address), bytes.len()) };
}

/// The value of TYPE at ADDRESS.
pub(crate) fn read(address: usize, ty: &Type) -> Datum {
    texts(ty, decode(ty, &read_bytes(address, ty.size())))
}

/// Windows: the library NAME (Lisp's bytes, WTF-8), as `LoadLibraryExW`
/// finds it with neither the current folder nor PATH, nothing of the
/// process's own search changed. A name with a folder in it is that file and
/// no other (`windows::exact`, Group 1's exact form), what it needs looked
/// for beside it, then in Romacs's folder and the system's; a bare name
/// (`windows::bare`) only in Romacs's folder and the system's, `.dll` added
/// to one without an extension, as Windows does. Refused: a name relative
/// to a drive's own folder (`c:foo.dll`), which Romacs does not read; what
/// Group 1 refuses of any file name; and a name Windows's loader would read
/// as another. Only the libraries loaded with this one are searched so:
/// what a library loads later itself, or on first use (a delayed import),
/// follows the process's own search.
///
/// # Errors
/// What was refused or found, in words (`windows::why`): no such file, a
/// library it needs missing, another processor's library, no library,
/// denied.
#[cfg(windows)]
pub(crate) fn load(name: &[u8]) -> Result<Library, String> {
    use crate::host::file_names::{Kind, is_separator, kind};
    use libloading::os::windows::{LOAD_LIBRARY_SEARCH_APPLICATION_DIR, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32};
    let shown = String::from_utf8_lossy(name).into_owned();
    // Windows would read the name to its NUL: another file.
    if name.contains(&0) { return Err(format!("{shown}: a name holding a NUL")); }
    if kind(name) == Kind::DriveRelative {
        return Err(format!("{shown}: relative to a drive's own folder, which Romacs does not read: give its folder"));
    }
    let explicit = name.iter().any(|&byte| is_separator(byte));
    let (file, flags) = if explicit {
        (windows::exact(name), LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_APPLICATION_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32)
    } else {
        (windows::bare(name), LOAD_LIBRARY_SEARCH_APPLICATION_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32)
    };
    let file = file.map_err(|why| format!("{shown}: {why}"))?;
    let given = if explicit { windows::closed(&file) } else { file.clone() };
    // UNSAFE(libloading's load is an unsafe fn: a library's initializers run)
    // SAFETY: the Lisp program asked for this library's code to be loaded; the flags keep the search to the folders named.
    unsafe { Library::load_with_flags(&given, flags) }.map_err(|error| format!("{shown}: {}", windows::why(&file, explicit, &error)))
}

/// Windows: keeps the module holding ADDRESS, code or data a lookup found,
/// loaded for the rest of the process (`windows::keep`).
///
/// # Errors
/// No loaded module holds ADDRESS, or Windows would not pin it.
#[cfg(windows)]
pub(crate) fn keep(address: usize) -> Result<(), String> {
    windows::keep(address)
}

/// Windows: the error number a libloading call failed with, if Windows gave one.
#[cfg(windows)]
pub(crate) fn os_code(error: &libloading::Error) -> Option<i32> {
    std::error::Error::source(error).and_then(|source| source.downcast_ref::<std::io::Error>()).and_then(std::io::Error::raw_os_error)
}

#[cfg(windows)]
mod windows {
    use std::collections::HashMap;
    use std::ffi::CString;
    use std::path::{Path, PathBuf};
    use std::sync::{Mutex, OnceLock, PoisonError};
    use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE};
    use windows_sys::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_PIN, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleHandleExW, GetProcAddress,
    };
    use windows_sys::Win32::System::ProcessStatus::K32EnumProcessModules;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    /// The file NAME (a name with a folder) names, as Windows takes it to
    /// open that file and no other: Group 1's exact form (`host::file_path`,
    /// `\\?\` and the name as written), a relative NAME read in the working
    /// folder, as dlopen reads it. `closed` makes it the loader's.
    ///
    /// # Errors
    /// What `file_path` refuses of any file name (a device or volume, as
    /// `//./x` and `//?/GLOBALROOT/...`; an exact name with a `.`, `..` or
    /// empty part; a name relative to a drive; a character no name holds;
    /// `:` before the last part), the null device, a folder's name; a
    /// named stream (`a.txt:lib.dll`: a `:` left in the last part once
    /// `file_path` took the name, which a drive's then never is), as no
    /// library is loaded from a stream, though Group 1 lets other file
    /// operations name one; and a part ending in a dot, or a last one in a
    /// space, which Windows's loader drops even from a `\\?\` name, so would
    /// load another file (shown).
    pub(super) fn exact(name: &[u8]) -> Result<PathBuf, String> {
        use crate::host::file_names::{self, Kind};
        let whole = if file_names::absolute(name) { name.to_vec() } else {
            let here = crate::host::current_dir().map_err(|e| format!("the working folder: {e}"))?;
            [crate::host::lisp_name(here.as_os_str()), b"/".to_vec(), name.to_vec()].concat()
        };
        if file_names::kind(&whole) == Kind::Device { return Err("a device's name, not a library's".into()); }
        let last = whole.rsplit(|&byte| file_names::is_separator(byte)).next().unwrap_or_default();
        // `.` and `..` last: `file_path` makes them a folder, which the loader would read as FOLDER.DLL.
        if matches!(last, b"" | b"." | b"..") { return Err("a folder's name, not a library's".into()); }
        let dotted = whole.split(|&byte| file_names::is_separator(byte)).any(|part| part.ends_with(b".") && part != b"." && part != b"..");
        if dotted || last.ends_with(b" ") {
            return Err("a part ends in a dot, or the name in a space, which Windows's loader would read without it".into());
        }
        let path = crate::host::file_path(whole.clone()).map_err(|e| e.to_string())?;
        // Group 1's checks passed: no drive's colon is left in the last part, so one there names a stream.
        if last.contains(&b':') { return Err("a named stream, which no library is loaded from".into()); }
        Ok(path)
    }

    /// The exact FILE as the loader must be given it: a last part without
    /// an extension closed by a dot, or Windows would add `.DLL` (its loader
    /// reads the dot so in a `\\?\` name too; the file system, asked of
    /// FILE so, would not).
    pub(super) fn closed(file: &Path) -> PathBuf {
        use std::os::windows::ffi::OsStrExt;
        let bare = file.file_name().is_some_and(|last| !last.encode_wide().any(|unit| unit == u16::from(b'.')));
        let mut given = file.as_os_str().to_owned();
        if bare { given.push("."); }
        given.into()
    }

    /// A bare NAME as the loader is given it, to search Romacs's folder and
    /// the system's.
    ///
    /// # Errors
    /// A name Windows would read as another: a device's (`nul.dll`, `con`),
    /// one ending in a dot or a space, one holding a character no name may
    /// (Group 1's `creatable`); a stream's (`:`); `.` and `..`; one that is no
    /// WTF-8.
    pub(super) fn bare(name: &[u8]) -> Result<PathBuf, String> {
        if matches!(name, b"." | b"..") || name.contains(&b':') { return Err("not a library's name".into()); }
        crate::host::file_names::creatable(name).map_err(|why| why.to_string())?;
        crate::host::os_string(name).map(PathBuf::from).ok_or_else(|| "not a name Windows can hold".into())
    }

    /// What a failed load found, in words: Windows says "not found" (126)
    /// for the library and for one it needs alike, and "bad format" (193)
    /// for another processor's library, a damaged one and no library; a file
    /// named (EXPLICIT) tells them apart.
    pub(super) fn why(file: &Path, explicit: bool, error: &libloading::Error) -> String {
        let words = || std::error::Error::source(error).map_or_else(|| error.to_string(), std::string::ToString::to_string);
        let found = explicit.then(|| crate::host::metadata(file).ok()).flatten();
        match (super::os_code(error), found) {
            // HOST(Path::is_dir, pure): a fact of the metadata `host::metadata` read
            (_, Some(meta)) if meta.is_dir() => "a folder, not a library".into(),
            (Some(126), Some(_)) => "a library it needs is missing (beside it, in Romacs's folder or the system's)".into(),
            (Some(126), None) if explicit => "no such file".into(),
            (Some(126), None) => "not in Romacs's folder or the system's, or a library it needs is missing".into(),
            (Some(193), Some(_)) => machine(file),
            (Some(193), None) => "not a library this Romacs can load".into(),
            (Some(5), _) => "access denied".into(),
            _ => words(),
        }
    }

    /// Whose processor FILE's code is for, from its PE header, against this
    /// Romacs's own.
    fn machine(file: &Path) -> String {
        const OWN: u16 = if cfg!(target_arch = "aarch64") { 0xaa64 } else { 0x8664 };
        let bytes = crate::host::open_input(file, 0).and_then(|mut input| input.read_range(0, 65_536)).unwrap_or_default();
        let at = |i: usize, n: usize| bytes.get(i..i + n);
        let pe = at(0x3c, 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
        let machine = pe.filter(|&pe| bytes.starts_with(b"MZ") && at(pe, 4) == Some(b"PE\0\0")).and_then(|pe| at(pe + 4, 2)).map(|b| u16::from_le_bytes([b[0], b[1]]));
        let name = |machine: u16| match machine { 0x014c => "32-bit x86".to_string(), 0x8664 => "x86-64".into(), 0xaa64 => "ARM64".into(), other => format!("machine {other:#06x}") };
        match machine {
            Some(own) if own == OWN => "a library for this processor, damaged, or one a library it needs is for another".into(),
            Some(other) => format!("a library for {}, which this {} Romacs cannot load", name(other), name(OWN)),
            None => "not a library".into(),
        }
    }

    /// The address of SYMBOL in the process itself: its program first, then
    /// the C library Romacs itself uses (as Linux's process finds libc's),
    /// then each other module it has loaded, as Windows lists them (the
    /// order they were loaded), but `ntdll.dll`: its partial C library
    /// (`_snprintf` without floating point, shown) would answer for C's
    /// names the real one does not export. Its own functions are found by
    /// naming it (`"ntdll.dll"`). The module whose code it is is pinned for
    /// the rest of the process (`keep`), as every library here is kept, so
    /// the address stays good; it is kept here, found once. The lock is held
    /// through the search: a second first lookup waits for the one answer,
    /// never finds another (of a module loaded meanwhile), and pins nothing
    /// twice. What the loader runs meanwhile (a forwarded export's library
    /// loading) calls nothing of Romacs's, as `library`'s loads under its
    /// lock do not.
    ///
    /// # Errors
    /// No module has SYMBOL; the modules could not be listed, which says
    /// nothing of SYMBOL; its module could not be kept loaded.
    pub(super) fn process_symbol(symbol: &[u8]) -> Result<usize, String> {
        static FOUND: OnceLock<Mutex<HashMap<Vec<u8>, usize>>> = OnceLock::new();
        let mut found = FOUND.get_or_init(Mutex::default).lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(&at) = found.get(symbol) { return Ok(at); }
        let name = CString::new(symbol).map_err(|_| "a symbol's name holds a NUL".to_string())?;
        for module in modules()? {
            if let Some(at) = held(module, &name)? {
                found.insert(symbol.to_vec(), at);
                return Ok(at);
            }
        }
        Err(format!("undefined symbol: {}", String::from_utf8_lossy(symbol)))
    }

    /// The process's modules: its program, the C library Romacs uses, then
    /// the rest in load order, as Windows lists them at the call.
    fn modules() -> Result<Vec<HMODULE>, String> {
        let mut modules: Vec<HMODULE> = Vec::new();
        let mut needed = 0_u32;
        // Asked again with room for what Windows said it has, while it grows.
        loop {
            let room = (needed as usize / size_of::<HMODULE>()).max(256);
            modules.resize(room, std::ptr::null_mut());
            let size = u32::try_from(room * size_of::<HMODULE>()).unwrap_or(u32::MAX);
            // UNSAFE(no crate lists a process's modules: K32EnumProcessModules is a system call)
            // SAFETY: MODULES holds SIZE bytes, NEEDED is a live local; the process's own pseudo-handle needs no closing.
            if unsafe { K32EnumProcessModules(GetCurrentProcess(), modules.as_mut_ptr(), size, &raw mut needed) } == 0 {
                return Err(format!("the process's modules could not be listed: {}", std::io::Error::last_os_error()));
            }
            if needed <= size { break; }
        }
        modules.truncate(needed as usize / size_of::<HMODULE>());
        let (crt, ntdll) = (loaded("ucrtbase.dll"), loaded("ntdll.dll"));
        modules.retain(|&module| Some(module) != crt && Some(module) != ntdll);
        if let Some(crt) = crt { modules.insert(1.min(modules.len()), crt); }
        Ok(modules)
    }

    /// The loaded module NAME, without a reference: `ucrtbase.dll`, the
    /// Universal C Runtime the MSVC target links (a program built with the C
    /// runtime inside it exports none of it, so its names are still found
    /// there when Windows has it loaded), and `ntdll.dll`, both loaded while
    /// Romacs runs.
    fn loaded(name: &str) -> Option<HMODULE> {
        let mut module: HMODULE = std::ptr::null_mut();
        let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
        // UNSAFE(no crate finds a loaded module by its name: GetModuleHandleExW is a system call)
        // SAFETY: NAME ends in a NUL; no reference is taken, as these modules stay loaded while Romacs runs.
        (unsafe { GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, name.as_ptr(), &raw mut module) } != 0).then_some(module)
    }

    /// NAME's address in MODULE, if it has it, its code's own module pinned
    /// (`keep`). A module unloaded since it was listed is passed over; one
    /// loaded since at its address is read as what it now is, a module of
    /// the process.
    fn held(module: HMODULE, name: &CString) -> Result<Option<usize>, String> {
        let mut own: HMODULE = std::ptr::null_mut();
        // UNSAFE(no crate takes a hold of a loaded module or reads its exports: these are system calls)
        // SAFETY: a module is asked by its own base address, which GetModuleHandleExW checks, and taken with a
        // reference, so it cannot be unloaded while read; NAME ends in a NUL.
        let function = unsafe {
            if GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, module.cast_const().cast(), &raw mut own) == 0 { return Ok(None); }
            GetProcAddress(own, name.as_ptr().cast())
        };
        let kept = function.map(|function| keep(function as usize).map(|()| function as usize)).transpose();
        // UNSAFE(no crate gives back a module's reference: FreeLibrary is a system call)
        // SAFETY: gives back the one reference taken above, once the code found, if any, is pinned in its own module: a
        // forwarded export's library, which MODULE's may hold, stays loaded with it.
        unsafe { FreeLibrary(own) };
        kept
    }

    /// Keeps the module holding ADDRESS loaded for the rest of the process:
    /// pinned, so that no one's free unloads it, and an address found in it
    /// stays good. That is the address's own module: a forwarded export's
    /// code is in another than the one asked (`kernel32`'s `HeapAlloc` is
    /// ntdll's code). Pinning a pinned module again changes nothing.
    ///
    /// # Errors
    /// No loaded module holds ADDRESS, or Windows would not pin it: then the
    /// address is not given out.
    pub(super) fn keep(address: usize) -> Result<(), String> {
        let mut module: HMODULE = std::ptr::null_mut();
        let flags = GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_PIN;
        // UNSAFE(no crate pins a loaded module: GetModuleHandleExW is a system call)
        // SAFETY: ADDRESS is only looked up among the loaded modules' ranges, never read; MODULE is a live local; a
        // pin takes no reference to give back.
        let pinned = unsafe { GetModuleHandleExW(flags, std::ptr::with_exposed_provenance::<u16>(address), &raw mut module) } != 0;
        if pinned { Ok(()) } else { Err(format!("the module holding the address found could not be kept loaded: {}", std::io::Error::last_os_error())) }
    }

    #[cfg(test)]
    mod tests {
        use super::exact;

        #[test]
        fn a_library_in_a_named_stream_is_refused_and_a_drives_colon_is_not() {
            let stream = "a named stream, which no library is loaded from";
            assert_eq!(exact(b"c:/x/a.txt:lib.dll").err().as_deref(), Some(stream));
            assert_eq!(exact(b"//?/C:/x/a.txt:lib.dll").err().as_deref(), Some(stream));
            assert!(exact(b"c:/x/lib.dll").is_ok());
            assert!(exact(b"//?/C:/x/lib.dll").is_ok());
            // Group 1 reads `//?/C:` as a device, and says so first.
            assert!(exact(b"//?/C:").err().is_some_and(|e| e.contains("device")));
            // A colon in a part that `..` takes away names no stream.
            assert!(exact(b"c:/x/a.txt:s/../lib.dll").is_ok());
        }
    }
}
