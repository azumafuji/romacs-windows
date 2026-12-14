//! Thread tree (`tree`): one row per message, in reply order, with its
//! parent and depth, from the index alone.  The client draws the graph, as
//! it alone knows which rows show.  Each body's one-line snippet needs its
//! file read, so snippets come after the rows (`read_snippets`).

use crate::db::files::{head, par_map};
use crate::mime::msgid::plausible;
use crate::mime::parse_snippet;
use crate::model::MailError;
use rusqlite::Connection;
use rustc_hash::FxHashMap;
use serde::Serialize;

/// Bytes of a message file read for its snippet.
const SNIPPET_HEAD_BYTES: u64 = 16 * 1024;

/// A message of a thread, as the tree is built from it.
#[derive(Debug, Clone)]
pub struct TreeMessage {
    /// Database message id.
    pub id: i64,
    /// `Message-ID` without brackets.
    pub message_id: String,
    /// Stored `In-Reply-To` ids, space separated.
    pub in_reply_to: String,
    /// Stored `References` ids, space separated, oldest first.
    pub references: String,
    /// Unix seconds.
    pub date: i64,
}

/// Where a message sits in the tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placed {
    /// Index into the messages given to `layout`.
    pub index: usize,
    /// Index of the parent message, if any.
    pub parent: Option<usize>,
    /// Levels below its root.
    pub depth: usize,
}

/// A row of a `tree` reply.
#[derive(Debug, Clone, Serialize)]
pub struct TreeRow {
    /// Database message id.
    pub id: i64,
    /// `Message-ID` without brackets.
    pub message_id: String,
    /// Parent's database id, or null for a root.
    pub parent: Option<i64>,
    /// Levels below its root.
    pub depth: usize,
    /// Sender display name.
    pub name: String,
    /// Decoded `From` header.
    pub from: String,
    /// Unix seconds.
    pub date: i64,
    /// Sorted tags.
    pub tags: Vec<String>,
    /// Subject.
    pub subject: String,
    /// Whether the normalised subject differs from the parent's (always for roots).
    pub subject_changed: bool,
}

/// Lay out `msgs` (date order) as a forest: a message's parent is its first
/// `In-Reply-To` id in the thread, else its last `References` id in the
/// thread, unless that would make a cycle.  Roots and siblings go by date.
#[must_use]
pub fn layout(msgs: &[TreeMessage]) -> Vec<Placed> {
    let parents = resolve_parents(msgs);
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); msgs.len()];
    let mut roots = Vec::new();
    for (i, parent) in parents.iter().enumerate() {
        match parent {
            Some(p) => children[*p].push(i),
            None => roots.push(i),
        }
    }
    let by_date = |list: &mut Vec<usize>| list.sort_by_key(|&i| (msgs[i].date, msgs[i].id));
    by_date(&mut roots);
    children.iter_mut().for_each(by_date);

    let mut out = Vec::with_capacity(msgs.len());
    let mut stack: Vec<(usize, usize)> = roots.iter().rev().map(|&r| (r, 0)).collect();
    while let Some((i, depth)) = stack.pop() {
        out.push(Placed { index: i, parent: parents[i], depth });
        stack.extend(children[i].iter().rev().map(|&c| (c, depth + 1)));
    }
    out
}

struct DisjointSet {
    nodes: Vec<(usize, u8)>,
}

impl DisjointSet {
    fn new(len: usize) -> Self {
        Self { nodes: (0..len).map(|i| (i, 0)).collect() }
    }

    fn find(&mut self, mut x: usize) -> usize {
        while self.nodes[x].0 != x {
            let grand = self.nodes[self.nodes[x].0].0;
            self.nodes[x].0 = grand;
            x = grand;
        }
        x
    }

    fn union(&mut self, a: usize, b: usize) -> bool {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra == rb {
            return false;
        }
        match self.nodes[ra].1.cmp(&self.nodes[rb].1) {
            std::cmp::Ordering::Less => self.nodes[ra].0 = rb,
            std::cmp::Ordering::Greater => self.nodes[rb].0 = ra,
            std::cmp::Ordering::Equal => {
                self.nodes[rb].0 = ra;
                self.nodes[ra].1 += 1;
            }
        }
        true
    }
}

