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
    pub(super) fn read(bytes: &[u8]) -> Option<Self> {
        let parts = usize::from(*bytes.get(1)?);
        (bytes[0] == 1 && parts <= 15).then_some(())?;
        bytes.get(..8 + 4 * parts).map(|sid| Self(sid.to_vec()))
    }
    /// S-1-5-PARTS, a name of Windows's own.
    fn windows(parts: &[u32]) -> Self {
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
    pub(super) fn bytes(&self) -> &[u8] {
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

/// What an entry of a list does.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Entry {
    Allow(Sid),
    Deny,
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
        (owner >= 20).then_some(())?;
        // A list that is said to be there and has no place is none (NULL).
        let list = if control & PRESENT == 0 || list == 0 { None } else { Some(entries(bytes.get(list..)?)?) };
        Some(Self { owner: Sid::read(bytes.get(owner..)?)?, list })
    }

    /// Whether the file is ME's, and its rules let in nobody but ME, SYSTEM
    /// and Administrators, who stand here where root does on Unix. Who may
    /// do what is not weighed: an entry that allows another anything at all,
    /// now or in the files of a directory, makes it not private, inherited
    /// from a directory above or not. One that denies lets nobody in.
    pub(super) fn private_to(&self, me: &Sid) -> Result<(), Why> {
        if self.owner != *me { return Err(Why::Owner(self.owner.clone())); }
        let list = self.list.as_ref().ok_or(Why::Everyone)?;
        let trusted = [me.clone(), Sid::system(), Sid::administrators()];
        for entry in list {
            match entry {
                Entry::Allow(sid) if !trusted.contains(sid) => return Err(Why::Open(sid.clone())),
                Entry::Other(kind) => return Err(Why::Unknown(*kind)),
                Entry::Allow(_) | Entry::Deny => {}
            }
        }
        if list.iter().any(|entry| matches!(entry, Entry::Allow(_))) { Ok(()) } else { Err(Why::Nobody) }
    }
}

/// The entries of the list BYTES begin with: a revision, its size, how many,
/// and the entries, each its type, flags, size, rights and account.
fn entries(bytes: &[u8]) -> Option<Vec<Entry>> {
    let (size, count) = (usize::from(word(bytes, 2)?), word(bytes, 4)?);
    (size >= 8).then_some(())?;
    let mut rest = bytes.get(8..size)?;
    let mut entries = Vec::with_capacity(count.into());
    for _ in 0..count {
        let length = usize::from(word(rest, 2)?);
        let (entry, after) = rest.split_at_checked(length)?;
        entries.push(match entry.first()? {
            0 => Entry::Allow(Sid::read(entry.get(8..)?)?),
            1 => Entry::Deny,
            &kind => Entry::Other(kind),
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
pub(super) fn private_descriptor(me: &Sid, children: bool) -> Vec<u32> {
    /// Every right to a file or a directory (`FILE_ALL_ACCESS`).
    const ALL: u32 = 0x001F_01FF;
    /// Files and directories made inside inherit the entry.
    const BELOW: u8 = 0x03;
    let mut list = vec![];
    for sid in [me, &Sid::system(), &Sid::administrators()] {
        let size = 8 + sid.bytes().len() as u16;
        list.extend([0, if children { BELOW } else { 0 }]);
        list.extend(size.to_le_bytes());
        list.extend(ALL.to_le_bytes());
        list.extend(sid.bytes());
    }
    let mut bytes = vec![1, 0];
    bytes.extend((RELATIVE | PRESENT | PROTECTED).to_le_bytes());
    let place = 20 + me.bytes().len() as u32;
    bytes.extend([20, 0, 0, place].iter().flat_map(|at| at.to_le_bytes()));
    bytes.extend(me.bytes());
    bytes.extend([2, 0]);
    bytes.extend((8 + list.len() as u16).to_le_bytes());
    bytes.extend([3, 0, 0, 0]);
    bytes.extend(list);
    bytes.chunks_exact(4).map(|word| u32::from_ne_bytes([word[0], word[1], word[2], word[3]])).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An entry's flag: it was inherited.
    const INHERITED: u8 = 0x10;

    fn account(last: u32) -> Sid {
        Sid::windows(&[21, 1, 2, 3, last])
    }
    /// Everyone, S-1-1-0.
    fn everyone() -> Sid {
        Sid(vec![1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0])
    }
    /// A descriptor of OWNER's with CONTROL's bits and the ENTRIES: a type,
    /// flags and an account each. None: a list with no place.
    fn descriptor(owner: &Sid, control: u16, entries: Option<&[(u8, u8, Sid)]>) -> Vec<u8> {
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
            let rules = Rules::read(&bytes(&private_descriptor(&me, children))).expect("a descriptor");
            assert_eq!(rules.private_to(&me), Ok(()));
            assert_eq!(rules.private_to(&account(1002)), Err(Why::Owner(me.clone())), "another's is not mine, whatever it allows");
        }
    }

    /// Ownership says nothing of who else may come in.
    #[test]
    fn only_the_three_may_be_let_in() {
        let (me, other) = (account(1001), account(1002));
        let of = |entries: &[(u8, u8, Sid)]| judged(&descriptor(&me, PRESENT, Some(entries)));
        let mine = (0, 0, me.clone());
        assert_eq!(of(&[mine.clone(), (0, INHERITED, Sid::system()), (0, INHERITED, Sid::administrators())]), Ok(()));
        assert_eq!(of(&[mine.clone(), (0, 0, everyone())]), Err(Why::Open(everyone())));
        assert_eq!(of(&[mine.clone(), (0, INHERITED, other.clone())]), Err(Why::Open(other.clone())), "inherited is let in too");
        assert_eq!(of(&[mine.clone(), (0, 0x0B, everyone())]), Err(Why::Open(everyone())), "for what is made inside alone");
        assert_eq!(of(&[(1, 0, everyone()), mine.clone()]), Ok(()), "a denial lets nobody in");
        for kind in [4, 5, 6, 9, 11, 255] {
            assert_eq!(of(&[mine.clone(), (kind, 0, other.clone())]), Err(Why::Unknown(kind)));
        }
        assert_eq!(judged(&descriptor(&Sid::administrators(), PRESENT, Some(&[mine]))), Err(Why::Owner(Sid::administrators())));
    }

    /// No list lets everyone in, and an empty one nobody: neither is private.
    #[test]
    fn no_list_and_an_empty_one_are_told_apart() {
        let me = account(1001);
        assert_eq!(judged(&descriptor(&me, 0, None)), Err(Why::Everyone), "said to have none");
        assert_eq!(judged(&descriptor(&me, PRESENT, None)), Err(Why::Everyone), "a list with no place");
        assert_eq!(judged(&descriptor(&me, 0, Some(&[(0, 0, me.clone())]))), Err(Why::Everyone), "a list said not to be there");
        assert_eq!(judged(&descriptor(&me, PRESENT, Some(&[]))), Err(Why::Nobody));
        assert_eq!(judged(&descriptor(&me, PRESENT, Some(&[(1, 0, everyone())]))), Err(Why::Nobody));
    }

    /// A descriptor cut short anywhere, or whose counts and places are wrong,
    /// is none. Nothing reads past its end.
    #[test]
    fn a_damaged_descriptor_is_none() {
        let me = account(1001);
        let whole = descriptor(&me, PRESENT, Some(&[(0, 0, me.clone()), (0, 0, everyone())]));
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
}
