//! Exercise the wire, including replies delivered by other threads.

use super::{ServerHandle, ServerPaths, start_server};
use crate::db::fast_index::FastIndex;
use crate::db::index::index_maildir;
use crate::db::schema::open_writer;
use crate::model::{MailConfig, MailError};
use crate::proto::{format_error_line, format_event_line, format_result_line, make_hello};
use crate::sync::{SyncHost, store::SyncCommit};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

fn paths(dir: &Path) -> ServerPaths {
    ServerPaths {
        index_path: dir.join("index.sqlite"),
        socket_path: dir.join("mail.sock"),
        tmp_dir: dir.join("tmp"),
    }
}

fn serve(dir: &Path) -> ServerHandle {
    let paths = paths(dir);
    let cur = dir.join("Inbox/cur");
    std::fs::create_dir_all(&cur).unwrap();
    std::fs::write(
        cur.join("1:2,"),
        "Message-ID: <one@example.test>\r\nFrom: A <a@example.test>\r\nSubject: One\r\n\r\nA blue bird.\r\n",
    )
    .unwrap();
    let mut conn = open_writer(&paths.index_path).unwrap();
    let config = MailConfig {
        root: dir.to_string_lossy().into_owned(),
        ..MailConfig::default()
    };
    index_maildir(&mut conn, &config, |_, _| {}).unwrap();
    drop(conn);
    start_server(paths).unwrap().unwrap()
}

fn line(socket: &mut BufReader<UnixStream>) -> String {
    let mut frame = String::new();
    assert_ne!(socket.read_line(&mut frame).unwrap(), 0);
    frame
}

fn connect(handle: &ServerHandle) -> BufReader<UnixStream> {
    let paths = &handle.shared.paths;
    let stream = UnixStream::connect(&paths.socket_path).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut socket = BufReader::new(stream);
    let banner = make_hello(&paths.index_path.to_string_lossy());
    assert_eq!(
        line(&mut socket),
        serde_json::to_string(&banner).unwrap() + "\n"
    );
    socket
}

fn call(socket: &mut BufReader<UnixStream>, request: &Value) -> String {
    writeln!(socket.get_mut(), "{request}").unwrap();
    line(socket)
}

#[test]
fn rpc_tree_rows_precede_private_snippets_and_failed_requests_have_one_reply() {
    let tmp = tempfile::tempdir().unwrap();
    let handle = serve(tmp.path());
    let mut observer = connect(&handle);
    let mut socket = connect(&handle);
    let request = json!({"method":"tree","id":"view","params":{"thread":1,"query":"blue"}});
    let rows: Value = serde_json::from_str(&call(&mut socket, &request)).unwrap();
    assert_eq!(rows["id"], "view");
    assert_eq!(rows["result"]["rows"][0]["id"], 1);
    assert_eq!(rows["result"]["matches"], json!([1]));
    assert_eq!(rows["result"]["terms"], json!(["blue"]));
    let event = json!({"thread":1,"snippets":{"1":"A blue bird."}});
    assert_eq!(line(&mut socket), format_event_line("snippets", &event));

    let invalid = MailError::Invalid("missing integer parameter 'thread'".into());
    for method in ["tree", "filter", "show"] {
        let reply = call(&mut socket, &json!({"method":method, "id":method}));
        assert_eq!(reply, format_error_line(&json!(method), &invalid));
    }
    let count = json!({"method":"count","params":{"query":"*"}});
    for client in [&mut socket, &mut observer] {
        assert_eq!(
            call(client, &count),
            format_result_line(&Value::Null, &json!({"count":1}))
        );
    }
    handle.stop();
}

#[test]
fn rpc_an_existing_reader_sees_the_write_after_changed_and_disconnect_is_local() {
    let tmp = tempfile::tempdir().unwrap();
    let handle = serve(tmp.path());
    let mut observer = connect(&handle);
    let count = json!({"method":"count","id":9,"params":{"query":"tag:test"}});
    assert_eq!(
        call(&mut observer, &count),
        format_result_line(&json!(9), &json!({"count":0}))
    );
    let mut client = crate::client::MailClient::connect(&handle.shared.paths.socket_path).unwrap();
    assert_eq!(
        client
            .call("tag", &json!({"query":"*","add":["test"]}))
            .unwrap(),
        json!({"messages":1})
    );
    drop(client);
    assert_eq!(
        line(&mut observer),
        format_event_line("changed", &json!({"threads":[1]}))
    );
    assert_eq!(
        call(&mut observer, &count),
        format_result_line(&json!(9), &json!({"count":1}))
    );
    handle.stop();
    assert!(!tmp.path().join("mail.sock").exists());
}

#[test]
fn rpc_stop_releases_the_index_after_the_last_client() {
    let tmp = tempfile::tempdir().unwrap();
    let handle = serve(tmp.path());
    let state = Arc::downgrade(&handle.shared);
    handle.stop();
    assert!(
        state.upgrade().is_none(),
        "stopped daemon retained its index"
    );
    let late = state.commit(SyncCommit::default()).unwrap_err();
    assert_eq!(late.to_string(), "writer thread unavailable");
}

#[test]
fn sync_commit_waits_for_its_writer_and_reports_a_lost_reply() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = paths(tmp.path());
    let (writer, pending) = crossbeam_channel::unbounded();
    let shared = super::SharedState::new(
        paths,
        writer,
        MailConfig::default(),
        (0, 0),
        FastIndex::default(),
    );
    let host = Arc::downgrade(&shared);
    let account = std::thread::spawn(move || host.commit(SyncCommit::default()));
    let request = pending.recv_timeout(Duration::from_secs(5)).unwrap();
    drop(pending);
    let host = Arc::downgrade(&shared);
    let late = host.commit(SyncCommit::default()).unwrap_err();
    assert_eq!(late.to_string(), "writer thread unavailable");
    drop(shared);
    assert!(host.upgrade().is_some(), "in-flight commit lost its host");
    drop(request);
    let error = account.join().unwrap().unwrap_err();
    assert_eq!(error.to_string(), "writer dropped reply");
    assert!(host.upgrade().is_none());
}
