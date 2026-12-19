//! The master pointer an X11 core grab takes: its window's client's client
//! pointer (XI2 `XIGetClientPointer`), which `XGrabPointer` grabs whichever
//! master pointer last moved over the window.

use winit::event::DeviceId;
use x11rb::connection::RequestConnection as _;
use x11rb::protocol::xinput::ConnectionExt as _;

/// The client pointer of the client that made X11 window WINDOW, as winit
/// names the device: asked once the grab holds, as the server sets it at
/// the grab when no client set it before. None when it cannot be asked.
pub(super) fn of_window(window: u32) -> Option<DeviceId> {
    on_display(None, window)
}

/// As [`of_window`], on DISPLAY (`$DISPLAY` for none).
fn on_display(display: Option<&str>, window: u32) -> Option<DeviceId> {
    let (conn, _) = x11rb::connect(display).ok()?;
    conn.extension_information(x11rb::protocol::xinput::X11_EXTENSION_NAME).ok()??;
    conn.xinput_xi_query_version(2, 0).ok()?.reply().ok()?;
    let reply = conn.xinput_xi_get_client_pointer(window).ok()?.reply().ok()?;
    reply.set.then(|| DeviceId::from_raw(i64::from(reply.deviceid)))
}

#[cfg(test)]
#[path = "client_pointer/tests.rs"]
mod tests;
