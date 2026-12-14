//! Civil calendar fields and C-locale strftime formatting.
use super::{Fault, time_value::time_overflow};
use crate::posix_tz::{Local, civil_from_days, days_from_civil};

pub(super) struct Calendar {
    pub(super) year: i64,
    pub(super) month: i64,
    pub(super) day: i64,
    pub(super) hour: i64,
    pub(super) minute: i64,
    pub(super) second: i64,
    pub(super) weekday: i64,
    yearday: i64,
    days: i64,
}

/// GNU's struct tm stores the year minus 1900 in a signed C int.
pub(super) fn check_year(seconds: i64) -> Result<(), Fault> {
    let first = days_from_civil(i64::from(i32::MIN) + 1900, 1, 1) * 86_400;
    let end = days_from_civil(i64::from(i32::MAX) + 1901, 1, 1) * 86_400;
    if (first..end).contains(&seconds) { Ok(()) } else { Err(time_overflow()) }
}

pub(super) fn calendar(seconds: i64, offset: i64) -> Result<Calendar, Fault> {
    let local = seconds.checked_add(offset).ok_or_else(time_overflow)?;
    check_year(local)?;
    let days = local.div_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    Ok(Calendar {
        year, month, day,
        hour: local.rem_euclid(86_400) / 3600,
        minute: local.rem_euclid(3600) / 60,
        second: local.rem_euclid(60),
        weekday: (days + 4).rem_euclid(7),
        yearday: days - days_from_civil(year, 1, 1),
        days,
    })
}

const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const MONTHS: [&str; 12] = [
    "January", "February", "March", "April", "May", "June", "July", "August",
    "September", "October", "November", "December",
];

/// Directive flags, width and colon count after the leading percent.
#[derive(Default)]
struct Field {
    pad: Option<char>,
    upper: bool,
    swap: bool,
    plus: bool,
    width: usize,
    colons: usize,
}

impl Field {
    /// Consume one directive. Preserve an unfinished one literally.
    fn parse(tail: &str) -> Result<Option<(Self, char, &str)>, Fault> {
        let mut field = Self::default();
        let mut chars = tail.chars();
        let mut current = chars.next();
        loop {
            match current {
                Some('-') => field.pad = Some('\0'),
                Some('_') => field.pad = Some(' '),
                Some('0') => field.pad = Some('0'),
                Some('+') => { field.pad = Some('0'); field.plus = true; }
                Some('^') => field.upper = true,
                Some('#') => field.swap = true,
                _ => break,
            }
            current = chars.next();
        }
        while let Some(digit @ '0'..='9') = current {
            field.width = field.width * 10 + (digit as usize - '0' as usize);
            if field.width > 1_000_000 { return Err(time_overflow()); }
            current = chars.next();
        }
        if matches!(current, Some('E' | 'O')) { current = chars.next(); }
        while current == Some(':') {
            field.colons += 1;
            current = chars.next();
        }
        Ok(current.map(|spec| (field, spec, chars.as_str())))
    }

    fn write_number(&self, out: &mut String, spec: char, year: i64, (n, width, pad): (i64, usize, char)) {
        let pad = self.pad.unwrap_or(pad);
        // Keep the century's sign even if division yields zero. A year sign
        // belongs inside the field, before any leading zeroes.
        let negative = n < 0 || (spec == 'C' && year < 0);
        let signed_year = self.plus && pad == '0' && matches!(spec, 'Y' | 'y' | 'G' | 'g' | 'C')
            && (n.unsigned_abs() >= if spec == 'C' { 100 } else { 10000 } || self.width > width);
        let sign = if negative { "-" } else if signed_year { "+" } else { "" };
        let digits = n.unsigned_abs().to_string();
        let width = if self.width == 0 { width } else { self.width };
        let count = width.saturating_sub(sign.len() + digits.len());
        if pad == ' ' { out.extend(std::iter::repeat_n(' ', count)); }
        out.push_str(sign);
        if pad == '0' { out.extend(std::iter::repeat_n('0', count)); }
        out.push_str(&digits);
    }

    fn write_text(&self, out: &mut String, spec: char, mut text: String) {
        if self.upper { text = text.to_uppercase(); }
        if self.swap {
            text = if matches!(spec, 'p' | 'P' | 'Z') { text.to_lowercase() } else { text.to_uppercase() };
        }
        if spec != 'N' && self.pad != Some('\0') {
            out.extend(std::iter::repeat_n(self.pad.unwrap_or(' '), self.width.saturating_sub(text.len())));
        }
        out.push_str(&text);
    }

    fn fraction(&self, nanos: i64) -> String {
        let width = if self.width == 0 { 9 } else { self.width };
        let mut text = format!("{nanos:09}");
        text.truncate(width);
        text.extend(std::iter::repeat_n('0', width.saturating_sub(text.len())));
        text
    }

