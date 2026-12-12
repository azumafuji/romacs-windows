//! File names on Windows as Lisp writes them, and as Windows takes them:
//! pure rules over bytes and UTF-16 units, with no system call and no
//! `cfg`, so both systems test them. Unix names keep their own rules
//! (`prims/expand_file_name.rs`).
//!
//! A Lisp name is bytes. On Windows they are WTF-8: UTF-8, and a UTF-16
//! surrogate without its partner written as if it were a character, in
//! three bytes. A pair is only ever written as the character it makes. So a
//! Windows name has one Lisp spelling, and a spelling one name.
//!
//! Lisp writes `c:/dir/file` and `//server/share/file`. Windows is given
//! the same name as `\\?\C:\dir\file`, which it takes as written: it drops
//! no closing dot or space and finds no device in a name, so the file Lisp
//! names is the one opened.
#![cfg_attr(
    all(unix, not(test)),
    expect(dead_code, reason = "the conversions are the Windows host's; Linux uses the lexical rules, and tests all")
)]

use std::fmt;

/// Why a Lisp name names no file Windows can be given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refused {
    /// Bytes that no Windows name has: not WTF-8.
    NotUnicode,
    /// A NUL byte.
    Nul,
    /// `c:foo`: relative to a directory of a drive, which only expansion
    /// makes absolute.
    DriveRelative,
    /// `/foo`: relative to a drive, which only expansion makes absolute.
    RootRelative,
    /// `//server` alone: a share is needed.
    NoShare,
    /// `//./x`, `//?/x` that is no drive or share, `//?/C:` without its
    /// root: a device or a volume, not a file.
    Device,
    /// An exact name (`//?/`) with a `.`, `..` or empty part, which Windows
    /// would take as written.
    Exact,
    /// A character no Windows file name may hold.
    Character(u8),
    /// A device's name, as `con` or `com1.txt`: other programs would open
    /// the device.
    Reserved,
    /// A closing dot or space: other programs would drop it.
    TrailingDotOrSpace,
}

impl fmt::Display for Refused {
    // HOST(pure): writes why in memory
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotUnicode => f.write_str("File name is not a Windows name (not WTF-8)"),
            Self::Nul => f.write_str("File name contains a NUL byte"),
            Self::DriveRelative => f.write_str("File name is relative to a drive's own directory: expand it first"),
            Self::RootRelative => f.write_str("File name is relative to a drive: expand it first"),
            Self::NoShare => f.write_str("Network file name names no share"),
            Self::Device => f.write_str("File name names a device, not a file"),
            Self::Exact => f.write_str("Exact file name (//?/) holds `.', `..' or an empty part, which Windows would take as written"),
            Self::Character(byte) => write!(f, "File name contains `{}', which Windows names cannot hold", char::from(*byte)),
            Self::Reserved => f.write_str("File name is a device's name, which other programs would open as the device"),
            Self::TrailingDotOrSpace => f.write_str("File name ends in a dot or a space, which other programs would drop"),
        }
    }
}

/// What a Windows name is, by its beginning. `\` counts as `/`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// `c:/x`.
    Drive,
    /// `c:x`, `c:`.
    DriveRelative,
    /// `/x`: on the drive or share of the directory it is relative to.
    RootRelative,
    /// `//server/share/x`.
    Unc,
    /// `//?/C:/x`: exact, as Windows takes it.
    VerbatimDrive,
    /// `//?/UNC/server/share/x`: exact.
    VerbatimUnc,
    /// `//./x`, `//?/x` for any other X: a device or a volume, not a file.
    Device,
    /// `~`, `~user`: a home, which only expansion reads.
    Home,
    /// Anything else.
    Relative,
}

/// Whether BYTE parts a Windows name.
// HOST(pure): a rule over a name in memory
pub(crate) fn is_separator(byte: u8) -> bool {
    byte == b'/' || byte == b'\\'
}

/// What NAME is.
// HOST(pure): a rule over a name in memory
pub(crate) fn kind(name: &[u8]) -> Kind {
    let separator = |i: usize| name.get(i).copied().is_some_and(is_separator);
    match name {
        [a, b, mark @ (b'?' | b'.'), d, rest @ ..] if is_separator(*a) && is_separator(*b) && is_separator(*d) => verbatim(rest, *mark),
        [letter, b':', ..] if letter.is_ascii_alphabetic() => if separator(2) { Kind::Drive } else { Kind::DriveRelative },
        [a, b, ..] if is_separator(*a) && is_separator(*b) && !separator(2) => Kind::Unc,
        [a, ..] if is_separator(*a) => Kind::RootRelative,
        [b'~', ..] => Kind::Home,
        _ => Kind::Relative,
    }
}

