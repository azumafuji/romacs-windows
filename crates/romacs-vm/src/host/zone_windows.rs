//! Time zones on Windows (`prims/time.rs`, `ZoneRule::Windows`): a zone's
//! offsets read once into a table (`ZoneTable`), so that a time is looked up
//! there, never asked of Windows at each call; nothing here sets the
//! process's zone or environment.
//!
//! The past is ICU's (`icu.dll`, part of Windows since 10 version 1903,
//! loaded from the system folder alone): Windows's own table is wrong for
//! many old years. From the year ICU's zone data was made, the system's own
//! zone follows Windows's yearly rules, which Windows Update keeps current and
//! ICU's copy does not; so does a zone named by `TZ` or Lisp (`Africa/Cairo`)
//! that is the one ICU gives a zone of Windows's own (`Egypt Standard Time`).
//! Any other name (`America/Winnipeg`, which shares Windows's `Central
//! Standard Time` with Chicago) is ICU's alone. A system zone that cannot be
//! read is an error, never UTC.
//!
//! Short names (`%Z`) are ICU's English ones, where it has letters for the
//! zone (`EST`, `CET`); else numeric (`+08`), as newer zone files are.
//!
//! The unsafe code is the calls into ICU and Windows's two zone queries: no
//! crate in `Cargo.lock` reads Windows's zones or ICU's calendar.
use libloading::os::windows::{LOAD_LIBRARY_SEARCH_SYSTEM32, Library};
use std::collections::BTreeMap;
use std::ffi::{CStr, c_char, c_void};
use std::io;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, SYSTEMTIME};
use windows_sys::Win32::System::Time::{
    DYNAMIC_TIME_ZONE_INFORMATION, EnumDynamicTimeZoneInformation, GetDynamicTimeZoneInformation, GetTimeZoneInformationForYear, TIME_ZONE_ID_INVALID,
    TIME_ZONE_INFORMATION,
};

/// What a zone says at one time: seconds east of UTC, its short name, and
/// whether it is daylight saving time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ZoneAt {
    pub offset: i64,
    pub name: String,
    pub dst: bool,
}

/// A zone for all time: `first` before its first change, its `changes` (the
/// second each takes effect, ICU's and then Windows's) up to `until`, then
/// Windows's last yearly rule, repeating (`years`), if any.
#[derive(Debug)]
pub struct ZoneTable {
    first: ZoneAt,
    changes: Vec<(i64, ZoneAt)>,
    until: i64,
    years: Option<Years>,
}

/// Windows's rules for a zone, year by year from `first`; before it the
/// first year's, after the last the last's, as Windows does. Asked only past
/// the table's changes (`windows_changes`), where its last rule repeats.
#[derive(Debug)]
struct Years {
    first: i64,
    rules: Vec<YearRule>,
    names: Names,
}

/// One year's rule: standard time's offset, and daylight time's with the
/// local times it begins (in standard time) and ends (in daylight time).
#[derive(Clone, Copy, Debug)]
struct YearRule {
    standard: i64,
    daylight: Option<(i64, Change, Change)>,
}

/// A change of a year: on a date (`year` not 0), or on the `week`th
/// `weekday` of `month` (5: the last), at `seconds` into the day.
#[derive(Clone, Copy, Debug)]
struct Change {
    year: u16,
    month: u16,
    weekday: u16,
    week: u16,
    seconds: i64,
}

/// ICU's short names for the zone's standard and daylight time, each with
/// the offset it was given at.
#[derive(Debug, Default)]
struct Names {
    standard: Option<(i64, String)>,
    daylight: Option<(i64, String)>,
}

impl ZoneTable {
    /// What the zone says at T, seconds since the epoch.
    // HOST(pure): reads a table in memory
    #[must_use]
    pub fn at(&self, t: i64) -> ZoneAt {
        if let Some(years) = self.years.as_ref().filter(|_| t >= self.until) {
            return years.at(t);
        }
        // A named zone's table ends at the horizon; its last rule repeats.
        let t = if self.years.is_none() { far(t) } else { t };
        match self.changes.partition_point(|(at, _)| *at <= t) {
            0 => self.first.clone(),
            i => self.changes[i - 1].1.clone(),
        }
    }

    fn fixed(at: ZoneAt) -> ZoneTable {
        ZoneTable { first: at, changes: Vec::new(), until: i64::MAX, years: None }
    }
}

impl Years {
    fn rule(&self, year: i64) -> YearRule {
        let last = self.rules.len() - 1;
        self.rules[usize::try_from(year - self.first).map_or(0, |i| i.min(last))]
    }

