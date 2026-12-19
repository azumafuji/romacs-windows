//! Live Xvfb authenticated-display contract for `romacs_infra::display`.

#![cfg(target_os = "linux")]

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use romacs_infra::display::{DisplaySession, display_tool, start_xvfb};

fn env_value<'a>(session: &'a DisplaySession, key: &str) -> Option<&'a str> {
    session
        .env()
        .iter()
        .find_map(|(name, value)| (name == key).then_some(value.as_str()))
}

fn check_noreset(display: &str, authority: &Path) {
    // The session, not the count of connected probe clients, owns server
    // lifetime. A reset between polls can race a client's connection.
    let set_property = Command::new("xprop")
        .args([
            "-root",
            "-f",
            "ROMACS_GUI_SESSION",
            "8s",
            "-set",
            "ROMACS_GUI_SESSION",
            "alive",
        ])
        .env("DISPLAY", display)
        .env("XAUTHORITY", authority)
        .output()
        .expect("set owned X11 session marker");
    assert!(set_property.status.success(), "{set_property:?}");
    let read_property = Command::new("xprop")
        .args(["-root", "ROMACS_GUI_SESSION"])
        .env("DISPLAY", display)
        .env("XAUTHORITY", authority)
        .output()
        .expect("read marker after the previous client disconnected");
    assert!(
        read_property.status.success()
            && String::from_utf8_lossy(&read_property.stdout).contains("alive"),
        "X11 session reset between clients: {read_property:?}"
    );
}

#[test]
fn x11_session_owns_authenticated_tcp_display_below_artifact_root() {
    let parent = tempfile::tempdir().expect("temp artifact parent");
    let root = parent
        .path()
        .join(format!("xvfb-contract-{}", std::process::id()));
    assert!(!root.exists(), "refusing pre-existing owned test root {root:?}");

    let explicit_display_tools = std::env::var_os("ROMACS_DISPLAY_TOOLS").is_some();
    let session = match start_xvfb(&root) {
        Ok(session) => session,
        Err(error) if !explicit_display_tools && error.kind() == io::ErrorKind::NotFound => {
            let _ = writeln!(io::stderr(), "skipped: {error}");
            return;
        }
        Err(error) => panic!("start authenticated TCP-only Xvfb: {error}"),
    };
    let display = env_value(&session, "DISPLAY")
        .expect("session publishes DISPLAY")
        .to_owned();
    let authority = PathBuf::from(env_value(&session, "XAUTHORITY").expect("session publishes XAUTHORITY"));
    assert!(display.starts_with("127.0.0.1:"), "DISPLAY was {display}");
    assert!(authority.starts_with(&root));
    assert!(authority.is_file());
    for name in ["WAYLAND_DISPLAY", "WAYLAND_SOCKET"] {
        assert_eq!(
            env_value(&session, name),
            Some(""),
            "Xvfb clients must not inherit the user's Wayland connection"
        );
    }
    assert_eq!(
        env_value(&session, "GDK_BACKEND"),
        Some("x11"),
        "GTK clients must use the owned X11 display"
    );
    let owned_session_root = authority
        .parent()
        .expect("Xauthority is below an owned session root")
        .to_path_buf();

    let authenticated = display_tool("xdpyinfo")
        .env("DISPLAY", &display)
        .env("XAUTHORITY", &authority)
        .output()
        .expect("launch authenticated X11 client");
    assert!(
        authenticated.status.success(),
        "authenticated X11 client failed: {}",
        String::from_utf8_lossy(&authenticated.stderr)
    );

    let unauthorized_authority = owned_session_root.join("unauthorized-Xauthority");
    std::fs::write(&unauthorized_authority, []).expect("create empty unauthorized authority");
    let unauthorized = display_tool("xdpyinfo")
        .env("DISPLAY", &display)
        .env("XAUTHORITY", &unauthorized_authority)
        .output()
        .expect("launch unauthorized X11 client");
    assert!(
        !unauthorized.status.success(),
        "X11 server accepted a client without its generated cookie"
    );

    check_noreset(&display, &authority);

    // A second session starts with the same display-number candidate. It
    // must not accept the first server's TCP listener as its own readiness.
    let second_root = root.join("second-session");
    let second =
        start_xvfb(&second_root).expect("start an independently authenticated second X11 session");
    let second_display = env_value(&second, "DISPLAY").expect("second DISPLAY");
    assert_ne!(second_display, display, "sessions must not share a server");
    let second_client = display_tool("xdpyinfo")
        .envs(second.env().iter().map(|(name, value)| (name, value)))
        .output()
        .expect("connect using the second session's own credentials");
    assert!(second_client.status.success(), "{second_client:?}");
    drop(second);
    std::fs::remove_dir(&second_root).expect("remove empty second session root");

    drop(session);
    assert!(!owned_session_root.exists());
    std::fs::remove_dir(&root).expect("remove exact empty contract root");
}
