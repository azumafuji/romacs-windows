//! The cursor's look (`romacs-cursor-look-*`): how much of a cursor shows
//! and the light around it, from the look, whether it is its frame's active
//! cursor, and whether its frame has the focus.  Pure: the cursor emitter draws what
//! this decides, so every path that draws a cursor shows the same one.

use romacs_display_protocol::{CursorLookConfig, CursorLookStyle, CursorStyle};

/// One cursor's light.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct CursorLight {
    /// The cursor's opacity, 1 for a lit cursor, the ghost's for an
    /// unselected or unfocused one.
    pub(super) body: f32,
    /// The glow's opacity around a bar or hbar; 0 draws none.
    pub(super) glow: f32,
    /// A filled box drawn as its outline: an unfocused frame's cursor, as
    /// GNU draws it hollow.
    pub(super) hollow_box: bool,
}

/// How far beyond a cursor's own rect its look may touch pixels: the
/// glow's reach and the one pixel its quad's edge shades; none for
/// `plain`.  The cursor layer's footprint is the cursor's rect grown by
/// this on every side, and the glow is drawn within it (its quad is padded
/// by exactly this, `glow_reach` + 1).
#[must_use]
pub fn cursor_light_outset(look: &CursorLookConfig) -> f32 {
    if look.style == CursorLookStyle::Plain { 0.0 } else { glow_reach(look) + 1.0 }
}

/// How far the glow around a lit bar reaches.
pub(super) fn glow_reach(look: &CursorLookConfig) -> f32 {
    look.glow_reach.max(0.0)
}

/// The light of a cursor of STYLE under LOOK: lit when ACTIVE, its
/// frame's selected window's cursor, and its frame FOCUSED; a ghost else.
pub(super) fn cursor_light(look: &CursorLookConfig, style: CursorStyle, active: bool, focused: bool) -> CursorLight {
    if look.style == CursorLookStyle::Plain {
        return CursorLight { body: 1.0, glow: 0.0, hollow_box: false };
    }
    let lit = active && focused;
    let line = matches!(style, CursorStyle::Bar(_) | CursorStyle::Hbar(_));
    CursorLight {
        body: if lit { 1.0 } else { look.ghost_opacity.clamp(0.0, 1.0) },
        glow: if lit && line { look.glow_opacity.clamp(0.0, 1.0) } else { 0.0 },
        hollow_box: matches!(style, CursorStyle::FilledBox) && !lit,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use romacs_display_protocol::types::Px;

    #[test]
    fn the_footprint_grows_by_the_glow_and_not_at_all_for_plain() {
        let soft = CursorLookConfig::default();
        assert_eq!(Px(cursor_light_outset(&soft)), Px(soft.glow_reach + 1.0));
        let plain = CursorLookConfig { style: CursorLookStyle::Plain, ..Default::default() };
        assert_eq!(Px(cursor_light_outset(&plain)), Px(0.0));
    }

    #[test]
    fn plain_draws_every_cursor_whole_and_unlit() {
        let look = CursorLookConfig { style: CursorLookStyle::Plain, ..Default::default() };
        for (style, active, focused) in [(CursorStyle::Bar(2.0), true, false), (CursorStyle::FilledBox, false, true)] {
            assert_eq!(cursor_light(&look, style, active, focused), CursorLight { body: 1.0, glow: 0.0, hollow_box: false });
        }
    }

    #[test]
    fn soft_lights_the_focused_cursor_and_ghosts_the_rest() {
        let look = CursorLookConfig::default();
        let lit = CursorLight { body: 1.0, glow: look.glow_opacity, hollow_box: false };
        let ghost = CursorLight { body: look.ghost_opacity, glow: 0.0, hollow_box: false };
        let bar = CursorStyle::Bar(2.0);
        let block = CursorStyle::FilledBox;
        assert_eq!(cursor_light(&look, bar, true, true), lit);
        assert_eq!(cursor_light(&look, CursorStyle::Bar(1.0), false, true), ghost);
        assert_eq!(cursor_light(&look, block, true, false), CursorLight { hollow_box: true, ..ghost });
        assert_eq!(cursor_light(&look, bar, true, false), ghost);
        assert_eq!(cursor_light(&look, block, true, true), CursorLight { glow: 0.0, ..lit });
    }
}