fn verbatim(rest: &[u8], mark: u8) -> Kind {
    if mark == b'?' {
        if let [letter, b':', tail @ ..] = rest
            && letter.is_ascii_alphabetic()
            && tail.first().is_none_or(|&byte| is_separator(byte))
        {
            return Kind::VerbatimDrive;
        }
        if rest.len() > 3 && rest[..3].eq_ignore_ascii_case(b"UNC") && is_separator(rest[3]) {
            return Kind::VerbatimUnc;
        }
    }
    Kind::Device
}

/// Whether NAME is absolute for `file-name-absolute-p`, `~` aside: it
/// begins with a separator, or a drive and one. `c:x` is not.
// HOST(pure): a rule over a name in memory
pub(crate) fn absolute(name: &[u8]) -> bool {
    !matches!(kind(name), Kind::DriveRelative | Kind::Home | Kind::Relative)
}

/// Whether NAME is absolute in itself, whatever directory it is read in:
/// what a default directory must be.
// HOST(pure): a rule over a name in memory
pub(crate) fn rooted(name: &[u8]) -> bool {
    matches!(kind(name), Kind::Drive | Kind::Unc | Kind::VerbatimDrive | Kind::VerbatimUnc | Kind::Device)
}

/// Where the separator after FROM is in NAME, or its end.
fn part_end(name: &[u8], from: usize) -> usize {
    name.get(from..).and_then(|rest| rest.iter().position(|&byte| is_separator(byte))).map_or(name.len(), |at| from + at)
}

/// How long NAME's root is, the part `..` never leaves: `c:`, `//s/h`,
/// `//?/C:`, `//?/UNC/s/h`, `//./device`; nothing for a relative name.
// HOST(pure): a rule over a name in memory
pub(crate) fn root_length(name: &[u8]) -> usize {
    let share = |from: usize| {
        let server = part_end(name, from);
        if server == name.len() { server } else { part_end(name, server + 1) }
    };
    match kind(name) {
        Kind::Drive | Kind::DriveRelative => 2,
        Kind::Unc => share(2),
        Kind::VerbatimDrive => 6,
        Kind::VerbatimUnc => share(8),
        Kind::Device => part_end(name, 4),
        Kind::RootRelative | Kind::Home | Kind::Relative => 0,
    }
}

/// NAME with each `\` made `/`.
// HOST(pure): a rule over a name in memory
pub(crate) fn forward(name: &[u8]) -> Vec<u8> {
    name.iter().map(|&byte| if byte == b'\\' { b'/' } else { byte }).collect()
}

/// PATH, the part of a name after its root, without empty parts, `.`, and
/// `..` with what it undoes; `..` never goes above the root. A closing
/// separator stays; a PATH that was all separators and dots is `/`.
fn normalized(path: &[u8]) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::with_capacity(path.len());
    for part in path.split(|&byte| is_separator(byte)) {
        match part {
            b"" | b"." => {}
            b".." => out.truncate(out.iter().rposition(|&byte| byte == b'/').unwrap_or(0)),
            part => {
                out.push(b'/');
                out.extend_from_slice(part);
            }
        }
    }
    let closed = path.last().is_some_and(|&byte| is_separator(byte));
    if !path.is_empty() && (out.is_empty() || closed) { out.push(b'/'); }
    out
}

/// DIR joined with the relative NAME; an empty NAME is DIR without its
/// closing separator, as GNU's expansion gives it.
fn joined(dir: &[u8], name: &[u8]) -> Vec<u8> {
    let mut out = dir.to_vec();
    while out.last().is_some_and(|&byte| is_separator(byte)) { out.pop(); }
    if !name.is_empty() {
        out.push(b'/');
        out.extend_from_slice(name);
    }
    out
}

