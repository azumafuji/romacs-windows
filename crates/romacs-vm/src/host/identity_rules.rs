//! A Windows file's security descriptor, read from its bytes: who owns the
//! file, and whom its rules let in. Nothing here asks the system, so every
//! case can be written down and tested anywhere.
//!
//! Every length and offset is checked, and what does not fit, or is of a
//! kind not known here, makes the file not private: no entry is passed over.

/// A security identifier: an account, a group or a name Windows knows.
/// Two are the same account exactly when their bytes are.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Sid(Vec<u8>);

impl Sid {
    /// The one BYTES begin with: a revision, how many parts, six bytes of
    /// authority, and the parts, of four bytes each.
    pub(in super::super) fn read(bytes: &[u8]) -> Option<Self> {
        let parts = usize::from(*bytes.get(1)?);
        (bytes[0] == 1 && parts <= 15).then_some(())?;
        bytes.get(..8 + 4 * parts).map(|sid| Self(sid.to_vec()))
    }
    /// S-1-5-PARTS, a name of Windows's own.
    fn windows(parts: &[u32]) -> Self {
        #[expect(clippy::cast_possible_truncation, reason = "private helper; Windows SIDs hold at most 15 subauthorities")]
        let mut bytes = vec![1, parts.len() as u8, 0, 0, 0, 0, 0, 5];
        bytes.extend(parts.iter().flat_map(|part| part.to_le_bytes()));
        Self(bytes)
    }
    /// SYSTEM, S-1-5-18.
    pub(super) fn system() -> Self {
        Self::windows(&[18])
    }
    /// Administrators, S-1-5-32-544.
    pub(super) fn administrators() -> Self {
        Self::windows(&[32, 544])
    }
    /// Everyone, S-1-1-0.
    fn everyone() -> Self {
        Self::known(1, 0)
    }
    /// S-1-AUTHORITY-PART, a name Windows knows everywhere.
    fn known(authority: u8, part: u8) -> Self {
        Self(vec![1, 1, 0, 0, 0, 0, 0, authority, part, 0, 0, 0])
    }
    pub(in super::super) fn bytes(&self) -> &[u8] {
        &self.0
    }
}

/// `S-1-5-18`, as Windows writes it.
impl std::fmt::Display for Sid {
    // HOST(pure): writes a text in memory
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let authority = self.0[2..8].iter().fold(0u64, |n, &byte| n << 8 | u64::from(byte));
        if authority < 1 << 32 { write!(f, "S-1-{authority}")? } else { write!(f, "S-1-0x{authority:012X}")? }
        self.0[8..].chunks_exact(4).try_for_each(|part| write!(f, "-{}", u32::from_le_bytes([part[0], part[1], part[2], part[3]])))
    }
}

impl std::fmt::Debug for Sid {
    // HOST(pure): writes a text in memory
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self}")
    }
}

/// An entry of a list: what it does, its flags, the rights, and for whom.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Entry {
    Allow { flags: u8, rights: u32, sid: Sid },
    Deny { flags: u8, rights: u32, sid: Sid },
    /// One of a kind not read here, its type.
    Other(u8),
}

/// A file's owner and rules.
#[derive(Debug)]
pub(super) struct Rules {
    pub(super) owner: Sid,
    /// The list of entries. None: no list, which lets everyone do
    /// everything; an empty one lets nobody.
    list: Option<Vec<Entry>>,
    /// The list is the file's own, and does not follow its directory's.
    protected: bool,
}

/// Why a file is not private.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Why {
    /// Its owner is another.
    Owner(Sid),
    /// It has no list.
    Everyone,
    /// Its list lets nobody in.
    Nobody,
    /// Its list lets this one in.
    Open(Sid),
    /// Its list has an entry of this type.
    Unknown(u8),
    /// Others do not have what they are to keep, and nothing gives it.
    Closed,
    /// Nor does its owner.
    Mine,
    /// What its owner may do by rules of others' cannot be written as his
    /// own: they go no deeper than a level, or the list has no room.
    Unwritable,
    /// It is not a list as a file's is read.
    NoFile,
}

impl std::fmt::Display for Why {
    // HOST(pure): writes a text in memory
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Why::Owner(sid) => write!(f, "owned by another ({sid})"),
            Why::Everyone => f.write_str("open to everyone: it has no access rules"),
            Why::Nobody => f.write_str("closed to everyone, its owner too"),
            Why::Open(sid) => write!(f, "open to others ({sid})"),
            Why::Unknown(kind) => write!(f, "of access rules of an unknown kind ({kind})"),
            Why::Closed => f.write_str("closed to others, which a file mode never opens on Windows"),
            Why::Mine => f.write_str("closed to its owner, which a file mode never opens on Windows"),
            Why::Unwritable => f.write_str("of access rules a file mode cannot keep its owner's part of"),
            Why::NoFile => f.write_str("not as a file's access rules are written"),
        }
    }
}

/// The N bytes of BYTES at AT.
fn take<const N: usize>(bytes: &[u8], at: usize) -> Option<[u8; N]> {
    bytes.get(at..at.checked_add(N)?)?.try_into().ok()
}
fn word(bytes: &[u8], at: usize) -> Option<u16> {
    take(bytes, at).map(u16::from_le_bytes)
}
fn offset(bytes: &[u8], at: usize) -> Option<usize> {
    take(bytes, at).map(|bytes| u32::from_le_bytes(bytes) as usize)
}