    fn offset(&self, offset: i64, raw: &str) -> String {
        let n = offset.unsigned_abs();
        let sign = if offset < 0 { '-' } else { '+' };
        let (hours, minutes, seconds) = (n / 3600, n / 60 % 60, n % 60);
        match self.colons {
            0 => format!("{sign}{hours:02}{minutes:02}"),
            3 if n.is_multiple_of(3600) => format!("{sign}{hours:02}"),
            3 if n.is_multiple_of(60) => format!("{sign}{hours:02}:{minutes:02}"),
            1 => format!("{sign}{hours:02}:{minutes:02}"),
            2 | 3 => format!("{sign}{hours:02}:{minutes:02}:{seconds:02}"),
            _ => raw.into(),
        }
    }
}

impl Calendar {
    /// Numeric value, default width and padding, if this is a numeric directive.
    fn numeric(&self, spec: char, seconds: i64) -> Result<Option<(i64, usize, char)>, Fault> {
        Ok(Some(match spec {
            'Y' => (self.year, 4, '0'),
            'y' => (self.year.abs() % 100, 2, '0'),
            'C' => (self.year / 100, 2, '0'),
            'G' | 'g' | 'V' => {
                let thursday = self.days + 3 - (self.weekday + 6) % 7;
                let year = calendar(thursday * 86_400, 0)?.year;
                match spec {
                    'G' => (year, 4, '0'),
                    'g' => (year.abs() % 100, 2, '0'),
                    _ => ((thursday - days_from_civil(year, 1, 1)) / 7 + 1, 2, '0'),
                }
            }
            'm' => (self.month, 2, '0'),
            'd' => (self.day, 2, '0'),
            'e' => (self.day, 2, ' '),
            'H' => (self.hour, 2, '0'),
            'k' => (self.hour, 2, ' '),
            'I' => ((self.hour + 11) % 12 + 1, 2, '0'),
            'l' => ((self.hour + 11) % 12 + 1, 2, ' '),
            'M' => (self.minute, 2, '0'),
            'S' => (self.second, 2, '0'),
            'j' => (self.yearday + 1, 3, '0'),
            'w' => (self.weekday, 1, '0'),
            'u' => ((self.weekday + 6) % 7 + 1, 1, '0'),
            'q' => ((self.month + 2) / 3, 1, '0'),
            's' => (seconds, 1, '0'),
            'U' => ((self.yearday + 7 - self.weekday) / 7, 2, '0'),
            'W' => ((self.yearday + 7 - (self.weekday + 6) % 7) / 7, 2, '0'),
            _ => return Ok(None),
        }))
    }

    fn name(&self, spec: char) -> Result<String, Fault> {
        let name = match spec {
            'a' | 'A' => DAYS[usize::try_from(self.weekday).map_err(|_| time_overflow())?],
            _ => MONTHS[usize::try_from(self.month - 1).map_err(|_| time_overflow())?],
        };
        Ok(if matches!(spec, 'A' | 'B') { name } else { &name[..3] }.into())
    }
}

fn composite(spec: char) -> Option<&'static str> {
    Some(match spec {
        'c' => "%a %b %e %T %Y",
        'x' | 'D' => "%m/%d/%y",
        'X' | 'T' => "%H:%M:%S",
        'r' => "%I:%M:%S %p",
        'F' => "%+4Y-%m-%d",
        'R' => "%H:%M",
        _ => return None,
    })
}

pub(super) fn format_calendar(
    mut format: &str, date: &Calendar, zone: &Local, seconds: i64, nanos: i64,
) -> Result<String, Fault> {
    let mut out = String::with_capacity(format.len());
    while let Some((literal, tail)) = format.split_once('%') {
        out.push_str(literal);
        let directive = &format[literal.len()..];
        let Some((field, spec, rest)) = Field::parse(tail)? else {
            out.push_str(directive);
            return Ok(out);
        };
        let raw = &directive[..directive.len() - rest.len()];
        format = rest;
        if let Some(number) = date.numeric(spec, seconds)? {
            field.write_number(&mut out, spec, date.year, number);
            continue;
        }
        let text = match spec {
            '%' => "%".into(),
            'n' => "\n".into(),
            't' => "\t".into(),
            'a' | 'A' | 'b' | 'B' | 'h' => date.name(spec)?,
            'p' => if date.hour < 12 { "AM" } else { "PM" }.into(),
            'P' => if date.hour < 12 { "am" } else { "pm" }.into(),
            'Z' => zone.name.clone(),
            'z' => field.offset(zone.offset, raw),
            'N' => field.fraction(nanos),
            _ => match composite(spec) {
                Some(nested) => format_calendar(nested, date, zone, seconds, nanos)?,
                None => raw.into(),
            },
        };
        field.write_text(&mut out, spec, text);
    }
    out.push_str(format);
    Ok(out)
}

#[test]
fn round_trip_year_week_zone_and_unknown_directives() {
    let seconds = 1_609_459_200;
    let zone = Local { offset: 5407, name: "Sub".into(), dst: false };
    let format = "%F %G-%V %^a %z %:z %::z %:::z %::::z %3N %11N %#Z %_5Q %03";
    let result = calendar(seconds, zone.offset)
        .and_then(|date| format_calendar(format, &date, &zone, seconds, 123_456_789));
    assert_eq!(result.as_deref().ok(), Some(
        "2021-01-01 2020-53 FRI +0130 +01:30 +01:30:07 +01:30:07 %::::z 123 12345678900 sub  %_5Q %03"
    ));
}
