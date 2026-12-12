//! Live X11 (Xvfb) and Wayland (headless labwc) editor display smoke tests:
//! verify backend class, terminal name, native clipboard round-trip, and
//! compositor/window-manager resize on the real `romacs-vm-gui` binary.

#![cfg(target_os = "linux")]

use std::path::Path;
use std::time::{Duration, Instant};

use romacs_infra::display::DisplaySession;
use x11rb::protocol::xproto::{ConfigureWindowAux, ConnectionExt};

#[path = "support/display_test.rs"]
mod display_test;

fn editor_smoke(
    binary: &Path,
    root: &Path,
    session: &DisplaySession,
    class: &str,
    display: &str,
    resize: impl FnOnce(u32) -> Result<(), Box<dyn std::error::Error>>,
) {
    let workspace = romacs_infra::workspace_root();
    let fixture = romacs_infra::crate_root!().join("tests/fixtures/display-smoke.el");
    let log_path = root.join("editor.log");
    let log = std::fs::File::create(&log_path).unwrap();
    let mut child = session
        .isolated_command(root, "timeout")
        .unwrap()
        .args(["--kill-after=5", "90"])
        .arg(binary)
        .args(["-Q", "--loadup", "--geometry", "640x480", "-l"])
        .arg(fixture)
        .env("ROMACS_RUNTIME_ROOT", workspace)
        .env("ROMACS_WORLD", "off")
        .env("ROMACS_SMOKE_CLASS", class)
        .env("ROMACS_SMOKE_DISPLAY", display)
        .env("ROMACS_SMOKE_WTYPE", display_test::wtype())
        .stdout(log.try_clone().unwrap())
        .stderr(log)
        .spawn()
        .expect("launch editor smoke");
    let ready = root.join("display-smoke-ready");
    let started = Instant::now();
    let resize_result = loop {
        if let Ok(width) = std::fs::read_to_string(&ready)
            && let Ok(width) = width.trim().parse()
        {
            break resize(width);
        }
        if child.try_wait().unwrap().is_some() {
            break Err("editor exited before the resize".into());
        }
        if started.elapsed() >= Duration::from_secs(80) {
            break Err("editor did not request a native resize".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let status = child.wait().expect("reap editor smoke");
    assert!(
        status.success(),
        "{class} editor exited {status}\n{}",
        std::fs::read_to_string(log_path).unwrap_or_default()
    );
    resize_result.expect("request native resize");
    assert_eq!(
        std::fs::read_to_string(root.join("display-smoke-result")).unwrap(),
        "inserted, pasted, resized\n"
    );
}

#[test]
fn x11_editor_smoke_inserts_pastes_and_resizes() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let Some(session) = display_test::start_xvfb_or_skip(root.path()) else {
        return;
    };
    let (display, authority) = display_test::x11_display_and_authority(&session);
    let binary = display_test::editor_binary();
    editor_smoke(
        &binary,
        root.path(),
        &session,
        "GdkX11Display",
        display,
        |before| {
            let (x, screen) = display_test::connect_x11(display, &authority)?;
            let window = display_test::find_viewable_window(&x, screen, before)?;
            x.configure_window(window, &ConfigureWindowAux::new().width(before + 160))?
                .check()?;
            Ok(())
        },
    );
}

#[test]
fn wayland_editor_smoke_inserts_pastes_and_resizes() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let config = concat!(
        "<labwc_config><core><xwayland>no</xwayland></core>",
        "<keyboard><keybind key=\"C-F11\"><action name=\"ToggleMaximize\"/></keybind></keyboard>",
        "</labwc_config>",
    );
    let Some((session, wtype_bin)) = display_test::start_labwc_or_skip(root.path(), config) else {
        return;
    };
    let display = session
        .env()
        .iter()
        .find_map(|(key, value)| (key == "WAYLAND_DISPLAY").then_some(value.as_str()))
        .expect("labwc session publishes WAYLAND_DISPLAY");
    let binary = display_test::editor_binary();
    editor_smoke(
        &binary,
        root.path(),
        &session,
        "GdkWaylandDisplay",
        display,
        |_| {
            let status = session
                .isolated_command(root.path(), "timeout")?
                .arg("5")
                .arg(&wtype_bin)
                .args(["-M", "ctrl", "-k", "F11", "-m", "ctrl"])
                .status()?;
            if !status.success() {
                return Err(format!("wtype resize binding exited {status}").into());
            }
            Ok(())
        },
    );
}
