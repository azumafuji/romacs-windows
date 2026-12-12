//! Shared helpers for isolated Wayland (`labwc` + `wtype`) and X11 (`Xvfb` + `x11rb`) GUI tests.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use romacs_infra::display::{DisplaySession, start_labwc, start_xvfb};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{ConnectionExt, MapState, Window};
use x11rb::reexports::x11rb_protocol::parse_display::parse_display;
use x11rb::rust_connection::{DefaultStream, RustConnection};

pub fn editor_binary() -> PathBuf {
    std::path::absolute(env!("CARGO_BIN_EXE_romacs-vm-gui")).expect("resolve editor binary")
}

pub fn wtype() -> PathBuf {
    std::env::var_os("ROMACS_TEST_WTYPE").map_or_else(|| "wtype".into(), PathBuf::from)
}

fn tool_present(program: &Path) -> bool {
    !matches!(
        Command::new(program)
            .arg("--help")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status(),
        Err(error) if error.kind() == io::ErrorKind::NotFound
    )
}

pub fn start_xvfb_or_skip(root: &Path) -> Option<DisplaySession> {
    let configured = std::env::var_os("ROMACS_DISPLAY_TOOLS").is_some();
    match start_xvfb(root) {
        Ok(session) => Some(session),
        Err(error) if !configured && error.kind() == io::ErrorKind::NotFound => {
            let _ = writeln!(io::stderr(), "skipped: {error}");
            None
        }
        Err(error) => panic!("start isolated Xvfb: {error}"),
    }
}

pub fn start_labwc_or_skip(root: &Path, config: &str) -> Option<(DisplaySession, PathBuf)> {
    let configured =
        std::env::var_os("ROMACS_TEST_WTYPE").is_some() || std::env::var_os("ROMACS_TEST_LABWC").is_some();
    let wtype_bin = wtype();
    if !tool_present(&wtype_bin) {
        assert!(!configured, "missing wtype in configured Wayland run: {}", wtype_bin.display());
        let _ = writeln!(io::stderr(), "skipped: wtype not found ({})", wtype_bin.display());
        return None;
    }
    match start_labwc(root, config) {
        Ok(session) => Some((session, wtype_bin)),
        Err(error) if !configured && error.kind() == io::ErrorKind::NotFound => {
            let _ = writeln!(io::stderr(), "skipped: labwc not found ({error})");
            None
        }
        Err(error) => panic!("start isolated headless labwc: {error}"),
    }
}

pub fn x11_display_and_authority(session: &DisplaySession) -> (&str, PathBuf) {
    let display = session
        .env()
        .iter()
        .find_map(|(key, value)| (key == "DISPLAY").then_some(value.as_str()))
        .expect("Xvfb session publishes DISPLAY");
    let authority = session
        .env()
        .iter()
        .find_map(|(key, value)| (key == "XAUTHORITY").then_some(PathBuf::from(value)))
        .expect("Xvfb session publishes XAUTHORITY");
    (display, authority)
}

fn read_xauth_string(bytes: &mut &[u8]) -> io::Result<Vec<u8>> {
    if bytes.len() < 2 {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "truncated Xauthority length"));
    }
    let len = usize::from(u16::from_be_bytes([bytes[0], bytes[1]]));
    *bytes = &bytes[2..];
    if bytes.len() < len {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "truncated Xauthority field"));
    }
    let (field, rest) = bytes.split_at(len);
    *bytes = rest;
    Ok(field.to_vec())
}

pub fn connect_x11(
    display: &str,
    authority: &Path,
) -> Result<(RustConnection, usize), Box<dyn std::error::Error>> {
    let raw = std::fs::read(authority)?;
    let mut cursor = raw.as_slice();
    if cursor.len() < 2 {
        return Err("empty Xauthority".into());
    }
    cursor = &cursor[2..]; // family
    let _address = read_xauth_string(&mut cursor)?;
    let _number = read_xauth_string(&mut cursor)?;
    let auth_name = read_xauth_string(&mut cursor)?;
    let auth_data = read_xauth_string(&mut cursor)?;

    let parsed = parse_display(Some(display))?;
    let screen = usize::from(parsed.screen);
    let mut last_err = None;
    for addr in parsed.connect_instruction() {
        match DefaultStream::connect(&addr) {
            Ok((stream, _)) => {
                let conn = RustConnection::connect_to_stream_with_auth_info(
                    stream,
                    screen,
                    auth_name,
                    auth_data,
                )?;
                return Ok((conn, screen));
            }
            Err(err) => last_err = Some(err),
        }
    }
    Err(last_err.map_or_else(|| "no X11 connect address".into(), Into::into))
}

pub fn find_viewable_window(
    conn: &RustConnection,
    screen: usize,
    width: u32,
) -> Result<Window, Box<dyn std::error::Error>> {
    let tree = conn.query_tree(conn.setup().roots[screen].root)?.reply()?;
    let mut framed = Vec::new();
    for window in tree.children {
        if conn.get_window_attributes(window)?.reply()?.map_state == MapState::VIEWABLE
            && u32::from(conn.get_geometry(window)?.reply()?.width) == width
        {
            framed.push(window);
        }
    }
    let [window] = framed.as_slice() else {
        return Err(format!("Expected one visible {width}px X11 window, found {framed:?}").into());
    };
    Ok(*window)
}
