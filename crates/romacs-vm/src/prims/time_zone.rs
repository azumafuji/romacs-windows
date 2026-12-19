//! Local time selection and the last transition rule read for this VM.
use super::{Fault, Leaf, Value};
use super::time_format::{Calendar, calendar, check_year};
use crate::posix_tz::Local as Zone;
use std::sync::Arc;

#[derive(Default)]
pub(crate) struct TimeZone {
    local: LocalZone,
    cached: Option<CachedRule>,
}

#[derive(Default)]
enum LocalZone {
    #[default]
    Process,
    Wall,
    Utc,
    Rule(String),
}

struct CachedRule {
    rule: Option<String>,
    file: Option<(i64, i64, u64)>,
    zone: Arc<ZoneRule>,
}

impl TimeZone {
    pub(crate) fn is_process(&self) -> bool { matches!(self.local, LocalZone::Process) }

    fn local_rule(&mut self) -> Result<Arc<ZoneRule>, Fault> {
        match &self.local {
            LocalZone::Process => {
                let tz = crate::host::getenv("TZ");
                lookup(&mut self.cached, tz.as_deref().and_then(std::ffi::OsStr::to_str))
            }
            LocalZone::Rule(rule) => lookup(&mut self.cached, Some(rule)),
            LocalZone::Wall => lookup(&mut self.cached, None),
            LocalZone::Utc => Ok(Arc::new(ZoneRule::Fixed(numeric_zone(0)))),
        }
    }
}

/// Keep GNU's UTC choice distinct from a named rule that currently has a zero offset.
pub(super) fn is_utc(cx: &mut Leaf<'_>, value: Value) -> bool {
    value == Value::TRUE || value.integer_value() == Some(0)
        || (value == Value::NIL && matches!(cx.time_zone().local, LocalZone::Utc))
}

fn zone_fault(cx: &mut Leaf<'_>, v: Value) -> Fault {
    let message = cx.string("Invalid time zone specification");
    let data = cx.cons(v, Value::NIL);
    let data = cx.cons(message, data);
    let error = cx.intern("error");
    Fault::Signal(error, data)
}
/// Numeric offset name, +HH[MM[SS]], when the zone has no abbreviation.
pub(super) fn offset_name(offset: i64) -> String {
    let n = offset.unsigned_abs();
    let sign = if offset < 0 { '-' } else { '+' };
    if n.is_multiple_of(3600) { format!("{sign}{:02}", n / 3600) }
    else if n.is_multiple_of(60) { format!("{sign}{:02}{:02}", n / 3600, n / 60 % 60) }
    else { format!("{sign}{:02}{:02}{:02}", n / 3600, n / 60 % 60, n % 60) }
}

fn numeric_zone(offset: i64) -> Zone {
    let name = if offset == 0 { "GMT".into() } else { offset_name(offset) };
    Zone { offset, name, dst: false }
}

/// tzlookup passes glibc the offset with the west-positive POSIX sign.
fn named_rule(name: &str, offset: i64) -> String {
    let n = offset.unsigned_abs();
    let sign = if offset < 0 { "" } else { "-" };
    format!("<{name}>{sign}{}:{:02}:{:02}", n / 3600, n / 60 % 60, n % 60)
}

/// tzlookup: a zone fixed at one offset, a `TZif` file's transitions, or on Windows ICU's and Windows's (`host::ZoneTable`).
pub(super) enum ZoneRule {
    Fixed(Zone),
    Posix(crate::posix_tz::PosixTz),
    Tzif(crate::tzfile::TzFile),
    #[cfg(windows)]
    Windows(Arc<crate::host::ZoneTable>),
}
impl ZoneRule {
    pub(super) fn local_time(&self, seconds: i64) -> Result<(Calendar, Zone), Fault> {
        // glibc resolves fixed offsets and POSIX rules via a UTC struct tm.
        // TZif files apply the offset before checking the calendar year.
        if !matches!(self, Self::Tzif(_)) { check_year(seconds)?; }
        let zone = self.at(seconds)?;
        Ok((calendar(seconds, zone.offset)?, zone))
    }
    pub(super) fn at(&self, seconds: i64) -> std::result::Result<Zone, Fault> {
        match self {
            ZoneRule::Fixed(zone) => Ok(zone.clone()),
            ZoneRule::Posix(tz) => Ok(tz.at(seconds)),
            ZoneRule::Tzif(file) => file.at(seconds).ok_or_else(|| Fault::Error("Romacs VM unsupported TZif rule or timestamp".into())),
            #[cfg(windows)]
            ZoneRule::Windows(table) => {
                let crate::host::ZoneAt { offset, name, dst } = table.at(seconds);
                Ok(Zone { offset, name, dst })
            }
        }
    }
}
pub(super) fn zone_rule(cx: &mut Leaf<'_>, value: Value) -> Result<Arc<ZoneRule>, Fault> {
    if value == Value::NIL { return cx.time_zone().local_rule(); }
    if value == Value::TRUE { return Ok(Arc::new(ZoneRule::Fixed(numeric_zone(0)))); }
    if let Some(n) = value.integer_value() { return Ok(Arc::new(ZoneRule::Fixed(numeric_zone(n)))); }
    if let Some((offset, tail)) = cx.pair(value) {
        if let (Some(n), Some((name, _))) = (offset.integer_value(), cx.pair(tail)) {
            let name = cx.string_text(name).map_err(|_| Fault::Wrong("sequencep", name))?;
            let rule = named_rule(&name, n);
            return Ok(Arc::new(ZoneRule::Posix(crate::posix_tz::PosixTz::parse(&rule))));
        }
        return Err(zone_fault(cx, value));
    }
    if cx.symbol_name(value).ok().as_deref() == Some("wall") {
        return lookup(&mut cx.time_zone().cached, None);
    }
    let rule = cx.string_text(value).map_err(|_| zone_fault(cx, value))?;
    lookup(&mut cx.time_zone().cached, Some(&rule))
}

