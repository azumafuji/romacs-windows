//! Unit and integration tests for `romacs-mail`:
//! MIME/HTML parsing, query compiler, recipient allowlist, Maildir flag renames,
//! threading, incremental rescan, `import-notmuch`, and live Unix-socket JSON-RPC daemon.

use romacs_mail::client::MailClient;
use romacs_mail::db::fast_index::FastIndex;
use romacs_mail::db::index::{index_maildir, index_sent_file};
use romacs_mail::db::notmuch::{import_notmuch_dump, parse_notmuch_dump_line};
use romacs_mail::db::schema::open_writer;
use romacs_mail::db::eval::Clock;
use romacs_mail::db::search::{execute_count, execute_search, read_thread_page, read_thread_page_after};
use romacs_mail::db::show::{extract_message_part, show_thread};
use romacs_mail::db::tag::{apply_tags, apply_tags_shown};
use romacs_mail::maildir::{
    IgnoreSet, discover_maildir_dirs, plan_flag_rename, resolve_sent_folder, stage_delivery,
    stale_sibling_dirs, tags_from_maildir_flags, write_sent_maildir_copy,
};
use romacs_mail::mime::normalize_address;
use romacs_mail::mime::html::html_to_text;
use romacs_mail::mime::{extract_part, parse_for_index, parse_for_show};
use romacs_mail::model::{MAX_INLINE_BODY_BYTES, MAX_LINE_BYTES, MailConfig};
use romacs_mail::net::{NetError, allow_recipients};
use romacs_mail::query::compiler::{CompiledSearch, compile_message_where, compile_search};
use romacs_mail::query::date::{days_from_civil, parse_date_range, parse_utc_offset_hhmm};
use romacs_mail::query::parser::{Expr, Term, parse_query};
use romacs_mail::server::{ServerPaths, start_server, start_server_with_rescan};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Cursor, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

fn write_msg(dir: &Path, subdir: &str, name: &str, content: &str) -> PathBuf {
    let target_dir = dir.join(subdir);
    std::fs::create_dir_all(&target_dir).expect("create maildir subdir");
    let path = target_dir.join(name);
    std::fs::write(&path, content.as_bytes()).expect("write mail fixture");
    path
}

#[test]
fn allow_recipients_enforces_allowlist() {
    let any = vec!["anyone@example.org".to_owned()];
    assert!(allow_recipients(None, &any).is_ok());

    let env = Some("alice@example.com, Bob <BOB@example.org>");
    let ok_rcpts = vec![
        "Alice <alice@example.com>".to_owned(),
        "bob@example.org".to_owned(),
    ];
    assert!(allow_recipients(env, &ok_rcpts).is_ok());

    let bad_rcpts = vec![
        "alice@example.com".to_owned(),
        "stranger@evil.test".to_owned(),
    ];
    let err = allow_recipients(env, &bad_rcpts).unwrap_err();
    let mail_err: romacs_mail::model::MailError = NetError::refused(&err).into();
    assert_eq!(mail_err.kind(), "refused");

    let empty_err = allow_recipients(Some("  , "), &["alice@example.com".to_owned()]).unwrap_err();
    assert_eq!(empty_err.disallowed, vec!["alice@example.com".to_owned()]);

    let invalid_err = allow_recipients(env, &["not-an-email".to_owned()]).unwrap_err();
    assert_eq!(invalid_err.disallowed, vec!["not-an-email".to_owned()]);

    assert_eq!(
        normalize_address("\"Display Name\" <User@Example.NET>"),
        Some("user@example.net".into())
    );
}

#[test]
fn mime_html_rfc2047_greek_mixed_footer_and_boundary_prefixes() {
    // HTML-to-text: entities, bare '<', self-closing <style/>, unclosed <head>, UTF-8 near '&'.
    let html = "<html><head><title>X</title><style>body{color:red}</style></head>\
                <body><style/><h1>Hello &amp; Welcome &euro; &rarr; &reg;</h1>\
                <p>Math: a < 5 and b < c<br>Line 2 &mdash; ok</p>\
                <script>alert('no')</script><ul><li>Item A</li></ul></body></html>";
    let text = html_to_text(html);
    assert!(text.contains("Hello & Welcome \u{20AC} -> (R)"));
    assert!(text.contains("Math: a < 5 and b < c"));
    assert!(text.contains("Line 2 -- ok"));
    assert!(text.contains("- Item A"));
    assert!(!text.contains("color:red"));
    assert!(!text.contains("alert"));

    // Unclosed <head> recovers at <body>, bare '<' at end never truncates, multi-byte near '&' safe.
    assert!(html_to_text("<head><title>T<body>Keep me &óóóóóóóóóóóóó; <").contains("Keep me"));

    // Review #7: multipart/mixed containing [text/html body, text/plain footer] keeps HTML body.
    let mixed_html_footer = concat!(
        "Message-ID: <mixed@example.test>\r\n",
        "From: List <list@example.test>\r\n",
        "Subject: =?UTF-8?B?zpHOu867?= =?UTF-8?B?zrHOs86u?=\r\n", // Greek "Αλλαγή"
        "Date: Sat, 05 Dec 2026 06:30:00 +0200\r\n",
        "Content-Type: multipart/mixed; boundary=\"=_Part_1\"\r\n\r\n",
        "--=_Part_1\r\n",
        "Content-Type: multipart/alternative; boundary=\"=_Part_1_2\"\r\n\r\n",
        "--=_Part_1_2\r\n",
        "Content-Type: text/html; charset=utf-8\r\n\r\n",
        "<p>Main HTML content</p>\r\n",
        "--=_Part_1_2--\r\n",
        "--=_Part_1\r\n",
        "Content-Type: text/plain; charset=utf-8\r\n\r\n",
        "--- Unsubscribe footer ---\r\n",
        "--=_Part_1--\r\n"
    );
    let idx = parse_for_index(mixed_html_footer.as_bytes());
    assert_eq!(idx.subject, "Αλλαγή");
    assert!(idx.date.is_some());
    assert!(idx.body_text.contains("Main HTML content"), "HTML body lost: {:?}", idx.body_text);
    assert!(idx.body_text.contains("Unsubscribe footer"));

    // Review #9a: Greek UTF-8 split mid-codepoint across adjacent RFC 2047 Q-encoded words.
    // "Καλημέρα" first char 'Κ' = 0xCE 0x9A split across two words.
    let split_greek = concat!(
        "Message-ID: <greek@example.test>\r\n",
        "Subject: =?UTF-8?Q?=CE?= =?UTF-8?Q?=9A=CE=B1=CE=BB=CE=B7=CE=BC=CE=AD=CF=81=CE=B1?=\r\n\r\n",
        "hi\r\n"
    );
    let idx_greek = parse_for_index(split_greek.as_bytes());
    assert_eq!(idx_greek.subject, "Καλημέρα");
}

#[test]
fn mime_multipart_attachments_and_crypto_flags() {
    let raw = concat!(
        "Message-ID: <m1@example.test>\r\n",
        "From: Alice <alice@example.test>\r\n",
        "To: Bob <bob@example.test>\r\n",
        "Subject: Report\r\n",
        "Date: Fri, 04 Dec 2026 12:00:00 +0000\r\n",
        "Content-Type: multipart/mixed; boundary=\"bnd\"\r\n\r\n",
        "--bnd\r\n",
        "Content-Type: text/plain; charset=utf-8\r\n\r\n",
        "Hello body\r\n",
        "--bnd\r\n",
        "Content-Type: application/pdf; name=\"doc.pdf\"\r\n",
        "Content-Disposition: attachment; filename=\"doc.pdf\"\r\n",
        "Content-Transfer-Encoding: base64\r\n\r\n",
        "JVBERi0xLjQ=\r\n",
        "--bnd--\r\n"
    );
    let idx = parse_for_index(raw.as_bytes());
    assert_eq!(idx.message_id, "m1@example.test");
    assert_eq!(idx.from_name, "Alice");
    assert!(idx.has_attach);
    assert!(!idx.encrypted);
    assert!(!idx.signed);
    assert!(idx.body_text.contains("Hello body"));

    let shown = parse_for_show(raw.as_bytes());
    assert_eq!(shown.attachments.len(), 1);
    assert_eq!(shown.attachments[0].name, "doc.pdf");
    assert_eq!(shown.attachments[0].mime_type, "application/pdf");
    assert_eq!(shown.attachments[0].size, 8);

    let extracted = extract_part(raw.as_bytes(), shown.attachments[0].part).expect("part");
    assert_eq!(extracted.name, "doc.pdf");
    assert_eq!(extracted.data, b"%PDF-1.4");

    let signed_raw = "Content-Type: multipart/signed; boundary=s\r\n\r\n--s\r\nContent-Type: text/plain\r\n\r\nhi\r\n--s--\r\n";
    assert!(parse_for_index(signed_raw.as_bytes()).signed);

    let enc_raw = "Content-Type: multipart/encrypted; boundary=e\r\n\r\n--e\r\nContent-Type: application/pgp-encrypted\r\n\r\nVersion: 1\r\n--e--\r\n";
    assert!(parse_for_index(enc_raw.as_bytes()).encrypted);
}

#[test]
fn maildir_flags_ignore_and_pure_rename_planner() {
    let ignores = IgnoreSet::new(&[
        "2013-07".into(),
        "/^\\.notmuch\\.corrupt-1$/".into(),
        "/^\\.#/".into(),
    ]);
    assert!(ignores.is_ignored(".notmuch"));
    assert!(ignores.is_ignored("bin"));
    assert!(ignores.is_ignored("2013-07"));
    assert!(ignores.is_ignored(".notmuch.corrupt-1"));
    assert!(ignores.is_ignored(".#draft"));
    assert!(ignores.is_ignored("foo~"));
    assert!(!ignores.is_ignored("Inbox"));

    let p_unread = Path::new("/mail/Inbox/cur/1700000000.1,U=42:2,F");
    let tags = tags_from_maildir_flags(p_unread);
    assert!(tags.contains(&"unread"));
    assert!(tags.contains(&"flagged"));

    // Marking read + replied + keeping existing D flag preserves ,U=42 and sorts flags.
    let p_draft = Path::new("/mail/Inbox/cur/1700000000.1,U=42:2,D");
    let renamed = plan_flag_rename(
        p_draft,
        &["flagged".into(), "replied".into()],
    )
    .expect("should rename");
    assert_eq!(
        renamed,
        PathBuf::from("/mail/Inbox/cur/1700000000.1,U=42:2,DFRS")
    );

    // Moving from new/ to cur/ when read.
    let p_new = Path::new("/mail/Inbox/new/1700000000.2,U=99");
    let renamed_new = plan_flag_rename(p_new, &[]).expect("moves to cur");
    assert_eq!(
        renamed_new,
        PathBuf::from("/mail/Inbox/cur/1700000000.2,U=99:2,S")
    );

    // No-op when flags already match.
    let p_same = Path::new("/mail/Inbox/cur/1700000000.1:2,RS");
    assert_eq!(plan_flag_rename(p_same, &["replied".into()]), None);
}

#[test]
fn query_parser_dates_and_compiler() {
    let now = 1_796_450_400; // 2026-12-05T06:00:00Z
    let b_today = parse_date_range("today", now, 0).expect("today");
    assert!(b_today.start.unwrap() <= now && now <= b_today.end.unwrap());
    let b_7d = parse_date_range("7d..", now, 0).expect("7d..");
    assert_eq!(b_7d.start, Some(now - 7 * 86_400));
    assert_eq!(b_7d.end, None);
    let b_cal = parse_date_range("2026-11-01..2026-12-01", now, 0).expect("calendar range");
    assert!(b_cal.start.unwrap() < b_cal.end.unwrap());
    assert!(parse_date_range("not-a-date", now, 0).is_err());

    assert_eq!(parse_query("*").unwrap(), Expr::All);
    assert_eq!(
        parse_query("tag:inbox and (from:alice or subject:\"hello world\") not tag:muted").unwrap(),
        Expr::And(vec![
            Expr::Term(Term::Tag("inbox".into())),
            Expr::Or(vec![
                Expr::Term(Term::From("alice".into())),
                Expr::Term(Term::Subject("hello world".into())),
            ]),
            Expr::Not(Box::new(Expr::Term(Term::Tag("muted".into())))),
        ])
    );

    assert!(parse_query("").is_err());
    assert!(parse_query("(tag:inbox").is_err());
    assert!(parse_query("thread:abc").is_err());
    assert!(parse_query("\"unclosed").is_err());

    // Direct fast paths
    assert!(matches!(compile_search("*", now, 0).unwrap(), CompiledSearch::Direct(r) if r.from == "threads"));
    assert!(matches!(compile_search("tag:inbox", now, 0).unwrap(), CompiledSearch::Direct(r) if r.from == "thread_tag_rows"));
    // Pure FTS fast path
    assert!(matches!(compile_search("from:alice emacs", now, 0).unwrap(), CompiledSearch::FtsFast { excl_mask: 7, .. }));
    // Excluded tag named -> removed from excl_mask
    let (sql_spam, args_spam) = compile_message_where("tag:spam", now, 0, true).unwrap();
    assert!(sql_spam.contains("excluded_mask"));
    // spam=1 named, so only deleted(2)|muted(4) = 6 remain excluded
    assert_eq!(args_spam.last().unwrap().to_json(), json!(6));
}

