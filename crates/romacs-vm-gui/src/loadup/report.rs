//! The loadup report and its text renderings, shared with the VM probe.
use super::{FormFailure, Row, Outcome, Total};
use std::fmt::Write as _;
use std::path::PathBuf;

#[derive(Clone, Debug, romacs_snapshot::Snapshot)]
pub struct Report {
    pub loadup: PathBuf,
    /// Top-level forms in loadup.el.
    pub forms: usize,
    pub rows: Vec<Row>,
    pub form_failures: Vec<FormFailure>,
    /// Seconds spent in the drive.
    pub seconds: f64,
    /// The `load-path` directories whose `subdirs.el` [`super::apply_subdirs`]
    /// applied: none for a bootstrap whose path is already the installed one.
    pub subdirs: Vec<String>,
    /// `load-path` entries whose `subdirs.el` [`super::apply_subdirs`] did NOT
    /// apply, and why (outside the domain it reproduces; see `portable`).
    pub subdirs_skipped: Vec<(String, String)>,
    /// `(length load-path)` when the drive finished.
    pub load_path_len: usize,
    /// Exact GNU command definitions loaded independently of unrelated bootstrap failures.
    pub command_definitions: Vec<(String, usize)>,
}

impl Report {
    pub fn count(&self, pick: fn(&Outcome) -> bool) -> usize {
        self.rows.iter().filter(|r| pick(&r.outcome)).count()
    }
    #[must_use]
    pub fn complete(&self) -> usize { self.count(|o| matches!(o, Outcome::Complete { .. })) }
    #[must_use]
    pub fn partial(&self) -> usize { self.count(|o| matches!(o, Outcome::Partial { .. })) }
    #[must_use]
    pub fn native(&self) -> usize { self.count(|o| matches!(o, Outcome::Native)) }
    #[must_use]
    pub fn absent(&self) -> usize { self.count(|o| matches!(o, Outcome::Absent)) }
    #[must_use]
    pub fn missing(&self) -> usize { self.count(|o| matches!(o, Outcome::Missing { .. })) }
    #[must_use]
    pub fn not_reached(&self) -> usize { self.count(|o| matches!(o, Outcome::NotReached { .. })) }
    /// Where GNU's own dump would have died: the first site or top-level form
    /// that signalled, in execution order.
    #[must_use]
    pub fn gnu_would_stop(&self) -> Option<String> {
        let site = self.rows.iter().find(|r| matches!(r.outcome, Outcome::Partial { .. }));
        let form = self.form_failures.first();
        let file = self.file_name();
        match (site, form) {
            (Some(r), Some(f)) if f.form < r.site.form => Some(format!("{file} form {} (line {})", f.form + 1, f.line)),
            (Some(r), _) => Some(format!("load site {} \"{}\" ({file} line {})", r.site.index, r.site.name, r.site.line)),
            (None, Some(f)) => Some(format!("{file} form {} (line {})", f.form + 1, f.line)),
            (None, None) => None,
        }
    }
    /// The driven file's name: `loadup.el`, or the shared bootstrap's.
    #[must_use]
    pub fn file_name(&self) -> String {
        self.loadup.file_name().map_or_else(|| self.loadup.display().to_string(), |n| n.to_string_lossy().into_owned())
    }
    #[must_use]
    pub fn status(&self) -> String {
        let skipped = if self.subdirs_skipped.is_empty() { String::new() } else {
            format!(" (NOT APPLIED: {})", self.subdirs_skipped.iter().map(|(d, why)| format!("{d}: {why}")).collect::<Vec<_>>().join("; "))
        };
        format!(
            "{} ({} top-level forms): {} load sites; {} complete, {} partial, {} missing, {} absent, {} native, {} never reached; {} top-level loadup forms signalled; subdirs.el applied by romacs for {} director{}, load-path {} entries{skipped}",
            self.loadup.display(), self.forms, self.rows.len(), self.complete(), self.partial(), self.missing(), self.absent(), self.native(), self.not_reached(), self.form_failures.len(),
            self.subdirs.len(), if self.subdirs.len() == 1 { "y" } else { "ies" }, self.load_path_len,
        )
    }
    /// One line per site, tab-separated, for the evidence table.
    #[must_use]
    pub fn table(&self) -> String {
        let mut out = String::from("site\tline\tfile\tstatus\tforms\tdetail\n");
        for row in &self.rows {
            let s = &row.site;
            let (status, forms, detail) = match &row.outcome {
                Outcome::Complete { forms } => ("COMPLETE", forms.to_string(), String::new()),
                Outcome::Partial { forms, failed, line, source, error, total } => {
                    let total = match total {
                        Total::Forms(n) => n.to_string(),
                        Total::ReaderStopped { at, .. } => format!(">={at}"),
                    };
                    ("PARTIAL", format!("{forms}/{total}"),
                     format!("form {failed} line {line}: {} => {}", one_line(source, 90), one_line(error, 240)))
                }
                Outcome::Native => ("NATIVE", "0".into(), "native declarations replace GNU Custom and faces".into()),
                Outcome::Absent => ("ABSENT", "0".into(), "noerror load found no file".into()),
                Outcome::Missing { error } => ("MISSING", "0".into(), format!("file not in this tree: {}", one_line(error, 120))),
                Outcome::NotReached { why } => ("NOT-REACHED", "-".into(), why.clone()),
            };
            let nested = if row.nested.is_empty() { String::new() } else {
                format!(" [nested: {}]", row.nested.iter()
                    .map(|(f, n, failed)| match failed {
                        None => format!("{f} {n}"),
                        Some(e) => format!("{f} {n} FAILED at {}", one_line(e, 160)),
                    })
                    .collect::<Vec<_>>().join(", "))
            };
            let _ = writeln!(out, "{}\t{}\t{}\t{status}\t{forms}\t{detail}{nested}", s.index, s.line, s.name);
        }
        for f in &self.form_failures {
            let _ = writeln!(out, "form{}\t{}\t({})\tFORM-SIGNALLED\t-\t{} => {}",
                f.form + 1, f.line, self.file_name(), one_line(&f.source, 90), one_line(&f.error, 240));
        }
        for (name, line) in &self.command_definitions {
            let _ = writeln!(out, "command\t{line}\tsimple.el\tDEFINITION\t1\t{name}; scoped source load, not whole-file completion");
        }
        out
    }
}

pub(super) fn one_line(text: &str, max: usize) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > max { format!("{}…", flat.chars().take(max).collect::<String>()) } else { flat }
}