/// As in `tzset_internal`, ignore a leading colon. With no explicit rule
/// check /etc/localtime on each lookup so a system zone change takes effect.
fn lookup(cache: &mut Option<CachedRule>, rule: Option<&str>) -> Result<Arc<ZoneRule>, Fault> {
    let rule = rule.map(|s| s.strip_prefix(':').unwrap_or(s));
    let file = if rule.is_none() { crate::host::local_zone_identity() } else { None };
    if let Some(entry) = cache && entry.rule.as_deref() == rule && entry.file == file {
        return Ok(entry.zone.clone());
    }
    let zone = Arc::new(read_zone(rule)?);
    *cache = Some(CachedRule { rule: rule.map(str::to_owned), file, zone: zone.clone() });
    Ok(zone)
}
const LOCALTIME: &str = "/etc/localtime";
/// `tzset_internal`: the empty string is UTC; a readable zone file wins;
/// with no file, nothing or the default file is UTC, and any other string
/// is a POSIX rule.
fn read_zone(rule: Option<&str>) -> std::result::Result<ZoneRule, Fault> {
    let utc = || ZoneRule::Fixed(Zone { offset: 0, name: "UTC".into(), dst: false });
    if rule == Some("") { return Ok(utc()); }
    // Windows: a name ICU knows, or the system's zone; one that cannot be read is an error, never UTC.
    #[cfg(windows)]
    {
        let zone = rule.map_or_else(|| crate::host::system_zone().map(Some), crate::host::named_zone);
        if let Some(zone) = zone.map_err(|e| Fault::Error(format!("Time zone {} cannot be read: {}", rule.unwrap_or("of this computer"), crate::host::words(&e))))? {
            return Ok(ZoneRule::Windows(zone));
        }
    }
    let path = match rule {
        None => std::path::PathBuf::from(LOCALTIME),
        Some(r) if r.starts_with('/') => std::path::PathBuf::from(r),
        Some(r) => std::path::PathBuf::from(ZONEINFO).join(r),
    };
    // A zone file is read by path, which can name a FIFO: a wait.
    match crate::host::zone_file(&path) {
        Ok(bytes) if bytes.starts_with(b"TZif") => crate::tzfile::TzFile::parse(&bytes).map(ZoneRule::Tzif)
            .ok_or_else(|| Fault::Error("Romacs VM unsupported TZif rule or timestamp".into())),
        _ => Ok(rule.map_or_else(utc, |rule| ZoneRule::Posix(crate::posix_tz::PosixTz::parse(rule)))),
    }
}
const ZONEINFO: &str = "/usr/share/zoneinfo";

// Fset_time_zone_rule, tzlookup (ZONE, true): the rule local time uses
// from now on. GNU sets the process's TZ, which getenv (reading
// process-environment) does not see; Romacs keeps the rule in the VM.
defsubr! { name = "set-time-zone-rule", gnu = "timefns.c:1962", effect = Global,
fn set_time_zone_rule(cx, tz: Value) {
    let wall = tz == Value::NIL || cx.symbol_name(tz).ok().as_deref() == Some("wall");
    let zone = if wall {
        LocalZone::Wall
    } else if tz == Value::TRUE || tz.integer_value() == Some(0) {
        LocalZone::Utc
    } else if let Ok(text) = cx.string_text(tz) {
        LocalZone::Rule(text)
    } else {
        // tzbuf_format: "<NAME>[-]H:MM:SS", NAME the numeric offset of an
        // integer or the abbreviation of an (OFFSET ABBR) list.
        let (offset, name) = match (tz.integer_value(), cx.pair(tz)) {
            (Some(n), _) => (n, None),
            (None, Some((offset, tail))) => match (offset.integer_value(), cx.pair(tail)) {
                (Some(n), Some((abbr, _))) => (n, Some(abbr)),
                _ => return Err(zone_fault(cx, tz)),
            },
            _ => return Err(zone_fault(cx, tz)),
        };
        let name = match name {
            None => numeric_zone(offset).name,
            Some(abbr) => cx.string_text(abbr).map_err(|_| zone_fault(cx, tz))?,
        };
        LocalZone::Rule(named_rule(&name, offset))
    };
    // tzlookup validates the rule before installing it.
    if let LocalZone::Rule(rule) = &zone {
        lookup(&mut cx.time_zone().cached, Some(rule))?;
    }
    *cx.time_zone() = TimeZone { local: zone, cached: None };
    Ok(Value::NIL)
}}