    /// What Windows's rules say at T: the year is that of local standard time.
    fn at(&self, t: i64) -> ZoneAt {
        let guess = self.rule(year_of(t));
        let year = year_of(t.saturating_add(guess.standard));
        let rule = self.rule(year);
        let (offset, dst) = match rule.daylight {
            None => (rule.standard, false),
            Some((daylight, begins, ends)) => {
                let t = i128::from(t);
                let start = local_seconds(begins, year) - i128::from(rule.standard);
                let end = local_seconds(ends, year) - i128::from(daylight);
                let inside = if start < end { start <= t && t < end } else { !(end <= t && t < start) };
                if inside { (daylight, true) } else { (rule.standard, false) }
            }
        };
        ZoneAt { offset, name: self.names.name(offset, dst), dst }
    }
}

/// The offset a year of RULE begins in: daylight time's where it begins
/// with the year (south of the equator, or marked from January 1). Equal
/// dates, as Windows reads them: daylight time but for the hour between.
fn start_offset(rule: &YearRule, year: i64) -> i64 {
    match rule.daylight {
        Some((daylight, begins, ends)) if local_seconds(begins, year) <= jan1(year) || local_seconds(begins, year) >= local_seconds(ends, year) => daylight,
        _ => rule.standard,
    }
}

/// January 1 of YEAR, 00:00, in local seconds.
fn jan1(year: i64) -> i128 {
    i128::from(days_from_civil(year, 1, 1)) * 86_400
}

/// The changes of RULE in YEAR, in UTC, its first the year's beginning:
/// (second, offset, daylight). PREVIOUS and NEXT are the years' around it.
/// Windows bounds a rule by the year to change only the year's offset
/// ("December 31 23:59:59.999", "January 1 00:00"): "daylight" time so
/// bounded that is the neighbouring year's standard offset is standard time.
fn year_changes(rule: &YearRule, year: i64, previous: Option<&YearRule>, next: Option<&YearRule>) -> Vec<(i128, i64, bool)> {
    let standard = rule.standard;
    let Some((daylight, begins, ends)) = rule.daylight else { return vec![(jan1(year) - i128::from(standard), standard, false)] };
    let (local_begins, local_ends) = (local_seconds(begins, year), local_seconds(ends, year));
    let marked_end = local_ends >= jan1(year + 1) && next.is_some_and(|next| next.standard == daylight);
    let marked_start = local_begins <= jan1(year) && previous.is_some_and(|previous| previous.standard == daylight);
    let dst = !(marked_end || marked_start);
    let (start, end) = (local_begins - i128::from(standard), local_ends - i128::from(daylight));
    let first = start_offset(rule, year);
    let mut changes = vec![(jan1(year) - i128::from(first), first, first == daylight && dst), (start, daylight, dst), (end, standard, false)];
    changes.sort_by_key(|(at, _, _)| *at);
    changes
}

/// RULES, Windows's for the years from FIRST, as changes in UTC: each
/// year's from when it begins (`start_offset`) to when the next begins, a
/// change that changes nothing dropped. BEFORE is the rule of the year
/// before FIRST, which judges its mark of January 1. Its end: when the year
/// after the last begins.
fn windows_changes(rules: &[YearRule], first: i64, before: Option<&YearRule>, names: &Names) -> (Vec<(i64, ZoneAt)>, i64) {
    let clamp = |at: i128| i64::try_from(at).unwrap_or(if at < 0 { i64::MIN } else { i64::MAX });
    let rule = |year: i64| &rules[usize::try_from(year - first).map_or(0, |i| i.min(rules.len() - 1))];
    let begins = |year: i64| jan1(year) - i128::from(start_offset(rule(year), year));
    let end = first + i64::try_from(rules.len()).unwrap_or(i64::MAX);
    let mut out: Vec<(i64, ZoneAt)> = Vec::new();
    for (year, this) in (first..).zip(rules) {
        let (previous, next) = (if year > first { Some(rule(year - 1)) } else { before }, (year + 1 < end).then(|| rule(year + 1)));
        for (at, offset, dst) in year_changes(this, year, previous, next) {
            let at = at.max(begins(year));
            if at >= begins(year + 1) { continue; }
            // Two at one second: the later rule's.
            if out.last().is_some_and(|(last, _)| *last == clamp(at)) { out.pop(); }
            if out.last().is_some_and(|(_, last)| last.offset == offset && last.dst == dst) { continue; }
            out.push((clamp(at), ZoneAt { offset, name: names.name(offset, dst), dst }));
        }
    }
    (out, clamp(begins(end)))
}

