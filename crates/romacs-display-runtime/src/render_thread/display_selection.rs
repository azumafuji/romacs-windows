use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PixelPolicy {
    Logical,
    Physical,
}

impl PixelPolicy {
    pub(super) fn effective_scale(self, compositor_scale: f64) -> f64 {
        match self {
            Self::Logical => compositor_scale,
            // Fontconfig already accounts for X11 DPI.
            Self::Physical => 1.0,
        }
    }
}

#[derive(Debug)]
/// The backend and display name selected at native GUI startup.
pub struct DisplaySelection {
    name: OsString,
    backend: Backend,
}

#[derive(Debug)]
enum Backend {
    #[cfg_attr(windows, expect(dead_code, reason = "Windows has no Wayland socket to name"))]
    Wayland(PathBuf),
    #[cfg_attr(windows, expect(dead_code, reason = "Windows has no X11 display"))]
    X11,
    /// The Win32 desktop, through winit's Windows backend.
    #[cfg(windows)]
    Windows,
}

impl DisplaySelection {
    /// Select the native display for this launch. An explicit socket is
    /// authoritative even when opening it will fail.
    ///
    /// # Errors
    /// A relative explicit socket needs `XDG_RUNTIME_DIR`. Without an
    /// explicit socket, either a Wayland socket or an X11 name must exist.
    #[cfg(unix)]
    pub fn from_env(explicit_wayland: Option<&OsStr>) -> Result<Self, String> {
        use std::os::unix::fs::FileTypeExt;

        let runtime = std::env::var_os("XDG_RUNTIME_DIR");
        let resolve = |name: &OsStr| {
            let path = Path::new(name);
            if path.is_absolute() {
                Some(path.to_owned())
            } else {
                runtime.as_ref().map(|dir| Path::new(dir).join(path))
            }
        };
        let explicit = explicit_wayland
            .map(|name| {
                resolve(name)
                    .map(|path| (name, path))
                    .ok_or("XDG_RUNTIME_DIR is required for a relative Wayland socket")
            })
            .transpose()?;
        if explicit.is_some() {
            return select(explicit, None, None);
        }
        let wayland = std::env::var_os("WAYLAND_DISPLAY");
        let available = wayland.as_deref().and_then(|name| {
            let path = resolve(name)?;
            std::fs::metadata(&path)
                .ok()?
                .file_type()
                .is_socket()
                .then_some((name, path))
        });
        let x11 = std::env::var_os("DISPLAY");
        select(None, available, x11.as_deref())
    }

    /// Select the native display for this launch: on Windows, the desktop.
    /// A Wayland socket cannot be named there.
    ///
    /// # Errors
    /// When a Wayland socket is named.
    #[cfg(windows)]
    pub fn from_env(explicit_wayland: Option<&OsStr>) -> Result<Self, String> {
        if let Some(socket) = explicit_wayland {
            return Err(format!("Wayland is not available on Windows: cannot open socket {}", Path::new(socket).display()));
        }
        Ok(DisplaySelection { name: OsString::from("windows"), backend: Backend::Windows })
    }

    #[must_use]
    pub fn name(&self) -> &OsStr {
        &self.name
    }

    #[must_use]
    pub fn wayland_socket(&self) -> Option<&Path> {
        match &self.backend {
            Backend::Wayland(path) => Some(path),
            Backend::X11 => None,
            #[cfg(windows)]
            Backend::Windows => None,
        }
    }

    #[must_use]
    pub fn pgtk_display_class(&self) -> &'static str {
        match self.backend {
            Backend::Wayland(_) => "GdkWaylandDisplay",
            Backend::X11 => "GdkX11Display",
            // What GTK names its Windows display, the pgtk frame's class there.
            #[cfg(windows)]
            Backend::Windows => "GdkWin32Display",
        }
    }

    pub(crate) fn pixel_policy(&self) -> PixelPolicy {
        match self.backend {
            Backend::Wayland(_) => PixelPolicy::Logical,
            Backend::X11 => PixelPolicy::Physical,
            // winit reports the monitor's scale factor, as Wayland's compositor does.
            #[cfg(windows)]
            Backend::Windows => PixelPolicy::Logical,
        }
    }
}

#[cfg(unix)]
fn select(
    explicit: Option<(&OsStr, PathBuf)>,
    available_wayland: Option<(&OsStr, PathBuf)>,
    x11: Option<&OsStr>,
) -> Result<DisplaySelection, String> {
    if let Some((name, socket)) = explicit.or(available_wayland) {
        return Ok(DisplaySelection {
            name: name.to_owned(),
            backend: Backend::Wayland(socket),
        });
    }
    if let Some(name) = x11.filter(|name| !name.is_empty()) {
        return Ok(DisplaySelection {
            name: name.to_owned(),
            backend: Backend::X11,
        });
    }
    Err("No display available: WAYLAND_DISPLAY must name a socket or DISPLAY must be set".into())
}

#[cfg(test)]
#[path = "tests/display_selection_test.rs"]
mod tests;
