//! POSIX TZ strings as glibc's tzset.c reads them (`__tzset_parse_tz`):
//! a standard name and offset, optionally a DST name, offset and the two
//! change rules. glibc falls back to this when TZ names no readable zone
//! file, and `TZif` files use it for times after their last transition.

/// One zone of a rule: its abbreviation, seconds east of UTC, DST flag.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Local { pub name: String, pub offset: i64, pub dst: bool }

#[derive(Clone, Copy, Debug)]
enum Date { Julian1(u16), Julian0(u16), Month { m: u16, n: u16, d: u16 } }

#[derive(Clone, Debug)]
struct Change { date: Date, secs: i64 }

#[derive(Clone, Debug)]
pub(crate) struct PosixTz {
    standard: Local,
    /// The DST zone and its start and end changes.
    daylight: Option<(Local, Change, Change)>,
}

/// `parse_tzname`: 3+ letters, or a 3+ character `<...>` of letters, digits,
/// `+` and `-`.
fn tzname(s: &str) -> Option<(String, &str)> {
    let letters = s.bytes().take_while(u8::is_ascii_alphabetic).count();
    if letters >= 3 { return Some((s[..letters].to_string(), &s[letters..])); }
    let inner = s.strip_prefix('<')?;
    let len = inner.bytes().take_while(|&b| b.is_ascii_alphanumeric() || b == b'+' || b == b'-').count();
    let rest = inner[len..].strip_prefix('>')?;
    (len >= 3).then(|| (inner[..len].to_string(), rest))
}

/// One `%hu`: optional white space and sign, then digits, as an unsigned
/// short (a minus sign wraps).
fn hu(s: &str) -> Option<(u16, &str)> {
    let s = s.trim_start_matches([' ', '\t', '\n', '\x0b', '\x0c', '\r']);
    let (negative, s) = match s.as_bytes().first() {
        Some(b'+') => (false, &s[1..]),
        Some(b'-') => (true, &s[1..]),
        _ => (false, s),
    };
    let digits = s.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 { return None; }
    let parsed = s[..digits].parse::<u64>().unwrap_or(u64::MAX);
    let n = u16::try_from(parsed & u64::from(u16::MAX)).ok()?;
    Some((if negative { n.wrapping_neg() } else { n }, &s[digits..]))
}

/// sscanf "%hu%n:%hu%n:%hu%n": up to three colon-separated numbers; the
/// rest starts after the last one read.
fn hms(s: &str) -> (Option<[u16; 3]>, &str) {
    let mut fields = [0u16; 3];
    let mut rest = s;
    let mut parsed = 0;
    for (i, field) in fields.iter_mut().enumerate() {
        let body = if i == 0 { rest } else { match rest.strip_prefix(':') { Some(b) => b, None => break } };
        let Some((n, after)) = hu(body) else { break };
        *field = n;
        rest = after;
        parsed += 1;
    }
    ((parsed > 0).then_some(fields), rest)
}

/// `parse_offset`: [+-]hh[:mm[:ss]], west positive; returned east positive
/// with `compute_offset`'s clamping. A standard offset must start with a
/// sign or digit.
fn offset(s: &str, standard: bool) -> Option<(i64, &str)> {
    if standard && !s.starts_with(|c: char| c == '+' || c == '-' || c.is_ascii_digit()) { return None; }
    let (east, s) = match s.as_bytes().first() {
        Some(b'+') => (false, &s[1..]),
        Some(b'-') => (true, &s[1..]),
        _ => (false, s),
    };
    let (fields, rest) = hms(s);
    let [h, m, sec] = fields?;
    let seconds = i64::from(sec.min(59)) + i64::from(m.min(59)) * 60 + i64::from(h.min(24)) * 3600;
    Some((if east { seconds } else { -seconds }, rest))
}