/// The group a self-relative descriptor BYTES names; None when it names
/// none, or holds none whole.
#[cfg(windows)]
pub(super) fn group_of(bytes: &[u8]) -> Option<Sid> {
    let at = offset(bytes, 8)?;
    if at == 0 { return None; }
    Sid::read(bytes.get(at..)?)
}

/// Control bits of a descriptor: it has a list; the list is protected; its
/// offsets count from its start.
const PRESENT: u16 = 0x0004;
const PROTECTED: u16 = 0x1000;
const RELATIVE: u16 = 0x8000;

impl Rules {
    /// The descriptor BYTES hold whole (a self-relative one); None when
    /// they are not one.
    pub(super) fn read(bytes: &[u8]) -> Option<Self> {
        let control = word(bytes, 2)?;
        (bytes[0] == 1 && control & RELATIVE != 0).then_some(())?;
        let (owner, list) = (offset(bytes, 4)?, offset(bytes, 16)?);
        // Past the header, and on a word: where Windows puts each part.
        let placed = |at: usize| at >= 20 && at.is_multiple_of(4);
        (placed(owner) && (list == 0 || placed(list))).then_some(())?;
        // A list that is said to be there and has no place is none (NULL).
        let list = if control & PRESENT == 0 || list == 0 { None } else { Some(entries(bytes.get(list..)?)?) };
        Some(Self { owner: Sid::read(bytes.get(owner..)?)?, list, protected: control & PROTECTED != 0 })
    }

    /// Whether the file is ME's, and its rules let in nobody but ME, SYSTEM
    /// and Administrators, who stand here where root does on Unix. Who may
    /// do what is not weighed: an entry that allows another anything at all,
    /// now or in the files of a directory, makes it not private, inherited
    /// from a directory above or not. One that denies lets nobody in.
    pub(super) fn private_to(&self, me: &Sid) -> Result<(), Why> {
        if self.owner != *me { return Err(Why::Owner(self.owner.clone())); }
        let list = self.list.as_ref().ok_or(Why::Everyone)?;
        for entry in list {
            match entry {
                Entry::Allow { sid, .. } if !trusted(me, sid) => return Err(Why::Open(sid.clone())),
                Entry::Other(kind) => return Err(Why::Unknown(*kind)),
                Entry::Allow { .. } | Entry::Deny { .. } => {}
            }
        }
        if list.iter().any(|entry| matches!(entry, Entry::Allow { .. })) { Ok(()) } else { Err(Why::Nobody) }
    }

    /// The rights all but ME, SYSTEM and Administrators are allowed, put
    /// together: every one of them, with no list.
    pub(super) fn others(&self, me: &Sid) -> Result<u32, Why> {
        let Some(list) = &self.list else { return Ok(ALL) };
        list.iter().try_fold(0, |all, entry| match entry {
            Entry::Allow { rights, sid, .. } if !trusted(me, sid) => Ok(all | plain(*rights)),
            Entry::Other(kind) => Err(Why::Unknown(*kind)),
            Entry::Allow { .. } | Entry::Deny { .. } => Ok(all),
        })
    }

    /// Whether the file is ME's and others have no right but those of KEEP.
    pub(super) fn withheld(&self, me: &Sid, keep: u32) -> Result<(), Why> {
        if self.owner != *me { return Err(Why::Owner(self.owner.clone())); }
        if self.others(me)? & !keep == 0 { return Ok(()); }
        self.private_to(me)
    }

    /// What ME may do by these rules: to the file, and to the files and the
    /// directories that ME makes in it. CAN answers for Windows: what its
    /// user may do by a list alone, written as a descriptor (`question`).
    pub(super) fn own<E: From<Why>>(&self, me: &Sid, can: &impl Fn(Vec<u32>) -> Result<u32, E>) -> Result<[u32; 3], E> {
        let Some(list) = &self.list else { return Ok([ALL, 0, 0]) };
        Ok([may(me, list, Place::Here, can)?, may(me, list, Place::Files, can)?, may(me, list, Place::Directories, can)?])
    }