/// NAME, absolute, without `.`, `..` or doubled separators, with `/` for
/// `\` and a small drive letter; a name given exact (`//?/`) or a device's
/// as it is. Relative names are read in DIR, an absolute directory, and
/// `~` is HOME, an absolute one; the lookup given finds a user's home or none.
///
/// A drive's own directory (`c:x`) is DIR when DIR is on that drive, else
/// the drive's root: Romacs keeps no directory for each drive, and never
/// reads the process's. A root-relative name (`/x`) is on DIR's drive or
/// share. `/:` before a name quotes it: it is kept, and `~` stays.
///
/// None means NAME is so already.
// HOST(pure): a rule over a name in memory
pub(crate) fn expand(name: &[u8], dir: &[u8], home: Option<&[u8]>, user_home: &mut dyn FnMut(&[u8]) -> Option<Vec<u8>>) -> Option<Vec<u8>> {
    let (quoted, rest) = match name { [b'/', b':', rest @ ..] => (true, rest), _ => (false, name) };
    let rest = forward(rest);
    let dir = forward(dir);
    let absolute = match kind(&rest) {
        Kind::VerbatimDrive | Kind::VerbatimUnc | Kind::Device | Kind::Drive | Kind::Unc => rest,
        Kind::DriveRelative if kind(&dir) == Kind::Drive && dir[0].eq_ignore_ascii_case(&rest[0]) => joined(&dir, &rest[2..]),
        Kind::DriveRelative => [&[rest[0], b':', b'/'][..], &rest[2..]].concat(),
        Kind::RootRelative => [&dir[..root_length(&dir)], &rest[..]].concat(),
        Kind::Home if !quoted => homed(&rest, home, user_home).unwrap_or_else(|| joined(&dir, &rest)),
        Kind::Home | Kind::Relative => joined(&dir, &rest),
    };
    let exact = matches!(kind(&forward(name.strip_prefix(b"/:").unwrap_or(name))), Kind::VerbatimDrive | Kind::VerbatimUnc | Kind::Device);
    let mut out = if quoted { b"/:".to_vec() } else { Vec::new() };
    if exact {
        out.extend_from_slice(&absolute);
    } else {
        let root = root_length(&absolute);
        let mut path = normalized(&absolute[root..]);
        if path.is_empty() && matches!(kind(&absolute), Kind::Drive | Kind::VerbatimDrive) { path.push(b'/'); }
        let start = out.len();
        out.extend_from_slice(&absolute[..root]);
        if kind(&absolute) == Kind::Drive { out[start].make_ascii_lowercase(); }
        out.extend_from_slice(&path);
    }
    (out != name).then_some(out)
}

/// The home NAME (`~`, `~/x`, `~user/x`) begins with, and the rest of it.
fn homed(name: &[u8], home: Option<&[u8]>, user_home: &mut dyn FnMut(&[u8]) -> Option<Vec<u8>>) -> Option<Vec<u8>> {
    let end = part_end(name, 1);
    let dir = if end == 1 { forward(home?) } else { forward(&user_home(&name[1..end])?) };
    Some([&dir[..], &name[end..]].concat())
}

/// NAME as Lisp writes it on Windows: `/` for `\`, a small drive letter,
/// as GNU's `dostounix_filename` gives the directory functions' results.
// HOST(pure): a rule over a name in memory
pub(crate) fn lisp_form(name: &[u8]) -> Vec<u8> {
    let mut out = forward(name);
    if let [letter @ b'A'..=b'Z', b':', ..] = &mut out[..] { letter.make_ascii_lowercase(); }
    out
}

/// Where NAME's directory part ends: past its last separator, or past the
/// drive of `c:x` or `/:c:x`; None when it has none. For
/// `file-name-nondirectory` (NONDIRECTORY), a colon second ends it too
/// after a separator, as in GNU, `/:x` giving `x`.
// HOST(pure): a rule over a name in memory
pub(crate) fn directory_end(name: &[u8], nondirectory: bool) -> Option<usize> {
    let quoted = name.first().is_some_and(|&byte| is_separator(byte));
    (1..=name.len()).rev().find(|&end| {
        is_separator(name[end - 1]) || name[end - 1] == b':' && ((end == 2 && (nondirectory || !quoted)) || (end == 4 && quoted))
    })
}

/// Where the absolute name embedded in NAME begins, for
/// `substitute-in-file-name`: after a separator, a separator, a drive and
/// one, or `~` alone or before one. As GNU calls itself again on what it
/// found, the search starts again there, where a leading `//`, a share's,
/// is kept. `Err` for `~user`, whose home is not looked up there.
// HOST(pure): a rule over a name in memory
pub(crate) fn embedded_start(name: &[u8]) -> Result<usize, ()> {
    let mut start = 0;
    'search: loop {
        for at in start + 1..name.len() {
            if !is_separator(name[at - 1]) { continue; }
            let rest = &name[at..];
            let home = rest[0] == b'~' && rest.get(1).is_none_or(|&byte| is_separator(byte) || byte == 0);
            if (is_separator(rest[0]) && at != start + 1) || kind(rest) == Kind::Drive || home {
                start = at;
                continue 'search;
            }
            if rest[0] == b'~' { return Err(()); }
        }
        return Ok(start);
    }
}