#[test]
fn index_threading_show_spill_and_parts() {
    let tmp = TempDir::new().expect("tempdir");
    let mail_root = tmp.path().join("Mail");
    let db_path = tmp.path().join("index.sqlite");
    let scratch_tmp = tmp.path().join("tmp");

    let _f1 = write_msg(
        &mail_root,
        "Inbox/cur",
        "1000.1,U=1:2,",
        "Message-ID: <root@example.test>\r\n\
         From: Alice <alice@example.test>\r\n\
         To: Bob <bob@example.test>\r\n\
         Subject: Thread Subject\r\n\
         Date: Mon, 01 Dec 2026 10:00:00 +0000\r\n\r\n\
         First message with unique_keyword_alpha.\r\n",
    );
    let _f2 = write_msg(
        &mail_root,
        "Inbox/cur",
        "1001.2,U=2:2,S",
        "Message-ID: <reply@example.test>\r\n\
         In-Reply-To: <root@example.test>\r\n\
         From: Bob <bob@example.test>\r\n\
         To: Alice <alice@example.test>\r\n\
         Subject: Re: Thread Subject\r\n\
         Date: Mon, 01 Dec 2026 11:00:00 +0000\r\n\r\n\
         Reply body.\r\n",
    );
    let big_body = "x".repeat(MAX_INLINE_BODY_BYTES + 1024);
    let big_raw = format!(
        "Message-ID: <big@example.test>\r\n\
         From: Carol <carol@example.test>\r\n\
         To: Bob <bob@example.test>\r\n\
         Subject: Huge Mail\r\n\
         Date: Tue, 02 Dec 2026 09:00:00 +0000\r\n\
         Content-Type: multipart/mixed; boundary=\"b\"\r\n\r\n\
         --b\r\nContent-Type: text/plain\r\n\r\n{big_body}\r\n\
         --b\r\nContent-Type: application/octet-stream; name=\"a.bin\"\r\n\
         Content-Disposition: attachment; filename=\"a.bin\"\r\n\
         Content-Transfer-Encoding: base64\r\n\r\nAQIDBA==\r\n--b--\r\n"
    );
    let _f3 = write_msg(&mail_root, "Inbox/cur", "1002.3,U=3:2,S", &big_raw);

    let cfg = MailConfig {
        root: mail_root.to_string_lossy().into_owned(),
        ignore: Vec::new(),
        readonly: false,
        accounts: Vec::new(),
        extra: serde_json::Map::new(),
    };
    let mut conn = open_writer(&db_path).expect("open db");
    let stats = index_maildir(&mut conn, &cfg, |_, _| {}).expect("index");
    assert_eq!(stats.messages_added, 3);

    let fast = FastIndex::load(&conn).expect("fast index");
    assert_eq!(execute_count(&conn, Some(&fast), "*", Clock { now: 1_800_000_000, utc_offset: 0 }).unwrap(), 2);
    assert_eq!(
        execute_count(&conn, Some(&fast), "unique_keyword_alpha", Clock { now: 1_800_000_000, utc_offset: 0 }).unwrap(),
        1
    );

    let search_all = execute_search(&mut conn, Some(&fast), "*", Clock { now: 1_800_000_000, utc_offset: 0 }, 1, None).unwrap();
    let p1 = read_thread_page(&conn, &search_all, 1).unwrap();
    assert_eq!(p1.len(), 1);
    assert_eq!(p1[0].subject, "Huge Mail");
    assert_eq!(p1[0].attach, 1);

    let p2 = read_thread_page_after(&conn, &search_all, p1[0].newest, p1[0].id, 10).unwrap();
    assert_eq!(p2.len(), 1);
    assert_eq!(p2[0].subject, "Thread Subject");
    assert_eq!(p2[0].authors, "Alice, Bob");
    assert_eq!(p2[0].total, 2);
    assert_eq!(p2[0].unread, 1);

    let big_msgs = show_thread(&conn, p1[0].id, &scratch_tmp).unwrap();
    assert_eq!(big_msgs.len(), 1);
    assert!(big_msgs[0].body.is_none());
    let body_file = big_msgs[0].body_file.as_ref().expect("body_file");
    assert_eq!(std::fs::read_to_string(body_file).unwrap().len(), big_body.len());
    let att_part = big_msgs[0].attachments[0].part;
    let extracted_path = extract_message_part(&conn, big_msgs[0].id, att_part, &scratch_tmp).unwrap();
    assert_eq!(std::fs::read(extracted_path).unwrap(), vec![1, 2, 3, 4]);
}

#[test]
fn tag_renames_notmuch_import_and_incremental_rescan() {
    let tmp = TempDir::new().expect("tempdir");
    let mail_root = tmp.path().join("Mail");
    let db_path = tmp.path().join("index.sqlite");
    let scratch_tmp = tmp.path().join("tmp");

    let f1 = write_msg(
        &mail_root,
        "Inbox/cur",
        "1000.1,U=1:2,",
        "Message-ID: <root@example.test>\r\n\
         From: Alice <alice@example.test>\r\n\
         To: Bob <bob@example.test>\r\n\
         Subject: Thread Subject\r\n\
         Date: Mon, 01 Dec 2026 10:00:00 +0000\r\n\r\nHello.\r\n",
    );
    let _f2 = write_msg(
        &mail_root,
        "Inbox/cur",
        "1002.3,U=3:2,S",
        "Message-ID: <other@example.test>\r\n\
         From: Carol <carol@example.test>\r\n\
         To: Bob <bob@example.test>\r\n\
         Subject: Other\r\n\
         Date: Tue, 02 Dec 2026 09:00:00 +0000\r\n\r\nOther.\r\n",
    );

    let cfg = MailConfig {
        root: mail_root.to_string_lossy().into_owned(),
        ignore: Vec::new(),
        readonly: false,
        accounts: Vec::new(),
        extra: serde_json::Map::new(),
    };
    let mut conn = open_writer(&db_path).expect("open db");
    index_maildir(&mut conn, &cfg, |_, _| {}).expect("index");

    // Tagging with readonly=true does NOT rename file on disk.
    let readonly_res = apply_tags(
        &mut conn,
        "id:root@example.test",
        &["flagged".into()],
        &["unread".into()],
        1_800_000_000,
        0,
        true,
    )
    .unwrap();
    assert_eq!(readonly_res.messages_changed, 1);
    assert!(f1.exists(), "readonly must not rename file on disk");

    // Tagging with readonly=false renames file on disk to :2,FRS.
    let writable_res = apply_tags(
        &mut conn,
        "id:root@example.test",
        &["replied".into()],
        &[],
        1_800_000_000,
        0,
        false,
    )
    .unwrap();
    assert_eq!(writable_res.messages_changed, 1);
    assert!(!f1.exists(), "original filename should be renamed");
    assert!(mail_root.join("Inbox/cur/1000.1,U=1:2,FRS").exists());

    // Import notmuch dump: drops jev-* and new, applies spam exclusion.
    let dump = "#notmuch-dump batch-tag:3 config,properties,tags\n\
                +inbox +jev-filtered +new +custom -- id:root@example.test\n\
                +spam -- id:other@example.test\n";
    assert_eq!(
        parse_notmuch_dump_line("+inbox +jev-x +new -- id:a%20b").unwrap(),
        ("a b".into(), vec!["inbox".into()])
    );
    assert_eq!(
        parse_notmuch_dump_line("+a+b%2Cc +%C3%A9%zz -- id:bad%FF%4").unwrap(),
        ("bad�%4".into(), vec!["a+b,c".into(), "é%zz".into()])
    );
    assert_eq!(
        parse_notmuch_dump_line(" -- id:untagged@example.test").unwrap(),
        ("untagged@example.test".into(), Vec::<String>::new())
    );
    let imp = import_notmuch_dump(&mut conn, Cursor::new(dump)).unwrap();
    assert_eq!(imp.messages_matched, 2);
    let fast2 = FastIndex::load(&conn).unwrap();
    assert_eq!(execute_count(&conn, Some(&fast2), "*", Clock { now: 1_800_000_000, utc_offset: 0 }).unwrap(), 1);
    assert_eq!(execute_count(&conn, Some(&fast2), "tag:spam", Clock { now: 1_800_000_000, utc_offset: 0 }).unwrap(), 1);

    // Incremental rescan picks up a newly added reply and merges it into the existing thread.
    std::thread::sleep(std::time::Duration::from_millis(20));
    let _f3 = write_msg(
        &mail_root,
        "Inbox/new",
        "1003.4,U=4",
        "Message-ID: <reply2@example.test>\r\n\
         References: <root@example.test>\r\n\
         From: Dave <dave@example.test>\r\n\
         To: Alice <alice@example.test>\r\n\
         Subject: Re: Thread Subject\r\n\
         Date: Wed, 03 Dec 2026 12:00:00 +0000\r\n\r\nReply.\r\n",
    );
    let inc = index_maildir(&mut conn, &cfg, |_, _| {}).unwrap();
    assert_eq!(inc.messages_added, 1);
    assert_eq!(inc.changed_threads.len(), 1);
    let msgs_in_thread = show_thread(&conn, inc.changed_threads[0], &scratch_tmp).unwrap();
    assert_eq!(msgs_in_thread.len(), 2);
}

#[test]
fn incremental_rescan_rename_preserves_message_id_and_user_tags() {
    let tmp = TempDir::new().expect("tempdir");
    let mail_root = tmp.path().join("Mail");
    let db_path = tmp.path().join("index.sqlite");
    let scratch_tmp = tmp.path().join("tmp");

    let orig = write_msg(
        &mail_root,
        "Inbox/new",
        "2000.1,U=10",
        "Message-ID: <rename-keep@example.test>\r\n\
         From: Alice <alice@example.test>\r\n\
         To: Bob <bob@example.test>\r\n\
         Subject: Keep Tags On Rename\r\n\
         Date: Mon, 01 Dec 2026 10:00:00 +0000\r\n\r\nBody.\r\n",
    );
    let cfg = MailConfig {
        root: mail_root.to_string_lossy().into_owned(),
        ignore: Vec::new(),
        readonly: false,
        accounts: Vec::new(),
        extra: serde_json::Map::new(),
    };
    let mut conn = open_writer(&db_path).expect("open db");
    index_maildir(&mut conn, &cfg, |_, _| {}).expect("initial index");

    apply_tags(
        &mut conn,
        "id:rename-keep@example.test",
        &["custom-tag".into(), "project-x".into()],
        &[],
        1_800_000_000,
        0,
        true,
    )
    .expect("add custom tags");
    let orig_id: i64 = conn
        .query_row(
            "SELECT id FROM messages WHERE message_id = 'rename-keep@example.test'",
            [],
            |r| r.get(0),
        )
        .expect("orig id");
    let orig_thread: i64 = conn
        .query_row(
            "SELECT thread_id FROM messages WHERE id = ?1",
            [orig_id],
            |r| r.get(0),
        )
        .expect("orig tid");

    // Simulate sync/client moving new/ -> cur/ and setting S+F flags.
    std::thread::sleep(std::time::Duration::from_millis(20));
    let cur_dir = mail_root.join("Inbox/cur");
    std::fs::create_dir_all(&cur_dir).unwrap();
    let moved = cur_dir.join("2000.1,U=10:2,FS");
    std::fs::rename(&orig, &moved).unwrap();

    let stats = index_maildir(&mut conn, &cfg, |_, _| {}).expect("rescan");
    assert_eq!(stats.messages_added, 0);
    assert_eq!(stats.files_removed, 1);

    let after_id: i64 = conn
        .query_row(
            "SELECT id FROM messages WHERE message_id = 'rename-keep@example.test'",
            [],
            |r| r.get(0),
        )
        .expect("id after rename");
    assert_eq!(after_id, orig_id, "message id must be preserved across rename");

    let msgs = show_thread(&conn, orig_thread, &scratch_tmp).expect("show");
    assert_eq!(msgs.len(), 1);
    assert!(msgs[0].tags.contains(&"custom-tag".to_owned()));
    assert!(msgs[0].tags.contains(&"project-x".to_owned()));
    assert!(msgs[0].tags.contains(&"flagged".to_owned()));
    assert!(!msgs[0].tags.contains(&"unread".to_owned()));
    assert_eq!(msgs[0].path, moved.to_string_lossy());
}