    /// These rules with every right others have beyond MODE's taken away;
    /// None when that changes nothing. What the three are allowed, and what
    /// anyone is denied, stays as it is. What ME could do by an entry that is
    /// cut, as one of a group or of everyone, ME can still do, by an entry of
    /// its own with just that: so nobody has a right by these that he had
    /// not, and ME loses none. When the file lacks what MODE says others or
    /// its owner have, it is refused, as nothing here gives any.
    ///
    /// The entries are the file's own then, and no longer follow the
    /// directory's: what is taken here would come back with them, and what is
    /// not there now would come later.
    pub(super) fn withhold<E: From<Why>>(&self, me: &Sid, mode: &Mode, can: &impl Fn(Vec<u32>) -> Result<u32, E>) -> Result<Option<Change>, E> {
        if self.owner != *me { return Err(Why::Owner(self.owner.clone()).into()); }
        let takes = self.others(me)? & !mode.keep != 0;
        // No list is everything for everyone: written out, then cut.
        let all = |sid| Entry::Allow { flags: 0, rights: ALL, sid };
        let list = self.list.clone().unwrap_or_else(|| vec![all(me.clone()), all(Sid::system()), all(Sid::administrators()), all(Sid::everyone())]);
        let others = list.iter().filter(|entry| Place::Here.has(entry)).fold(0, |all, entry| match entry {
            Entry::Allow { rights, sid, .. } if !trusted(me, sid) => all | plain(*rights),
            _ => all,
        });
        if others & mode.others != mode.others { return Err(Why::Closed.into()); }
        if may(me, &list, Place::Here, can)? & mode.owner != mode.owner { return Err(Why::Mine.into()); }
        if !takes && (self.protected || mode.keep == ALL) { return Ok(None); }
        let cut: Vec<_> = list.iter().filter_map(|entry| match entry.clone() {
            Entry::Allow { flags, rights, sid } if !trusted(me, &sid) => {
                let rights = plain(rights) & mode.keep;
                (rights != 0).then_some(Entry::Allow { flags: flags & !INHERITED, rights, sid })
            }
            Entry::Allow { flags, rights, sid } => Some(Entry::Allow { flags: flags & !INHERITED, rights, sid }),
            Entry::Deny { flags, rights, sid } => Some(Entry::Deny { flags: flags & !INHERITED, rights, sid }),
            other @ Entry::Other(_) => Some(other),
        }).collect();
        // First, where no denial after it takes what ME had in spite of it.
        let mut kept = vec![];
        for place in [Place::Here, Place::Files, Place::Directories] {
            let missing = may(me, &list, place, can)? & !may(me, &cut, place, can)?;
            if missing == 0 { continue; }
            if place != Place::Here && list.iter().any(|entry| place.has(entry) && entry.flags() & ONE_LEVEL != 0) { return Err(Why::Unwritable.into()); }
            kept.push(Entry::Allow { flags: place.flags(), rights: missing, sid: me.clone() });
        }
        kept.extend(cut);
        Ok(Some(Change { descriptor: descriptor(None, &kept)?, takes }))
    }
}

/// What a file mode says: the rights others may KEEP, those OTHERS are to
/// have, and those its OWNER is to.
pub(super) struct Mode {
    pub(super) keep: u32,
    pub(super) others: u32,
    pub(super) owner: u32,
}

/// A list to give a file, and whether others lose a right by it.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Change {
    pub(super) descriptor: Vec<u32>,
    pub(super) takes: bool,
}

/// An entry's flags: files, or directories, made inside inherit it; they
/// and nothing made in them; it is not for the directory itself; it was
/// inherited from the directory above.
const TO_FILES: u8 = 0x01;
const TO_DIRECTORIES: u8 = 0x02;
const ONE_LEVEL: u8 = 0x04;
const NOT_HERE: u8 = 0x08;
const INHERITED: u8 = 0x10;

impl Entry {
    fn flags(&self) -> u8 {
        match self {
            Entry::Allow { flags, .. } | Entry::Deny { flags, .. } => *flags,
            Entry::Other(_) => 0,
        }
    }
}

/// What an entry of a directory's list is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Here,
    Files,
    Directories,
}

impl Place {
    fn has(self, entry: &Entry) -> bool {
        match self {
            Place::Here => entry.flags() & NOT_HERE == 0,
            Place::Files => entry.flags() & TO_FILES != 0,
            Place::Directories => entry.flags() & TO_DIRECTORIES != 0,
        }
    }
    /// The flags of an entry for this alone.
    fn flags(self) -> u8 {
        match self {
            Place::Here => 0,
            Place::Files => TO_FILES | NOT_HERE,
            Place::Directories => TO_DIRECTORIES | NOT_HERE,
        }
    }
}

/// What ME may do at PLACE by LIST, as CAN says. What SYSTEM and
/// Administrators are allowed is no part of it: run as administrator, ME
/// would have it, and not when it is run as usual after.
fn may<E: From<Why>>(me: &Sid, list: &[Entry], place: Place, can: &impl Fn(Vec<u32>) -> Result<u32, E>) -> Result<u32, E> {
    let theirs = |entry: &&Entry| matches!(entry, Entry::Allow { sid, .. } if sid != me && trusted(me, sid));
    let here: Vec<_> = list.iter().filter(|entry| place.has(entry) && !theirs(entry)).cloned().collect();
    if here.is_empty() { return Ok(0); }
    Ok(can(question(me, here, place)?)? & ALL)
}

/// LIST as a descriptor to ask Windows of: of SYSTEM's, so that what any
/// owner may do does not count as the list's. General rights are written
/// out, as Windows does when it gives a file its entries and not when it is
/// asked. The names for a file's owner, OWNER RIGHTS and, for what is made in
/// a directory, CREATOR OWNER, are ME.
fn question(me: &Sid, list: Vec<Entry>, place: Place) -> Result<Vec<u32>, Why> {
    let named = |sid: Sid| if sid == Sid::known(3, 4) || place != Place::Here && sid == Sid::known(3, 0) { me.clone() } else { sid };
    let list: Vec<_> = list.into_iter().map(|entry| match entry {
        Entry::Allow { rights, sid, .. } => Entry::Allow { flags: 0, rights: plain(rights), sid: named(sid) },
        Entry::Deny { rights, sid, .. } => Entry::Deny { flags: 0, rights: plain(rights), sid: named(sid) },
        other @ Entry::Other(_) => other,
    }).collect();
    let mut words = descriptor(Some(&Sid::system()), &list)?;
    // The place of its group, which Windows wants to be there: its owner's.
    words[2] = words[1];
    Ok(words)
}

