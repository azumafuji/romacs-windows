//! Turn and wait types the VM's command loop parks and resumes turns with.
//!
//! A turn is a command, and later hooks, timers and process callbacks. It
//! claims the buffers it writes (`claims`), and may park at a [`Wait`]
//! holding them until it is woken.

use std::time::Instant;

/// What a [`Wait::Poll`] waits on: a descriptor.
#[cfg(unix)]
pub type WaitSource = std::os::fd::RawFd;

/// What a [`Wait::Poll`] waits on: a [`SourceKey`], never a `HANDLE` or a
/// `SOCKET`. A wait owns nothing, Romacs waits on neither directly (a pipe
/// or a socket is no waitable handle), and Windows reuses their values; a
/// key names a source registered with its VM's waiter, which will own the
/// registration and what is behind it.
#[cfg(windows)]
pub type WaitSource = SourceKey;

/// A source's key in a waiter's registry: a slot and that slot's generation.
/// It owns nothing, so it is `Copy`; it is what Windows waits name
/// ([`WaitSource`]), and a pure value on every system, so both test it.
///
/// - Its [`number`](Self::number)'s bits 0-23 are the slot (16,777,216 at
///   once), bits 24-55 its generation, from 1. Bits 56-63 are zero: those up
///   to 60 are kept for a registry's namespace, should keys ever cross one.
/// - So a key's number is 2^24 to 2^56 - 1: a Lisp fixnum exactly, as a parked wait
///   saves its sources ([`source_number`]), Romacs's fixnums reaching
///   2^61 - 1. Generation 0, and any reserved bit, are no key.
/// - A slot's generation never wraps: the last one has no [`next`](Self::next),
///   and that slot is retired for good, so no old wait record's key comes to
///   name another source. Keys are unique only within one registry's life:
///   they are the VM's, never in an image, never handed to another VM.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SourceKey {
    slot: u32,
    generation: u32,
}

impl SourceKey {
    /// How many low bits of its number are the slot.
    pub const SLOT_BITS: u32 = 24;
    /// The largest key's number: 2^56 - 1.
    pub const MAX: u64 = (1 << (Self::SLOT_BITS + u32::BITS)) - 1;

    /// The key of SLOT's GENERATION, or None when SLOT has more bits than a
    /// slot or GENERATION is 0.
    #[must_use]
    pub fn new(slot: u32, generation: u32) -> Option<Self> {
        (slot >> Self::SLOT_BITS == 0 && generation != 0).then_some(Self { slot, generation })
    }

    /// Its slot.
    #[must_use]
    pub fn slot(self) -> u32 {
        self.slot
    }

    /// Its slot's generation, from 1.
    #[must_use]
    pub fn generation(self) -> u32 {
        self.generation
    }

    /// The key of the slot's next generation, or None after the last: the
    /// slot is then retired, never wrapped round to a generation an old key
    /// still names.
    #[must_use]
    pub fn next(self) -> Option<Self> {
        Self::new(self.slot, self.generation.checked_add(1)?)
    }

    /// Its number, as a parked wait saves it.
    #[must_use]
    pub fn number(self) -> i64 {
        ((u64::from(self.generation) << Self::SLOT_BITS) | u64::from(self.slot)).cast_signed()
    }

    /// The key whose number N is, or None when N is none: negative, past
    /// [`MAX`](Self::MAX), or of generation 0.
    #[must_use]
    pub fn from_number(n: i64) -> Option<Self> {
        let n = u64::try_from(n).ok().filter(|&n| n <= Self::MAX)?;
        let slot = u32::try_from(n & ((1 << Self::SLOT_BITS) - 1)).ok()?;
        Self::new(slot, u32::try_from(n >> Self::SLOT_BITS).ok()?)
    }
}

/// SOURCE as an integer, exactly, as a parked wait keeps it in a Lisp
/// fixnum: a descriptor's number, or a key's ([`SourceKey::number`]).
#[must_use]
pub fn source_number(source: WaitSource) -> i64 {
    #[cfg(unix)]
    {
        i64::from(source)
    }
    #[cfg(windows)]
    {
        source.number()
    }
}

/// The source whose integer N is ([`source_number`]), or None when N names
/// none: on Unix a descriptor is 0 to `i32::MAX`; on Windows a key is
/// [`SourceKey::from_number`]'s. Never a stand-in such as -1.
#[must_use]
pub fn source_from_number(n: i64) -> Option<WaitSource> {
    #[cfg(unix)]
    {
        i32::try_from(n).ok().filter(|&fd| fd >= 0)
    }
    #[cfg(windows)]
    {
        SourceKey::from_number(n)
    }
}