impl Names {
    /// ICU's name for that state, where it was given at OFFSET; else numeric.
    fn name(&self, offset: i64, dst: bool) -> String {
        match if dst { &self.daylight } else { &self.standard } {
            Some((at, name)) if *at == offset => name.clone(),
            _ => numeric(offset),
        }
    }
}

/// The name of a fixed OFFSET, as `prims/time.rs` names one: `+08`, `+0530`.
fn numeric(offset: i64) -> String {
    let n = offset.unsigned_abs();
    let sign = if offset < 0 { '-' } else { '+' };
    if offset == 0 { "GMT".into() }
    else if n.is_multiple_of(3600) { format!("{sign}{:02}", n / 3600) }
    else if n.is_multiple_of(60) { format!("{sign}{:02}{:02}", n / 3600, n / 60 % 60) }
    else { format!("{sign}{:02}{:02}{:02}", n / 3600, n / 60 % 60, n % 60) }
}

/// Days from 1970-01-01 to YEAR-MONTH-DAY (proleptic Gregorian).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The year of the day T, seconds since the epoch, falls in.
fn year_of(t: i64) -> i64 {
    let z = t.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let month_index = (5 * doy + 2) / 153;
    yoe + era * 400 + i64::from(month_index >= 10)
}

/// The local seconds since the epoch at which CHANGE happens in YEAR.
fn local_seconds(change: Change, year: i64) -> i128 {
    let month = i64::from(change.month);
    let day = if change.year != 0 {
        days_from_civil(year, month, i64::from(change.week))
    } else {
        let first = days_from_civil(year, month, 1);
        let next = if month == 12 { days_from_civil(year + 1, 1, 1) } else { days_from_civil(year, month + 1, 1) };
        // 1970-01-01 was a Thursday (4).
        let mut day = first + (i64::from(change.weekday) - (first + 4).rem_euclid(7)).rem_euclid(7) + 7 * (i64::from(change.week) - 1);
        while day >= next { day -= 7; }
        day
    };
    i128::from(day) * 86_400 + i128::from(change.seconds)
}

fn change(time: &SYSTEMTIME) -> Change {
    let seconds = i64::from(time.wHour) * 3600 + i64::from(time.wMinute) * 60 + i64::from(time.wSecond);
    // 23:59:59.999 is Windows's midnight: rounded to the second.
    let seconds = seconds + i64::from(time.wMilliseconds >= 500);
    // A date's day is kept in `week`.
    Change { year: time.wYear, month: time.wMonth, weekday: time.wDayOfWeek, week: time.wDay, seconds }
}

fn rule_of(info: &TIME_ZONE_INFORMATION) -> YearRule {
    let standard = -i64::from(info.Bias + info.StandardBias) * 60;
    let shifts = info.StandardDate.wMonth != 0 && info.DaylightDate.wMonth != 0;
    let daylight = shifts.then(|| (-i64::from(info.Bias + info.DaylightBias) * 60, change(&info.DaylightDate), change(&info.StandardDate)));
    YearRule { standard, daylight }
}

// Windows's own zone.

/// The system's zone setting, as Windows has it now.
fn dynamic() -> io::Result<DYNAMIC_TIME_ZONE_INFORMATION> {
    let mut info = DYNAMIC_TIME_ZONE_INFORMATION::default();
    // UNSAFE(no crate reads Windows's zone setting: GetDynamicTimeZoneInformation is a system call)
    // SAFETY: INFO is a live local the call fills; it reads nothing else.
    let id = unsafe { GetDynamicTimeZoneInformation(&raw mut info) };
    if id == TIME_ZONE_ID_INVALID { return Err(io::Error::last_os_error()); }
    Ok(info)
}

/// ZONE's rule for YEAR, as Windows gives it. Windows answers for every
/// year of a zone in its registry (shown: 1600 to 30828), and "not found"
/// where its registry holds no rules for the key: a zone set by hand, a key
/// Windows no longer has (or, in a damaged registry, a key without them).
/// Such a zone has no years: its one rule is its own for all of them, as in
/// Windows's own conversions.
///
/// # Errors
/// Any other failure: never another year's rule in its place.
fn for_year(zone: &DYNAMIC_TIME_ZONE_INFORMATION, year: u16) -> io::Result<YearRule> {
    let mut info = TIME_ZONE_INFORMATION::default();
    // UNSAFE(no crate reads Windows's yearly zone rules: GetTimeZoneInformationForYear is a system call)
    // SAFETY: ZONE is only read; INFO is a live local the call fills.
    if unsafe { GetTimeZoneInformationForYear(year, zone, &raw mut info) } != 0 { return Ok(rule_of(&info)); }
    let error = io::Error::last_os_error();
    if error.raw_os_error() != Some(ERROR_FILE_NOT_FOUND as i32) { return Err(error); }
    Ok(rule_of(&TIME_ZONE_INFORMATION {
        Bias: zone.Bias, StandardName: zone.StandardName, StandardDate: zone.StandardDate, StandardBias: zone.StandardBias,
        DaylightName: zone.DaylightName, DaylightDate: zone.DaylightDate, DaylightBias: zone.DaylightBias,
    }))
}

