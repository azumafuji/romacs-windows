//! The people of the index, for completing `from:` and `to:`: every
//! sender, and everyone the user wrote to, each address once with the
//! name it goes by most and how many messages it is on.  Built in one
//! pass, kept in memory; a lookup folds case and accents and matches the
//! name or the address anywhere.

use crate::mime::hit::fold;
use crate::model::MailError;
use rusqlite::Connection;
use rustc_hash::FxHashMap;
use serde::Serialize;

/// A person: their address, the name it goes by most, and how many messages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Address {
    /// Display name, or empty.
    pub name: String,
    /// The address.
    pub address: String,
    /// Messages from (or, for those written to, to) it.
    pub count: i64,
}

/// Every address, most used first.
#[derive(Debug, Default)]
pub struct Book {
    people: Vec<(Address, Vec<char>)>,
}

impl Book {
    /// Read every sender, and the recipients of messages tagged `sent`.
    ///
    /// # Errors
    /// Returns `MailError::Db`.
    pub fn load(conn: &Connection) -> Result<Self, MailError> {
        let mut seen: FxHashMap<String, (Address, i64)> = FxHashMap::default();
        let mut add = |entry: &str, count: i64| {
            let Some((name, address)) = split_entry(entry) else { return };
            let slot = seen
                .entry(address.to_lowercase())
                .or_insert_with(|| (Address { name: String::new(), address: address.to_owned(), count: 0 }, 0));
            slot.0.count += count;
            if !name.is_empty() && count > slot.1 {
                name.clone_into(&mut slot.0.name);
                slot.1 = count;
            }
        };
        let mut senders = conn.prepare("SELECT from_addr, COUNT(*) FROM messages GROUP BY from_addr")?;
        let mut rows = senders.query([])?;
        while let Some(row) = rows.next()? {
            add(&row.get::<_, String>(0)?, row.get(1)?);
        }
        let mut sent = conn.prepare(
            "SELECT m.to_addr, m.cc_addr FROM messages m JOIN tags t ON t.message_id = m.id AND t.tag = 'sent'",
        )?;
        let mut rows = sent.query([])?;
        while let Some(row) = rows.next()? {
            for list in [row.get::<_, String>(0)?, row.get::<_, String>(1)?] {
                for entry in split_list(&list) {
                    add(&entry, 1);
                }
            }
        }
        let mut people: Vec<(Address, Vec<char>)> = seen
            .into_values()
            .map(|(a, _)| {
                let folded = fold(&format!("{}\n{}", a.name, a.address));
                (a, folded)
            })
            .collect();
        people.sort_by(|a, b| b.0.count.cmp(&a.0.count).then_with(|| a.0.address.cmp(&b.0.address)));
        Ok(Self { people })
    }

    /// The `limit` most used people whose name or address holds `text`.
    #[must_use]
    pub fn lookup(&self, text: &str, limit: usize) -> Vec<Address> {
        let needle = fold(text.trim());
        self.people
            .iter()
            .filter(|(_, hay)| needle.is_empty() || hay.windows(needle.len()).any(|w| w == needle.as_slice()))
            .take(limit)
            .map(|(a, _)| a.clone())
            .collect()
    }
}

/// `Name <addr>` or a bare `addr` as (name, addr); none without an `@`.
/// A list's relay name (`Ann via Bug reports`) names the poster, not the
/// list: the list goes without a name.
fn split_entry(entry: &str) -> Option<(&str, &str)> {
    let entry = entry.trim();
    let (name, address) = match (entry.rfind('<'), entry.ends_with('>')) {
        (Some(open), true) => (entry[..open].trim().trim_matches('"'), &entry[open + 1..entry.len() - 1]),
        _ => ("", entry),
    };
    let name = if name.contains(" via") { "" } else { name };
    address.contains('@').then_some((name, address.trim()))
}

/// The entries of an address list as `mime` formats it (`, ` between):
/// a piece with no `@` is the start of a name with a comma in it.
fn split_list(list: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut pending = String::new();
    for piece in list.split(", ") {
        if !pending.is_empty() {
            pending.push_str(", ");
        }
        pending.push_str(piece);
        if pending.contains('@') {
            out.push(std::mem::take(&mut pending));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_and_lists_split() {
        assert_eq!(split_entry("Ann Example <ann@example.org>"), Some(("Ann Example", "ann@example.org")));
        assert_eq!(split_entry("bob@example.org"), Some(("", "bob@example.org")));
        assert_eq!(split_entry("Nobody"), None);
        assert_eq!(split_entry("Ann via Bug reports <bugs@example.org>"), Some(("", "bugs@example.org")));
        assert_eq!(split_list("Doe, Jo <jo@example.org>, ann@example.org"), ["Doe, Jo <jo@example.org>", "ann@example.org"]);
    }

    #[test]
    fn lookup_matches_name_or_address_most_used_first() {
        let person = |name: &str, address: &str, count| {
            let a = Address { name: name.into(), address: address.into(), count };
            let folded = fold(&format!("{name}\n{address}"));
            (a, folded)
        };
        let book = Book { people: vec![person("Kamen Ex", "kx@example.org", 9), person("José Kamens", "jk@example.org", 3), person("Ann", "ann@example.org", 1)] };
        let names: Vec<String> = book.lookup("kamen", 10).into_iter().map(|a| a.name).collect();
        assert_eq!(names, ["Kamen Ex", "José Kamens"]);
        assert_eq!(book.lookup("jose", 10)[0].address, "jk@example.org");
        assert_eq!(book.lookup("", 2).len(), 2);
    }
}
