//! A monitor as the window system reports it, in the editor's pixels: the
//! coordinates a native frame's geometry uses on the same display (logical
//! pixels on Wayland, physical ones on X11).

/// One monitor and the native root frames on it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Monitor {
    /// The output's name (`DP-1`, `eDP-1`), when the window system gives one.
    pub name: Option<String>,
    /// The top-left corner in the desktop's coordinates.
    pub x: i32,
    pub y: i32,
    /// The current mode's size, as the output scans it out: a rotated
    /// output reports its unrotated width and height.
    pub width: u32,
    pub height: u32,
    /// The ids of the native root frames whose window the window system
    /// last placed on this monitor.
    pub frames: Vec<u64>,
}
