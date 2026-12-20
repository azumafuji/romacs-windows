//! fns.c `Flocale_info` and sysdep.c `str_collate` on Windows: the locale
//! the environment names, as on Linux (`LC_ALL`, then the category's own
//! variable, then `LANG`), else the user's own, as Windows has it; read with
//! `GetLocaleInfoEx`, and strings compared with `CompareStringEx`.
//!
//! A locale's text is UTF-8, whatever its name says (`de_DE.ISO-8859-1` is
//! read as `de-DE`): Romacs uses no code page of Windows's, and names of
//! files never pass through a locale. The "C" locale is glibc's: English
//! names, A4, and strings compared by their characters' codes.
//!
//! The unsafe code is the three calls into Windows's locale functions: no
//! crate in `Cargo.lock` reads Windows's locales or compares as it does.
use super::{Info, Item};
use std::cmp::Ordering;
use std::ffi::CStr;
use windows_sys::Win32::Globalization::{
    CSTR_EQUAL, CSTR_GREATER_THAN, CSTR_LESS_THAN, CompareStringEx, GetLocaleInfoEx, IsValidLocaleName, LOCALE_ICONSTRUCTEDLOCALE,
    LOCALE_IPAPERSIZE, LOCALE_RETURN_NUMBER, LOCALE_SDAYNAME1, LOCALE_SMONTHNAME1, NORM_IGNORECASE,
};

/// Which locale: glibc's "C" (its text UTF-8 for `C.UTF-8`), or one of
/// Windows's by its name (`en-US`), or the user's own (`None`).
enum Locale {
    C { utf8: bool },
    Windows(Option<Vec<u16>>),
}

/// The locale the environment names for CATEGORY (`LC_TIME`...), as glibc
/// reads it: `LC_ALL`, then CATEGORY, then `LANG`, the first not empty.
/// None of them: the user's own. A name Windows does not know: "C", as
/// setlocale keeps it for a locale the system does not have.
fn environment(category: &str) -> Locale {
    let set = ["LC_ALL", category, "LANG"].into_iter()
        .find_map(|name| crate::host::getenv(name).and_then(|v| v.into_string().ok()).filter(|v| !v.is_empty()));
    match set {
        None => Locale::Windows(None),
        Some(name) => named(&name).unwrap_or(Locale::C { utf8: false }),
    }
}

/// The locale NAME names: `C` or `POSIX` glibc's; `ll_CC.CODESET@MODIFIER`
/// Windows's `ll-CC`; a name of Windows's form as it is. None for a name
/// Windows does not know: one it would only make up from the name's form
/// (a "constructed" locale) is not known.
fn named(name: &str) -> Option<Locale> {
    if matches!(name, "C" | "POSIX") || name.starts_with("C.") {
        let codeset = name.strip_prefix("C.").unwrap_or_default().to_ascii_lowercase().replace('-', "");
        return Some(Locale::C { utf8: codeset == "utf8" });
    }
    let bare = name.split(['.', '@']).next().unwrap_or(name).replace('_', "-");
    let wide: Vec<u16> = bare.encode_utf16().chain([0]).collect();
    // UNSAFE(no crate asks Windows which locales it has: IsValidLocaleName is a system call)
    // SAFETY: WIDE ends in a NUL; the call only reads it.
    let valid = unsafe { IsValidLocaleName(wide.as_ptr()) } != 0;
    let made_up = || info(Some(&wide), LOCALE_ICONSTRUCTEDLOCALE | LOCALE_RETURN_NUMBER).is_some_and(|n| n.first() == Some(&1));
    (valid && !bare.is_empty() && !made_up()).then_some(Locale::Windows(Some(wide)))
}

/// Windows's text for ITEM of LOCALE (None: the user's), or a number with
/// `LOCALE_RETURN_NUMBER`; None where it has none.
fn info(locale: Option<&[u16]>, item: u32) -> Option<Vec<u16>> {
    let mut out = [0_u16; 128];
    let name = locale.map_or(std::ptr::null(), <[u16]>::as_ptr);
    // UNSAFE(no crate reads Windows's locales: GetLocaleInfoEx is a system call)
    // SAFETY: NAME is null (the user's locale) or ends in a NUL; OUT holds 128 units, as said.
    let n = unsafe { GetLocaleInfoEx(name, item, out.as_mut_ptr(), 128) };
    let n = usize::try_from(n).ok().filter(|&n| n > 0)?;
    Some(out[..n].to_vec())
}

/// Windows's text for ITEM, in UTF-8, without its closing NUL.
fn text(locale: Option<&[u16]>, item: u32) -> Option<Vec<u8>> {
    let units = info(locale, item)?;
    let end = units.iter().position(|&c| c == 0).unwrap_or(units.len());
    Some(String::from_utf16_lossy(&units[..end]).into_bytes())
}

pub(crate) fn query(item: Item) -> Option<Info> {
    let category = match item { Item::Codeset => "LC_CTYPE", Item::Days | Item::Months => "LC_TIME", Item::Paper => "LC_PAPER" };
    match environment(category) {
        Locale::C { utf8 } => Some(c_locale(item, utf8)),
        Locale::Windows(name) => windows_locale(item, name.as_deref()),
    }
}

