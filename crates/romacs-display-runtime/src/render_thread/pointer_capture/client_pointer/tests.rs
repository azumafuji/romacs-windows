//! On a private X server named by `ROMACS_TEST_PRIVATE_X11_DISPLAY` (an
//! Xvfb, never the desktop's: a second master pointer is added to it);
//! skipped without one.

use super::*;
use x11rb::connection::Connection as _;
use x11rb::protocol::xinput;
use x11rb::protocol::xproto::{self, ConnectionExt as _};
use x11rb::wrapper::ConnectionExt as _;

/// The pointer named NAME's device id.
fn device_named(conn: &impl x11rb::connection::Connection, name: &[u8]) -> u16 {
    let devices = conn.xinput_xi_query_device(xinput::Device::ALL).unwrap().reply().unwrap();
    devices.infos.iter().find(|info| info.name == name).unwrap_or_else(|| panic!("no {}", String::from_utf8_lossy(name))).deviceid
}

/// A second master pointer moved over the window last, a core grab takes
/// the client pointer all the same, and that is the one named.
#[test]
fn a_core_grab_names_the_client_pointer_not_the_last_to_move() {
    let Ok(display) = std::env::var("ROMACS_TEST_PRIVATE_X11_DISPLAY") else {
        eprintln!("skipped: no ROMACS_TEST_PRIVATE_X11_DISPLAY (an Xvfb's display)");
        return;
    };
    let (conn, screen) = x11rb::connect(Some(&display)).expect("the private display");
    conn.xinput_xi_query_version(2, 2).unwrap().reply().unwrap();
    let name = format!("romacs-test-{}", std::process::id()).into_bytes();
    let add = xinput::HierarchyChange {
        len: u16::try_from((8 + name.len().div_ceil(4) * 4) / 4).unwrap(),
        data: xinput::HierarchyChangeData::AddMaster(xinput::HierarchyChangeDataAddMaster { send_core: true, enable: true, name: name.clone() }),
    };
    conn.xinput_xi_change_hierarchy(&[add]).unwrap();
    conn.sync().unwrap();
    let second = device_named(&conn, &[name.as_slice(), b" pointer"].concat());
    let core = device_named(&conn, b"Virtual core pointer");
    let root = conn.setup().roots[screen].root;
    let window = conn.generate_id().unwrap();
    let attributes = xproto::CreateWindowAux::new();
    conn.create_window(0, window, root, 0, 0, 200, 200, 0, xproto::WindowClass::INPUT_OUTPUT, 0, &attributes).unwrap();
    conn.map_window(window).unwrap();
    conn.sync().unwrap();
    conn.xinput_xi_warp_pointer(x11rb::NONE, window, 0, 0, 0, 0, 100 << 16, 100 << 16, second).unwrap();
    conn.sync().unwrap();
    let mask = xproto::EventMask::POINTER_MOTION | xproto::EventMask::BUTTON_PRESS | xproto::EventMask::BUTTON_RELEASE;
    let grab = conn.grab_pointer(true, window, mask, xproto::GrabMode::ASYNC, xproto::GrabMode::ASYNC, window, x11rb::NONE, x11rb::CURRENT_TIME)
        .unwrap().reply().unwrap();
    assert_eq!(grab.status, xproto::GrabStatus::SUCCESS);
    assert_ne!(core, second);
    assert_eq!(on_display(Some(&display), window), Some(DeviceId::from_raw(i64::from(core))));
}
