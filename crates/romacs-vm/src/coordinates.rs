//! Coordinate spaces never convert implicitly. Lisp presents scalar positions;
//! text storage and edits use absolute UTF-8 byte offsets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, romacs_snapshot::Snapshot)]
pub struct ByteOffset(pub usize);
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct CharOffset(pub usize);

impl CharOffset {
    /// Translate a one-based Lisp buffer position to a zero-based offset.
    /// The caller checks the upper bound against the chosen buffer.
    pub(crate) fn from_position(position: i64) -> Option<Self> {
        usize::try_from(position.checked_sub(1)?).ok().map(Self)
    }

    /// Clamp a one-based position to the full extent of a text.
    pub(crate) fn clipped(position: i64, len: usize) -> Self {
        let offset = usize::try_from(position.saturating_sub(1).max(0)).unwrap_or(len);
        Self(offset.min(len))
    }

    pub(crate) fn checked_position(self) -> Option<i64> {
        i64::try_from(self.0.checked_add(1)?).ok()
    }

    /// The position of an offset within an allocated text.
    pub(crate) fn position(self) -> i64 {
        self.checked_position().expect("text position fits a signed word")
    }
}

/// A count of bytes, characters or lines in an allocated text.
pub(crate) fn text_count(count: usize) -> i64 {
    i64::try_from(count).expect("text length fits a signed word")
}

#[cfg(test)]
mod tests {
    use super::CharOffset;

    #[test]
    fn positions_are_one_based_and_reject_nonpositive_inputs() {
        for invalid in [i64::MIN, -1, 0] {
            assert_eq!(CharOffset::from_position(invalid), None);
        }
        for pos in [1, 2, 100, i64::from(u32::MAX)] {
            let at = CharOffset::from_position(pos).unwrap();
            assert_eq!(at.0, usize::try_from(pos - 1).unwrap());
            assert_eq!(at.position(), pos);
        }
    }

    #[test]
    fn clipped_positions_include_the_end_and_handle_extreme_inputs() {
        for pos in [i64::MIN, 0, 1] {
            assert_eq!(CharOffset::clipped(pos, 5), CharOffset(0));
        }
        assert_eq!(CharOffset::clipped(4, 5), CharOffset(3));
        for pos in [6, 7, i64::MAX] {
            assert_eq!(CharOffset::clipped(pos, 5), CharOffset(5));
        }
    }

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn conversion_checks_both_ends_of_the_signed_range() {
        let last = CharOffset::from_position(i64::MAX).unwrap();
        assert_eq!(last.checked_position(), Some(i64::MAX));
        assert_eq!(CharOffset(last.0 + 1).checked_position(), None);
        assert_eq!(CharOffset(usize::MAX).checked_position(), None);
    }
}
