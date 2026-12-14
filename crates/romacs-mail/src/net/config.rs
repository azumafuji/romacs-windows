use std::fmt;

use serde::{Deserialize, Serialize};

/// Top-level `configure` request payload from `doc/mail-protocol.org`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigureParams {
    pub root: String,
    #[serde(default)]
    pub ignore: Vec<String>,
    #[serde(default)]
    pub readonly: bool,
    #[serde(default)]
    pub accounts: Vec<AccountConfig>,
}

/// One configured mail account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountConfig {
    pub name: String,
    #[serde(default)]
    pub address: String,
    #[serde(default)]
    pub display: Option<String>,
    #[serde(default)]
    pub maildir: String,
    #[serde(default)]
    pub smtp: Option<SmtpConfig>,
    #[serde(default)]
    pub imap: Option<ImapConfig>,
    #[serde(default)]
    pub sent: Option<String>,
}

impl AccountConfig {
    /// Local sent folder name relative to this account's maildir (default `"Sent"`).
    #[must_use]
    pub fn sent_folder(&self) -> &str {
        self.sent
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or("Sent")
    }

    /// Effective sync mode for this account's sent folder, or `None` when no IMAP rule applies.
    #[must_use]
    pub fn sent_sync_mode(&self) -> Option<SyncMode> {
        self.imap.as_ref()?.folder_mode(self.sent_folder())
    }

    /// Return true when `send` writes a local sent copy (no IMAP, or sent folder syncs `pull-push`).
    #[must_use]
    pub fn saves_local_sent(&self) -> bool {
        self.imap.is_none() || self.sent_sync_mode() == Some(SyncMode::PullPush)
    }
}

/// SMTP submission endpoint configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmtpConfig {
    pub host: String,
    pub port: u16,
    #[serde(default)]
    pub tls: TlsMode,
    pub user: String,
    #[serde(default)]
    pub pass: Option<String>,
}

/// IMAP server and sync configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImapConfig {
    pub host: String,
    pub port: u16,
    #[serde(default)]
    pub tls: TlsMode,
    pub user: String,
    #[serde(default)]
    pub pass: Option<String>,
    #[serde(default)]
    pub sync: SyncMode,
    #[serde(default)]
    pub folders: Vec<(String, Option<SyncMode>)>,
    #[serde(default)]
    pub idle: Option<String>,
}

impl ImapConfig {
    /// The mode server folder `name` syncs in, or `None` when no pattern
    /// selects it.  Patterns are exact names (`INBOX` in any case), `prefix*`
    /// or `*`; the most specific match wins (exact, then the longest prefix,
    /// then `*`), so `[["*", null], ["Sent", "pull-push"]]` pushes Sent.  No
    /// patterns means every folder in the account's mode.
    #[must_use]
    pub fn folder_mode(&self, name: &str) -> Option<SyncMode> {
        if self.folders.is_empty() {
            return Some(self.sync);
        }
        let inbox = |n: &str| n.eq_ignore_ascii_case("INBOX");
        self.folders
            .iter()
            .filter_map(|(pattern, mode)| {
                let rank = match pattern.strip_suffix('*') {
                    Some(prefix) if name.starts_with(prefix) => prefix.len(),
                    None if pattern == name || (inbox(pattern) && inbox(name)) => usize::MAX,
                    _ => return None,
                };
                Some((rank, mode.unwrap_or(self.sync)))
            })
            .max_by_key(|(rank, _)| *rank)
            .map(|(_, mode)| mode)
    }
}

/// Transport TLS negotiation mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TlsMode {
    #[default]
    #[serde(rename = "tls")]
    Tls,
    #[serde(rename = "starttls")]
    Starttls,
}

/// Per-account or per-folder sync direction.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SyncMode {
    #[default]
    #[serde(rename = "pull")]
    Pull,
    #[serde(rename = "two-way")]
    TwoWay,
    #[serde(rename = "pull-push")]
    PullPush,
}

/// Password wrapper that never prints its contents in `Debug` output.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretString(String);

impl SecretString {
    #[must_use]
    pub fn new(secret: String) -> Self {
        Self(secret)
    }