/// The system's zone setting as a key for a cache of its table
/// (`Vm::zone_cache`): every field of it, each read as what it says (names
/// to their NUL), so that any change of the setting, a zone set by hand
/// included, changes the key. A change of Windows's yearly rules for the
/// same setting (a Windows Update) does not: it is seen after a restart.
///
/// # Errors
/// Windows's, when it tells no zone.
// HOST(pure): a system query
pub fn system_zone_identity() -> io::Result<(i64, i64, u64)> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let zone = dynamic()?;
    let text = |units: &[u16]| units[..units.iter().position(|&c| c == 0).unwrap_or(units.len())].to_vec();
    let mut hash = DefaultHasher::new();
    (text(&zone.TimeZoneKeyName), text(&zone.StandardName), text(&zone.DaylightName), zone.StandardBias, zone.DaylightBias).hash(&mut hash);
    for date in [&zone.StandardDate, &zone.DaylightDate] {
        (date.wYear, date.wMonth, date.wDayOfWeek, date.wDay, date.wHour, date.wMinute, date.wSecond, date.wMilliseconds).hash(&mut hash);
    }
    Ok((i64::from(zone.Bias), i64::from(zone.DynamicDaylightTimeDisabled), hash.finish()))
}

/// The system's zone: ICU's past for the IANA zone ICU gives Windows's, up
/// to the year of ICU's data; Windows's own rules from then on. Without ICU
/// or its name for the zone, Windows's rules from 1900, the old ones
/// perhaps wrong; before 1900, the state 1900 begins in. With daylight
/// saving time turned off, standard time all year, as Windows then shows.
/// Kept while the setting stays the same.
///
/// # Errors
/// Windows's, when it tells no zone; ICU's, when its table cannot be read.
// HOST(pure): a system query; the table is kept for this process
pub fn system_zone() -> io::Result<Arc<ZoneTable>> {
    type ZoneIdentity = (i64, i64, u64);
    static KEPT: Mutex<Option<(ZoneIdentity, Arc<ZoneTable>)>> = Mutex::new(None);
    let identity = system_zone_identity()?;
    let mut kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, table)) = kept.as_ref().filter(|(at, _)| *at == identity) { return Ok(table.clone()); }
    let table = Arc::new(read_system_zone()?);
    *kept = Some((identity, table.clone()));
    Ok(table)
}

fn read_system_zone() -> io::Result<ZoneTable> {
    let zone = dynamic()?;
    let icu = icu();
    let iana = icu.and_then(|icu| icu.for_windows(key(&zone)));
    combined(icu.zip(iana.as_deref()), &zone)
}

/// ZONE's key, its name among Windows's zones.
fn key(zone: &DYNAMIC_TIME_ZONE_INFORMATION) -> &[u16] {
    &zone.TimeZoneKeyName[..zone.TimeZoneKeyName.iter().position(|&c| c == 0).unwrap_or(128)]
}

