//! A key's press or release by its place on the keyboard, for a buffer
//! that asked for every edge (`romacs-key-edge-events`): a game holding
//! keys down, a bare modifier pressed alone. Lisp reads one as the special
//! event `(romacs-key-edge CODE PRESSED REPEAT MODIFIERS)`.

use crate::TransportModifierBit;

/// One edge of one key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyEdge {
    /// The key's W3C `KeyboardEvent.code` (`"KeyW"`, `"ControlLeft"`);
    /// `None` when every key was let go at once, as the window lost focus.
    pub code: Option<&'static str>,
    pub pressed: bool,
    /// A press the platform repeats while the key is held.
    pub repeat: bool,
    /// The modifiers held, as [`TransportModifierBit`] masks.
    pub modifiers: u32,
}

impl KeyEdge {
    /// The edge that lets every key go: what a game hears as the window
    /// loses focus, so no key stays held.
    pub const RESET: KeyEdge = KeyEdge { code: None, pressed: false, repeat: false, modifiers: 0 };
}

/// The Lisp names of the modifiers in MODIFIERS, in GNU's order of
/// `event-modifiers`' symbols: shift, control, meta, alt, super, hyper.
#[must_use]
pub fn modifier_names(modifiers: u32) -> Vec<&'static str> {
    use TransportModifierBit::{Alt, Ctrl, Hyper, Meta, Shift, Super};
    [(Shift, "shift"), (Ctrl, "control"), (Meta, "meta"), (Alt, "alt"), (Super, "super"), (Hyper, "hyper")]
        .into_iter()
        .filter(|(bit, _)| modifiers & bit.mask() != 0)
        .map(|(_, name)| name)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modifiers_are_named_in_order() {
        assert!(modifier_names(0).is_empty());
        let all = (0..6).fold(0, |bits, n| bits | 1 << n);
        assert_eq!(modifier_names(all), ["shift", "control", "meta", "alt", "super", "hyper"]);
        assert_eq!(modifier_names(TransportModifierBit::Ctrl.mask() | TransportModifierBit::Shift.mask()), ["shift", "control"]);
    }
}