/// Whether SID is one of the three: ME, SYSTEM or Administrators.
fn trusted(me: &Sid, sid: &Sid) -> bool {
    sid == me || *sid == Sid::system() || *sid == Sid::administrators()
}

/// Every right to a file or a directory (`FILE_ALL_ACCESS`).
pub(super) const ALL: u32 = 0x001F_01FF;
/// Those of one who may read or run it and change nothing
/// (`FILE_GENERIC_READ` and `FILE_GENERIC_EXECUTE`).
pub(super) const READING: u32 = 0x0012_00A9;
/// To read what it holds, and to write it.
pub(super) const READ: u32 = 0x0001;
pub(super) const WRITE: u32 = 0x0002;

/// RIGHTS with the four general ones written out as what they are for a file.
fn plain(rights: u32) -> u32 {
    let general = [(0x1000_0000, ALL), (0x8000_0000, 0x0012_0089), (0x4000_0000, 0x0012_0116), (0x2000_0000, 0x0012_00A0)];
    general.iter().filter(|(bit, _)| rights & bit != 0).fold(rights & ALL, |all, (_, file)| all | file)
}

/// The descriptor BYTES hold has a list, be it empty, and one as a file's is
/// read: its rights are written out, as Windows writes general ones out when
/// it gives them to a file, except in what is made inside alone.
pub(super) fn of_a_file(bytes: &[u8]) -> Result<(), Why> {
    let list = offset(bytes, 16).filter(|&list| list != 0 && word(bytes, 2).is_some_and(|control| control & PRESENT != 0)).ok_or(Why::Everyone)?;
    let list = bytes.get(list..).filter(|bytes| !bytes.is_empty()).and_then(entries).ok_or(Why::NoFile)?;
    let written = |entry: &Entry| match entry {
        Entry::Allow { rights, .. } | Entry::Deny { rights, .. } => !Place::Here.has(entry) || rights & !ALL == 0,
        Entry::Other(_) => true,
    };
    if list.iter().all(written) { Ok(()) } else { Err(Why::NoFile) }
}

/// The entries of the list BYTES begin with: a revision, its size, how many,
/// and the entries, each its type, flags, size, rights and account. Of the
/// revisions Windows writes, 2 to 4; and every entry of whole words.
fn entries(bytes: &[u8]) -> Option<Vec<Entry>> {
    let (size, count) = (usize::from(word(bytes, 2)?), word(bytes, 4)?);
    ((2..=4).contains(&bytes[0]) && size >= 8).then_some(())?;
    let mut rest = bytes.get(8..size)?;
    let mut entries = Vec::with_capacity(count.into());
    for _ in 0..count {
        let length = usize::from(word(rest, 2)?);
        (length >= 4 && length.is_multiple_of(4)).then_some(())?;
        let (entry, after) = rest.split_at_checked(length)?;
        let account = || Some((entry[1], u32::from_le_bytes(take(entry, 4)?), Sid::read(entry.get(8..)?)?));
        entries.push(match entry[0] {
            0 => account().map(|(flags, rights, sid)| Entry::Allow { flags, rights, sid })?,
            1 => account().map(|(flags, rights, sid)| Entry::Deny { flags, rights, sid })?,
            kind => Entry::Other(kind),
        });
        rest = after;
    }
    Some(entries)
}

/// The descriptor of a file that is ME's alone from the moment it is made
/// with it, as words, which Windows wants aligned: owned by ME, whatever the
/// process's default is; the three of `private_to` allowed everything; and
/// nothing taken from the directory. CHILDREN: a directory's, which what is
/// made in it inherits.
pub(super) fn private_descriptor(me: &Sid, children: bool) -> Result<Vec<u32>, Why> {
    let flags = if children { TO_FILES | TO_DIRECTORIES } else { 0 };
    let list = [me.clone(), Sid::system(), Sid::administrators()].map(|sid| Entry::Allow { flags, rights: ALL, sid });
    descriptor(Some(me), &list)
}