#[test]
fn incremental_threading_exact_refs_no_wildcard_or_substring_false_merge() {
    let tmp = TempDir::new().expect("tempdir");
    let mail_root = tmp.path().join("Mail");
    let db_path = tmp.path().join("index.sqlite");

    // Seed messages with IDs containing '_' and long IDs that contain a short ID as substring.
    let _f1 = write_msg(
        &mail_root,
        "Inbox/cur",
        "3000.1:2,S",
        "Message-ID: <child_ref@example.test>\r\n\
         In-Reply-To: <0123@example.test>\r\n\
         References: <foox1@example.test>\r\n\
         From: Alice <alice@example.test>\r\n\
         To: Bob <bob@example.test>\r\n\
         Subject: Thread A\r\n\
         Date: Mon, 01 Dec 2026 10:00:00 +0000\r\n\r\nA.\r\n",
    );
    let _f2 = write_msg(
        &mail_root,
        "Inbox/cur",
        "3001.2:2,S",
        "Message-ID: <orphan-child@example.test>\r\n\
         In-Reply-To: <late-parent@example.test>\r\n\
         From: Bob <bob@example.test>\r\n\
         To: Alice <alice@example.test>\r\n\
         Subject: Re: Late Parent\r\n\
         Date: Mon, 01 Dec 2026 11:00:00 +0000\r\n\r\nChild arrived first.\r\n",
    );
    let cfg = MailConfig {
        root: mail_root.to_string_lossy().into_owned(),
        ignore: Vec::new(),
        readonly: true,
        accounts: Vec::new(),
        extra: serde_json::Map::new(),
    };
    let mut conn = open_writer(&db_path).expect("open db");
    index_maildir(&mut conn, &cfg, |_, _| {}).expect("initial index");

    // Incremental arrivals:
    // 1) <123@example.test> is a substring of <0123@example.test> -> MUST NOT merge with Thread A.
    // 2) <foo_1@example.test> has SQL '_' wildcard matching <foox1@example.test> -> MUST NOT merge.
    // 3) <late-parent@example.test> is exact parent of <orphan-child@example.test> -> MUST merge.
    std::thread::sleep(std::time::Duration::from_millis(20));
    let _f3 = write_msg(
        &mail_root,
        "Inbox/cur",
        "3002.3:2,S",
        "Message-ID: <123@example.test>\r\n\
         From: Carol <carol@example.test>\r\n\
         To: Bob <bob@example.test>\r\n\
         Subject: Substring ID\r\n\
         Date: Mon, 01 Dec 2026 12:00:00 +0000\r\n\r\nSub.\r\n",
    );
    let _f4 = write_msg(
        &mail_root,
        "Inbox/cur",
        "3003.4:2,S",
        "Message-ID: <foo_1@example.test>\r\n\
         From: Dave <dave@example.test>\r\n\
         To: Bob <bob@example.test>\r\n\
         Subject: Underscore ID\r\n\
         Date: Mon, 01 Dec 2026 12:05:00 +0000\r\n\r\nUnder.\r\n",
    );
    let _f5 = write_msg(
        &mail_root,
        "Inbox/cur",
        "3004.5:2,S",
        "Message-ID: <late-parent@example.test>\r\n\
         From: Alice <alice@example.test>\r\n\
         To: Bob <bob@example.test>\r\n\
         Subject: Late Parent\r\n\
         Date: Mon, 01 Dec 2026 09:00:00 +0000\r\n\r\nParent arrived later.\r\n",
    );
    index_maildir(&mut conn, &cfg, |_, _| {}).expect("incremental index");

    let tid_of = |mid: &str| -> i64 {
        conn.query_row(
            "SELECT thread_id FROM messages WHERE message_id = ?1",
            [mid],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_ne!(tid_of("123@example.test"), tid_of("child_ref@example.test"));
    assert_ne!(tid_of("foo_1@example.test"), tid_of("child_ref@example.test"));
    assert_eq!(
        tid_of("late-parent@example.test"),
        tid_of("orphan-child@example.test")
    );
}

#[test]
fn daemon_socket_protocol_single_instance_and_error_resilience() {
    let tmp = TempDir::new().expect("tempdir");
    let mail_root = tmp.path().join("Mail");
    let _f1 = write_msg(
        &mail_root,
        "Inbox/cur",
        "2000.1:2,",
        "Message-ID: <sock1@example.test>\r\n\
         From: Eve <eve@example.test>\r\n\
         To: Frank <frank@example.test>\r\n\
         Subject: Socket Protocol Test\r\n\
         Date: Thu, 04 Dec 2026 08:00:00 +0000\r\n\r\n\
         Body mentions searchable_token_xyz.\r\n",
    );

    let paths = ServerPaths {
        index_path: tmp.path().join("data/index.sqlite"),
        socket_path: tmp.path().join("run/romacs/services/mail.sock"),
        tmp_dir: tmp.path().join("run/romacs/mail/tmp"),
    };

    let handle = start_server(paths.clone())
        .expect("start server")
        .expect("first server should bind");

    // Socket directory must have mode 0700.
    let dir_mode = std::fs::metadata(paths.socket_path.parent().unwrap())
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(dir_mode, 0o700);

    // Second start_server sees live socket and returns None (CLI exits 0).
    assert!(start_server(paths.clone()).unwrap().is_none());

    let mut client = MailClient::connect(&paths.socket_path).expect("connect");
    assert_eq!(client.hello().hello, "romacs-mail");
    assert_eq!(client.hello().version, [1, 1]);
    assert_eq!(client.hello().max_line, MAX_LINE_BYTES);

    // Configure with the f095911af account schema (per-folder modes, auth-source pass)
    // and readonly=true; daemon stores the JSON verbatim and exposes root/ignore/readonly.
    let acct_json = json!({
        "name": "Work",
        "address": "me@example.org",
        "display": "Me",
        "maildir": "Work",
        "smtp": {"host": "smtp.example.org", "port": 587, "tls": "starttls",
                 "user": "me@example.org", "pass": null},
        "imap": {"host": "imap.example.org", "port": 993, "tls": "tls",
                 "user": "me@example.org", "pass": "mail/work",
                 "sync": "two-way", "folders": [["*", null]], "idle": "INBOX"},
        "sent": "Sent"
    });
    client
        .call(
            "configure",
            &json!({
                "root": mail_root.to_string_lossy(),
                "ignore": [],
                "readonly": true,
                "accounts": [acct_json]
            }),
        )
        .expect("configure");

    // Wait briefly for writer_loop to finish indexing the 1 message.
    let mut ready = false;
    for _ in 0..50 {
        let st = client.call("status", &json!({})).unwrap();
        if st["index"]["messages"].as_i64() == Some(1) && st["index"]["indexing"].is_null() {
            assert_eq!(st["accounts"][0]["name"], "Work");
            ready = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(ready, "daemon did not index message");

    // Stored config JSON preserves accounts verbatim.
    let stored = romacs_mail::db::schema::load_config(
        &romacs_mail::db::schema::open_reader(&paths.index_path).unwrap(),
    )
    .unwrap()
    .expect("stored config");
    assert!(stored.readonly);
    assert_eq!(stored.accounts.len(), 1);
    assert_eq!(stored.accounts[0]["imap"]["folders"], json!([["*", null]]));

    // Search + count + show + tag
    let cnt = client.call("count", &json!({ "query": "searchable_token_xyz" })).unwrap();
    assert_eq!(cnt["count"], 1);

    let srch = client.call("search", &json!({ "query": "tag:inbox" })).unwrap();
    assert_eq!(srch["from"], "thread_tag_rows");

    let tag_res = client
        .call(
            "tag",
            &json!({ "query": "id:sock1@example.test", "add": ["starred"], "remove": [] }),
        )
        .unwrap();
    assert_eq!(tag_res["messages"], 1);

    // send validates params; sync with no syncing accounts is a no-op, and an
    // unknown account is an error.
    let send_err = client.call("send", &json!({})).unwrap_err();
    assert_eq!(send_err.kind(), "invalid");
    assert_eq!(client.call("sync", &json!({})).unwrap(), json!({}));
    let sync_err = client.call("sync", &json!({ "account": "nope" })).unwrap_err();
    assert_eq!(sync_err.kind(), "invalid");

    // Bad query returns kind=query, connection stays open.
    let q_err = client.call("search", &json!({ "query": "(unclosed" })).unwrap_err();
    assert_eq!(q_err.kind(), "query");
    assert!(client.call("status", &json!({})).is_ok());

    assert_socket_error_resilience(&paths.socket_path);
    handle.stop();
}

fn socket_reply(reader: &mut impl BufRead, id: Value) -> Value {
    // A rescan can broadcast after sync returns. Notifications omit id, while
    // malformed requests get an explicit JSON null id.
    for line in reader.lines() {
        let frame: Value = serde_json::from_str(&line.unwrap()).unwrap();
        assert_eq!(frame["jsonrpc"], "2.0");
        if let Some(reply_id) = frame.get("id") {
            assert_eq!(reply_id, &id, "{frame}");
            return frame;
        }
        assert!(matches!(frame["method"].as_str(), Some("status" | "changed" | "arrived")), "{frame}");
        assert!(frame["params"].is_object() && frame.get("error").is_none() && frame.get("result").is_none());
    }
    panic!("missing reply for {id}");
}

#[test]
fn raw_socket_reply_distinguishes_notifications_from_null_ids() {
    use romacs_mail::model::MailError;
    use romacs_mail::proto::{format_error_line, format_event_line};

    let status = format_event_line("status", &json!({}));
    let error = format_error_line(&Value::Null, &MailError::Invalid("bad request".into()));
    let mut reader = Cursor::new(status + &error);
    let reply = socket_reply(&mut reader, Value::Null);
    assert_eq!(reply["error"]["data"]["kind"], "invalid");
}

fn assert_socket_error_resilience(socket_path: &Path) {
    let mut raw = UnixStream::connect(socket_path).unwrap();
    let mut raw_reader = BufReader::new(raw.try_clone().unwrap());
    let mut banner = String::new();
    raw_reader.read_line(&mut banner).unwrap();

    raw.write_all(b"{not valid json\n").unwrap();
    raw.flush().unwrap();
    let err_val = socket_reply(&mut raw_reader, Value::Null);
    assert_eq!(err_val["error"]["data"]["kind"], "invalid");

    let huge = format!("{}\n", "a".repeat(MAX_LINE_BYTES + 64));
    raw.write_all(huge.as_bytes()).unwrap();
    raw.flush().unwrap();
    let over_val = socket_reply(&mut raw_reader, Value::Null);
    assert_eq!(over_val["error"]["data"]["kind"], "invalid");

    raw.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"status\",\"params\":{}}\n")
        .unwrap();
    raw.flush().unwrap();
    let ok_val = socket_reply(&mut raw_reader, json!(7));
    assert_eq!(ok_val["result"]["index"]["messages"], 1);
}

#[test]
fn materialized_search_no_blind_eviction_replace_refresh_and_startup_clear() {
    let tmp = TempDir::new().expect("tempdir");
    let mail_root = tmp.path().join("Mail");
    let _f1 = write_msg(
        &mail_root,
        "Inbox/cur",
        "4000.1:2,",
        "Message-ID: <mat1@example.test>\r\n\
         From: Alice <alice@example.test>\r\n\
         To: Bob <bob@example.test>\r\n\
         Subject: Materialized Refresh\r\n\
         Date: Thu, 04 Dec 2026 08:00:00 +0000\r\n\r\n\
         Body with mat_token_unique.\r\n",
    );
    let paths = ServerPaths {
        index_path: tmp.path().join("data/index.sqlite"),
        socket_path: tmp.path().join("run/mail.sock"),
        tmp_dir: tmp.path().join("run/tmp"),
    };
    let handle = start_server(paths.clone()).unwrap().unwrap();
    let mut client = MailClient::connect(&paths.socket_path).unwrap();
    client
        .call(
            "configure",
            &json!({"root": mail_root.to_string_lossy(), "ignore": [], "readonly": true, "accounts": []}),
        )
        .unwrap();
    for _ in 0..50 {
        let st = client.call("status", &json!({})).unwrap();
        if st["index"]["messages"].as_i64() == Some(1) && st["index"]["indexing"].is_null() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }

    // Slot 1 stays alive even after 20 other materialized searches (no blind ring of 16).
    let s1 = client.call("search", &json!({"query": "mat_token_unique"})).unwrap();
    let sid1 = s1["search"].as_i64().expect("materialized search id");
    for _ in 0..20 {
        let _ = client.call("search", &json!({"query": "from:alice"})).unwrap();
    }
    let reader = romacs_mail::db::schema::open_reader(&paths.index_path).unwrap();
    let rows1 = read_thread_page(&reader, &serde_json::from_value(s1).unwrap(), 10).unwrap();
    assert_eq!(rows1.len(), 1, "slot 1 must not be evicted by later searches");

    // Archive/spam message, then re-run search with `replace: sid1` -> reuses slot and drops stale row.
    client
        .call(
            "tag",
            &json!({"query": "id:mat1@example.test", "add": ["spam"], "remove": []}),
        )
        .unwrap();
    let s1_refreshed = client
        .call("search", &json!({"query": "mat_token_unique", "replace": sid1}))
        .unwrap();
    assert_eq!(s1_refreshed["search"].as_i64(), Some(sid1));
    let rows_after =
        read_thread_page(&reader, &serde_json::from_value(s1_refreshed).unwrap(), 10).unwrap();
    assert!(rows_after.is_empty(), "replaced slot must drop spammed thread");

    // Switching materialized slot to direct query drops the old slot.
    let s_direct = client
        .call("search", &json!({"query": "tag:inbox", "replace": sid1}))
        .unwrap();
    assert!(s_direct.get("search").is_none());

    // Restarting the daemon clears leftover search_results rows on startup.
    drop(client);
    drop(reader);
    handle.stop();
    let handle2 = start_server(paths.clone()).unwrap().unwrap();
    let reader2 = romacs_mail::db::schema::open_reader(&paths.index_path).unwrap();
    let leftover: i64 = reader2
        .query_row("SELECT COUNT(*) FROM search_results", [], |r| r.get(0))
        .unwrap();
    assert_eq!(leftover, 0, "daemon startup must clear search_results");
    handle2.stop();
}

#[test]
fn local_timezone_dates_today_yesterday_and_calendar() {
    // 2026-12-04 23:00:00 UTC is 2026-12-05 01:00:00 in UTC+2 (+7200).
    let now_utc = days_from_civil(2026, 12, 4) * 86_400 + 23 * 3600;
    let utc_plus_2 = 2 * 3600;

    let today = parse_date_range("today", now_utc, utc_plus_2).expect("today");
    let dec5_start_utc = days_from_civil(2026, 12, 5) * 86_400 - utc_plus_2;
    let dec5_end_utc = days_from_civil(2026, 12, 6) * 86_400 - utc_plus_2 - 1;
    assert_eq!(today.start, Some(dec5_start_utc));
    assert_eq!(today.end, Some(dec5_end_utc));

    let yesterday = parse_date_range("yesterday", now_utc, utc_plus_2).expect("yesterday");
    assert_eq!(yesterday.start, Some(dec5_start_utc - 86_400));
    assert_eq!(yesterday.end, Some(dec5_start_utc - 1));

    let cal = parse_date_range("2026-12-05", now_utc, utc_plus_2).expect("cal");
    assert_eq!(cal, today);

    assert_eq!(parse_utc_offset_hhmm("+0200\n"), Some(7200));
    assert_eq!(parse_utc_offset_hhmm("-0530"), Some(-19_800));
    assert_eq!(parse_utc_offset_hhmm("bad"), None);
}

#[test]
fn show_enforces_total_line_budget_across_multiple_large_messages() {
    let tmp = TempDir::new().expect("tempdir");
    let mail_root = tmp.path().join("Mail");
    let body_chunk = "A".repeat(220 * 1024); // Under 256 KiB individually, 5x > 1 MiB total.
    for i in 0..5 {
        let irt = if i == 0 {
            String::new()
        } else {
            "In-Reply-To: <budget-0@example.test>\r\n".into()
        };
        let raw = format!(
            "Message-ID: <budget-{i}@example.test>\r\n\
             {irt}\
             From: Alice <alice@example.test>\r\n\
             To: Bob <bob@example.test>\r\n\
             Subject: Big Thread\r\n\
             Date: Thu, 04 Dec 2026 08:0{i}:00 +0000\r\n\r\n\
             {body_chunk}\r\n"
        );
        let _ = write_msg(&mail_root, "Inbox/cur", &format!("500{i}.{i}:2,S"), &raw);
    }

    let paths = ServerPaths {
        index_path: tmp.path().join("data/index.sqlite"),
        socket_path: tmp.path().join("run/mail.sock"),
        tmp_dir: tmp.path().join("run/tmp"),
    };
    let handle = start_server(paths.clone()).unwrap().unwrap();
    let mut client = MailClient::connect(&paths.socket_path).unwrap();
    client
        .call(
            "configure",
            &json!({"root": mail_root.to_string_lossy(), "ignore": [], "readonly": true, "accounts": []}),
        )
        .unwrap();
    for _ in 0..50 {
        let st = client.call("status", &json!({})).unwrap();
        if st["index"]["messages"].as_i64() == Some(5) && st["index"]["indexing"].is_null() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }

    let reader = romacs_mail::db::schema::open_reader(&paths.index_path).unwrap();
    let tid: i64 = reader
        .query_row("SELECT id FROM threads LIMIT 1", [], |r| r.get(0))
        .unwrap();
    let reply = client.call("show", &json!({"thread": tid})).expect("show fits under 1 MiB");
    let msgs = reply["messages"].as_array().expect("messages array");
    assert_eq!(msgs.len(), 5);
    let spilled: Vec<&Value> = msgs.iter().filter(|m| m["body_file"].is_string()).collect();
    assert!(!spilled.is_empty(), "at least one body must spill to fit 1 MiB line limit");
    for m in spilled {
        let path = m["body_file"].as_str().unwrap();
        assert!(std::fs::read_to_string(path).unwrap().len() >= 220 * 1024);
    }
    handle.stop();
}

#[test]
fn broadcast_keeps_slow_client_subscribed_after_full_queue() {
    let tmp = TempDir::new().expect("tempdir");
    let mail_root = tmp.path().join("Mail");
    let _ = write_msg(
        &mail_root,
        "Inbox/cur",
        "6000.1:2,S",
        "Message-ID: <slow@example.test>\r\n\
         From: Alice <alice@example.test>\r\n\
         To: Bob <bob@example.test>\r\n\
         Subject: Broadcast Test\r\n\
         Date: Thu, 04 Dec 2026 08:00:00 +0000\r\n\r\nHi.\r\n",
    );
    let paths = ServerPaths {
        index_path: tmp.path().join("data/index.sqlite"),
        socket_path: tmp.path().join("run/mail.sock"),
        tmp_dir: tmp.path().join("run/tmp"),
    };
    let handle = start_server(paths.clone()).unwrap().unwrap();
    let mut driver = MailClient::connect(&paths.socket_path).unwrap();
    driver
        .call(
            "configure",
            &json!({"root": mail_root.to_string_lossy(), "ignore": [], "readonly": true, "accounts": []}),
        )
        .unwrap();
    for _ in 0..50 {
        let st = driver.call("status", &json!({})).unwrap();
        if st["index"]["messages"].as_i64() == Some(1) && st["index"]["indexing"].is_null() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }

    // Slow listener connects and does not read while >260 changed events fire.
    let slow = UnixStream::connect(&paths.socket_path).unwrap();
    slow.set_read_timeout(Some(std::time::Duration::from_millis(200)))
        .unwrap();
    for i in 0..270 {
        let (add, rem) = if i % 2 == 0 {
            (vec!["ping"], vec![])
        } else {
            (vec![], vec!["ping"])
        };
        driver
            .call(
                "tag",
                &json!({"query": "id:slow@example.test", "add": add, "remove": rem}),
            )
            .unwrap();
    }

    // Drain queued lines on slow client.
    let mut slow_reader = BufReader::new(slow);
    let mut line = String::new();
    let mut drained = 0usize;
    loop {
        line.clear();
        match slow_reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => drained += 1,
        }
    }
    assert!(drained > 0);

    // Fire one more tag event after drain -> slow client MUST still receive it!
    driver
        .call(
            "tag",
            &json!({"query": "id:slow@example.test", "add": ["final-check"], "remove": []}),
        )
        .unwrap();
    line.clear();
    slow_reader
        .read_line(&mut line)
        .expect("slow client must stay subscribed after full queue");
    let ev: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(ev["method"], "changed");

    handle.stop();
}

#[test]
fn sent_copy_writes_atomic_cur_s_and_indexes_sent_only() {
    let tmp = TempDir::new().expect("tempdir");
    let mail_root = tmp.path().join("Mail");
    let db_path = tmp.path().join("index.sqlite");
    let scratch_tmp = tmp.path().join("tmp");

    let (sent_dir, rel_folder) = resolve_sent_folder(&mail_root, "Work", "Sent");
    assert_eq!(rel_folder, "Work/Sent");
    let raw = concat!(
        "Message-ID: <sent-copy-1@example.org>\r\n",
        "From: Me <me@example.org>\r\n",
        "To: Friend <friend@example.net>\r\n",
        "Subject: Sent Copy Test\r\n",
        "Date: Sat, 05 Dec 2026 07:00:00 +0000\r\n\r\n",
        "Sent body text.\r\n"
    );
    let cur_path = write_sent_maildir_copy(&sent_dir, raw.as_bytes()).expect("write sent copy");
    let fname = cur_path.file_name().unwrap().to_str().unwrap();
    assert!(cur_path.parent().unwrap().ends_with("cur"));
    assert!(fname.ends_with(":2,S"), "expected :2,S flag, got {fname}");
    assert!(std::fs::read_dir(sent_dir.join("tmp")).unwrap().next().is_none());

    let mut conn = open_writer(&db_path).expect("open db");
    let changed = index_sent_file(&mut conn, &cur_path, &rel_folder).expect("index sent");
    assert_eq!(changed.len(), 1);

    let fast = FastIndex::load(&conn).expect("fast");
    assert_eq!(execute_count(&conn, Some(&fast), "tag:sent", Clock { now: 1_800_000_000, utc_offset: 0 }).unwrap(), 1);
    assert_eq!(execute_count(&conn, Some(&fast), "tag:inbox", Clock { now: 1_800_000_000, utc_offset: 0 }).unwrap(), 0);
    assert_eq!(execute_count(&conn, Some(&fast), "tag:unread", Clock { now: 1_800_000_000, utc_offset: 0 }).unwrap(), 0);

    let msgs = show_thread(&conn, changed[0], &scratch_tmp).expect("show");
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0].tags, vec!["sent".to_owned()]);
}