    #[must_use]
    pub fn expose_secret(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configure_json_matches_protocol_doc() {
        let json = r#"{
            "root": "~/Mail",
            "ignore": [".notmuch", "bin", "git"],
            "readonly": false,
            "accounts": [
                {
                    "name": "Work",
                    "address": "me@example.org",
                    "display": "Me",
                    "maildir": "Work",
                    "smtp": {
                        "host": "smtp.example.org",
                        "port": 587,
                        "tls": "starttls",
                        "user": "me@example.org",
                        "pass": null
                    },
                    "imap": {
                        "host": "imap.example.org",
                        "port": 993,
                        "tls": "tls",
                        "user": "me@example.org",
                        "pass": "mail/work",
                        "sync": "two-way",
                        "folders": [["*", null], ["Sent", "pull-push"]],
                        "idle": "INBOX"
                    },
                    "sent": "Sent"
                }
            ]
        }"#;
        let cfg: ConfigureParams = serde_json::from_str(json).expect("valid protocol json");
        assert_eq!(cfg.root, "~/Mail");
        assert!(!cfg.readonly);
        assert_eq!(cfg.accounts.len(), 1);
        let acc = &cfg.accounts[0];
        assert_eq!(acc.name, "Work");
        assert_eq!(acc.display.as_deref(), Some("Me"));
        let smtp = acc.smtp.as_ref().expect("smtp present");
        assert_eq!(smtp.tls, TlsMode::Starttls);
        assert_eq!(smtp.pass, None);
        let imap = acc.imap.as_ref().expect("imap present");
        assert_eq!(imap.tls, TlsMode::Tls);
        assert_eq!(imap.sync, SyncMode::TwoWay);
        assert_eq!(
            imap.folders,
            vec![
                ("*".to_string(), None),
                ("Sent".to_string(), Some(SyncMode::PullPush)),
            ]
        );
        assert_eq!(imap.idle.as_deref(), Some("INBOX"));
    }

    fn imap(sync: SyncMode, folders: &[(&str, Option<SyncMode>)]) -> ImapConfig {
        ImapConfig {
            host: "imap.example.org".into(),
            port: 993,
            tls: TlsMode::Tls,
            user: "me".into(),
            pass: None,
            sync,
            folders: folders.iter().map(|(p, m)| ((*p).to_string(), *m)).collect(),
            idle: Some("INBOX".into()),
        }
    }

    #[test]
    fn folder_patterns_pick_the_most_specific_mode() {
        let own = imap(SyncMode::Pull, &[("INBOX", None), ("Sent", Some(SyncMode::PullPush))]);
        assert_eq!(own.folder_mode("inbox"), Some(SyncMode::Pull));
        assert_eq!(own.folder_mode("Sent"), Some(SyncMode::PullPush));
        assert_eq!(own.folder_mode("Trash"), None);
        let star_first = imap(SyncMode::TwoWay, &[("*", None), ("Sent", Some(SyncMode::PullPush))]);
        assert_eq!(star_first.folder_mode("Sent"), Some(SyncMode::PullPush));
        assert_eq!(star_first.folder_mode("[Gmail]/All Mail"), Some(SyncMode::TwoWay));
        let prefixes = imap(
            SyncMode::Pull,
            &[("*", None), ("[Gmail]/*", Some(SyncMode::TwoWay)), ("[Gmail]/Spam", Some(SyncMode::Pull))],
        );
        assert_eq!(prefixes.folder_mode("[Gmail]/Drafts"), Some(SyncMode::TwoWay));
        assert_eq!(prefixes.folder_mode("[Gmail]/Spam"), Some(SyncMode::Pull));
        assert_eq!(imap(SyncMode::TwoWay, &[]).folder_mode("x"), Some(SyncMode::TwoWay));
        let acct = AccountConfig {
            name: "W".into(),
            address: "me@example.org".into(),
            display: None,
            maildir: "W".into(),
            smtp: None,
            imap: Some(star_first),
            sent: None,
        };
        assert_eq!(acct.sent_sync_mode(), Some(SyncMode::PullPush));
        assert!(acct.saves_local_sent());
    }

    #[test]
    fn secret_string_debug_redacts() {
        let secret = SecretString::new("super-secret-value".to_string());
        assert_eq!(format!("{secret:?}"), "[REDACTED]");
        assert_eq!(secret.expose_secret(), "super-secret-value");
    }

    #[test]
    fn saves_local_sent_follows_imap_and_folder_rules() {
        let no_imap = AccountConfig {
            name: "Local".into(),
            address: "a@example.org".into(),
            display: None,
            maildir: "Local".into(),
            smtp: None,
            imap: None,
            sent: Some("Sent".into()),
        };
        assert!(no_imap.saves_local_sent());

        let pull_push_sent = AccountConfig {
            imap: Some(ImapConfig {
                host: "imap.example.org".into(),
                port: 993,
                tls: TlsMode::Tls,
                user: "a@example.org".into(),
                pass: None,
                sync: SyncMode::Pull,
                folders: vec![
                    ("INBOX".into(), None),
                    ("Sent".into(), Some(SyncMode::PullPush)),
                ],
                idle: Some("INBOX".into()),
            }),
            ..no_imap.clone()
        };
        assert_eq!(pull_push_sent.sent_sync_mode(), Some(SyncMode::PullPush));
        assert!(pull_push_sent.saves_local_sent());

        let gmail_two_way = AccountConfig {
            imap: Some(ImapConfig {
                host: "imap.gmail.com".into(),
                port: 993,
                tls: TlsMode::Tls,
                user: "a@example.com".into(),
                pass: None,
                sync: SyncMode::TwoWay,
                folders: vec![("*".into(), None)],
                idle: Some("INBOX".into()),
            }),
            sent: Some("[Gmail]/Sent Mail".into()),
            ..no_imap
        };
        assert_eq!(gmail_two_way.sent_sync_mode(), Some(SyncMode::TwoWay));
        assert!(!gmail_two_way.saves_local_sent());
    }
}