/// The descriptor of OWNER, if given, and of LIST, which takes nothing from
/// the directory; refused when an entry is of a kind not written here, or
/// they are more than a list holds.
fn descriptor(owner: Option<&Sid>, list: &[Entry]) -> Result<Vec<u32>, Why> {
    let mut entries = vec![];
    for entry in list {
        let (kind, flags, rights, sid) = match entry {
            Entry::Allow { flags, rights, sid } => (0, flags, rights, sid),
            Entry::Deny { flags, rights, sid } => (1, flags, rights, sid),
            Entry::Other(kind) => return Err(Why::Unknown(*kind)),
        };
        entries.extend([kind, *flags]);
        let ace_size = u16::try_from(8 + sid.bytes().len()).map_err(|_| Why::Unwritable)?;
        entries.extend(ace_size.to_le_bytes());
        entries.extend(rights.to_le_bytes());
        entries.extend(sid.bytes());
    }
    let size = u16::try_from(8 + entries.len()).map_err(|_| Why::Unwritable)?;
    let owner = owner.map_or(&[][..], Sid::bytes);
    let dacl_at = u32::try_from(20 + owner.len()).map_err(|_| Why::Unwritable)?;
    let places = [if owner.is_empty() { 0 } else { 20 }, 0, 0, dacl_at];
    let mut bytes = vec![1, 0];
    bytes.extend((RELATIVE | PRESENT | PROTECTED).to_le_bytes());
    bytes.extend(places.iter().flat_map(|at| at.to_le_bytes()));
    bytes.extend(owner);
    bytes.extend([2, 0]);
    bytes.extend(size.to_le_bytes());
    let count = u32::try_from(list.len()).map_err(|_| Why::Unwritable)?;
    bytes.extend(count.to_le_bytes());
    bytes.extend(entries);
    Ok(bytes.chunks_exact(4).map(|word| u32::from_ne_bytes([word[0], word[1], word[2], word[3]])).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(last: u32) -> Sid {
        Sid::windows(&[21, 1, 2, 3, last])
    }
    fn everyone() -> Sid {
        Sid::everyone()
    }
    /// A descriptor of OWNER's with CONTROL's bits and the ENTRIES: a type,
    /// flags and an account each. None: a list with no place.
    fn written(owner: &Sid, control: u16, entries: Option<&[(u8, u8, Sid)]>) -> Vec<u8> {
        let mut bytes = vec![1, 0];
        bytes.extend((RELATIVE | control).to_le_bytes());
        let place = if entries.is_some() { 20 + owner.0.len() as u32 } else { 0 };
        bytes.extend([20, 0, 0, place].iter().flat_map(|at| at.to_le_bytes()));
        bytes.extend(&owner.0);
        if let Some(entries) = entries {
            let mut list = vec![];
            for (kind, flags, sid) in entries {
                list.extend([*kind, *flags]);
                list.extend((8 + sid.0.len() as u16).to_le_bytes());
                list.extend([1, 0, 0, 0]);
                list.extend(&sid.0);
            }
            bytes.extend([2, 0]);
            bytes.extend((8 + list.len() as u16).to_le_bytes());
            bytes.extend((entries.len() as u32).to_le_bytes());
            bytes.extend(list);
        }
        bytes
    }
    fn bytes(words: &[u32]) -> Vec<u8> {
        words.iter().flat_map(|word| word.to_ne_bytes()).collect()
    }
    fn judged(bytes: &[u8]) -> Result<(), Why> {
        Rules::read(bytes).expect("a descriptor").private_to(&account(1001))
    }

    #[test]
    fn a_sid_is_written_as_windows_writes_it() {
        assert_eq!(Sid::system().to_string(), "S-1-5-18");
        assert_eq!(Sid::administrators().to_string(), "S-1-5-32-544");
        assert_eq!(account(1001).to_string(), "S-1-5-21-1-2-3-1001");
        assert_eq!(Sid::read(&[1, 0, 0, 1, 0, 0, 0, 0]).unwrap().to_string(), "S-1-0x000100000000");
        assert!(Sid::read(&[1, 2, 0, 0, 0, 0, 0, 5, 1, 0, 0, 0]).is_none(), "a part is missing");
        assert!(Sid::read(&[2, 0, 0, 0, 0, 0, 0, 5]).is_none() && Sid::read(&[1, 16, 0, 0, 0, 0, 0, 5]).is_none() && Sid::read(&[]).is_none());
    }

    #[test]
    fn a_private_file_is_made_private() {
        let me = account(1001);
        for children in [false, true] {
            let rules = Rules::read(&bytes(&private_descriptor(&me, children).unwrap())).expect("a descriptor");
            assert_eq!(rules.private_to(&me), Ok(()));
            assert_eq!(rules.withhold(&me, &MINE, &can(&[&me])), Ok(None), "nothing to take from it");
            assert_eq!(rules.private_to(&account(1002)), Err(Why::Owner(me.clone())), "another's is not mine, whatever it allows");
        }
    }

    /// Ownership says nothing of who else may come in.
    #[test]
    fn only_the_three_may_be_let_in() {
        let (me, other) = (account(1001), account(1002));
        let of = |entries: &[(u8, u8, Sid)]| judged(&written(&me, PRESENT, Some(entries)));
        let mine = (0, 0, me.clone());
        assert_eq!(of(&[mine.clone(), (0, INHERITED, Sid::system()), (0, INHERITED, Sid::administrators())]), Ok(()));
        assert_eq!(of(&[mine.clone(), (0, 0, everyone())]), Err(Why::Open(everyone())));
        assert_eq!(of(&[mine.clone(), (0, INHERITED, other.clone())]), Err(Why::Open(other.clone())), "inherited is let in too");
        assert_eq!(of(&[mine.clone(), (0, 0x0B, everyone())]), Err(Why::Open(everyone())), "for what is made inside alone");
        assert_eq!(of(&[(1, 0, everyone()), mine.clone()]), Ok(()), "a denial lets nobody in");
        for kind in [4, 5, 6, 9, 11, 255] {
            assert_eq!(of(&[mine.clone(), (kind, 0, other.clone())]), Err(Why::Unknown(kind)));
        }
        assert_eq!(judged(&written(&Sid::administrators(), PRESENT, Some(&[mine]))), Err(Why::Owner(Sid::administrators())));
    }

    /// No list lets everyone in, and an empty one nobody: neither is private.
    #[test]
    fn no_list_and_an_empty_one_are_told_apart() {
        let me = account(1001);
        assert_eq!(judged(&written(&me, 0, None)), Err(Why::Everyone), "said to have none");
        assert_eq!(judged(&written(&me, PRESENT, None)), Err(Why::Everyone), "a list with no place");
        assert_eq!(judged(&written(&me, 0, Some(&[(0, 0, me.clone())]))), Err(Why::Everyone), "a list said not to be there");
        assert_eq!(judged(&written(&me, PRESENT, Some(&[]))), Err(Why::Nobody));
        assert_eq!(judged(&written(&me, PRESENT, Some(&[(1, 0, everyone())]))), Err(Why::Nobody));
    }

    /// A descriptor cut short anywhere, or whose counts and places are wrong,
    /// is none. Nothing reads past its end.
    #[test]
    fn a_damaged_descriptor_is_none() {
        let me = account(1001);
        let whole = written(&me, PRESENT, Some(&[(0, 0, me.clone()), (0, 0, everyone())]));
        assert!(Rules::read(&whole).is_some());
        for end in 0..whole.len() {
            assert!(Rules::read(&whole[..end]).is_none(), "cut at {end}");
        }
        // No single byte changed makes a file open to everyone private.
        for at in 0..whole.len() {
            for value in 0..=255 {
                let mut damaged = whole.clone();
                damaged[at] = value;
                if let Some(rules) = Rules::read(&damaged) && rules.private_to(&me).is_ok() {
                    let list = 20 + me.0.len();
                    // But one that says the entry is another kind of thing:
                    // a denial, or the count or the account itself.
                    let last = list + 8 + 8 + me.0.len();
                    assert!(at == last && value == 1 || at == list + 4 && value == 1, "byte {at} as {value}");
                }
            }
        }
    }

    /// Lists, lengths and places Windows does not write are no list.
    #[test]
    fn only_lists_as_windows_writes_them_are_read() {
        let me = account(1001);
        let whole = written(&me, PRESENT, Some(&[(0, 0, me.clone()), (1, 0, everyone())]));
        let list = 20 + me.0.len();
        let with = |at: usize, value: u8| { let mut bytes = whole.clone(); bytes[at] = value; Rules::read(&bytes) };
        assert!(with(list, 2).is_some() && with(list, 4).is_some());
        for revision in [0, 1, 5, 255] { assert!(with(list, revision).is_none(), "revision {revision}"); }
        let denial = list + 8 + 8 + me.0.len();
        for length in [0, 1, 2, 3, 7, 18, 19, 21] { assert!(with(denial + 2, length).is_none(), "a denial of {length} bytes"); }
        for length in [4, 8, 12, 16] { assert!(with(denial + 2, length).is_none(), "a denial of nobody, {length} bytes"); }
        assert_eq!((of_a_file(&whole), of_a_file(&written(&me, PRESENT, Some(&[])))), (Ok(()), Ok(())), "an empty list is one");
        for none in [written(&me, PRESENT, None), written(&me, 0, Some(&[])), vec![]] { assert_eq!(of_a_file(&none), Err(Why::Everyone), "and none is none"); }
        // Everyone given everything in general: no file is read so, unless it is for what is made inside.
        let mut general = whole.clone(); general[list + 12..list + 16].copy_from_slice(&0x1000_0000_u32.to_le_bytes());
        assert_eq!(of_a_file(&general), Err(Why::NoFile)); general[list + 9] = TO_FILES | NOT_HERE; assert_eq!(of_a_file(&general), Ok(()));
        assert!(with(4, 21).is_none() && with(4, 16).is_none() && with(16, (list + 1) as u8).is_none(), "a part off its word, or in the header");
    }

    const MINE: Mode = Mode { keep: 0, others: 0, owner: READ | WRITE };
    const SHOWN: Mode = Mode { keep: READING, others: READ, owner: READ | WRITE };
    const OPEN: Mode = Mode { keep: ALL, others: READ | WRITE, owner: READ | WRITE };
    const MODIFY: u32 = 0x0013_01BF;

    fn allow(flags: u8, rights: u32, sid: &Sid) -> Entry {
        Entry::Allow { flags, rights, sid: sid.clone() }
    }
    fn deny(rights: u32, sid: &Sid) -> Entry {
        Entry::Deny { flags: 0, rights, sid: sid.clone() }
    }
    fn of_mine(list: Option<Vec<Entry>>, protected: bool) -> Rules {
        Rules { owner: account(1001), list, protected }
    }
    /// What one who is each of WHO may do by a list, as Windows goes through
    /// it: the first entry that says something of a right decides. General
    /// rights mean nothing to it there.
    fn can(who: &[&Sid]) -> impl Fn(Vec<u32>) -> Result<u32, Why> {
        let who: Vec<Sid> = who.iter().copied().cloned().collect();
        move |words| {
            assert_eq!(words[1], words[2], "it has a group");
            let rules = Rules::read(&bytes(&words)).expect("a descriptor");
            let (mut allowed, mut denied) = (0, 0);
            for entry in rules.list.expect("a list") {
                match entry {
                    Entry::Allow { flags: 0, rights, sid } if who.contains(&sid) => allowed |= rights & !denied,
                    Entry::Deny { flags: 0, rights, sid } if who.contains(&sid) => denied |= rights & !allowed,
                    Entry::Allow { flags: 0, .. } | Entry::Deny { flags: 0, .. } => {}
                    entry => panic!("asked of {entry:?}"),
                }
            }
            Ok(allowed)
        }
    }
    /// BEFORE as MODE leaves it, read back as a file's, and whether others lost a right.
    fn changed(before: &Rules, mode: &Mode, groups: &[&Sid]) -> Result<Option<(Rules, bool)>, Why> {
        let me = account(1001);
        Ok(before.withhold(&me, mode, &can(&[&[&me], groups].concat()))?.map(|change| {
            let mut whole = bytes(&change.descriptor);
            assert_eq!((word(&whole, 2), offset(&whole, 4)), (Some(RELATIVE | PRESENT | PROTECTED), Some(0)), "a list alone, which follows no directory");
            let place = whole.len() as u32; whole[4..8].copy_from_slice(&place.to_le_bytes()); whole.extend(&me.0);
            (Rules::read(&whole).expect("a descriptor"), change.takes)
        }))
    }
    fn list(before: &Rules, mode: &Mode, groups: &[&Sid]) -> Option<Vec<Entry>> {
        changed(before, mode, groups).unwrap().map(|(after, _)| after.list.unwrap())
    }

    /// Rights are taken from others alone, and none is given to anyone.
    #[test]
    fn a_mode_takes_and_never_gives() {
        let (me, other) = (account(1001), account(1002));
        let before = of_mine(Some(vec![deny(WRITE, &other), allow(0, MODIFY, &me), allow(INHERITED, ALL, &Sid::system()), allow(INHERITED | 3, MODIFY, &other), allow(0x0B, 0x1000_0000, &everyone())]), false);
        // 0644: they may read and no more, files made inside too.
        let shown = list(&before, &SHOWN, &[]).unwrap();
        assert_eq!(shown, [deny(WRITE, &other), allow(0, MODIFY, &me), allow(0, ALL, &Sid::system()), allow(3, READING, &other), allow(0x0B, READING, &everyone())]);
        assert!(before.withheld(&me, READING).is_err() && of_mine(Some(shown), true).withheld(&me, READING).is_ok());
        // 0600: they go, and the rest is as it was: I have no right more.
        assert_eq!(list(&before, &MINE, &[]).unwrap(), [deny(WRITE, &other), allow(0, MODIFY, &me), allow(0, ALL, &Sid::system())]);
        // What is not there is not given, to others nor to me.
        let mine = of_mine(Some(vec![allow(0, ALL, &me)]), true);
        assert_eq!((list(&mine, &MINE, &[]), changed(&mine, &SHOWN, &[]).err(), changed(&mine, &OPEN, &[]).err()), (None, Some(Why::Closed), Some(Why::Closed)));
        let read = of_mine(Some(vec![allow(0, ALL, &me), allow(0, READING, &other)]), true);
        assert_eq!((list(&read, &SHOWN, &[]), changed(&read, &OPEN, &[]).err()), (None, Some(Why::Closed)), "nor is writing");
        let below = of_mine(Some(vec![allow(0, ALL, &me), allow(TO_FILES | NOT_HERE, READING, &other)]), true);
        assert_eq!(changed(&below, &SHOWN, &[]).err(), Some(Why::Closed), "to read what is made in it is not to read it");
        let shut = of_mine(Some(vec![allow(0, READING, &me), allow(0, ALL, &everyone())]), true);
        assert_eq!(changed(&shut, &MINE, &[]).err(), Some(Why::Mine), "mine alone to write, when I may not");
        // Another's file, and rules not understood, are left alone.
        assert_eq!(before.withhold(&other, &MINE, &can(&[])).err(), Some(Why::Owner(me)));
        assert_eq!(changed(&of_mine(Some(vec![allow(0, ALL, &everyone()), Entry::Other(9)]), true), &MINE, &[]).err(), Some(Why::Unknown(9)));
    }

    /// A list that follows the directory's is made the file's own, though
    /// nothing is taken now: later it could be given back.
    #[test]
    fn a_mode_outlasts_its_directory() {
        let me = account(1001);
        let mine = of_mine(Some(vec![allow(INHERITED, ALL, &me)]), false);
        let (after, takes) = changed(&mine, &MINE, &[]).unwrap().unwrap();
        assert!(after.protected && !takes); assert_eq!(after.list, Some(vec![allow(0, ALL, &me)]));
        assert_eq!(list(&after, &MINE, &[]), None, "and then it is so");
        // A mode that withholds nothing has nothing to keep.
        assert_eq!(list(&of_mine(Some(vec![allow(INHERITED, ALL, &me), allow(INHERITED, ALL, &everyone())]), false), &OPEN, &[&everyone()]), None);
        // No list: everyone's, so that all but the three are cut from it.
        assert_eq!(list(&of_mine(None, false), &MINE, &[&everyone()]).unwrap(), [allow(0, ALL, &me), allow(0, ALL, &Sid::system()), allow(0, ALL, &Sid::administrators())]);
        assert_eq!(list(&of_mine(None, false), &OPEN, &[&everyone()]), None);
    }

    /// I come in by a group's entry, as in any directory outside a profile:
    /// cutting it does not shut me out, nor let the group in.
    #[test]
    fn a_mode_never_shuts_its_owner_out() {
        let (me, users, guests) = (account(1001), Sid::windows(&[32, 545]), Sid::windows(&[32, 546]));
        let before = of_mine(Some(vec![allow(INHERITED, MODIFY, &users), allow(INHERITED, ALL, &Sid::system()), allow(INHERITED, ALL, &guests)]), false);
        assert_eq!(list(&before, &MINE, &[&users]).unwrap(), [allow(0, MODIFY, &me), allow(0, ALL, &Sid::system())], "what I had, and not what guests had");
        assert_eq!(list(&before, &SHOWN, &[&users]).unwrap(), [allow(0, MODIFY & !READING, &me), allow(0, READING, &users), allow(0, ALL, &Sid::system()), allow(0, READING, &guests)]);
        assert_eq!(changed(&before, &MINE, &[]).err(), Some(Why::Mine), "one who is in no group had nothing");
        // A directory: what I may do in it, and to what I make in it, each apart.
        let creator = Sid::known(3, 0);
        let before = of_mine(Some(vec![allow(0, MODIFY, &users), allow(TO_FILES | NOT_HERE, READING, &users), allow(3 | NOT_HERE, 0x1000_0000, &creator)]), true);
        assert_eq!(list(&before, &MINE, &[&users]).unwrap(), [allow(0, MODIFY, &me), allow(TO_FILES | NOT_HERE, ALL, &me), allow(TO_DIRECTORIES | NOT_HERE, ALL, &me)]);
        // Denials in any order: I had what came before one.
        let before = of_mine(Some(vec![allow(0, READ | WRITE, &users), deny(WRITE, &guests), allow(0, ALL, &everyone())]), true);
        let groups = [&users, &guests, &everyone()];
        let after = list(&before, &MINE, &groups).unwrap();
        assert_eq!(after, [allow(0, ALL, &me), deny(WRITE, &guests)]);
        let own = |list: Vec<Entry>| of_mine(Some(list), true).own(&me, &can(&[&[&me], &groups[..]].concat())).unwrap();
        assert_eq!(own(after), before.own(&me, &can(&[&[&me], &groups[..]].concat())).unwrap());
        // A rule for one level down cannot be written for me alone.
        let before = of_mine(Some(vec![allow(0, ALL, &me), allow(TO_FILES | ONE_LEVEL | NOT_HERE, ALL, &users)]), true);
        assert_eq!(changed(&before, &MINE, &[&users]).err(), Some(Why::Unwritable));
        // General rights, as a disk's own directory has them for what is made in it.
        let general = |flags, rights| allow(flags | NOT_HERE, rights, &users);
        let before = of_mine(Some(vec![allow(0, ALL, &me), general(TO_FILES, 0xE001_0000)]), true);
        let shown = Mode { others: 0, ..SHOWN };
        assert_eq!(list(&before, &shown, &[&users]).unwrap(), [allow(TO_FILES | NOT_HERE, MODIFY & !READING, &me), allow(0, ALL, &me), general(TO_FILES, READING)]);
        let before = of_mine(Some(vec![allow(0, ALL, &me), Entry::Deny { flags: TO_FILES | NOT_HERE, rights: 0x1000_0000, sid: guests.clone() }, general(TO_FILES, ALL)]), true);
        assert_eq!(list(&before, &MINE, &[&users, &guests]).unwrap().len(), 2, "what was denied me in general is not given");
        // Run as administrator: what that lets me do does not count, so that it is mine afterwards too.
        let admins = Sid::administrators();
        let before = of_mine(Some(vec![allow(0, MODIFY, &users), allow(0, ALL, &admins)]), true);
        assert_eq!(list(&before, &MINE, &[&users, &admins]).unwrap(), [allow(0, MODIFY, &me), allow(0, ALL, &admins)]);
        assert_eq!(changed(&of_mine(Some(vec![allow(0, ALL, &admins)]), false), &MINE, &[&admins]).err(), Some(Why::Mine));
        // A list as long as there can be has no room for my entry.
        let many = vec![allow(0, READ | WRITE, &users); 0xFFF7 / 24];
        let full = [vec![deny(WRITE, &guests); (0xFFF7 - 2 * 24) / 24], many[..2].to_vec()].concat();
        assert_eq!(changed(&of_mine(Some(full), true), &SHOWN, &[&users]).err(), Some(Why::Unwritable));
    }
}