/// Windows's ZONE, with ICU's past of the database's zone NAMED, where
/// there is one, before the year of ICU's data; Windows's rules after, or
/// for all years. With daylight saving time turned off, standard time all
/// year, as Windows then shows.
fn combined(named: Option<(&Icu, &str)>, zone: &DYNAMIC_TIME_ZONE_INFORMATION) -> io::Result<ZoneTable> {
    let since = named.and_then(|(icu, _)| icu.data_year());
    let names = match (named, since) { (Some((icu, iana)), Some(year)) => icu.names(iana, year), _ => Names::default() };
    if zone.DynamicDaylightTimeDisabled {
        // Windows's standard offset now, as Windows shows every time then.
        let standard = -i64::from(zone.Bias + zone.StandardBias) * 60;
        return Ok(ZoneTable::fixed(ZoneAt { offset: standard, name: names.name(standard, false), dst: false }));
    }
    // Without ICU's past, Windows's rules from 1900: Windows gives its first rule for years before its own first.
    let start = since.unwrap_or(1900);
    let year = |year: i64| for_year(zone, u16::try_from(year).unwrap_or(2099));
    let rules: Vec<YearRule> = (start..=2099).map(year).collect::<io::Result<_>>()?;
    let (windows, until) = windows_changes(&rules, start, Some(&year(start - 1)?), &names);
    let begins = windows.first().map_or(i64::MAX, |(at, _)| *at);
    let (first, mut changes) = match (named, since) {
        // ICU's past up to when the data year begins by Windows's rule.
        (Some((icu, iana)), Some(_)) => icu.table(iana, begins)?,
        _ => (windows.first().map_or_else(|| ZoneAt { offset: 0, name: numeric(0), dst: false }, |(_, at)| at.clone()), Vec::new()),
    };
    for (at, now) in windows {
        if changes.last().map_or(&first, |(_, last)| last) != &now { changes.push((at, now)); }
    }
    let last = rules.last().copied();
    Ok(ZoneTable { first, changes, until, years: last.map(|last| Years { first: 2100, rules: vec![last], names }) })
}

/// The zone of Windows's own whose database name ICU gives as ID: none for
/// a zone that shares Windows's zone with another (`America/Winnipeg`).
fn windows_zone_of(icu: &Icu, id: &str) -> Option<DYNAMIC_TIME_ZONE_INFORMATION> {
    let key = icu.windows_id(id)?;
    if icu.for_windows(&key).as_deref() != Some(id) { return None; }
    (0..1024).map_while(|index| {
        let mut zone = DYNAMIC_TIME_ZONE_INFORMATION::default();
        // UNSAFE(no crate lists Windows's zones: EnumDynamicTimeZoneInformation is a system call)
        // SAFETY: ZONE is a live local the call fills.
        (unsafe { EnumDynamicTimeZoneInformation(index, &raw mut zone) } == 0).then_some(zone)
    }).find(|zone| self::key(zone) == key.as_slice())
}

/// The zone NAME names, if ICU knows it as one of the time zone database's
/// (`Europe/Paris`, `UTC`, `EST5EDT`); None for any other name, which the
/// caller reads as a POSIX rule, as Linux does a name it has no file for.
/// Kept for this process, as ICU's data does not change while it runs, by
/// the zone's own database name, so that its aliases share one table.
///
/// # Errors
/// ICU's, when its table cannot be read; and `Unsupported` for a name of
/// the database's form (`Area/City`) when Windows has no ICU, rather than
/// read it as a rule, which would give UTC.
// HOST(pure): a system library's query; the table is kept for this process
pub fn named_zone(name: &str) -> io::Result<Option<Arc<ZoneTable>>> {
    static KEPT: Mutex<BTreeMap<String, Arc<ZoneTable>>> = Mutex::new(BTreeMap::new());
    let Some(icu) = icu() else {
        let area = name.split_once('/').is_some_and(|(area, _)| !area.is_empty() && area.bytes().all(|b| b.is_ascii_alphabetic()));
        return if area { Err(io::Error::new(io::ErrorKind::Unsupported, "Windows's ICU (icu.dll) is not here to read time zone names")) } else { Ok(None) };
    };
    let Some(id) = icu.canonical(name) else { return Ok(None) };
    if let Some(table) = KEPT.lock().unwrap_or_else(PoisonError::into_inner).get(&id) { return Ok(Some(table.clone())); }
    // Not held while it is made: two asking at once may both make it, and the last kept is as good as the first.
    let table = Arc::new(match windows_zone_of(icu, &id) {
        Some(zone) => combined(Some((icu, &id)), &zone)?,
        None => {
            // Past this, the zone's last rule repeats: 400 years of it (`at`) hold every pattern of the Gregorian calendar.
            let (first, changes) = icu.table(&id, HORIZON)?;
            ZoneTable { first, changes, until: i64::MAX, years: None }
        }
    });
    KEPT.lock().unwrap_or_else(PoisonError::into_inner).insert(id, table.clone());
    Ok(Some(table))
}

/// 2500-01-01: how far ICU is asked; later times are read 400 years back.
const HORIZON: i64 = 16_725_225_600;
/// 400 Gregorian years, in seconds: their days are whole weeks.
const CYCLE: i64 = 146_097 * 86_400;

// ICU.

type Status = i32;
type Handle = *mut c_void;