fn resolve_parents(msgs: &[TreeMessage]) -> Vec<Option<usize>> {
    let by_mid: FxHashMap<&str, usize> =
        msgs.iter().enumerate().map(|(i, m)| (m.message_id.as_str(), i)).collect();
    let mut parents: Vec<Option<usize>> = vec![None; msgs.len()];
    // Each unassigned `i` is the unique root of its component, so `p` descends
    // from `i` iff `i` and `p` already share a component.
    let mut dsu = DisjointSet::new(msgs.len());
    for (i, m) in msgs.iter().enumerate() {
        let in_thread = |id: &str| by_mid.get(id).copied().filter(|&p| p != i);
        let candidate = m
            .in_reply_to
            .split_whitespace()
            .filter(|t| plausible(t))
            .find_map(in_thread)
            .or_else(|| m.references.split_whitespace().rev().filter(|t| plausible(t)).find_map(in_thread));
        if let Some(p) = candidate
            && dsu.union(i, p)
        {
            parents[i] = Some(p);
        }
    }
    parents
}

/// Subject without `Re:` / `Fwd:` / `[list]` prefixes, lowercased.
#[must_use]
pub fn normalize_subject(subject: &str) -> String {
    let mut s = subject.trim();
    loop {
        let lower = s.to_ascii_lowercase();
        let cut = ["re:", "fwd:", "fw:", "aw:", "sv:", "re :"]
            .iter()
            .find(|p| lower.starts_with(*p))
            .map(|p| p.len())
            .or_else(|| {
                (s.starts_with('[')).then(|| s.find(']').map(|e| e + 1)).flatten()
            });
        match cut {
            Some(n) => s = s[n..].trim_start(),
            None => break,
        }
    }
    s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

struct DbRow {
    msg: TreeMessage,
    name: String,
    from: String,
    subject: String,
    path: String,
}

/// Message ids and file paths (empty when a message has none).
pub type Files = Vec<(i64, String)>;

/// A thread's tree: its rows, and the file of each, both in display order.
#[derive(Debug, Clone)]
pub struct Tree {
    /// Rows in display order.
    pub rows: Vec<TreeRow>,
    /// Each row's message id and file path (empty when it has none).
    pub files: Files,
}

/// The tree of `thread_id`, from the index alone: no message file is read.
///
/// # Errors
/// Returns `MailError::NotFound` or `MailError::Db`.
pub fn thread_tree(conn: &Connection, thread_id: i64) -> Result<Tree, MailError> {
    let rows = load_rows(conn, thread_id)?;
    if rows.is_empty() {
        return Err(MailError::NotFound(format!("thread {thread_id} not found")));
    }
    let mut tags = load_tags(conn, thread_id)?;
    let msgs: Vec<TreeMessage> = rows.iter().map(|r| r.msg.clone()).collect();
    let placed = layout(&msgs);
    let subjects: Vec<String> = rows.iter().map(|r| normalize_subject(&r.subject)).collect();
    let files = placed.iter().map(|p| (rows[p.index].msg.id, rows[p.index].path.clone())).collect();
    let rows = placed
        .into_iter()
        .map(|p| {
            let r = &rows[p.index];
            TreeRow {
                id: r.msg.id,
                message_id: r.msg.message_id.clone(),
                parent: p.parent.map(|i| rows[i].msg.id),
                depth: p.depth,
                name: r.name.clone(),
                from: r.from.clone(),
                date: r.msg.date,
                tags: tags.remove(&r.msg.id).unwrap_or_default(),
                subject: r.subject.clone(),
                subject_changed: p.parent.is_none_or(|i| subjects[i] != subjects[p.index]),
            }
        })
        .collect();
    Ok(Tree { rows, files })
}

/// The snippets of `files`, by message id, in their order, read in
/// parallel (`files::par_map`), until their JSON passes `budget` bytes.
/// Empty ones are left out.
#[must_use]
pub fn read_snippets(files: &[(i64, String)], budget: usize) -> serde_json::Map<String, serde_json::Value> {
    let snippets = par_map(files, |(_, path)| {
        let head = head(path, SNIPPET_HEAD_BYTES);
        if head.is_empty() { String::new() } else { parse_snippet(&head) }
    });
    let mut out = serde_json::Map::new();
    let mut used = 0;
    for ((id, _), snippet) in files.iter().zip(snippets) {
        if snippet.is_empty() {
            continue;
        }
        let key = id.to_string();
        // `"key":"text",` with the text's escapes.
        used += key.len() + serde_json::to_string(&snippet).map_or(0, |t| t.len()) + 4;
        if used > budget {
            break;
        }
        out.insert(key, serde_json::Value::String(snippet));
    }
    out
}

fn load_rows(conn: &Connection, thread_id: i64) -> Result<Vec<DbRow>, MailError> {
    let mut stmt = conn.prepare_cached(
        "SELECT m.id, m.message_id, m.in_reply_to, m.references_ids, m.date,
                m.from_name, m.from_addr, m.subject,
                COALESCE((SELECT f.path FROM files f WHERE f.message_id = m.id LIMIT 1), '')
         FROM messages m WHERE m.thread_id = ?1 ORDER BY m.date ASC, m.id ASC",
    )?;
    let iter = stmt.query_map([thread_id], |r| {
        Ok(DbRow {
            msg: TreeMessage {
                id: r.get(0)?,
                message_id: r.get(1)?,
                in_reply_to: r.get(2)?,
                references: r.get(3)?,
                date: r.get(4)?,
            },
            name: r.get(5)?,
            from: r.get(6)?,
            subject: r.get(7)?,
            path: r.get(8)?,
        })
    })?;
    iter.collect::<Result<_, _>>().map_err(MailError::from)
}

fn load_tags(conn: &Connection, thread_id: i64) -> Result<FxHashMap<i64, Vec<String>>, MailError> {
    let mut stmt = conn.prepare_cached(
        "SELECT t.message_id, t.tag FROM tags t JOIN messages m ON m.id = t.message_id
         WHERE m.thread_id = ?1 ORDER BY t.message_id, t.tag",
    )?;
    let mut rows = stmt.query([thread_id])?;
    let mut out: FxHashMap<i64, Vec<String>> = FxHashMap::default();
    while let Some(row) = rows.next()? {
        out.entry(row.get(0)?).or_default().push(row.get(1)?);
    }
    Ok(out)
}

/// Fit `rows` in `budget` bytes of JSON: the rows that do not are cut.
/// Returns whether any row was cut.  A thread this long is rare; its reply
/// would otherwise pass the protocol's line limit and never arrive.
#[must_use]
pub fn fit_reply(rows: &mut Vec<TreeRow>, budget: usize) -> bool {
    let mut used = 0;
    let cut = rows.iter().position(|row| {
        used += serde_json::to_vec(row).map_or(0, |v| v.len()) + 1;
        used > budget
    });
    if let Some(i) = cut {
        rows.truncate(i);
    }
    cut.is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree_row(id: i64, name: &str) -> TreeRow {
        TreeRow {
            id,
            message_id: format!("m{id}@example.org"),
            parent: None,
            depth: 0,
            name: name.into(),
            from: "Ann <ann@example.org>".into(),
            date: 0,
            tags: vec!["inbox".into()],
            subject: "Subject".into(),
            subject_changed: true,
        }
    }

    #[test]
    fn fit_reply_cuts_the_rows_that_pass_the_budget() {
        let rows: Vec<TreeRow> = (0..10).map(|i| tree_row(i, "Ann")).collect();
        let one = serde_json::to_vec(&rows[0]).unwrap().len() + 1;
        let mut fits = rows.clone();
        assert!(!fit_reply(&mut fits, one * 10));
        assert_eq!(fits.len(), 10);
        let mut cut = rows;
        assert!(fit_reply(&mut cut, one * 3));
        assert_eq!(cut.len(), 3);
    }

    #[test]
    fn snippets_come_by_id_in_order_until_the_budget() {
        let dir = std::env::temp_dir().join(format!("romacs-snip-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut files = Vec::new();
        for i in 1..=3 {
            let path = dir.join(format!("{i}.eml"));
            std::fs::write(&path, format!("Subject: s\r\n\r\nBody number {i}.\r\n")).unwrap();
            files.push((i, path.to_string_lossy().into_owned()));
        }
        files.push((4, String::new()));
        let all = read_snippets(&files, 1 << 20);
        assert_eq!(all.len(), 3);
        assert_eq!(all["2"], "Body number 2.");
        let first = read_snippets(&files, 30);
        assert_eq!(first.keys().collect::<Vec<_>>(), ["1"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn msg(id: i64, mid: &str, irt: &str, refs: &str) -> TreeMessage {
        TreeMessage { id, message_id: mid.into(), in_reply_to: irt.into(), references: refs.into(), date: id }
    }

    fn shape(msgs: &[TreeMessage]) -> Vec<(i64, usize)> {
        layout(msgs).into_iter().map(|p| (msgs[p.index].id, p.depth)).collect()
    }

    #[test]
    fn draws_replies_under_parents() {
        let msgs = [
            msg(1, "a@x", "", ""),
            msg(2, "b@x", "a@x", "a@x"),
            msg(3, "c@x", "a@x", "a@x"),
            msg(4, "d@x", "b@x", "a@x b@x"),
            msg(5, "e@x", "", "a@x c@x"),
        ];
        assert_eq!(shape(&msgs), [(1, 0), (2, 1), (4, 2), (3, 1), (5, 2)]);
    }

    #[test]
    fn missing_parents_and_cycles_make_roots() {
        let msgs = [
            msg(1, "a@x", "b@x", ""),
            msg(2, "b@x", "a@x", ""),
            msg(3, "c@x", "gone@x", "gone@x"),
            msg(4, "d@x", "d@x", ""),
        ];
        let placed = layout(&msgs);
        let roots: Vec<i64> = placed.iter().filter(|p| p.parent.is_none()).map(|p| msgs[p.index].id).collect();
        assert_eq!(roots, [2, 3, 4]);
        assert_eq!((msgs[placed[1].index].id, placed[1].parent), (1, Some(1)));
    }

    #[test]
    fn deep_chains_keep_their_depth() {
        let msgs: Vec<TreeMessage> = (0..40)
            .map(|i| msg(i, &format!("m{i}@x"), &if i == 0 { String::new() } else { format!("m{}@x", i - 1) }, ""))
            .collect();
        assert_eq!(layout(&msgs)[39].depth, 39);
    }

    #[test]
    fn subjects_normalise() {
        assert_eq!(normalize_subject("Re: [list] RE: Fwd:  Hello  World"), "hello world");
        assert_eq!(normalize_subject("Hello"), "hello");
    }

    #[test]
    fn resolve_parents_matches_ancestor_walk_on_cycles_and_deep_chains() {
        fn naive_descends_from(parents: &[Option<usize>], mut node: usize, ancestor: usize) -> bool {
            for _ in 0..parents.len() {
                if node == ancestor {
                    return true;
                }
                match parents[node] {
                    Some(p) => node = p,
                    None => return false,
                }
            }
            true
        }

        // 3-cycle + out-of-order chain + self-loop + branch into cycle.
        let msgs = [
            msg(1, "a@x", "c@x", ""),
            msg(2, "b@x", "a@x", ""),
            msg(3, "c@x", "b@x", ""),
            msg(4, "d@x", "e@x", ""),
            msg(5, "e@x", "b@x", ""),
            msg(6, "f@x", "f@x", ""),
        ];
        let by_mid: FxHashMap<&str, usize> =
            msgs.iter().enumerate().map(|(i, m)| (m.message_id.as_str(), i)).collect();
        let mut expected: Vec<Option<usize>> = vec![None; msgs.len()];
        for (i, m) in msgs.iter().enumerate() {
            let cand = m
                .in_reply_to
                .split_whitespace()
                .filter(|t| plausible(t))
                .find_map(|id| by_mid.get(id).copied().filter(|&p| p != i));
            expected[i] = cand.filter(|&p| !naive_descends_from(&expected, p, i));
        }
        assert_eq!(resolve_parents(&msgs), expected);

        let chain: Vec<TreeMessage> = (0..2_000)
            .map(|i| msg(i, &format!("m{i}@x"), &if i == 0 { String::new() } else { format!("m{}@x", i - 1) }, ""))
            .collect();
        assert_eq!(layout(&chain).last().expect("non-empty").depth, 1_999);
    }
}