#[test]
fn daemon_send_refuses_disallowed_and_keeps_serving_concurrently() {
    let bin = env!("CARGO_BIN_EXE_romacs-mail");
    let tmp = TempDir::new().expect("tempdir");
    let home = tmp.path().join("home");
    let run = tmp.path().join("run");
    let data = tmp.path().join("data");
    let mail_root = tmp.path().join("Mail");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&mail_root).unwrap();

    // Local TCP listener that pauses 150ms before replying without STARTTLS,
    // proving send runs on its own thread while the socket serves other RPCs.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().unwrap().port();
    let smtp_thread = std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            std::thread::sleep(std::time::Duration::from_millis(150));
            let _ = stream.write_all(b"220 mock.local ESMTP\r\n");
            let _ = stream.flush();
            let mut line = String::new();
            let mut rdr = BufReader::new(stream.try_clone().unwrap());
            let _ = rdr.read_line(&mut line);
            let _ = stream.write_all(b"250 mock.local\r\n");
            let _ = stream.flush();
        }
    });

    std::fs::write(
        home.join(".netrc"),
        format!("machine 127.0.0.1 login me@example.org port {port} password dummy\n"),
    )
    .unwrap();

    let sock = run.join("romacs/services/mail.sock");
    let mut child = KillOnDrop(
        std::process::Command::new(bin)
            .arg("serve")
            .env("HOME", &home)
            .env("XDG_RUNTIME_DIR", &run)
            .env("XDG_DATA_HOME", &data)
            .env("ROMACS_MAIL_ALLOW_RCPT", "allowed@example.org")
            .spawn()
            .expect("spawn romacs-mail serve"),
    );
    wait_for_daemon(&mut child.0, &sock);

    let mut client = MailClient::connect(&sock).expect("connect");
    assert!(client.hello().capabilities.iter().any(|c| c == "send"));
    client
        .call(
            "configure",
            &json!({
                "root": mail_root.to_string_lossy(),
                "ignore": [],
                "readonly": false,
                "accounts": [{
                    "name": "Test",
                    "address": "me@example.org",
                    "display": "Me",
                    "maildir": "Test",
                    "smtp": {"host": "127.0.0.1", "port": port, "tls": "starttls",
                             "user": "me@example.org", "pass": null},
                    "imap": null,
                    "sent": "Sent"
                }]
            }),
        )
        .expect("configure");

    // 1. Disallowed recipient refused before connect, spool file kept.
    let refused_spool = tmp.path().join("refused.eml");
    std::fs::write(
        &refused_spool,
        "From: me@example.org\nTo: blocked@example.invalid\nSubject: Refused\n\nHi\n",
    )
    .unwrap();
    let refused_err = client
        .call(
            "send",
            &json!({ "path": refused_spool.to_string_lossy(), "from": "me@example.org" }),
        )
        .unwrap_err();
    assert_eq!(refused_err.kind(), "refused");
    assert!(refused_spool.exists(), "spool must be kept on failure");

    // 2. Allowed recipient starts send on its own thread; status replies first on same socket.
    let slow_spool = tmp.path().join("slow.eml");
    std::fs::write(
        &slow_spool,
        "From: me@example.org\nTo: allowed@example.org\nSubject: Slow\n\nHi\n",
    )
    .unwrap();
    assert_concurrent_send_and_status(&sock, &slow_spool);

    let _ = smtp_thread.join();
}

