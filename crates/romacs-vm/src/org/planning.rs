//! Agenda candidates, keyed by line start, repaired with the structural index.
//! Keep the line independent of its heading: splitting or joining lines can
//! change ownership without invalidating either neighbour.
#![forbid(unsafe_code)]

use super::Index;
use super::elements::{find_subslice, is_planning_line, skip_indent};
use crate::offset_tree::{OffsetTree, Summary};
use crate::posix_tz::{civil_from_days, days_from_civil};
use crate::quit::NativeStop;

pub(super) type PlanningTree = OffsetTree<Planning, PlanningSummary>;

/// Deadline, then schedule. Zero always qualifies, None means absent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, romacs_snapshot::Snapshot)]
pub(super) struct Planning([Option<u32>; 2]);

impl Planning {
    pub(super) fn parse(line: &[u8]) -> Option<Self> {
        if !is_planning_line(line) {
            return None;
        }
        let dates = [keyword_day(line, b"DEADLINE:"), keyword_day(line, b"SCHEDULED:")];
        (dates != [None; 2]).then_some(Self(dates))
    }
}

/// Keep each keyword independent. CLOSED history alone contributes no
/// entries, and a repeater on one field cannot mask the other's date.
fn keyword_day(line: &[u8], keyword: &[u8]) -> Option<u32> {
    let tail = &line[find_subslice(line, keyword)? + keyword.len()..];
    if tail.len() > 128 || find_subslice(tail, keyword).is_some() {
        return Some(0);
    }
    Some(plain_stamp(tail).unwrap_or(0))
}

fn plain_stamp(tail: &[u8]) -> Option<u32> {
    let stamp = tail[skip_indent(tail)..].strip_prefix(b"<")?;
    let end = memchr::memchr(b'>', stamp)?;
    if stamp.get(end + 1).is_some_and(|c| !c.is_ascii_whitespace()) {
        return None;
    }
    plain_day(&stamp[..end])
}

fn plain_day(stamp: &[u8]) -> Option<u32> {
    fn number(bytes: &[u8]) -> Option<i64> {
        if !bytes.iter().all(u8::is_ascii_digit) {
            return None;
        }
        std::str::from_utf8(bytes).ok()?.parse().ok()
    }
    let (date, rest) = stamp.split_at_checked(10)?;
    if date[4] != b'-' || date[7] != b'-' {
        return None;
    }
    let year = number(&date[..4])?;
    let month = number(&date[5..7])?;
    let day = number(&date[8..])?;
    let rest = &rest[skip_indent(rest)..];
    let weekday = rest.iter().take_while(|c| c.is_ascii_alphabetic()).count();
    let time = &rest[weekday..];
    let time = &time[skip_indent(time)..];
    if !time.is_empty() && (time.len() != 5 || time[2] != b':' || number(&time[..2])? >= 24 || number(&time[3..])? >= 60) {
        return None;
    }
    let days = days_from_civil(year, month, day);
    if year < 1000 || civil_from_days(days) != (year, month, day) {
        return None;
    }
    // Calendar absolute day of the Unix epoch is 719163.
    u32::try_from(days + 719_163).ok()
}

/// Circular 32-day buckets prune interleaved distant dates even when
/// their min/max envelope straddles the query. Collisions only add work.
#[derive(Clone, Copy, Debug, PartialEq, Eq, romacs_snapshot::Snapshot)]
struct Days {
    first: u32,
    last: u32,
    buckets: u64,
}

impl Default for Days {
    fn default() -> Self {
        Self { first: u32::MAX, last: 0, buckets: 0 }
    }
}

impl Days {
    fn window(first: u32, last: u32) -> Self {
        let span = (last / 32).saturating_sub(first / 32).min(63);
        let buckets = (u64::MAX >> (63 - span)).rotate_left(first / 32);
        Self { first, last, buckets }
    }

    fn single(day: Option<u32>) -> Self {
        match day {
            None => Self::default(),
            Some(0) => Self::window(0, u32::MAX),
            Some(d) => Self::window(d, d),
        }
    }

    fn union(self, other: Self) -> Self {
        Self {
            first: self.first.min(other.first),
            last: self.last.max(other.last),
            buckets: self.buckets | other.buckets,
        }
    }

    fn overlaps(self, other: Self) -> bool {
        self.first <= other.last && other.first <= self.last && self.buckets & other.buckets != 0
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, romacs_snapshot::Snapshot)]
pub(super) struct PlanningSummary([Days; 2]);

impl Summary<Planning> for PlanningSummary {
    fn leaf(val: &Planning) -> Self {
        Self(val.0.map(Days::single))
    }

    fn combine(a: Self, b: Self) -> Self {
        Self(std::array::from_fn(|i| a.0[i].union(b.0[i])))
    }
}

impl Index {
    /// First candidate planning line at or after START. Check the owning
    /// headline and regexp in the caller, including the accessible bounds.
    pub(crate) fn next_planning(
        &self, start: usize, scheduled: bool, first: u32, last: u32, stop: &NativeStop,
    ) -> Option<usize> {
        let kind = usize::from(scheduled);
        let window = Days::window(first, last);
        let accepts = |entry: &Planning| entry.0[kind].is_some_and(|d| d == 0 || (first..=last).contains(&d));
        let lo = self.planning.partition_point_lt(start);
        if let Some((pos, item)) = self.planning.get(lo) && accepts(item) {
            return Some(pos);
        }
        self.planning
            .find_next_where(lo, |s| s.0[kind].overlaps(window) && !stop.due(), accepts)
            .map(|(_, pos, _)| pos)
    }
}

#[cfg(test)]
mod tests {
    use super::{NativeStop, Planning};
    use crate::org::Index;

    #[test]
    fn only_prune_unambiguous_calendar_dates() {
        let dates = b"  SCHEDULED: <1970-01-02 Fri> DEADLINE: <1970-01-01 Thu 23:59>";
        assert_eq!(Planning::parse(dates), Some(Planning([Some(719_163), Some(719_164)])));
        assert_eq!(Planning::parse(b"CLOSED: [2026-01-01 Thu]"), None);
        let mixed = b"CLOSED: [1970-01-02 Fri] DEADLINE: <1970-01-01> SCHEDULED: <1970-01-02 +1w>";
        assert_eq!(Planning::parse(mixed), Some(Planning([Some(719_163), Some(0)])));
        for stamp in ["2035-06-05 +1w", "2035-06-05 --2d", "%%(diary-date 6 5 t)",
                      "2035-02-29", "2036-02-29 24:10", "2035-06-05>--<2035-06-06"] {
            let line = format!("DEADLINE: <{stamp}>");
            assert_eq!(Planning::parse(line.as_bytes()), Some(Planning([Some(0), None])));
        }
    }

    #[test]
    fn date_ranges_cross_bucket_wraps_and_tree_boundaries() {
        let lines: Vec<_> = (0..4096u32).map(|d| (d as usize, Planning([Some(d + 1), None]))).collect();
        let mut index = Index::default();
        let _ = index.planning.replace_range(0..0, lines);
        let stop = NativeStop::never();
        for first in [32, 500, 1984, 2047, 2048, 2049, 4000] {
            for span in [0, 5, 65, 2048] {
                let last = first + span;
                assert_eq!(index.next_planning(0, false, first, last, &stop), Some(first as usize - 1));
                assert_eq!(index.next_planning(last as usize, false, first, last, &stop), None);
                assert_eq!(index.next_planning(0, true, first, last, &stop), None);
            }
        }
    }
}