/// `parse_rule`: `,DATE[/TIME]`; an empty string is the US default rule.
fn rule(s: &str, start: bool) -> Option<(Change, &str)> {
    let s = s.strip_prefix(',').unwrap_or(s);
    let (date, rest) = if let Some(body) = s.strip_prefix('J') {
        let digits = body.bytes().take_while(u8::is_ascii_digit).count();
        let d: u16 = body[..digits].parse().ok()?;
        if d == 0 || d > 365 { return None; }
        (Date::Julian1(d), &body[digits..])
    } else if s.starts_with(|c: char| c.is_ascii_digit()) {
        let digits = s.bytes().take_while(u8::is_ascii_digit).count();
        let d: u16 = s[..digits].parse().ok()?;
        if d > 365 { return None; }
        (Date::Julian0(d), &s[digits..])
    } else if let Some(body) = s.strip_prefix('M') {
        // sscanf "M%hu.%hu.%hu%n".
        let mut parts = [0u16; 3];
        let mut rest = body;
        for (i, part) in parts.iter_mut().enumerate() {
            if i > 0 { rest = rest.strip_prefix('.')?; }
            let (n, after) = hu(rest)?;
            *part = n;
            rest = after;
        }
        let [m, n, d] = parts;
        if !(1..=12).contains(&m) || !(1..=5).contains(&n) || d > 6 { return None; }
        (Date::Month { m, n, d }, rest)
    } else if s.is_empty() {
        (if start { Date::Month { m: 3, n: 2, d: 0 } } else { Date::Month { m: 11, n: 1, d: 0 } }, s)
    } else {
        return None;
    };
    if let Some(time) = rest.strip_prefix('/') {
        if time.is_empty() { return None; }
        let (negative, time) = match time.strip_prefix('-') { Some(t) => (true, t), None => (false, time) };
        let (fields, after) = hms(time);
        let [h, m, sec] = fields.unwrap_or([2, 0, 0]);
        let secs = i64::from(h) * 3600 + i64::from(m) * 60 + i64::from(sec);
        Some((Change { date, secs: if negative { -secs } else { secs } }, after))
    } else if rest.is_empty() || rest.starts_with(',') {
        Some((Change { date, secs: 2 * 3600 }, rest))
    } else {
        None
    }
}

/// The rule a TZ that names a DST zone but no rule follows.
const DEFAULT_RULE: &str = ",M3.2.0,M11.1.0";

impl PosixTz {
    /// `__tzset_parse_tz`: what glibc makes of TZ. A string it cannot read is
    /// unnamed UTC; a standard name without an offset keeps the name.
    pub(crate) fn parse(tz: &str) -> PosixTz {
        let utc = |name: String| PosixTz { standard: Local { name, offset: 0, dst: false }, daylight: None };
        let Some((name, rest)) = tzname(tz) else { return utc(String::new()) };
        let Some((std_offset, rest)) = offset(rest, true) else { return utc(name) };
        let standard = Local { name, offset: std_offset, dst: false };
        if rest.is_empty() { return PosixTz { standard, daylight: None }; }
        let Some((dst_name, rest)) = tzname(rest) else { return PosixTz { standard, daylight: None } };
        let (dst_offset, rest) = offset(rest, false).unwrap_or((std_offset + 3600, rest));
        let daylight = Local { name: dst_name, offset: dst_offset, dst: true };
        // A DST zone named without a rule changes as the United States
        // has since 2007, POSIX's usual default.
        let rest = if rest.is_empty() || rest == "," { DEFAULT_RULE } else { rest };
        // A rule that does not parse leaves glibc's zeroed J0 day 0 at 00:00.
        let zero = || Change { date: Date::Julian0(0), secs: 0 };
        let (start, end) = match rule(rest, true) {
            Some((start, rest)) => (start, rule(rest, false).map_or_else(zero, |(end, _)| end)),
            None => (zero(), zero()),
        };
        PosixTz { standard, daylight: Some((daylight, start, end)) }
    }

    /// `__tz_compute`: the zone in effect at UTC time T.
    pub(crate) fn at(&self, t: i64) -> Local {
        let Some((daylight, start, end)) = &self.daylight else { return self.standard.clone() };
        let (year, _, _) = civil_from_days(t.div_euclid(86_400));
        let t = i128::from(t);
        let begins = change(start, year, self.standard.offset);
        let ends = change(end, year, daylight.offset);
        let dst = if begins > ends { t < ends || t >= begins } else { t >= begins && t < ends };
        if dst { daylight.clone() } else { self.standard.clone() }
    }
}

fn leap(year: i64) -> bool { year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) }

pub(crate) fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = month + if month > 2 { -3 } else { 9 };
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + (153 * mp + 2) / 5 + day - 1 - 719_468
}

/// Gregorian (year, month, day) from Unix days, the inverse of
/// `days_from_civil`. Split off whole 400-year eras starting in March
/// so February 29 is the last day of a year.
pub(crate) fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_in_era = shifted.rem_euclid(146_097);
    let year_in_era = (day_in_era - day_in_era / 1460 + day_in_era / 36524 - day_in_era / 146_096) / 365;
    let ordinal = day_in_era - (365 * year_in_era + year_in_era / 4 - year_in_era / 100);
    let march_month = (5 * ordinal + 2) / 153;
    let day = ordinal - (153 * march_month + 2) / 5 + 1;
    let month = march_month + if march_month < 10 { 3 } else { -9 };
    let year = era * 400 + year_in_era + i64::from(month <= 2);
    (year, month, day)
}