/// A turn the core started: a command, and later hooks, timers and process
/// callbacks. The core allocates it before the turn runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TurnId(pub u64);

/// A buffer, by the serial it got when it was made. An indirect buffer is
/// named by its base's, since the family shares one text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BufferId(pub u64);

/// Mutable resources for which conflicting turns wait in request order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ClaimKey {
    /// A buffer's text family.
    Buffer(BufferId),
    /// A feature being required, by symbol slot.
    Feature(usize),
    /// A canonical library path, by its index in the VM's load report.
    File(usize),
    /// One open FIFO, even through different symlinks or hard links.
    Output { device: u64, inode: u64 },
}

/// What a turn waits on when it gives the core back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Wait {
    /// Until one of FDS, its sources (descriptors on Unix, keys on Windows),
    /// has its events, or DEADLINE passes; no sources and a deadline is a
    /// sleep. The client keeps the sources and reads them. The events are
    /// Romacs's readiness bits, poll(2)'s on Unix.
    Poll {
        fds: Vec<(WaitSource, i16)>,
        deadline: Option<Instant>,
    },
    /// Until the claim is handed to this turn.
    Claim(ClaimKey),
}

/// Why a parked turn resumes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Woke {
    /// Its poll returned: each fd's events, all zero when the deadline passed.
    Polled(Vec<i16>),
    /// The resource it waited on is now claimed for it.
    Claimed(ClaimKey),
    /// C-g in its buffer: it quits at this wait.
    Quit,
}

/// How far a turn got.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// It ended; the core releases its claims.
    Done,
    /// It is parked, holding its claims, until the wait ends.
    Waiting(Wait),
}

/// A claim refused: another turn writes the buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Busy {
    pub holder: TurnId,
}

#[cfg(test)]
mod tests {
    use super::{SourceKey, source_from_number, source_number};

    #[test]
    fn a_key_is_its_slot_and_generation_within_a_fixnum() {
        let low = SourceKey::new(0, 1).unwrap();
        assert_eq!((low.number(), low.slot(), low.generation()), (1 << 24, 0, 1));
        let high = SourceKey::new((1 << 24) - 1, u32::MAX).unwrap();
        assert_eq!(high.number(), (1 << 56) - 1);
        assert_eq!((high.slot(), high.generation()), ((1 << 24) - 1, u32::MAX));
        // Romacs's fixnums reach 2^61 - 1 (`repr.rs`'s `MAX_FIXNUM`).
        assert!(SourceKey::MAX < (1 << 61) - 1);
        for key in [low, high, SourceKey::new(12_345, 678).unwrap()] {
            assert_eq!(SourceKey::from_number(key.number()), Some(key));
        }
    }

    #[test]
    fn what_is_no_key_is_refused() {
        assert_eq!(SourceKey::new(1 << 24, 1), None);
        assert_eq!(SourceKey::new(0, 0), None);
        for n in [-1, i64::MIN, 0, 1, (1 << 24) - 1, 1 << 56, i64::MAX, (1 << 61) - 1] {
            assert_eq!(SourceKey::from_number(n), None, "{n}");
        }
    }

    #[test]
    fn a_generation_never_wraps() {
        let key = SourceKey::new(7, u32::MAX - 1).unwrap();
        let last = key.next().unwrap();
        assert_eq!((last.slot(), last.generation()), (7, u32::MAX));
        assert_eq!(last.next(), None);
        // Two generations of one slot, as one handle value reused would be, are two keys.
        assert_ne!(key, last);
        assert_ne!(key.number(), last.number());
    }

    #[test]
    fn a_source_round_trips_through_its_number_exactly() {
        #[cfg(unix)]
        let sources = [0, 3, i32::MAX];
        #[cfg(windows)]
        let sources = [SourceKey::new(0, 1).unwrap(), SourceKey::new((1 << 24) - 1, u32::MAX).unwrap()];
        for source in sources {
            assert_eq!(source_from_number(source_number(source)), Some(source));
        }
        #[cfg(unix)]
        for n in [-1, i64::from(i32::MAX) + 1, i64::MIN] {
            assert_eq!(source_from_number(n), None, "{n}");
        }
        #[cfg(windows)]
        for n in [-1, 0, 1 << 56] {
            assert_eq!(source_from_number(n), None, "{n}");
        }
    }
}