/// ICU's functions this module calls, from `icu.dll`, which they keep loaded.
struct Icu {
    open: unsafe extern "C" fn(*const u16, i32, *const c_char, i32, *mut Status) -> Handle,
    close: unsafe extern "C" fn(Handle),
    set_millis: unsafe extern "C" fn(Handle, f64, *mut Status),
    get: unsafe extern "C" fn(Handle, i32, *mut Status) -> i32,
    transition: unsafe extern "C" fn(Handle, i32, *mut f64, *mut Status) -> i8,
    version: unsafe extern "C" fn(*mut Status) -> *const c_char,
    canonical: unsafe extern "C" fn(*const u16, i32, *mut u16, i32, *mut i8, *mut Status) -> i32,
    windows_id: unsafe extern "C" fn(*const u16, i32, *mut u16, i32, *mut Status) -> i32,
    for_windows: unsafe extern "C" fn(*const u16, i32, *const c_char, *mut u16, i32, *mut Status) -> i32,
    format_open: unsafe extern "C" fn(i32, i32, *const c_char, *const u16, i32, *const u16, i32, *mut Status) -> Handle,
    format: unsafe extern "C" fn(Handle, f64, *mut u16, i32, *mut c_void, *mut Status) -> i32,
    format_close: unsafe extern "C" fn(Handle),
    _library: Library,
}

/// ICU, loaded once; None where Windows has none (before 10 version 1903),
/// or it lacks a function: then names are refused, and the system's zone is
/// Windows's table alone.
fn icu() -> Option<&'static Icu> {
    static ICU: OnceLock<Option<Icu>> = OnceLock::new();
    ICU.get_or_init(|| load().ok()).as_ref()
}

fn load() -> Result<Icu, libloading::Error> {
    /// SYMBOL of LIBRARY as a T.
    ///
    /// # Safety
    /// T must be the symbol's type, as ICU's C headers declare it.
    // UNSAFE(libloading's get: a symbol's type is the caller's to state)
    unsafe fn symbol<T: Copy>(library: &Library, symbol: &[u8]) -> Result<T, libloading::Error> {
        // UNSAFE(libloading's get: a symbol's type is the caller's to state)
        // SAFETY: the caller states T.
        Ok(*unsafe { library.get::<T>(symbol)? })
    }
    // UNSAFE(loading a library runs its start code: libloading's call; Windows's own icu.dll, from the system folder alone)
    // SAFETY: the system folder only, never the current folder or PATH, where anyone may put an icu.dll. Each
    // function's type is its prototype in ICU's ucal.h, udat.h and ucal.h's zone calls; the library is kept with them.
    unsafe {
        let library = Library::load_with_flags("icu.dll", LOAD_LIBRARY_SEARCH_SYSTEM32)?;
        let open = symbol(&library, b"ucal_open\0")?;
        let close = symbol(&library, b"ucal_close\0")?;
        let set_millis = symbol(&library, b"ucal_setMillis\0")?;
        let get = symbol(&library, b"ucal_get\0")?;
        let transition = symbol(&library, b"ucal_getTimeZoneTransitionDate\0")?;
        let version = symbol(&library, b"ucal_getTZDataVersion\0")?;
        let canonical = symbol(&library, b"ucal_getCanonicalTimeZoneID\0")?;
        let windows_id = symbol(&library, b"ucal_getWindowsTimeZoneID\0")?;
        let for_windows = symbol(&library, b"ucal_getTimeZoneIDForWindowsID\0")?;
        let format_open = symbol(&library, b"udat_open\0")?;
        let format = symbol(&library, b"udat_format\0")?;
        let format_close = symbol(&library, b"udat_close\0")?;
        Ok(Icu { open, close, set_millis, get, transition, version, canonical, windows_id, for_windows, format_open, format, format_close, _library: library })
    }
}

/// The English locales whose short names are asked, in turn, for a zone.
const NAMED_IN: [&CStr; 5] = [c"en_US", c"en_GB", c"en_AU", c"en_IN", c"en_NZ"];
const GREGORIAN: i32 = 1;
const ZONE_OFFSET: i32 = 15;
const DST_OFFSET: i32 = 16;
const NEXT: i32 = 0;
const PATTERN: i32 = -2;
/// 1700-01-01: where ICU's changes are read from; before, the first offset.
const START: f64 = -8_520_336_000_000.0;

/// A zone of ICU's, open: its calendar and its short-name formats.
struct Opened<'a> {
    icu: &'a Icu,
    calendar: Handle,
    formats: Vec<Handle>,
}