/// `compute_change`: the UTC time of RULE's change in YEAR for a zone whose
/// offset (east positive) is OFFSET. glibc counts from 1970 only.
fn change(rule: &Change, year: i64, offset: i64) -> i128 {
    const MON_YDAY: [[i64; 13]; 2] = [
        [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334, 365],
        [0, 31, 60, 91, 121, 152, 182, 213, 244, 274, 305, 335, 366],
    ];
    let mut days = if year > 1970 { days_from_civil(year, 1, 1) } else { 0 };
    match rule.date {
        Date::Julian1(d) => {
            days += i64::from(d) - 1;
            if d >= 60 && leap(year) { days += 1; }
        }
        Date::Julian0(d) => days += i64::from(d),
        Date::Month { m, n, d } => {
            let table = &MON_YDAY[usize::from(leap(year))];
            let month = usize::from(m);
            days += table[month - 1];
            // Zeller's congruence: the weekday of the month's first day.
            let m1 = (i64::from(m) + 9) % 12 + 1;
            let yy0 = if m <= 2 { year - 1 } else { year };
            let (yy1, yy2) = (yy0 / 100, yy0 % 100);
            let mut dow = ((26 * m1 - 2) / 10 + 1 + yy2 + yy2 / 4 + yy1 / 4 - 2 * yy1) % 7;
            if dow < 0 { dow += 7; }
            let mut day = i64::from(d) - dow;
            if day < 0 { day += 7; }
            for _ in 1..n {
                if day + 7 >= table[month] - table[month - 1] { break; }
                day += 7;
            }
            days += day;
        }
    }
    // A transition later in the final year can be past i64::MAX.
    i128::from(days) * 86_400 - i128::from(offset) + i128::from(rule.secs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_dates_round_trip_at_epoch_and_timestamp_limits() {
        for (seconds, date) in [
            (i64::MIN, (-292_277_022_657, 1, 27)), (-62_167_219_200, (0, 1, 1)),
            (-1, (1969, 12, 31)), (0, (1970, 1, 1)), (951_782_400, (2000, 2, 29)),
            (i64::MAX, (292_277_026_596, 12, 4)),
        ] {
            let days = seconds.div_euclid(86_400);
            let (year, month, day) = civil_from_days(days);
            assert_eq!((year, month, day), date);
            assert_eq!(days_from_civil(year, month, day), days);
        }
        let zone = PosixTz::parse("AAA0BBB,M3.1.0,M12.5.0");
        assert!(!zone.at(i64::MIN).dst);
        assert!(zone.at(i64::MAX).dst);
    }

    #[test]
    fn short_fields_wrap_but_julian_dates_are_range_checked() {
        assert_eq!(hu(" -1:2"), Some((65_535, ":2")));
        assert_eq!(hu("65536"), Some((0, "")));
        assert_eq!(hu("18446744073709551616"), Some((65_535, "")));
        assert!(rule("J65537", true).is_none());
        assert!(rule("65536", true).is_none());
        assert!(rule("M65537.2.0", true).is_some());
    }

    #[test]
    fn us_rule_switches_on_the_second_sunday_of_march() {
        let tz = PosixTz::parse("EST5EDT,M3.2.0,M11.1.0");
        // 2024-03-10 06:59:59 UTC is 01:59:59 EST; a second later is EDT.
        assert_eq!(tz.at(1_710_053_999).name, "EST");
        assert_eq!(tz.at(1_710_054_000), Local { name: "EDT".into(), offset: -4 * 3600, dst: true });
        // 2024-11-03 05:59:59 UTC is 01:59:59 EDT; a second later is EST.
        assert!(tz.at(1_730_613_599).dst);
        assert!(!tz.at(1_730_613_600).dst);
    }

    #[test]
    fn names_and_fallbacks_follow_glibc() {
        assert_eq!(PosixTz::parse("ABC").at(0), Local { name: "ABC".into(), offset: 0, dst: false });
        assert_eq!(PosixTz::parse("No/Such_Zone").at(0).name, "");
        assert_eq!(PosixTz::parse("<X>-1").at(0), Local { name: String::new(), offset: 0, dst: false });
        assert_eq!(PosixTz::parse("<+0330>-3:30").at(0).offset, 3 * 3600 + 1800);
        // Southern hemisphere: DST spans the new year.
        let tz = PosixTz::parse("AEST-10AEDT,M10.1.0,M4.1.0/3");
        assert!(tz.at(1_704_067_200).dst);
        assert!(!tz.at(1_719_792_000).dst);
    }
}