/// The null device as Lisp names it, `null-device`: the one device a file
/// name may name.
pub(crate) const NULL_DEVICE: &[u8] = b"//./NUL";

/// The units of the path Windows is given for the Lisp name NAME, its
/// bytes: `\\?\` before an absolute name, which is first freed of `.`, `..`
/// and doubled separators; a name given exact (`//?/`) as it is, checked as
/// any other; a relative one relative still, as Windows reads it in the
/// process's directory. Telling the kind of name apart (`kind`) comes
/// first; then each part is checked (`held`), the same for every kind.
///
/// # Errors
/// NAME is not WTF-8 or holds a NUL; it is relative to a drive, or a
/// device's other than `null-device`, or an exact drive without its root;
/// a share's name lacks its server or share; an exact name has a `.`,
/// `..` or empty part; a part holds a character no name may, `:` only
/// parting a file from its stream in the last.
// HOST(pure): a rule over a name in memory
pub(crate) fn to_windows(name: &[u8]) -> Result<Vec<u16>, Refused> {
    if name.contains(&0) { return Err(Refused::Nul); }
    let name = forward(name);
    let (prefix, root, path): (&str, Vec<u8>, Vec<u8>) = match kind(&name) {
        Kind::DriveRelative => return Err(Refused::DriveRelative),
        Kind::RootRelative => return Err(Refused::RootRelative),
        Kind::Device if name.eq_ignore_ascii_case(NULL_DEVICE) => return wide(br"\\.\NUL"),
        Kind::Device => return Err(Refused::Device),
        Kind::Drive => ("\\\\?\\", name[..2].to_ascii_uppercase(), normalized(&name[2..])),
        Kind::Unc => ("\\\\?\\UNC", shared(&name, 2)?.to_vec(), normalized(&name[root_length(&name)..])),
        Kind::VerbatimDrive if name.len() == 6 => return Err(Refused::Device),
        Kind::VerbatimDrive => ("\\\\?\\", name[4..6].to_vec(), exact(&name[6..])?.to_vec()),
        Kind::VerbatimUnc => ("\\\\?\\UNC", shared(&name, 8)?.to_vec(), exact(&name[root_length(&name)..])?.to_vec()),
        Kind::Home | Kind::Relative => ("", Vec::new(), name.clone()),
    };
    // A drive's colon is its own; a share's server and share are parts of
    // the name like any other, with no colon.
    held(&if root.get(1) == Some(&b':') { path.clone() } else { [&root[..], &path[..]].concat() })?;
    let path = if path.is_empty() && !root.is_empty() { b"/".to_vec() } else { path };
    wide(&[prefix.as_bytes(), &backward(&root), &backward(&path)].concat())
}

/// The root of the share's name NAME whose server begins at FROM, as
/// `/server/share`; an error when the server or the share is empty.
fn shared(name: &[u8], from: usize) -> Result<&[u8], Refused> {
    let server = part_end(name, from);
    let root = root_length(name);
    if server == from || server + 1 >= root { return Err(Refused::NoShare); }
    Ok(&name[from - 1..root])
}

/// PATH, the part of an exact name after its root, as it is; an error when
/// a part is `.`, `..` or empty, a closing separator aside.
fn exact(path: &[u8]) -> Result<&[u8], Refused> {
    let parts: Vec<&[u8]> = path.split(|&byte| is_separator(byte)).skip(1).collect();
    let closing = parts.len().saturating_sub(1);
    if parts.iter().enumerate().any(|(at, part)| matches!(*part, b"." | b"..") || (part.is_empty() && at != closing)) {
        return Err(Refused::Exact);
    }
    Ok(path)
}

/// An error when a part of PATH holds what no Windows name may: `:` only
/// in the last part, before a stream's name.
fn held(path: &[u8]) -> Result<(), Refused> {
    let parts: Vec<&[u8]> = path.split(|&byte| is_separator(byte)).collect();
    for (at, part) in parts.iter().enumerate() {
        let last = at + 1 == parts.len();
        if let Some(&byte) = part.iter().find(|&&byte| byte < 0x20 || b"<>\"|?*".contains(&byte) || (byte == b':' && !last)) {
            return Err(Refused::Character(byte));
        }
    }
    Ok(())
}