impl Drop for Opened<'_> {
    // HOST(pure): frees ICU's objects in this process: no host access
    fn drop(&mut self) {
        // UNSAFE(ICU's objects are freed by its own calls)
        // SAFETY: each handle came from ICU's open, is owned here alone, and is closed once.
        unsafe {
            for &format in &self.formats { (self.icu.format_close)(format); }
            (self.icu.close)(self.calendar);
        }
    }
}

impl Icu {
    /// The year ICU's zone data was made (`2022g`: 2022).
    fn data_year(&self) -> Option<i64> {
        let mut status = 0;
        // UNSAFE(ICU's version call)
        // SAFETY: STATUS is a live local; a pointer returned is a static NUL-terminated string of ICU's.
        let version = unsafe {
            let text = (self.version)(&raw mut status);
            if status > 0 || text.is_null() { return None; }
            CStr::from_ptr(text).to_bytes().to_vec()
        };
        std::str::from_utf8(version.get(..4)?).ok()?.parse().ok()
    }

    /// NAME's own name in the time zone database (`US/Eastern`:
    /// `America/New_York`), if it is one of the database's that ICU knows.
    fn canonical(&self, name: &str) -> Option<String> {
        let wide: Vec<u16> = name.encode_utf16().collect();
        let (mut out, mut system, mut status) = ([0_u16; 128], 0_i8, 0);
        let length = i32::try_from(wide.len()).ok()?;
        // UNSAFE(ICU's canonical-name call)
        // SAFETY: WIDE is LENGTH units; OUT holds 128; SYSTEM and STATUS are live locals.
        let n = unsafe { (self.canonical)(wide.as_ptr(), length, out.as_mut_ptr(), 128, &raw mut system, &raw mut status) };
        let n = usize::try_from(n).ok().filter(|&n| status <= 0 && system != 0 && n > 0 && n <= 128)?;
        Some(String::from_utf16_lossy(&out[..n]))
    }

    /// The key of the zone of Windows's ICU gives the database's zone ID.
    fn windows_id(&self, id: &str) -> Option<Vec<u16>> {
        let wide: Vec<u16> = id.encode_utf16().collect();
        let (mut out, mut status) = ([0_u16; 128], 0);
        let length = i32::try_from(wide.len()).ok()?;
        // UNSAFE(ICU's call from the database's zone names to Windows's)
        // SAFETY: WIDE is LENGTH units; OUT holds 128; STATUS is a live local.
        let n = unsafe { (self.windows_id)(wide.as_ptr(), length, out.as_mut_ptr(), 128, &raw mut status) };
        let n = usize::try_from(n).ok().filter(|&n| status <= 0 && n > 0 && n <= 128)?;
        Some(out[..n].to_vec())
    }

    /// The time zone database's name ICU gives Windows's zone KEY (UTF-16).
    fn for_windows(&self, key: &[u16]) -> Option<String> {
        let (mut out, mut status) = ([0_u16; 128], 0);
        let length = i32::try_from(key.len()).ok()?;
        // UNSAFE(ICU's call from Windows's zone names to the database's)
        // SAFETY: KEY is LENGTH units; the region is a NUL-terminated string; OUT holds 128; STATUS is a live local.
        let n = unsafe { (self.for_windows)(key.as_ptr(), length, c"001".as_ptr(), out.as_mut_ptr(), 128, &raw mut status) };
        let n = usize::try_from(n).ok().filter(|&n| status <= 0 && n > 0 && n <= 128)?;
        Some(String::from_utf16_lossy(&out[..n]))
    }

    /// NAME's calendar and formats, opened.
    fn opened(&self, name: &str) -> io::Result<Opened<'_>> {
        let zone: Vec<u16> = name.encode_utf16().collect();
        let pattern: Vec<u16> = "zzz".encode_utf16().collect();
        let length = i32::try_from(zone.len()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
        let mut opened = Opened { icu: self, calendar: std::ptr::null_mut(), formats: Vec::new() };
        let mut status = 0;
        // UNSAFE(ICU's calendar and format calls)
        // SAFETY: ZONE is LENGTH units and PATTERN 3; locales are NUL-terminated; what is opened is closed by OPENED.
        unsafe {
            opened.calendar = (self.open)(zone.as_ptr(), length, c"en_US".as_ptr(), GREGORIAN, &raw mut status);
            // A format that fails costs a short name, never the zone: each has its own status.
            for locale in NAMED_IN {
                let mut own = 0;
                let format = (self.format_open)(PATTERN, PATTERN, locale.as_ptr(), zone.as_ptr(), length, pattern.as_ptr(), 3, &raw mut own);
                if own > 0 { if !format.is_null() { (self.format_close)(format); } } else if !format.is_null() { opened.formats.push(format); }
            }
        }
        if status > 0 || opened.calendar.is_null() { return Err(icu_error(status)); }
        Ok(opened)
    }

