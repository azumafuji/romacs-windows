//! A frame's `fullscreen` parameter, as the window system applies it to
//! the frame's native window: the same on Wayland and X11.

/// What a top-level frame's window is asked to be.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FrameFullscreen {
    /// Neither fullscreen nor maximized.
    #[default]
    Off,
    /// Maximized: the work area, with the desktop's panels and decorations.
    Maximized,
    /// Borderless on its whole monitor.
    Full,
}

impl FrameFullscreen {
    /// The state a `fullscreen` parameter names, the symbol NAME (None for
    /// nil): `fullboth` or `fullscreen` fill the monitor; `maximized`
    /// maximizes, as do `fullwidth` and `fullheight`, which no window
    /// system here offers apart; nil restores. None for any other value,
    /// which is only stored.
    #[must_use]
    pub fn of_parameter(name: Option<&str>) -> Option<Self> {
        match name {
            None => Some(Self::Off),
            Some("fullboth" | "fullscreen") => Some(Self::Full),
            Some("maximized" | "fullwidth" | "fullheight") => Some(Self::Maximized),
            Some(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::FrameFullscreen;

    #[test]
    fn parameter_values_name_window_states() {
        let of = FrameFullscreen::of_parameter;
        assert_eq!([of(None), of(Some("fullboth")), of(Some("fullscreen"))], [Some(FrameFullscreen::Off), Some(FrameFullscreen::Full), Some(FrameFullscreen::Full)]);
        assert_eq!([of(Some("maximized")), of(Some("fullwidth")), of(Some("fullheight"))], [Some(FrameFullscreen::Maximized); 3]);
        assert_eq!(of(Some("sideways")), None);
    }
}