/// NAME with each `/` made `\`.
fn backward(name: &[u8]) -> Vec<u8> {
    name.iter().map(|&byte| if byte == b'/' { b'\\' } else { byte }).collect()
}

/// The UTF-16 units of the WTF-8 bytes NAME.
fn wide(name: &[u8]) -> Result<Vec<u16>, Refused> {
    units(name).ok_or(Refused::NotUnicode)
}

/// The Lisp name of the Windows path UNITS: `/` for `\`, `\\?\` taken
/// from a drive's or a share's path, a small drive letter.
// HOST(pure): a rule over a name in memory
pub(crate) fn from_windows(units: &[u16]) -> Vec<u8> {
    let name = forward(&wtf8(units));
    let mut out = match kind(&name) {
        Kind::VerbatimDrive => name[4..].to_vec(),
        Kind::VerbatimUnc => [&b"/"[..], &name[7..]].concat(),
        _ => name,
    };
    if kind(&out) == Kind::Drive || out.len() == 2 && kind(&out) == Kind::DriveRelative {
        out[0].make_ascii_lowercase();
    }
    if out.len() == 2 && kind(&out) == Kind::DriveRelative { out.push(b'/'); }
    out
}

/// The WTF-8 bytes of the UTF-16 units UNITS: a pair as the character it
/// makes, a surrogate alone in the three bytes its code would have.
// HOST(pure): a rule over a name in memory
pub(crate) fn wtf8(units: &[u16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(units.len());
    for unit in char::decode_utf16(units.iter().copied()) {
        match unit {
            Ok(c) => out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
            Err(lone) => {
                let code = lone.unpaired_surrogate();
                out.extend_from_slice(&[0xe0 | (code >> 12) as u8, 0x80 | ((code >> 6) & 0x3f) as u8, 0x80 | (code & 0x3f) as u8]);
            }
        }
    }
    out
}

/// The UTF-16 units of the WTF-8 bytes BYTES, or None when they are none:
/// a surrogate pair written as two surrogates is none, as it has the
/// character's spelling only.
// HOST(pure): a rule over a name in memory
pub(crate) fn units(bytes: &[u8]) -> Option<Vec<u16>> {
    if let Ok(text) = std::str::from_utf8(bytes) { return Some(text.encode_utf16().collect()); }
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let (code, width) = surrogate(&bytes[at..]).or_else(|| scalar(&bytes[at..]))?;
        if (0xdc00..0xe000).contains(&code) && out.last().is_some_and(|high| (0xd800..0xdc00).contains(high)) {
            return None;
        }
        match char::from_u32(code) {
            Some(c) => out.extend_from_slice(c.encode_utf16(&mut [0; 2])),
            None => out.push(u16::try_from(code).ok()?),
        }
        at += width;
    }
    Some(out)
}

/// The surrogate that BYTES begin with, in three bytes, and its width.
fn surrogate(bytes: &[u8]) -> Option<(u32, usize)> {
    match bytes {
        [0xed, second @ 0xa0..=0xbf, third @ 0x80..=0xbf, ..] => Some((0xd000 | (u32::from(second & 0x3f) << 6) | u32::from(third & 0x3f), 3)),
        _ => None,
    }
}

/// The character that BYTES begin with, in UTF-8, and its width.
fn scalar(bytes: &[u8]) -> Option<(u32, usize)> {
    let width = match bytes.first()? {
        0x00..=0x7f => 1,
        0xc2..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf4 => 4,
        _ => return None,
    };
    let c = std::str::from_utf8(bytes.get(..width)?).ok()?.chars().next()?;
    Some((u32::from(c), width))
}