    /// NAME's offsets: its first, and its changes up to UNTIL (seconds).
    fn table(&self, name: &str, until: i64) -> io::Result<(ZoneAt, Vec<(i64, ZoneAt)>)> {
        let opened = self.opened(name)?;
        let first = opened.at(START)?;
        let mut changes: Vec<(i64, ZoneAt)> = Vec::new();
        let mut t = START;
        while let Some(next) = opened.next(t)? {
            #[expect(clippy::cast_possible_truncation, reason = "ICU's times are whole milliseconds, well inside i64")]
            let second = (next / 1000.0).floor() as i64;
            if second >= until { break; }
            let at = opened.at(next)?;
            // A change of rule that changes nothing seen is not kept.
            if changes.last().map_or(&first, |(_, last)| last) != &at { changes.push((second, at)); }
            t = next;
        }
        Ok((first, changes))
    }

    /// The names ICU gives NAME's standard and daylight time in YEAR.
    fn names(&self, name: &str, year: i64) -> Names {
        let mut names = Names::default();
        let Ok(opened) = self.opened(name) else { return names };
        for month in [1, 7] {
            #[expect(clippy::cast_precision_loss, reason = "a day's milliseconds, exact in f64")]
            let ms = ((days_from_civil(year, month, 15) * 86_400 + 43_200) * 1000) as f64;
            if let Ok(at) = opened.at(ms) {
                *(if at.dst { &mut names.daylight } else { &mut names.standard }) = Some((at.offset, at.name));
            }
        }
        names
    }
}

impl Opened<'_> {
    /// What the zone says at MS, milliseconds since the epoch.
    fn at(&self, ms: f64) -> io::Result<ZoneAt> {
        let mut status = 0;
        // UNSAFE(ICU's calendar calls)
        // SAFETY: the calendar is open while SELF lives; STATUS is a live local.
        let (zone, dst) = unsafe {
            (self.icu.set_millis)(self.calendar, ms, &raw mut status);
            ((self.icu.get)(self.calendar, ZONE_OFFSET, &raw mut status), (self.icu.get)(self.calendar, DST_OFFSET, &raw mut status))
        };
        if status > 0 { return Err(icu_error(status)); }
        let offset = i64::from(zone + dst) / 1000;
        Ok(ZoneAt { offset, name: self.name(ms, offset), dst: dst != 0 })
    }

    /// The first change after MS, if ICU has one.
    fn next(&self, ms: f64) -> io::Result<Option<f64>> {
        let (mut status, mut next) = (0, 0.0);
        // UNSAFE(ICU's calendar calls)
        // SAFETY: the calendar is open while SELF lives; NEXT and STATUS are live locals.
        let found = unsafe {
            (self.icu.set_millis)(self.calendar, ms, &raw mut status);
            (self.icu.transition)(self.calendar, NEXT, &raw mut next, &raw mut status)
        };
        if status > 0 { return Err(icu_error(status)); }
        Ok((found != 0 && next > ms).then_some(next))
    }

    /// The short name at MS: the first locale's with letters, where it is
    /// the zone's own (`GMT` and `UTC` only at offset 0); else numeric.
    fn name(&self, ms: f64, offset: i64) -> String {
        for &format in &self.formats {
            let (mut out, mut status) = ([0_u16; 32], 0);
            // UNSAFE(ICU's format call)
            // SAFETY: the format is open while SELF lives; OUT holds 32 units; no position is asked.
            let n = unsafe { (self.icu.format)(format, ms, out.as_mut_ptr(), 32, std::ptr::null_mut(), &raw mut status) };
            let Some(name) = (status <= 0).then(|| usize::try_from(n).ok()).flatten().and_then(|n| out.get(..n)) else { continue };
            let name = String::from_utf16_lossy(name);
            let letters = !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphabetic());
            if letters && (offset == 0 || !matches!(name.as_str(), "GMT" | "UTC")) { return name; }
        }
        numeric(offset)
    }
}

fn icu_error(status: Status) -> io::Error {
    io::Error::other(format!("ICU could not read the time zone (error {status})"))
}

/// T, or past the horizon of a named zone's table, the time a whole number of
/// 400-year cycles before it inside the table's last cycle.
fn far(t: i64) -> i64 {
    if t < HORIZON { t } else { HORIZON - CYCLE + (t - HORIZON).rem_euclid(CYCLE) }
}