/// A spawned daemon, killed and reaped when dropped, so a failing test
/// leaves no process behind.
struct KillOnDrop(std::process::Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Wait until the daemon `child` accepts connections on `sock`.  The bound
/// is generous: the first run of a freshly linked binary can take seconds
/// to start (macOS scans it before it runs).  A daemon that exits fails at
/// once.
fn wait_for_daemon(child: &mut std::process::Child, sock: &Path) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while std::time::Instant::now() < deadline {
        if UnixStream::connect(sock).is_ok() {
            return;
        }
        if let Some(status) = child.try_wait().expect("poll daemon") {
            panic!("daemon exited before its socket appeared: {status}");
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    panic!("daemon socket did not appear within 30 s");
}

fn assert_concurrent_send_and_status(sock: &Path, slow_spool: &Path) {
    let mut raw = UnixStream::connect(sock).unwrap();
    let mut rdr = BufReader::new(raw.try_clone().unwrap());
    let mut line = String::new();
    rdr.read_line(&mut line).unwrap();

    let send_req = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":10,\"method\":\"send\",\"params\":{{\"path\":{},\"from\":\"me@example.org\"}}}}\n",
        serde_json::to_string(&slow_spool.to_string_lossy()).unwrap()
    );
    let status_req = "{\"jsonrpc\":\"2.0\",\"id\":11,\"method\":\"status\",\"params\":{}}\n";
    raw.write_all(send_req.as_bytes()).unwrap();
    raw.write_all(status_req.as_bytes()).unwrap();
    raw.flush().unwrap();

    let mut replies = Vec::new();
    while replies.len() < 2 {
        line.clear();
        rdr.read_line(&mut line).unwrap();
        let val: Value = serde_json::from_str(&line).unwrap();
        if val.get("id").is_some() {
            replies.push(val);
        }
    }
    assert_eq!(replies[0]["id"], 11, "status must answer while send is in flight");
    assert_eq!(replies[1]["id"], 10);
    assert_eq!(replies[1]["error"]["data"]["kind"], "smtp");
    assert!(slow_spool.exists(), "spool must be kept when SMTP fails");
}

fn seed_spam_fixture_maildir(mail_root: &Path) {
    for i in 0..4 {
        write_msg(
            mail_root,
            "Acct/Sent/cur",
            &format!("100{i}.1:2,S"),
            &format!(
                "Message-ID: <sent-{i}@example.org>\r\n\
                 From: Me <me@example.org>\r\n\
                 To: Alice <alice@example.org>\r\n\
                 Subject: Project roadmap discussion {i}\r\n\
                 Date: Mon, 01 Dec 2026 10:0{i}:00 +0000\r\n\r\n\
                 Reviewing the Rust compiler patch and unit tests for milestone {i}.\r\n"
            ),
        );
        write_msg(
            mail_root,
            "Acct/Inbox/cur",
            &format!("101{i}.1:2,S"),
            &format!(
                "Message-ID: <ham-{i}@example.org>\r\n\
                 From: Alice <alice@example.org>\r\n\
                 To: Me <me@example.org>\r\n\
                 Subject: Re: Project roadmap discussion {i}\r\n\
                 Date: Mon, 01 Dec 2026 11:0{i}:00 +0000\r\n\r\n\
                 Looks clean, the benchmark and Rust module layout passed review.\r\n"
            ),
        );
    }
    for i in 0..6 {
        write_msg(
            mail_root,
            "Acct/[Gmail]/Spam/cur",
            &format!("102{i}.1:2,S"),
            &format!(
                "Message-ID: <spam-{i}@promo.invalid>\r\n\
                 Authentication-Results: mx.example.org; dkim=fail; spf=fail; dmarc=fail\r\n\
                 From: Winner <promo{i}@casino-jackpot.invalid>\r\n\
                 To: Me <me@example.org>\r\n\
                 Subject: Urgent casino jackpot bonus winner {i}\r\n\
                 Date: Mon, 01 Dec 2026 12:0{i}:00 +0000\r\n\r\n\
                 Claim your free crypto casino jackpot bonus now at https://claim.casino-jackpot.invalid/win?id={i}\r\n"
            ),
        );
    }
}

fn message_tags(conn: &rusqlite::Connection, mid: &str) -> Vec<String> {
    let mut stmt = conn
        .prepare(
            "SELECT t.tag FROM tags t JOIN messages m ON m.id = t.message_id
             WHERE m.message_id = ?1 ORDER BY t.tag",
        )
        .unwrap();
    stmt.query_map([mid], |r| r.get::<_, String>(0))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

#[test]
fn spam_filter_train_classify_on_arrival_and_tag_retrain_maildir() {
    let tmp = TempDir::new().expect("tempdir");
    let mail_root = tmp.path().join("Mail");
    let db_path = tmp.path().join("index.sqlite");
    seed_spam_fixture_maildir(&mail_root);

    let cfg = MailConfig {
        root: mail_root.to_string_lossy().into_owned(),
        ignore: Vec::new(),
        readonly: true,
        accounts: Vec::new(),
        extra: serde_json::Map::new(),
    };
    let mut conn = open_writer(&db_path).expect("open db");
    index_maildir(&mut conn, &cfg, |_, _| {}).expect("initial index");

    let stats = romacs_mail::spam::train_initial(&mut conn).expect("train");
    assert_eq!((stats.ham, stats.spam), (8, 6));
    assert!(stats.known_correspondents >= 1);

    // Deliver two new messages into Inbox: one obvious spam, one ham from Alice.
    std::thread::sleep(std::time::Duration::from_millis(20));
    let spam_file = write_msg(
        &mail_root,
        "Acct/Inbox/new",
        "2000.1",
        "Message-ID: <arrive-spam@promo.invalid>\r\n\
         Authentication-Results: mx.example.org; dkim=fail; spf=fail; dmarc=fail\r\n\
         From: Promo <deals@casino-jackpot.invalid>\r\n\
         To: Me <me@example.org>\r\n\
         Subject: Urgent casino jackpot bonus\r\n\
         Date: Tue, 02 Dec 2026 09:00:00 +0000\r\n\r\n\
         Claim your free crypto casino jackpot bonus at https://claim.casino-jackpot.invalid/now\r\n",
    );
    write_msg(
        &mail_root,
        "Acct/Inbox/new",
        "2001.2",
        "Message-ID: <arrive-ham@example.org>\r\n\
         From: Alice <alice@example.org>\r\n\
         To: Me <me@example.org>\r\n\
         Subject: Re: Project roadmap\r\n\
         Date: Tue, 02 Dec 2026 09:05:00 +0000\r\n\r\n\
         Ready to merge the Rust patch after unit tests.\r\n",
    );

    let inc = index_maildir(&mut conn, &cfg, |_, _| {}).expect("incremental");
    assert_eq!(inc.messages_added, 2);
    assert_eq!(message_tags(&conn, "arrive-spam@promo.invalid"), vec!["spam", "unread"]);
    assert_eq!(message_tags(&conn, "arrive-ham@example.org"), vec!["inbox", "unread"]);

    // Retrain via `tag` (`=` removes spam -> trains as ham; `!` adds spam -> moves back to spam).
    let before = romacs_mail::spam::load_corpus_counts(&conn).unwrap();
    apply_tags(
        &mut conn,
        "id:arrive-spam@promo.invalid",
        &["inbox".into()],
        &["spam".into()],
        1_800_000_000,
        0,
        true,
    )
    .unwrap();
    let after_ham = romacs_mail::spam::load_corpus_counts(&conn).unwrap();
    assert_eq!((after_ham.nham, after_ham.nspam), (before.nham + 1, before.nspam));

    // Renaming a user-tagged message on disk must NEVER re-classify it as spam.
    std::thread::sleep(std::time::Duration::from_millis(20));
    let moved = mail_root.join("Acct/Inbox/cur/2000.1:2,S");
    std::fs::rename(&spam_file, &moved).unwrap();
    index_maildir(&mut conn, &cfg, |_, _| {}).expect("rescan after rename");
    assert_eq!(message_tags(&conn, "arrive-spam@promo.invalid"), vec!["inbox"]);

    // Flip back to spam via `!` (`+spam -inbox`).
    apply_tags(
        &mut conn,
        "id:arrive-spam@promo.invalid",
        &["spam".into()],
        &["inbox".into()],
        1_800_000_000,
        0,
        true,
    )
    .unwrap();
    let after_flip = romacs_mail::spam::load_corpus_counts(&conn).unwrap();
    assert_eq!((after_flip.nham, after_flip.nspam), (before.nham, before.nspam + 1));
}

#[test]
fn sync_commit_arrived_excludes_caught_spam() {
    let tmp = TempDir::new().expect("tempdir");
    let mail_root = tmp.path().join("Mail");
    let db_path = tmp.path().join("index.sqlite");
    seed_spam_fixture_maildir(&mail_root);
    let cfg = MailConfig {
        root: mail_root.to_string_lossy().into_owned(),
        readonly: true,
        ..MailConfig::default()
    };
    let mut conn = open_writer(&db_path).expect("open db");
    index_maildir(&mut conn, &cfg, |_, _| {}).expect("initial index");
    romacs_mail::spam::train_initial(&mut conn).expect("train");

    let spam_path = write_msg(
        &mail_root,
        "Acct/Inbox/new",
        "3000.1",
        "Message-ID: <sync-spam@promo.invalid>\r\n\
         Authentication-Results: mx.example.org; dkim=fail; spf=fail; dmarc=fail\r\n\
         From: Promo <deals@casino-jackpot.invalid>\r\n\
         To: Me <me@example.org>\r\n\
         Subject: Urgent casino jackpot bonus\r\n\r\n\
         Claim your free crypto casino jackpot bonus at https://claim.casino-jackpot.invalid/now\r\n",
    );
    let ham_path = write_msg(
        &mail_root,
        "Acct/Inbox/new",
        "3001.2",
        "Message-ID: <sync-ham@example.org>\r\n\
         From: Alice <alice@example.org>\r\n\
         To: Me <me@example.org>\r\n\
         Subject: Re: Project roadmap\r\n\r\n\
         Ready to merge the Rust patch after unit tests.\r\n",
    );
    let mut commit = romacs_mail::sync::store::SyncCommit {
        account: "Acct".into(),
        folder: "INBOX".into(),
        local_folder: "Acct/Inbox".into(),
        uidvalidity: 1,
        highest: 2,
        new_files: vec![spam_path, ham_path],
        ..romacs_mail::sync::store::SyncCommit::default()
    };
    let out = romacs_mail::sync::store::apply_commit(&mut conn, &cfg, &mut commit).expect("commit");
    assert_eq!(out.inbox_arrivals, 1);
    assert_eq!(out.new_threads.len(), 1);
    assert_eq!(message_tags(&conn, "sync-spam@promo.invalid"), vec!["spam", "unread"]);
    assert_eq!(message_tags(&conn, "sync-ham@example.org"), vec!["inbox", "unread"]);
}

#[test]
fn tag_shown_skips_what_a_search_hides() {
    let tmp = TempDir::new().expect("tempdir");
    let mail_root = tmp.path().join("Mail");
    let db_path = tmp.path().join("index.sqlite");
    for (name, id) in [("1.1:2,S", "a"), ("2.2:2,S", "b"), ("3.3:2,S", "hidden")] {
        write_msg(
            &mail_root,
            "Inbox/cur",
            name,
            &format!(
                "Message-ID: <{id}@example.test>\r\nFrom: Ann <ann@example.test>\r\n\
                 Subject: {id}\r\nDate: Mon, 01 Dec 2026 10:00:00 +0000\r\n\r\nText.\r\n"
            ),
        );
    }
    let cfg = MailConfig {
        root: mail_root.to_string_lossy().into_owned(),
        ignore: Vec::new(),
        readonly: true,
        accounts: Vec::new(),
        extra: serde_json::Map::new(),
    };
    let mut conn = open_writer(&db_path).expect("open db");
    index_maildir(&mut conn, &cfg, |_, _| {}).expect("index");
    apply_tags(&mut conn, "id:hidden@example.test", &["spam".into()], &[], 0, 0, true).unwrap();

    // What the view shows: spam it does not name stays untouched.
    let shown = apply_tags_shown(&mut conn, "subject:a or subject:hidden", true, &["x".into()], &[], 0, 0, true).unwrap();
    assert_eq!(shown.messages_changed, 1);
    // Narrowed to a filter's rows, as `*' sends it under `/'.
    let within = apply_tags_shown(
        &mut conn,
        "(*) and (id:\"b@example.test\" or id:\"hidden@example.test\")",
        true,
        &["y".into()],
        &[],
        0,
        0,
        true,
    )
    .unwrap();
    assert_eq!(within.messages_changed, 1);
    // Naming spam shows it; and the plain tag still reaches everything.
    let named = apply_tags_shown(&mut conn, "tag:spam", true, &["z".into()], &[], 0, 0, true).unwrap();
    assert_eq!(named.messages_changed, 1);
    let all = apply_tags(&mut conn, "*", &["w".into()], &[], 0, 0, true).unwrap();
    assert_eq!(all.messages_changed, 3);
}

#[test]
fn sync_and_periodic_rescan_index_local_maildir_deliveries() {
    let tmp = TempDir::new().expect("tempdir");
    let mail_root = tmp.path().join("Mail");
    write_msg(
        &mail_root,
        "emacs-devel-archive/cur",
        "1001.1:2,S",
        "Message-ID: <seed@example.org>\r\n\
         From: Seed <seed@example.org>\r\n\
         Subject: Initial\r\n\
         Date: Mon, 01 Dec 2026 10:00:00 +0000\r\n\r\n\
         First indexed message.\r\n",
    );
    let paths = ServerPaths {
        index_path: tmp.path().join("index.sqlite"),
        socket_path: tmp.path().join("mail.sock"),
        tmp_dir: tmp.path().join("tmp"),
    };
    let handle = start_server_with_rescan(paths.clone(), std::time::Duration::from_secs(600))
        .expect("start")
        .expect("server handle");
    let mut client = MailClient::connect(&paths.socket_path).expect("connect");
    client
        .call(
            "configure",
            &json!({ "root": mail_root.to_string_lossy(), "ignore": [], "readonly": true, "accounts": [] }),
        )
        .expect("configure");
    let wait_count = |client: &mut MailClient, query: &str, expected: i64| -> bool {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while std::time::Instant::now() < deadline {
            let n = client
                .call("count", &json!({ "query": query }))
                .expect("count")
                .get("count")
                .and_then(Value::as_i64)
                .unwrap_or(-1);
            if n == expected {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        false
    };
    assert!(wait_count(&mut client, "*", 1));

    // External delivery after startup: `sync` triggers an incremental local rescan.
    let verbatim = "Someone should compare these models with the popular nonfree ones on typical jobs, and tell what they see.";
    write_msg(
        &mail_root,
        "emacs-devel-archive/cur",
        "1002.2:2,S",
        "Message-ID: <86fqwdijoj.fsf@gnu.org>\r\n\
         From: Eli Zaretskii <eliz@gnu.org>\r\n\
         Subject: Re: ELPA submission: vibe-spell\r\n\
         Date: Fri, 04 Dec 2026 09:33:48 +0200\r\n\r\n\
         Someone should compare these models with the popular\r\n\
         nonfree ones on typical jobs, and tell what they see.\r\n",
    );
    assert_eq!(client.call("sync", &json!({})).expect("sync"), json!({}));
    assert!(wait_count(&mut client, verbatim, 1));
    assert!(wait_count(&mut client, &format!("\"{verbatim}\""), 1));
    drop(client);
    handle.stop();

    // Automatic periodic rescan picks up external deliveries without calling `sync`.
    let handle2 = start_server_with_rescan(paths.clone(), std::time::Duration::from_millis(40))
        .expect("restart")
        .expect("server handle2");
    let mut client2 = MailClient::connect(&paths.socket_path).expect("connect2");
    assert!(wait_count(&mut client2, "*", 2));
    write_msg(
        &mail_root,
        "emacs-devel-archive/cur",
        "1003.3:2,S",
        "Message-ID: <periodic@gnu.org>\r\n\
         From: Ann <ann@gnu.org>\r\n\
         Subject: Periodic check\r\n\
         Date: Sat, 05 Dec 2026 09:33:48 +0200\r\n\r\n\
         Picked up automatically without manual sync.\r\n",
    );
    assert!(wait_count(&mut client2, "automatically", 1));
    // S3: an ignored dotfile changes dir mtime without adding messages; quiet periodic tick
    // must not leave `status.index.indexing` stuck on `0/0`.
    std::fs::write(mail_root.join("emacs-devel-archive/cur/.ignored"), b"x").expect("dotfile");
    std::thread::sleep(std::time::Duration::from_millis(120));
    let status = client2.call("status", &json!({})).expect("status");
    assert_eq!(status["index"]["indexing"], Value::Null);
    drop(client2);
    handle2.stop();
}

#[test]
fn staged_sync_delivery_stays_hidden_from_rescan_until_apply_commit() {
    let tmp = TempDir::new().expect("tempdir");
    let mail_root = tmp.path().join("Mail");
    let db_path = tmp.path().join("index.sqlite");
    let cfg = MailConfig {
        root: mail_root.to_string_lossy().into_owned(),
        ignore: Vec::new(),
        readonly: false,
        accounts: Vec::new(),
        extra: serde_json::Map::new(),
    };
    let mut conn = open_writer(&db_path).expect("open db");
    let staged = stage_delivery(
        &mail_root.join("Acct/Archive"),
        "4001.1",
        "",
        b"Message-ID: <staged@example.org>\r\n\
          From: Alice <alice@example.org>\r\n\
          To: Me <me@example.org>\r\n\
          Subject: Staged arrival\r\n\r\n\
          Must stay invisible in tmp until apply_commit.\r\n",
    )
    .expect("stage");
    let staged_dest = staged.dest.clone();
    let staged_tmp = staged.tmp.clone();
    // Local rescan must not see the staged `tmp/` file before `apply_commit`.
    let stats = index_maildir(&mut conn, &cfg, |_, _| {}).expect("rescan");
    assert_eq!(stats.messages_added, 0);
    assert_eq!(
        execute_count(&conn, None, "id:staged@example.org", Clock { now: 0, utc_offset: 0 }).unwrap(),
        0
    );

    let mut commit = romacs_mail::sync::store::SyncCommit {
        account: "Acct".into(),
        folder: "Archive".into(),
        local_folder: "Acct/Archive".into(),
        uidvalidity: 1,
        highest: 1,
        staged_files: vec![staged],
        ..romacs_mail::sync::store::SyncCommit::default()
    };
    let out = romacs_mail::sync::store::apply_commit(&mut conn, &cfg, &mut commit).expect("commit");
    assert_eq!(out.changed_threads.len(), 1);
    assert!(staged_dest.is_file());
    assert!(!staged_tmp.exists());
    assert_eq!(message_tags(&conn, "staged@example.org"), vec!["inbox", "unread"]);

    // S9: dropping an unpublished `StagedDelivery` removes its `tmp/` file automatically.
    let dropped = stage_delivery(&mail_root.join("Acct/Archive"), "4002.2", "", b"body\r\n").expect("stage2");
    let dropped_tmp = dropped.tmp.clone();
    assert!(dropped_tmp.is_file());
    drop(dropped);
    assert!(!dropped_tmp.exists());

    // S11: two-message commit where the second destination is blocked commits the published
    // first message with `sync_tags` and its UID row before returning the error, so a later
    // rescan cannot mis-tag it and a sync retry picks up the second message.
    let s1 = stage_delivery(
        &mail_root.join("Acct/Archive"),
        "4003.3",
        "S",
        b"Message-ID: <partial1@example.org>\r\nFrom: A <a@example.org>\r\nSubject: P1\r\n\r\nOne.\r\n",
    )
    .expect("s1");
    let s2 = stage_delivery(
        &mail_root.join("Acct/Archive"),
        "4004.4",
        "",
        b"Message-ID: <partial2@example.org>\r\nFrom: A <a@example.org>\r\nSubject: P2\r\n\r\nTwo.\r\n",
    )
    .expect("s2");
    // S12: pair existing `4001.1` as unread baseline, then include a server-only `\Seen` pull
    // alongside the failing delivery; skipped pulls must preserve the old baseline.
    let mut base_row = romacs_mail::sync::store::SyncCommit {
        account: "Acct".into(),
        folder: "Archive".into(),
        local_folder: "Acct/Archive".into(),
        uidvalidity: 1,
        highest: 1,
        rows: vec![romacs_mail::sync::plan::Pair {
            uid: 1,
            base: "4001.1".into(),
            flags: romacs_mail::sync::flags::Flags::EMPTY,
        }],
        ..romacs_mail::sync::store::SyncCommit::default()
    };
    romacs_mail::sync::store::apply_commit(&mut conn, &cfg, &mut base_row).expect("seed pair");
    let blocked_new = mail_root.join("Acct/Archive/new");
    std::fs::set_permissions(&blocked_new, std::fs::Permissions::from_mode(0o555)).expect("ro new");
    let mut partial = romacs_mail::sync::store::SyncCommit {
        account: "Acct".into(),
        folder: "Archive".into(),
        local_folder: "Acct/Archive".into(),
        uidvalidity: 1,
        highest: 4,
        rows: vec![
            romacs_mail::sync::plan::Pair {
                uid: 1,
                base: "4001.1".into(),
                flags: romacs_mail::sync::flags::Flags::from_letters("S"),
            },
            romacs_mail::sync::plan::Pair {
                uid: 3,
                base: "4003.3".into(),
                flags: romacs_mail::sync::flags::Flags::from_letters("S"),
            },
            romacs_mail::sync::plan::Pair {
                uid: 4,
                base: "4004.4".into(),
                flags: romacs_mail::sync::flags::Flags::EMPTY,
            },
        ],
        staged_files: vec![s1, s2],
        flag_pulls: vec![romacs_mail::sync::store::FlagPull {
            base: "4001.1".into(),
            path: staged_dest.clone(),
            flags: romacs_mail::sync::flags::Flags::from_letters("S"),
        }],
        ..romacs_mail::sync::store::SyncCommit::default()
    };
    let err = romacs_mail::sync::store::apply_commit(&mut conn, &cfg, &mut partial);
    std::fs::set_permissions(&blocked_new, std::fs::Permissions::from_mode(0o755)).expect("rw new");
    assert!(err.is_err());
    // Published prefix is already indexed with `inbox` and its UID pairing saved; highest stayed at 1.
    assert_eq!(message_tags(&conn, "partial1@example.org"), vec!["inbox"]);
    let st = romacs_mail::sync::store::load_folder(&conn, "Acct", "Archive")
        .expect("load")
        .expect("folder");
    assert_eq!(st.highest, 1);
    assert!(st.pairs.iter().any(|p| p.uid == 3));
    assert!(!st.pairs.iter().any(|p| p.uid == 4));
    // S12: `4001.1` kept its unread baseline, so next two-way plan pulls `\Seen` instead of clearing it.
    let p1 = st.pairs.iter().find(|p| p.uid == 1).expect("pair 1");
    assert_eq!(p1.flags, romacs_mail::sync::flags::Flags::EMPTY);
    let next_plan = romacs_mail::sync::plan::plan_folder(
        romacs_mail::net::SyncMode::TwoWay,
        &st,
        &[romacs_mail::sync::plan::RemoteMsg {
            uid: 1,
            flags: romacs_mail::sync::flags::Flags::from_letters("S"),
        }],
        &[romacs_mail::sync::local::LocalFile {
            base: "4001.1".into(),
            path: staged_dest,
            flags: romacs_mail::sync::flags::Flags::EMPTY,
        }],
    );
    assert_eq!(next_plan.flags.len(), 1);
    assert!(next_plan.flags[0].push_remove.is_empty());
    assert_eq!(next_plan.flags[0].local, Some(romacs_mail::sync::flags::Flags::from_letters("S")));
    // Periodic rescan preserves `partial1`'s `inbox` tag; retry commit delivers `partial2`.
    index_maildir(&mut conn, &cfg, |_, _| {}).expect("rescan after partial");
    assert_eq!(message_tags(&conn, "partial1@example.org"), vec!["inbox"]);
    let s2_retry = stage_delivery(
        &mail_root.join("Acct/Archive"),
        "4004.4",
        "",
        b"Message-ID: <partial2@example.org>\r\nFrom: A <a@example.org>\r\nSubject: P2\r\n\r\nTwo.\r\n",
    )
    .expect("s2 retry");
    let mut retry_commit = romacs_mail::sync::store::SyncCommit {
        account: "Acct".into(),
        folder: "Archive".into(),
        local_folder: "Acct/Archive".into(),
        uidvalidity: 1,
        highest: 4,
        rows: vec![romacs_mail::sync::plan::Pair {
            uid: 4,
            base: "4004.4".into(),
            flags: romacs_mail::sync::flags::Flags::EMPTY,
        }],
        staged_files: vec![s2_retry],
        ..romacs_mail::sync::store::SyncCommit::default()
    };
    romacs_mail::sync::store::apply_commit(&mut conn, &cfg, &mut retry_commit).expect("retry");
    assert_eq!(message_tags(&conn, "partial2@example.org"), vec!["inbox", "unread"]);

    // S16: partial first sync with no preseeded `sync_folders` row still persists initial folder
    // state (`highest = 0`) with published prefix pairings so retry does not re-adopt.
    let fresh_dir = mail_root.join("Acct/FirstSync");
    let f1 = stage_delivery(
        &fresh_dir,
        "6001.1",
        "S",
        b"Message-ID: <first1@example.org>\r\nFrom: F <f@example.org>\r\nSubject: F1\r\n\r\nOne.\r\n",
    )
    .expect("f1");
    let f2 = stage_delivery(
        &fresh_dir,
        "6002.2",
        "",
        b"Message-ID: <first2@example.org>\r\nFrom: F <f@example.org>\r\nSubject: F2\r\n\r\nTwo.\r\n",
    )
    .expect("f2");
    let fresh_new = fresh_dir.join("new");
    std::fs::set_permissions(&fresh_new, std::fs::Permissions::from_mode(0o555)).expect("ro fresh new");
    let mut first_partial = romacs_mail::sync::store::SyncCommit {
        account: "Acct".into(),
        folder: "FirstSync".into(),
        local_folder: "Acct/FirstSync".into(),
        uidvalidity: 99,
        highest: 2,
        rows: vec![
            romacs_mail::sync::plan::Pair {
                uid: 1,
                base: "6001.1".into(),
                flags: romacs_mail::sync::flags::Flags::from_letters("S"),
            },
            romacs_mail::sync::plan::Pair {
                uid: 2,
                base: "6002.2".into(),
                flags: romacs_mail::sync::flags::Flags::EMPTY,
            },
        ],
        staged_files: vec![f1, f2],
        ..romacs_mail::sync::store::SyncCommit::default()
    };
    let ferr = romacs_mail::sync::store::apply_commit(&mut conn, &cfg, &mut first_partial);
    std::fs::set_permissions(&fresh_new, std::fs::Permissions::from_mode(0o755)).expect("rw fresh new");
    assert!(ferr.is_err());
    let first_st = romacs_mail::sync::store::load_folder(&conn, "Acct", "FirstSync")
        .expect("load first")
        .expect("initial folder row must exist");
    assert_eq!((first_st.uidvalidity, first_st.highest), (99, 0));
    assert_eq!(first_st.pairs.len(), 1);
    assert_eq!(first_st.pairs[0].uid, 1);
}

#[test]
fn rescan_preserves_index_and_retries_after_transient_dir_read_error() {
    let tmp = TempDir::new().expect("tempdir");
    let mail_root = tmp.path().join("Mail");
    let db_path = tmp.path().join("index.sqlite");
    write_msg(
        &mail_root,
        "local-list/cur",
        "1.1:2,S",
        "Message-ID: <l1@example.org>\r\nFrom: A <a@example.org>\r\nSubject: L1\r\n\r\nLocal one.\r\n",
    );
    write_msg(
        &mail_root,
        "local-list/new",
        "1.9:2,",
        "Message-ID: <ignored-new@example.org>\r\nFrom: A <a@example.org>\r\nSubject: N1\r\n\r\nNew.\r\n",
    );
    // S5: nested dirs inside `cur/` must never be descended into; S6: ignore rules apply to `new`/`cur`.
    std::fs::create_dir_all(mail_root.join("local-list/cur/nested/cur")).expect("nested");
    let discovered = discover_maildir_dirs(&mail_root, &IgnoreSet::new(&["new".into()]));
    assert_eq!(discovered.len(), 1);
    assert_eq!(discovered[0].dir_path, mail_root.join("local-list/cur"));
    // S8: moving a file into `cur/` makes `cur/` stale relative to the pre-move snapshot.
    std::fs::rename(
        mail_root.join("local-list/new/1.9:2,"),
        mail_root.join("local-list/cur/1.9:2,S"),
    )
    .expect("move new->cur");
    let stale = stale_sibling_dirs(
        &[mail_root.join("local-list/new/1.9:2,").to_string_lossy().into_owned()],
        &discovered,
        &IgnoreSet::new(&["new".into()]),
    );
    assert!(stale.contains(&mail_root.join("local-list/cur")));
    assert!(!stale.contains(&mail_root.join("local-list/new")));
    std::fs::remove_file(mail_root.join("local-list/cur/1.9:2,S")).expect("rm moved");

    // S2 (initial index): an unreadable sibling folder must not have its mtime checkpointed.
    write_msg(
        &mail_root,
        "blocked-list/cur",
        "9.1:2,S",
        "Message-ID: <b1@example.org>\r\nFrom: B <b@example.org>\r\nSubject: B1\r\n\r\nBlocked.\r\n",
    );
    let blocked_cur = mail_root.join("blocked-list/cur");
    std::fs::set_permissions(&blocked_cur, std::fs::Permissions::from_mode(0o111)).expect("chmod 111");
    let cfg = MailConfig {
        root: mail_root.to_string_lossy().into_owned(),
        ignore: Vec::new(),
        readonly: true,
        accounts: Vec::new(),
        extra: serde_json::Map::new(),
    };
    let mut conn = open_writer(&db_path).expect("open db");
    index_maildir(&mut conn, &cfg, |_, _| {}).expect("initial index");
    std::fs::set_permissions(&blocked_cur, std::fs::Permissions::from_mode(0o755)).expect("chmod 755");
    assert_eq!(
        execute_count(&conn, None, "id:b1@example.org", Clock { now: 0, utc_offset: 0 }).unwrap(),
        0
    );
    // Restoring permissions without changing mtime must still pick up `blocked-list/cur`.
    index_maildir(&mut conn, &cfg, |_, _| {}).expect("rescan blocked");
    assert_eq!(
        execute_count(&conn, None, "id:b1@example.org", Clock { now: 0, utc_offset: 0 }).unwrap(),
        1
    );
    apply_tags(&mut conn, "id:l1@example.org", &["important".into()], &[], 0, 0, true).unwrap();

    // Deliver a second file, then revoke read permission before rescan.
    write_msg(
        &mail_root,
        "local-list/cur",
        "1.2:2,S",
        "Message-ID: <l2@example.org>\r\nFrom: A <a@example.org>\r\nSubject: L2\r\n\r\nLocal two.\r\n",
    );
    let cur_dir = mail_root.join("local-list/cur");
    std::fs::set_permissions(&cur_dir, std::fs::Permissions::from_mode(0o111)).expect("chmod 111");
    let res = index_maildir(&mut conn, &cfg, |_, _| {});
    std::fs::set_permissions(&cur_dir, std::fs::Permissions::from_mode(0o755)).expect("chmod 755");
    assert!(res.is_ok());
    // Existing message and user tag survived the transient read failure.
    assert_eq!(
        execute_count(&conn, None, "id:l1@example.org", Clock { now: 0, utc_offset: 0 }).unwrap(),
        1
    );
    assert_eq!(message_tags(&conn, "l1@example.org"), vec!["important"]);
    assert_eq!(
        execute_count(&conn, None, "id:l2@example.org", Clock { now: 0, utc_offset: 0 }).unwrap(),
        0
    );

    // Saved mtime was preserved on failure, so restoring permissions picks up l2 on the next pass.
    let stats2 = index_maildir(&mut conn, &cfg, |_, _| {}).expect("retry rescan");
    assert_eq!(stats2.messages_added, 1);
    assert_eq!(
        execute_count(&conn, None, "id:l2@example.org", Clock { now: 0, utc_offset: 0 }).unwrap(),
        1
    );

    // S8: a second rename inside `cur/` triggered during the parse window must not erase user tags.
    let moved_from = write_msg(
        &mail_root,
        "rename-list/new",
        "7.1:2,",
        "Message-ID: <ren@example.org>\r\nFrom: R <r@example.org>\r\nSubject: Ren\r\n\r\nBody.\r\n",
    );
    std::fs::create_dir_all(mail_root.join("rename-list/cur")).expect("cur");
    index_maildir(&mut conn, &cfg, |_, _| {}).expect("index ren");
    apply_tags(&mut conn, "id:ren@example.org", &["keep-tag".into()], &[], 0, 0, true).unwrap();
    let step1 = mail_root.join("rename-list/cur/7.1:2,S");
    let step2 = mail_root.join("rename-list/cur/7.1:2,FS");
    std::fs::rename(&moved_from, &step1).expect("new->cur");
    let fired = std::sync::atomic::AtomicBool::new(false);
    index_maildir(&mut conn, &cfg, |done, total| {
        if done == 0 && total > 0 && !fired.swap(true, std::sync::atomic::Ordering::SeqCst) {
            let _ = std::fs::rename(&step1, &step2);
        }
    })
    .expect("rescan during second rename");
    assert_eq!(message_tags(&conn, "ren@example.org"), vec!["keep-tag", "unread"]);
    index_maildir(&mut conn, &cfg, |_, _| {}).expect("follow-up rescan");
    assert!(message_tags(&conn, "ren@example.org").contains(&"keep-tag".to_owned()));

    // S10: deleting from `cur/` when sibling `new/` is ignored removes the message cleanly.
    let ign_cfg = MailConfig {
        root: mail_root.to_string_lossy().into_owned(),
        ignore: vec!["new".into()],
        readonly: true,
        accounts: Vec::new(),
        extra: serde_json::Map::new(),
    };
    std::fs::remove_file(mail_root.join("local-list/cur/1.2:2,S")).expect("del l2");
    index_maildir(&mut conn, &ign_cfg, |_, _| {}).expect("rescan delete with ignored new");
    assert_eq!(
        execute_count(&conn, None, "id:l2@example.org", Clock { now: 0, utc_offset: 0 }).unwrap(),
        0
    );

    // S13: moving a tagged message from `new/` into an unreadable `cur/` preserves row id and tags.
    let u_src = write_msg(
        &mail_root,
        "unreadable-move/new",
        "8.1:2,",
        "Message-ID: <umove@example.org>\r\nFrom: U <u@example.org>\r\nSubject: U\r\n\r\nBody.\r\n",
    );
    let u_cur = mail_root.join("unreadable-move/cur");
    std::fs::create_dir_all(&u_cur).expect("u_cur");
    index_maildir(&mut conn, &cfg, |_, _| {}).expect("index umove");
    apply_tags(&mut conn, "id:umove@example.org", &["keep-moved".into()], &[], 0, 0, true).unwrap();
    let orig_id: i64 = conn
        .query_row("SELECT id FROM messages WHERE message_id = 'umove@example.org'", [], |r| r.get(0))
        .expect("orig id");
    std::fs::rename(&u_src, u_cur.join("8.1:2,S")).expect("move to u_cur");
    std::fs::set_permissions(&u_cur, std::fs::Permissions::from_mode(0o111)).expect("chmod u_cur 111");
    index_maildir(&mut conn, &cfg, |_, _| {}).expect("rescan with unreadable cur");
    std::fs::set_permissions(&u_cur, std::fs::Permissions::from_mode(0o755)).expect("chmod u_cur 755");
    assert_eq!(message_tags(&conn, "umove@example.org"), vec!["keep-moved", "unread"]);
    index_maildir(&mut conn, &cfg, |_, _| {}).expect("rescan after restoring u_cur");
    let after_id: i64 = conn
        .query_row("SELECT id FROM messages WHERE message_id = 'umove@example.org'", [], |r| r.get(0))
        .expect("after id");
    assert_eq!(after_id, orig_id);
    assert!(message_tags(&conn, "umove@example.org").contains(&"keep-moved".to_owned()));

    // S14: deleting from `cur/` beside a symlinked `new/` removes the message cleanly.
    let sym_target = tmp.path().join("external-new");
    std::fs::create_dir_all(&sym_target).expect("sym target");
    let sym_file = write_msg(
        &mail_root,
        "symlink-list/cur",
        "9.1:2,S",
        "Message-ID: <symdel@example.org>\r\nFrom: S <s@example.org>\r\nSubject: S\r\n\r\nBody.\r\n",
    );
    std::os::unix::fs::symlink(&sym_target, mail_root.join("symlink-list/new")).expect("symlink new");
    index_maildir(&mut conn, &cfg, |_, _| {}).expect("index symdel");
    assert_eq!(
        execute_count(&conn, None, "id:symdel@example.org", Clock { now: 0, utc_offset: 0 }).unwrap(),
        1
    );
    std::fs::remove_file(&sym_file).expect("rm symdel");
    index_maildir(&mut conn, &cfg, |_, _| {}).expect("rescan after symdel");
    assert_eq!(
        execute_count(&conn, None, "id:symdel@example.org", Clock { now: 0, utc_offset: 0 }).unwrap(),
        0
    );

    // S17: moving a tagged message into a readable `cur/` where the destination file itself is
    // temporarily unreadable must defer removal and checkpoints until file read succeeds.
    let f_src = write_msg(
        &mail_root,
        "unreadable-file/new",
        "10.1:2,",
        "Message-ID: <ufile@example.org>\r\nFrom: F <f@example.org>\r\nSubject: F\r\n\r\nBody.\r\n",
    );
    let f_cur = mail_root.join("unreadable-file/cur");
    std::fs::create_dir_all(&f_cur).expect("f_cur");
    index_maildir(&mut conn, &cfg, |_, _| {}).expect("index ufile");
    apply_tags(&mut conn, "id:ufile@example.org", &["keep-file".into()], &[], 0, 0, true).unwrap();
    let f_orig_id: i64 = conn
        .query_row("SELECT id FROM messages WHERE message_id = 'ufile@example.org'", [], |r| r.get(0))
        .expect("f orig id");
    let f_dst = f_cur.join("10.1:2,S");
    std::fs::rename(&f_src, &f_dst).expect("move to f_dst");
    std::fs::set_permissions(&f_dst, std::fs::Permissions::from_mode(0o000)).expect("chmod 000");
    index_maildir(&mut conn, &cfg, |_, _| {}).expect("rescan with unreadable file");
    std::fs::set_permissions(&f_dst, std::fs::Permissions::from_mode(0o644)).expect("chmod 644");
    assert_eq!(message_tags(&conn, "ufile@example.org"), vec!["keep-file", "unread"]);
    index_maildir(&mut conn, &cfg, |_, _| {}).expect("rescan after restoring file perms");
    let f_after_id: i64 = conn
        .query_row("SELECT id FROM messages WHERE message_id = 'ufile@example.org'", [], |r| r.get(0))
        .expect("f after id");
    assert_eq!(f_after_id, f_orig_id);
    assert!(message_tags(&conn, "ufile@example.org").contains(&"keep-file".to_owned()));
}

const HTML_MAIL: &str = "Message-ID: <html1@example.test>\r\n\
     From: Ann <ann@example.test>\r\n\
     To: Bob <bob@example.test>\r\n\
     Subject: Rich Mail\r\n\
     Date: Fri, 05 Dec 2026 08:00:00 +0000\r\n\
     Content-Type: multipart/related; boundary=\"r\"\r\n\r\n\
     --r\r\nContent-Type: text/html; charset=utf-8\r\n\r\n\
     <html><head><meta http-equiv=\"refresh\" content=\"0;url=https://evil.example/\"></head>\
     <body><p>rich_html_token</p><img src=\"cid:logo@example.test\">\
     <script>alert(1)</script></body></html>\r\n\
     --r\r\nContent-Type: image/png\r\nContent-ID: <logo@example.test>\r\n\
     Content-Disposition: inline\r\nContent-Transfer-Encoding: base64\r\n\r\niVBORw0K\r\n--r--\r\n";

fn message_db_id(index: &Path, message_id: &str) -> i64 {
    let conn = romacs_mail::db::schema::open_reader(index).expect("reader");
    conn.query_row("SELECT id FROM messages WHERE message_id = ?1", [message_id], |r| r.get(0))
        .expect("message row")
}

fn html_file(client: &mut MailClient, params: &Value) -> String {
    let res = client.call("html", params).expect("html");
    let path = Path::new(res["path"].as_str().expect("path")).to_owned();
    assert!(path.is_absolute());
    assert_eq!(path.parent(), Some(Path::new(res["tmp_dir"].as_str().expect("tmp_dir"))));
    let mode = std::fs::metadata(&path).expect("html file").permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    std::fs::read_to_string(path).expect("read html")
}

#[test]
fn daemon_show_has_html_and_html_renders_hardened_document() {
    let tmp = TempDir::new().expect("tempdir");
    let mail_root = tmp.path().join("Mail");
    write_msg(&mail_root, "Inbox/cur", "3000.1:2,S", HTML_MAIL);
    write_msg(
        &mail_root,
        "Inbox/cur",
        "3001.2:2,S",
        "Message-ID: <plain1@example.test>\r\nFrom: Ann <ann@example.test>\r\n\
         Subject: Plain Mail\r\nDate: Fri, 05 Dec 2026 09:00:00 +0000\r\n\r\nJust text.\r\n",
    );
    let paths = ServerPaths {
        index_path: tmp.path().join("data/index.sqlite"),
        socket_path: tmp.path().join("run/mail.sock"),
        tmp_dir: tmp.path().join("run/tmp"),
    };
    let handle = start_server(paths.clone()).expect("start").expect("bind");
    let mut client = MailClient::connect(&paths.socket_path).expect("connect");
    assert!(client.hello().capabilities.iter().any(|c| c == "html"));
    let root = mail_root.to_string_lossy();
    client.call("configure", &json!({ "root": root, "ignore": [], "readonly": true, "accounts": [] })).unwrap();
    let indexed = (0..100).any(|_| {
        let st = client.call("status", &json!({})).unwrap();
        let done = st["index"]["messages"].as_i64() == Some(2) && st["index"]["indexing"].is_null();
        if !done {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        done
    });
    assert!(indexed, "daemon did not index both messages");
    let html_id = message_db_id(&paths.index_path, "html1@example.test");
    let plain_id = message_db_id(&paths.index_path, "plain1@example.test");

    let shown = client.call("show", &json!({ "message": html_id })).unwrap();
    assert_eq!(shown["messages"][0]["has_html"], true);
    let shown = client.call("show", &json!({ "message": plain_id })).unwrap();
    assert_eq!(shown["messages"][0]["has_html"], false);

    let strict = html_file(&mut client, &json!({ "message": html_id }));
    assert!(strict.starts_with("<meta charset=\"utf-8\">"), "{strict}");
    assert!(strict.contains("rich_html_token"));
    assert!(strict.contains("<img src=\"data:image/png;base64,iVBORw0K\">"));
    assert!(!strict.contains("refresh") && !strict.contains("<script"));
    assert!(strict.contains("img-src data:; ") && strict.contains("script-src 'none'; form-action 'none'"));

    let open = html_file(
        &mut client,
        &json!({ "message": html_id, "allow_scripts": true, "allow_remote_media": true, "block_forms": false }),
    );
    assert!(open.contains("<script>alert(1)</script>"));
    assert!(open.contains("img-src data: https: http:"));
    assert!(open.contains("script-src 'unsafe-inline' data: https: http:"));
    assert!(!open.contains("form-action"));

    let missing = client.call("html", &json!({ "message": plain_id })).unwrap_err();
    assert_eq!(missing.kind(), "not_found");
    let bad = client.call("html", &json!({ "message": html_id, "allow_scripts": "yes" })).unwrap_err();
    assert_eq!(bad.kind(), "invalid");
    assert_eq!(client.call("html", &json!({})).unwrap_err().kind(), "invalid");
    handle.stop();
}

#[test]
fn spam_training_excludes_archive_exports_but_keeps_imap_archive_and_eligible_paths() {
    let tmp = TempDir::new().expect("tempdir");
    let mail_root = tmp.path().join("Mail");
    let db_path = tmp.path().join("index.sqlite");
    seed_spam_fixture_maildir(&mail_root);
    // Standalone *-archive export messages (including a sent post) must be excluded.
    for i in 0..5 {
        write_msg(
            &mail_root,
            "emacs-devel-archive/cur",
            &format!("archive-{i}:2,S"),
            &format!(
                "Message-ID: <list-archive-{i}@gnu.org>\r\n\
                 From: Dev{i} <dev{i}@gnu.org>\r\n\
                 To: emacs-devel@gnu.org\r\n\
                 Subject: Plain text archive thread {i}\r\n\
                 Date: Wed, 03 Dec 2026 10:0{i}:00 +0000\r\n\r\n\
                 Archived mailing list discussion body {i}.\r\n"
            ),
        );
    }
    write_msg(
        &mail_root,
        "emacs-devel-archive/cur",
        "archive-only-sent:2,S",
        "Message-ID: <archive-only-sent@example.org>\r\n\
         From: Me <me@example.org>\r\n\
         To: emacs-devel@gnu.org\r\n\
         Subject: Archive only sent post\r\n\
         Date: Wed, 03 Dec 2026 10:20:00 +0000\r\n\r\n\
         Unique token archiveonlysenttok.\r\n",
    );
    // Dual-copy message: archive copy has mangled token, Inbox copy has real ham token.
    write_msg(
        &mail_root,
        "emacs-devel-archive/cur",
        "dual-copy:2,S",
        "Message-ID: <dual-copy@example.org>\r\n\
         From: Bob <bob@example.org>\r\n\
         To: Me <me@example.org>\r\n\
         Subject: Dual copy\r\n\
         Date: Wed, 03 Dec 2026 10:25:00 +0000\r\n\r\n\
         Archive copy token archivecopyonlytok.\r\n",
    );
    write_msg(
        &mail_root,
        "Acct/Inbox/cur",
        "dual-copy-inbox:2,S",
        "Message-ID: <dual-copy@example.org>\r\n\
         From: Bob <bob@example.org>\r\n\
         To: Me <me@example.org>\r\n\
         Subject: Dual copy\r\n\
         Date: Wed, 03 Dec 2026 10:25:00 +0000\r\n\r\n\
         Inbox copy token inboxcopyonlytok.\r\n",
    );
    // Managed IMAP folders (including Archive and 2025-archive) are personal ham.
    write_msg(
        &mail_root,
        "Acct/Archive/cur",
        "imap-archive-1:2,S",
        "Message-ID: <imap-archive-1@example.org>\r\n\
         From: Carol <carol@example.org>\r\n\
         To: Me <me@example.org>\r\n\
         Subject: Filed personal mail\r\n\
         Date: Wed, 03 Dec 2026 10:30:00 +0000\r\n\r\n\
         Personal filed ham token imaparchivehamtok.\r\n",
    );
    write_msg(
        &mail_root,
        "Acct/2025-archive/cur",
        "imap-year-archive-1:2,S",
        "Message-ID: <imap-year-archive-1@example.org>\r\n\
         From: Dana <dana@example.org>\r\n\
         To: Me <me@example.org>\r\n\
         Subject: Yearly filed mail\r\n\
         Date: Wed, 03 Dec 2026 10:35:00 +0000\r\n\r\n\
         Yearly filed ham token imapyeararchivetok.\r\n",
    );
    let cfg = MailConfig {
        root: mail_root.to_string_lossy().into_owned(),
        readonly: true,
        accounts: vec![json!({ "name": "Acct", "address": "me@example.org", "maildir": "Acct" })],
        ..MailConfig::default()
    };
    let mut conn = open_writer(&db_path).expect("open db");
    index_maildir(&mut conn, &cfg, |_, _| {}).expect("initial index");

    let stats = romacs_mail::spam::train_initial(&mut conn).expect("train");
    // 8 seed ham + 1 dual-copy Inbox + 1 Acct/Archive + 1 Acct/2025-archive = 11 ham.
    assert_eq!((stats.ham, stats.spam), (11, 6));
    let tok_counts = |c: &rusqlite::Connection, tok: &str| -> Option<(i64, i64)> {
        c.query_row("SELECT spam, ham FROM spam_tokens WHERE token = ?1", [tok], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .ok()
    };
    assert_eq!(tok_counts(&conn, "b:imaparchivehamtok"), Some((0, 1)));
    assert_eq!(tok_counts(&conn, "b:imapyeararchivetok"), Some((0, 1)));
    assert_eq!(tok_counts(&conn, "b:inboxcopyonlytok"), Some((0, 1)));
    assert_eq!(tok_counts(&conn, "b:archivecopyonlytok"), None);
    assert_eq!(tok_counts(&conn, "b:archiveonlysenttok"), None);

    // Retraining dual-copy from ham -> spam must read the exact same Inbox copy.
    apply_tags(
        &mut conn,
        "id:dual-copy@example.org",
        &["spam".into()],
        &["inbox".into()],
        1_800_000_000,
        0,
        true,
    )
    .expect("retrain dual-copy to spam");
    assert_eq!(
        tok_counts(&conn, "b:inboxcopyonlytok"),
        Some((1, 0)),
        "retraining must subtract original Inbox ham tokens, not archive copy"
    );
    assert_eq!(tok_counts(&conn, "b:archivecopyonlytok"), None);
}

fn sync_mail_copy(conn: &mut rusqlite::Connection, cfg: &MailConfig, folder: &str, raw: &str) -> usize {
    use romacs_mail::sync::store::{SyncCommit, apply_commit};
    let local_folder = format!("Acct/{folder}");
    let path = write_msg(Path::new(&cfg.root), &format!("{local_folder}/new"), "5000.1", raw);
    let mut batch = SyncCommit {
        account: "Acct".into(),
        folder: folder.into(),
        local_folder,
        uidvalidity: 1,
        highest: 1,
        new_files: vec![path],
        ..SyncCommit::default()
    };
    apply_commit(conn, cfg, &mut batch).unwrap().inbox_arrivals
}

#[test]
fn inbox_rescue_ignores_only_standalone_exports() {
    let raw = "Message-ID: <rescue@example.test>\r\nFrom: Alice <a@example.test>\r\nSubject: Post\r\n\r\nBody\r\n";
    let clock = Clock { now: 1_800_000_000, utc_offset: 0 };
    for (folder, export_first) in [("list-archive", false), ("list-archive", true), ("Acct/2025-archive", false)] {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("Mail");
        let cfg = MailConfig {
            root: root.to_string_lossy().into_owned(),
            readonly: false,
            ..MailConfig::default()
        };
        let mut conn = open_writer(&tmp.path().join("index.sqlite")).unwrap();
        let copy = write_msg(&root, &format!("{folder}/new"), "other", raw);
        if export_first {
            index_maildir(&mut conn, &cfg, |_, _| {}).unwrap();
        }
        assert_eq!(sync_mail_copy(&mut conn, &cfg, "Junk", raw), 0);
        index_maildir(&mut conn, &cfg, |_, _| {}).unwrap();
        assert_eq!(message_tags(&conn, "rescue@example.test"), ["spam", "unread"]);
        let rescued = folder == "list-archive";
        for pass in 0..2 {
            let arrivals = sync_mail_copy(&mut conn, &cfg, "Inbox", raw);
            if rescued && pass == 0 {
                assert_eq!(arrivals, 1);
            }
            let tags = message_tags(&conn, "rescue@example.test");
            assert_eq!(tags.iter().any(|tag| tag == "spam"), !rescued);
            let query = execute_search(&mut conn, None, "tag:inbox", clock, 1, None).unwrap();
            assert_eq!(read_thread_page(&conn, &query, 10).unwrap().len(), usize::from(rescued));
            assert_eq!(execute_count(&conn, None, "tag:inbox", clock).unwrap(), i64::from(rescued));
            assert_eq!(std::fs::read_to_string(&copy).unwrap(), raw);
            index_maildir(&mut conn, &cfg, |_, _| {}).unwrap();
        }
    }
}

#[test]
fn archive_copy_does_not_clobber_inbox_flags_in_any_index_or_sync_path() {
    let tmp = TempDir::new().expect("tempdir");
    let mail_root = tmp.path().join("Mail");
    let db_path = tmp.path().join("index.sqlite");
    let cfg = MailConfig {
        root: mail_root.to_string_lossy().into_owned(),
        readonly: false,
        ..MailConfig::default()
    };

    // 1. Bulk initial index with both archive :2,S and unread+flagged Inbox copy present.
    let bulk_raw = "Message-ID: <bulk-dual@example.org>\r\n\
                    From: Bob <bob@example.org>\r\n\
                    To: Me <me@example.org>\r\n\
                    Subject: Bulk dual\r\n\r\nBulk body.\r\n";
    write_msg(&mail_root, "emacs-devel-archive/cur", "bulk-arch:2,S", bulk_raw);
    write_msg(&mail_root, "Acct/Inbox/cur", "bulk-inbox:2,F", bulk_raw);

    // 2. Order 1: unread arrives in Inbox first; later rescan adds :2,S copy in *-archive.
    let inbox_first_raw = "Message-ID: <inbox-first@example.org>\r\n\
                           From: Philip <philip@example.org>\r\n\
                           To: Me <me@example.org>\r\n\
                           Subject: Re: thread\r\n\r\nReply body.\r\n";
    write_msg(&mail_root, "Acct/Inbox/new", "1000.1", inbox_first_raw);
    let mut conn = open_writer(&db_path).expect("open db");
    index_maildir(&mut conn, &cfg, |_, _| {}).expect("initial index");
    assert_eq!(message_tags(&conn, "bulk-dual@example.org"), vec!["flagged", "inbox", "unread"]);
    assert_eq!(message_tags(&conn, "inbox-first@example.org"), vec!["inbox", "unread"]);

    std::thread::sleep(std::time::Duration::from_millis(20));
    write_msg(&mail_root, "emacs-devel-archive/cur", "hash1:2,S", inbox_first_raw);
    index_maildir(&mut conn, &cfg, |_, _| {}).expect("rescan after archive export");
    assert_eq!(
        message_tags(&conn, "inbox-first@example.org"),
        vec!["inbox", "unread"],
        "archive :2,S copy must not mark inbox copy read"
    );

    // 3. Archive indexed first; later IMAP sync delivers Inbox copy with unread + flagged + replied.
    let sync_raw = "Message-ID: <archive-then-sync@example.org>\r\n\
                    From: Eli <eli@example.org>\r\n\
                    To: Me <me@example.org>\r\n\
                    Subject: Re: thread 2\r\n\r\nReply body 2.\r\n";
    std::thread::sleep(std::time::Duration::from_millis(20));
    let archive_path = write_msg(&mail_root, "emacs-devel-archive/cur", "hash2:2,S", sync_raw);
    index_maildir(&mut conn, &cfg, |_, _| {}).expect("index archive first");
    assert!(message_tags(&conn, "archive-then-sync@example.org").is_empty());

    let synced_inbox = write_msg(&mail_root, "Acct/Inbox/cur", "2000.1:2,FR", sync_raw);
    let mut commit = romacs_mail::sync::store::SyncCommit {
        account: "Acct".into(),
        folder: "INBOX".into(),
        local_folder: "Acct/Inbox".into(),
        uidvalidity: 1,
        highest: 1,
        new_files: vec![synced_inbox.clone()],
        ..romacs_mail::sync::store::SyncCommit::default()
    };
    let out = romacs_mail::sync::store::apply_commit(&mut conn, &cfg, &mut commit).expect("commit");
    assert_eq!(out.inbox_arrivals, 1);
    assert_eq!(
        message_tags(&conn, "archive-then-sync@example.org"),
        vec!["flagged", "inbox", "replied", "unread"]
    );
    assert!(synced_inbox.exists(), "synced inbox flags must stay intact on disk");
    assert!(archive_path.exists(), "archive :2,S file must stay untouched");

    // 4. Archive indexed first; later local rescan discovers unread+flagged Inbox copy.
    let rescan_raw = "Message-ID: <archive-then-rescan@example.org>\r\n\
                      From: Stefan <stefan@example.org>\r\n\
                      To: Me <me@example.org>\r\n\
                      Subject: Re: thread 3\r\n\r\nReply body 3.\r\n";
    std::thread::sleep(std::time::Duration::from_millis(20));
    write_msg(&mail_root, "emacs-devel-archive/cur", "hash3:2,S", rescan_raw);
    index_maildir(&mut conn, &cfg, |_, _| {}).expect("index archive before local delivery");
    assert!(message_tags(&conn, "archive-then-rescan@example.org").is_empty());

    std::thread::sleep(std::time::Duration::from_millis(20));
    write_msg(&mail_root, "Acct/Inbox/cur", "2001.1:2,F", rescan_raw);
    index_maildir(&mut conn, &cfg, |_, _| {}).expect("rescan local inbox delivery");
    assert_eq!(
        message_tags(&conn, "archive-then-rescan@example.org"),
        vec!["flagged", "inbox", "unread"]
    );

    // 5. Managed IMAP folders (Archive and 2025-archive) keep existing flag reconciliation.
    for (folder, mid, base) in [
        ("Acct/Archive/cur", "managed-archive@example.org", "3000.1"),
        ("Acct/2025-archive/cur", "managed-year-archive@example.org", "3002.1"),
    ] {
        let raw = format!(
            "Message-ID: <{mid}>\r\nFrom: Carol <carol@example.org>\r\n\
             To: Me <me@example.org>\r\nSubject: Managed {folder}\r\n\r\nBody.\r\n"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
        write_msg(&mail_root, folder, &format!("{base}:2,S"), &raw);
        index_maildir(&mut conn, &cfg, |_, _| {}).expect("index managed folder");
        let managed_inbox = write_msg(&mail_root, "Acct/Inbox/new", &format!("{base}.in"), &raw);
        let mut c = romacs_mail::sync::store::SyncCommit {
            account: "Acct".into(),
            folder: "INBOX".into(),
            local_folder: "Acct/Inbox".into(),
            uidvalidity: 1,
            highest: 2,
            new_files: vec![managed_inbox.clone()],
            ..romacs_mail::sync::store::SyncCommit::default()
        };
        romacs_mail::sync::store::apply_commit(&mut conn, &cfg, &mut c).expect("commit managed");
        assert_eq!(message_tags(&conn, mid), vec!["inbox"]);
        assert!(!managed_inbox.exists(), "{folder} copy must still reconcile flags");
    }

    // 6. Export indexed first -> non-Inbox managed sync (Acct/Archive with F) -> later Inbox sync.
    let via_arch_raw = "Message-ID: <export-then-managed-then-inbox@example.org>\r\n\
                        From: Eli <eli@example.org>\r\n\
                        To: Me <me@example.org>\r\n\
                        Subject: Via managed folder\r\n\r\nBody.\r\n";
    std::thread::sleep(std::time::Duration::from_millis(20));
    write_msg(&mail_root, "emacs-devel-archive/cur", "hash4:2,S", via_arch_raw);
    index_maildir(&mut conn, &cfg, |_, _| {}).expect("index export first");
    let synced_arch = write_msg(&mail_root, "Acct/Archive/cur", "4000.1:2,FS", via_arch_raw);
    let mut c_arch = romacs_mail::sync::store::SyncCommit {
        account: "Acct".into(),
        folder: "Archive".into(),
        local_folder: "Acct/Archive".into(),
        uidvalidity: 2,
        highest: 1,
        new_files: vec![synced_arch.clone()],
        ..romacs_mail::sync::store::SyncCommit::default()
    };
    romacs_mail::sync::store::apply_commit(&mut conn, &cfg, &mut c_arch).expect("commit arch");
    assert_eq!(
        message_tags(&conn, "export-then-managed-then-inbox@example.org"),
        vec!["flagged", "inbox"]
    );
    assert!(synced_arch.exists(), "managed sync over export must keep server flags");

    // 7. Message first synced into Junk, then rescued to INBOX on server, drops `spam` tag.
    let junk_raw = "Message-ID: <junk-rescue@example.org>\r\n\
                    From: Billing <billing@example.org>\r\n\
                    To: Me <me@example.org>\r\n\
                    Subject: Important receipt\r\n\r\nReceipt body.\r\n";
    let junk_file = write_msg(&mail_root, "Acct/Junk/new", "5000.1", junk_raw);
    let mut c_junk = romacs_mail::sync::store::SyncCommit {
        account: "Acct".into(),
        folder: "Junk".into(),
        local_folder: "Acct/Junk".into(),
        uidvalidity: 3,
        highest: 1,
        new_files: vec![junk_file],
        ..romacs_mail::sync::store::SyncCommit::default()
    };
    romacs_mail::sync::store::apply_commit(&mut conn, &cfg, &mut c_junk).expect("commit junk");
    assert_eq!(message_tags(&conn, "junk-rescue@example.org"), vec!["spam", "unread"]);

    let rescued_file = write_msg(&mail_root, "Acct/Inbox/new", "5001.1", junk_raw);
    let mut c_rescue = romacs_mail::sync::store::SyncCommit {
        account: "Acct".into(),
        folder: "INBOX".into(),
        local_folder: "Acct/Inbox".into(),
        uidvalidity: 1,
        highest: 3,
        new_files: vec![rescued_file],
        ..romacs_mail::sync::store::SyncCommit::default()
    };
    let out_rescue = romacs_mail::sync::store::apply_commit(&mut conn, &cfg, &mut c_rescue).expect("commit rescue");
    assert_eq!(out_rescue.inbox_arrivals, 1);
    assert_eq!(message_tags(&conn, "junk-rescue@example.org"), vec!["inbox", "unread"]);

    // 8. Flag mirroring (reading/flagging a dual-copy message) never renames the read-only export file.
    apply_tags(
        &mut conn,
        "id:archive-then-sync@example.org",
        &[],
        &["unread".into()],
        1_800_000_000,
        0,
        false,
    )
    .expect("mark dual-copy read");
    assert!(archive_path.exists(), "flag mirroring must not rename *-archive export");
    assert_eq!(
        message_tags(&conn, "archive-then-sync@example.org"),
        vec!["flagged", "inbox", "replied"]
    );

    // 9. Standalone export-only in-folder rename still updates its Maildir flags.
    let export_only_raw = "Message-ID: <export-only-rename@example.org>\r\n\
                           From: List <list@gnu.org>\r\n\
                           To: emacs-devel@gnu.org\r\n\
                           Subject: Export only\r\n\r\nBody.\r\n";
    std::thread::sleep(std::time::Duration::from_millis(20));
    let exp_unread = write_msg(&mail_root, "emacs-devel-archive/new", "exp1", export_only_raw);
    index_maildir(&mut conn, &cfg, |_, _| {}).expect("index export-only unread");
    assert_eq!(message_tags(&conn, "export-only-rename@example.org"), vec!["unread"]);
    std::thread::sleep(std::time::Duration::from_millis(20));
    let exp_read = mail_root.join("emacs-devel-archive/cur/exp1:2,S");
    std::fs::rename(&exp_unread, &exp_read).unwrap();
    index_maildir(&mut conn, &cfg, |_, _| {}).expect("rescan export-only rename");
    assert!(message_tags(&conn, "export-only-rename@example.org").is_empty());
}