/// An error when Romacs should not make a file whose last name is NAME, a
/// part of a path in WTF-8: a device's name (`con`, `nul.txt`, `com1`),
/// with any case, extension or closing spaces; a closing dot or space; a
/// character no name may hold. A stream's name after `:` is the file's.
/// Such names exist, and may be opened and deleted; other programs could
/// not use them.
// HOST(pure): a rule over a name in memory
pub(crate) fn creatable(name: &[u8]) -> Result<(), Refused> {
    let file = name.split(|&byte| byte == b':').next().unwrap_or(name);
    if matches!(file, b"." | b"..") { return Ok(()); }
    if let Some(&byte) = name.iter().find(|&&byte| byte < 0x20 || b"<>\"|?*/\\".contains(&byte)) {
        return Err(Refused::Character(byte));
    }
    if file.last().is_some_and(|&byte| byte == b'.' || byte == b' ') { return Err(Refused::TrailingDotOrSpace); }
    let stem = file.split(|&byte| byte == b'.').next().unwrap_or(file);
    let stem = stem.trim_ascii_end().to_ascii_uppercase();
    let numbered = |word: &[u8]| {
        stem.strip_prefix(word).is_some_and(|digit| matches!(digit, [b'0'..=b'9'] | [0xc2, 0xb9 | 0xb2 | 0xb3]))
    };
    if matches!(&stem[..], b"CON" | b"PRN" | b"AUX" | b"NUL" | b"CONIN$" | b"CONOUT$") || numbered(b"COM") || numbered(b"LPT") {
        return Err(Refused::Reserved);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expanded(name: &str, dir: &str) -> String {
        let out = expand(name.as_bytes(), dir.as_bytes(), Some(b"C:\\Users\\u"), &mut |user| (user == b"u").then(|| b"c:/Users/u".to_vec()))
            .unwrap_or_else(|| name.as_bytes().to_vec());
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn kinds() {
        for (name, want) in [
            ("c:/x", Kind::Drive), ("C:\\x", Kind::Drive), ("c:", Kind::DriveRelative), ("c:x", Kind::DriveRelative),
            ("/x", Kind::RootRelative), ("\\x", Kind::RootRelative), ("///x", Kind::RootRelative), ("//s/h", Kind::Unc), ("\\\\s\\h", Kind::Unc),
            ("//?/C:/x", Kind::VerbatimDrive), ("\\\\?\\c:", Kind::VerbatimDrive), ("//?/unc/s/h", Kind::VerbatimUnc),
            ("//?/Volume{1}/x", Kind::Device), ("//./NUL", Kind::Device), ("//./C:/x", Kind::Device), ("~", Kind::Home), ("~u/x", Kind::Home),
            ("x", Kind::Relative), ("", Kind::Relative), ("1:x", Kind::Relative), ("ab:c", Kind::Relative),
        ] {
            assert_eq!(kind(name.as_bytes()), want, "{name}");
        }
        assert!(absolute(b"/x") && absolute(b"c:/") && absolute(b"//s/h") && !absolute(b"c:x") && !absolute(b"x") && !absolute(b"~"));
    }

    #[test]
    fn expansion() {
        for (name, dir, want) in [
            ("a", "c:/d/", "c:/d/a"), ("a/", "c:/d", "c:/d/a/"), ("", "c:/d/", "c:/d"), (".", "c:/d/", "c:/d"), ("..", "c:/d/", "c:/"),
            ("../../..", "c:/d/", "c:/"), ("C:\\A\\..\\B", "d:/", "c:/B"), ("c:/a//b/./c/", "d:/", "c:/a/b/c/"), ("c:/", "d:/", "c:/"),
            ("c:x", "c:/d/", "c:/d/x"), ("C:x", "c:/d/", "c:/d/x"), ("c:x", "d:/e/", "c:/x"), ("c:", "d:/e/", "c:/"), ("c:", "c:/e/", "c:/e"),
            ("c:..", "c:/d/e/", "c:/d"), ("/x", "c:/d/", "c:/x"), ("\\x\\y", "D:/d/", "d:/x/y"), ("/x", "//s/h/d/", "//s/h/x"),
            ("//s/h/x/../..", "c:/", "//s/h/"), ("\\\\s\\h\\x", "c:/", "//s/h/x"), ("//s/h", "c:/", "//s/h"), ("x", "//s/h", "//s/h/x"),
            ("~", "c:/d/", "c:/Users/u"), ("~/x/../y", "c:/d/", "c:/Users/u/y"), ("~u/x", "c:/d/", "c:/Users/u/x"), ("~v/x", "c:/d/", "c:/d/~v/x"),
            ("//?/C:/a/../b", "c:/", "//?/C:/a/../b"), ("\\\\?\\C:\\x.", "c:/", "//?/C:/x."), ("//./NUL", "c:/", "//./NUL"),
            ("x", "//?/C:/d/", "//?/C:/d/x"), ("../x", "//?/C:/d/", "//?/C:/x"), ("/:c:/a/../b", "d:/", "/:c:/b"), ("/:~", "c:/d/", "/:c:/d/~"),
            ("a.", "c:/d/", "c:/d/a."), ("con", "c:/d/", "c:/d/con"), ("x\u{1F600}y", "c:/d/", "c:/d/x\u{1F600}y"),
        ] {
            assert_eq!(expanded(name, dir), want, "{name:?} in {dir:?}");
        }
        assert_eq!(expand(b"c:/d", b"e:/", None, &mut |_| None), None);
    }

    #[test]
    fn to_windows_forms() {
        let win = |name: &str| to_windows(name.as_bytes()).map(|units| String::from_utf16(&units).unwrap());
        for (name, want) in [
            ("c:/x/y", r"\\?\C:\x\y"), ("c:/", r"\\?\C:\"), ("c:/x/../y/./z", r"\\?\C:\y\z"), ("c:/x/", r"\\?\C:\x\"), ("c:/a./b ", r"\\?\C:\a.\b "),
            ("c:/d/con", r"\\?\C:\d\con"), ("c:/d/NUL", r"\\?\C:\d\NUL"), ("//s/h/x", r"\\?\UNC\s\h\x"), ("//s/h", r"\\?\UNC\s\h\"),
            ("//./nul", r"\\.\NUL"), ("x/y", r"x\y"), ("c:/f.txt:mark", r"\\?\C:\f.txt:mark"),
            ("//?/C:/x", r"\\?\C:\x"), ("\\\\?\\c:\\x", r"\\?\c:\x"), ("//?/C:/", r"\\?\C:\"), ("//?/C:/d/", r"\\?\C:\d\"),
            ("//?/C:/con", r"\\?\C:\con"), ("//?/C:/dot.", r"\\?\C:\dot."), ("//?/C:/sp ", r"\\?\C:\sp "), ("//?/C:/f.txt:mark", r"\\?\C:\f.txt:mark"),
            ("//?/UNC/s/h/x", r"\\?\UNC\s\h\x"), ("//?/unc/s/h", r"\\?\UNC\s\h\"),
        ] {
            assert_eq!(win(name), Ok(want.into()), "{name}");
        }
        for (name, why) in [
            ("c:x", Refused::DriveRelative), ("/x", Refused::RootRelative), ("//s", Refused::NoShare), ("//s/", Refused::NoShare), ("//", Refused::NoShare), ("//./COM1", Refused::Device),
            ("//?/Volume{1}/x", Refused::Device), ("c:/a\0b", Refused::Nul), ("c:/a*b", Refused::Character(b'*')), ("c:/a:b/c", Refused::Character(b':')),
            ("c:/a?", Refused::Character(b'?')), ("c:/a\u{1}", Refused::Character(1)),
            ("//?/C:", Refused::Device), ("//?/C:/a/../b", Refused::Exact), ("//?/C:/a/./b", Refused::Exact), ("//?/C:/a//b", Refused::Exact),
            ("//?/C:/..", Refused::Exact), ("//?/C:/a:b/c", Refused::Character(b':')), ("//?/C:/a*", Refused::Character(b'*')),
            ("//?/C:/a\u{1}", Refused::Character(1)), ("//?/C:/a<b", Refused::Character(b'<')), ("//?/C:/a\0b", Refused::Nul),
            ("//?/UNC/", Refused::NoShare), ("//?/UNC/s", Refused::NoShare), ("//?/UNC/s/", Refused::NoShare), ("//?/UNC//h/x", Refused::NoShare),
            ("//?/GLOBALROOT/Device/Null", Refused::Device), ("//?/Volume{1}/x", Refused::Device), ("//./C:/x", Refused::Device), ("//./COM1", Refused::Device),
            ("//s/h:x/y", Refused::Character(b':')), ("///?/C:/x", Refused::RootRelative),
        ] {
            assert_eq!(win(name), Err(why), "{name}");
        }
        assert_eq!(to_windows(b"c:/\xff"), Err(Refused::NotUnicode));
    }

    #[test]
    fn from_windows_forms() {
        let lisp = |path: &str| String::from_utf8(from_windows(&path.encode_utf16().collect::<Vec<_>>())).unwrap();
        for (path, want) in [
            (r"\\?\C:\Users\u", "c:/Users/u"), (r"\\?\C:\", "c:/"), (r"\\?\C:", "c:/"), (r"C:\x", "c:/x"), (r"\\?\UNC\s\h\x", "//s/h/x"),
            (r"\\s\h", "//s/h"), (r"\\?\Volume{1}\x", "//?/Volume{1}/x"), ("x", "x"), (r"\\?\C:\x.", "c:/x."),
        ] {
            assert_eq!(lisp(path), want, "{path}");
        }
        for name in ["c:/Users/u/x.", "c:/d/con", "//s/h/x", "c:/a b /c"] {
            let units = to_windows(name.as_bytes()).unwrap();
            assert_eq!(String::from_utf8(from_windows(&units)).unwrap(), name, "{name} and back");
        }
    }

    /// Every list of units has one spelling, which gives it back.
    #[test]
    fn wtf8_round_trips() {
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        let mut next = move || { seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17; seed };
        let pick = [0x41, 0x2f, 0xe9, 0x4e2d, 0xd83d, 0xde00, 0xdbff, 0xdc00, 0xdfff, 0xd800, 0xfffd, 0xffff, 0x0, 0x7f, 0x800];
        for _ in 0..20_000 {
            let length = (next() % 9) as usize;
            let given: Vec<u16> = (0..length).map(|_| pick[(next() % pick.len() as u64) as usize]).collect();
            let bytes = wtf8(&given);
            assert_eq!(units(&bytes).as_deref(), Some(&given[..]), "{given:x?}");
            if let Ok(text) = String::from_utf16(&given) { assert_eq!(bytes, text.into_bytes()); }
        }
        // A pair is the character's four bytes; its halves' six bytes are no name.
        assert_eq!(wtf8(&[0xd83d, 0xde00]), "\u{1F600}".as_bytes());
        assert_eq!(units(b"\xed\xa0\xbd\xed\xb8\x80"), None);
        assert_eq!(units(b"\xed\xa0\xbd"), Some(vec![0xd83d]));
        assert_eq!(units(b"\xed\xb8\x80\xed\xa0\xbd"), Some(vec![0xde00, 0xd83d]));
        for bad in [&b"\xff"[..], b"\xc0\x80", b"\xe0\x80\x80", b"\xf4\x90\x80\x80", b"\xf8\x88\x80\x80\x80", b"\xed\xa0", b"\x80", b"a\xc3"] {
            assert_eq!(units(bad), None, "{bad:x?}");
        }
    }

    #[test]
    fn directory_parts() {
        fn dir(name: &str) -> Option<&str> { directory_end(name.as_bytes(), false).map(|end| &name[..end]) }
        fn non(name: &str) -> &str { directory_end(name.as_bytes(), true).map_or(name, |end| &name[end..]) }
        for (name, directory, file) in [
            ("c:/a/b", Some("c:/a/"), "b"), ("c:\\a\\b", Some("c:\\a\\"), "b"), ("c:b", Some("c:"), "b"), ("c:", Some("c:"), ""), ("/:c:b", Some("/:c:"), "b"),
            ("/:b", Some("/"), "b"), ("b", None, "b"), ("//s/h/x", Some("//s/h/"), "x"), ("a:b:c", Some("a:"), "b:c"),
        ] {
            assert_eq!((dir(name), non(name)), (directory, file), "{name}");
        }
        assert_eq!(lisp_form(b"C:\\A\\b"), b"c:/A/b");
        assert_eq!(lisp_form(b"\\\\S\\h"), b"//S/h");
        for (name, start) in [("a/c:/b", Ok(2)), ("a//b", Ok(2)), ("//s/h", Ok(0)), ("x\\~", Ok(2)), ("a/~/b/c:/d", Ok(6)), ("a/~u", Err(())), ("c:x", Ok(0)), ("c:/x///s/h", Ok(5)), ("c:/x//y", Ok(5))] {
            assert_eq!(embedded_start(name.as_bytes()), start, "{name}");
        }
    }

    #[test]
    fn creation() {
        for name in ["a", "a.b", "con_", "console", "com10", "lpt", "f.txt:mark", "x.y z", ".", "..", "\u{1F600}"] {
            assert_eq!(creatable(name.as_bytes()), Ok(()), "{name}");
        }
        for name in ["con", "CON", "Con.txt", "con .txt", "nul", "NUL.tar.gz", "aux", "prn.x", "com1", "COM9.log", "lpt0", "com\u{b9}", "LPT\u{b3}.c", "conin$", "CONOUT$"] {
            assert_eq!(creatable(name.as_bytes()), Err(Refused::Reserved), "{name}");
        }
        for name in ["a.", "a ", "a. ", "con."] {
            assert_eq!(creatable(name.as_bytes()), Err(Refused::TrailingDotOrSpace), "{name}");
        }
        assert_eq!(creatable(b"a<b"), Err(Refused::Character(b'<')));
        assert_eq!(creatable(b"a\x1fb"), Err(Refused::Character(0x1f)));
    }
}