/// glibc's "C" locale, or `C.UTF-8` with UTF8.
fn c_locale(item: Item, utf8: bool) -> Info {
    const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
    const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    let texts = |names: &[&str]| Info::Texts(names.iter().map(|n| n.as_bytes().to_vec()).collect());
    match item {
        Item::Codeset => Info::Text(if utf8 { b"UTF-8".to_vec() } else { b"ANSI_X3.4-1968".to_vec() }),
        Item::Days => texts(&DAYS),
        Item::Months => texts(&MONTHS),
        Item::Paper => Info::Paper(210, 297),
    }
}

/// A locale of Windows's, NAME (None: the user's).
fn windows_locale(item: Item, name: Option<&[u16]>) -> Option<Info> {
    match item {
        Item::Codeset => Some(Info::Text(b"UTF-8".to_vec())),
        // Windows's days begin on Monday (SDAYNAME1), glibc's on Sunday.
        Item::Days => Some(Info::Texts([6, 0, 1, 2, 3, 4, 5].into_iter().map(|d| text(name, LOCALE_SDAYNAME1 + d)).collect::<Option<_>>()?)),
        Item::Months => Some(Info::Texts((0..12).map(|m| text(name, LOCALE_SMONTHNAME1 + m)).collect::<Option<_>>()?)),
        Item::Paper => {
            let size = info(name, LOCALE_IPAPERSIZE | LOCALE_RETURN_NUMBER)?;
            let size = u32::from(*size.first()?) | u32::from(*size.get(1)?) << 16;
            // Letter, legal, A3, A4, in millimeters as glibc gives them.
            let (width, height) = match size { 1 => (216, 279), 5 => (216, 356), 8 => (297, 420), 9 => (210, 297), _ => return None };
            Some(Info::Paper(width, height))
        }
    }
}

/// sysdep.c `str_collate` on Windows: the character codes A and B, each read
/// up to its first NUL, compared in LOCALE (a locale's name), else the
/// environment's (`LC_COLLATE`); `IGNORE_CASE` compares without case. The "C"
/// locale compares codes, ASCII's letters lowered when `IGNORE_CASE`, as
/// glibc's does. The errors are GNU's messages.
pub(crate) fn collate(a: &[u32], b: &[u32], locale: Option<&CStr>, ignore_case: bool) -> Result<Ordering, String> {
    let chosen = match locale {
        // An empty name is the environment's, as glibc's newlocale reads "".
        None => environment("LC_COLLATE"),
        Some(name) if name.is_empty() => environment("LC_COLLATE"),
        Some(name) => {
            let text = name.to_string_lossy();
            named(&text).ok_or_else(|| format!("Invalid locale {text}: {}", crate::host::error_text(libc::ENOENT)))?
        }
    };
    let cut = |s: &[u32]| s.iter().position(|&c| c == 0).map_or(s, |end| &s[..end]).to_vec();
    let (a, b) = (cut(a), cut(b));
    match chosen {
        Locale::C { .. } => {
            let lower = |c: u32| if ignore_case && (u32::from(b'A')..=u32::from(b'Z')).contains(&c) { c + 32 } else { c };
            Ok(a.iter().map(|&c| lower(c)).cmp(b.iter().map(|&c| lower(c))))
        }
        Locale::Windows(name) => compare(name.as_deref(), &units(&a)?, &units(&b)?, ignore_case),
    }
}

/// Character codes as UTF-16; a code past Unicode's (a raw byte's) has none.
fn units(codes: &[u32]) -> Result<Vec<u16>, String> {
    let invalid = || format!("Invalid string for collation: {}", crate::host::error_text(libc::EILSEQ));
    let mut out = Vec::with_capacity(codes.len());
    for &code in codes {
        match code {
            // A lone surrogate's code is kept as it is, as Windows's strings may hold one.
            0..=0xFFFF => out.push(u16::try_from(code).map_err(|_| invalid())?),
            0x1_0000..=0x10_FFFF => out.extend(char::from_u32(code).ok_or_else(invalid)?.encode_utf16(&mut [0; 2]).iter()),
            _ => return Err(invalid()),
        }
    }
    Ok(out)
}

/// `CompareStringEx` of A and B in LOCALE (None: the user's).
fn compare(locale: Option<&[u16]>, a: &[u16], b: &[u16], ignore_case: bool) -> Result<Ordering, String> {
    let name = locale.map_or(std::ptr::null(), <[u16]>::as_ptr);
    let (Ok(a_len), Ok(b_len)) = (i32::try_from(a.len()), i32::try_from(b.len())) else { return Err("Invalid string for collation: too long".into()) };
    let flags = if ignore_case { NORM_IGNORECASE } else { 0 };
    // UNSAFE(no crate compares as Windows's locales do: CompareStringEx is a system call)
    // SAFETY: NAME is null or ends in a NUL; A and B are their lengths' units; no version or reserved data.
    let result = unsafe { CompareStringEx(name, flags, a.as_ptr(), a_len, b.as_ptr(), b_len, std::ptr::null(), std::ptr::null(), 0) };
    match result {
        CSTR_LESS_THAN => Ok(Ordering::Less),
        CSTR_EQUAL => Ok(Ordering::Equal),
        CSTR_GREATER_THAN => Ok(Ordering::Greater),
        _ => Err(format!("Invalid string for collation: {}", std::io::Error::last_os_error())),
    }
}
