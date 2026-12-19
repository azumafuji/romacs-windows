//! Typed, name-based configuration protocol for renderer effects.
//!
//! `VisualConfig` is the complete control-plane snapshot; its properties are
//! named here once, in `set_property` and `effect_values`, and the schema
//! tests pin those two to the published schema.

use crate::{CursorLookStyle, VisualConfig, px};
use serde::de::IntoDeserializer;
use std::fmt;

#[derive(Clone, Debug, PartialEq)]
pub enum EffectValue {
    Bool(bool),
    Integer(i64),
    Number(f64),
    Symbol(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum EffectOperation {
    /// Set EFFECT's PROPERTIES, both named as Lisp or Rust spells them.
    Set {
        effect: String,
        properties: Vec<(String, EffectValue)>,
    },
}

impl EffectOperation {
    pub fn set<E, P, I>(effect: E, properties: I) -> Self
    where
        E: Into<String>,
        P: Into<String>,
        I: IntoIterator<Item = (P, EffectValue)>,
    {
        Self::Set {
            effect: effect.into(),
            properties: properties
                .into_iter()
                .map(|(name, value)| (name.into(), value))
                .collect(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffectConfigError {
    message: String,
}

impl EffectConfigError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for EffectConfigError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for EffectConfigError {}

impl VisualConfig {
    /// Apply all operations to a new snapshot.  The receiver is never
    /// mutated, so callers publish only after every operation validates.
    ///
    /// # Errors
    ///
    /// Rejects unknown effects or properties, invalid property values and
    /// an unknown final cursor style.
    pub fn apply_effects(&self, operations: &[EffectOperation]) -> Result<Self, EffectConfigError> {
        let mut next = self.clone();
        // A style is checked once every operation has applied, so the last
        // one set is the one that has to name a style.
        let mut style = None;
        for operation in operations {
            let EffectOperation::Set { effect, properties } = operation;
            let slot = rust_name(effect);
            if !EFFECTS.contains(&slot.as_str()) {
                return Err(EffectConfigError::new(format!("unknown effect `{effect}`")));
            }
            for (property, value) in properties {
                next.set_property(&slot, &rust_name(property), value, &mut style)
                    .map_err(|expected| {
                        EffectConfigError::new(match expected {
                            None => format!("effect `{effect}` has no property `{property}`"),
                            Some(expected) => {
                                format!("effect `{effect}` property `{property}` expects {expected}")
                            }
                        })
                    })?;
            }
        }
        if let Some(name) = style {
            next.cursor_look.style = parse_style(&name)?;
        }
        Ok(next)
    }

    #[must_use]
    pub fn effect_names(&self) -> Vec<String> {
        EFFECTS.iter().map(|name| lisp_name(name)).collect()
    }

    /// EFFECT's properties, in alphabetical order.
    ///
    /// # Errors
    ///
    /// Returns an error if no effect has that name.
    pub fn effect_values(
        &self,
        effect: &str,
    ) -> Result<Vec<(String, EffectValue)>, EffectConfigError> {
        let look = &self.cursor_look;
        let values = match rust_name(effect).as_str() {
            "cursor_look" => vec![
                ("ghost-opacity", EffectValue::Number(f64::from(look.ghost_opacity))),
                ("glow-opacity", EffectValue::Number(f64::from(look.glow_opacity))),
                ("glow-reach", EffectValue::Number(f64::from(look.glow_reach))),
                ("style", EffectValue::Symbol(<&str>::from(look.style).to_owned())),
            ],
            "motion" => vec![
                ("face-transition-ms", EffectValue::Integer(i64::from(self.motion.face_transition_ms))),
                ("reduced", EffectValue::Bool(self.motion.reduced)),
            ],
            _ => return Err(EffectConfigError::new(format!("unknown effect `{effect}`"))),
        };
        Ok(values.into_iter().map(|(name, value)| (name.to_owned(), value)).collect())
    }

    /// Set property KEY of effect SLOT to VALUE; a style is left in STYLE.
    /// `Err(None)` when SLOT has no KEY, `Err(Some(what))` when VALUE is not
    /// what it takes.
    fn set_property(
        &mut self,
        slot: &str,
        key: &str,
        value: &EffectValue,
        style: &mut Option<String>,
    ) -> Result<(), Option<&'static str>> {
        let look = &mut self.cursor_look;
        match (slot, key) {
            ("cursor_look", "style") => match value {
                EffectValue::Symbol(name) => *style = Some(name.clone()),
                _ => return Err(Some("a symbol")),
            },
            ("cursor_look", "glow_reach") => look.glow_reach = number(key, value)?,
            ("cursor_look", "glow_opacity") => look.glow_opacity = number(key, value)?,
            ("cursor_look", "ghost_opacity") => look.ghost_opacity = number(key, value)?,
            ("motion", "reduced") => match value {
                EffectValue::Bool(on) => self.motion.reduced = *on,
                _ => return Err(Some("a boolean")),
            },
            ("motion", "face_transition_ms") => self.motion.face_transition_ms = milliseconds(value)?,
            _ => return Err(None),
        }
        Ok(())
    }
}

/// Every effect, by its Rust name, in declaration order.
const EFFECTS: &[&str] = &["cursor_look", "motion"];

fn rust_name(name: &str) -> String {
    name.replace('-', "_")
}

fn lisp_name(name: &str) -> String {
    name.replace('_', "-")
}

/// A style by its serde name, refused with serde's own message.
fn parse_style(name: &str) -> Result<CursorLookStyle, EffectConfigError> {
    serde::Deserialize::deserialize(name.into_deserializer()).map_err(
        |error: serde::de::value::Error| {
            EffectConfigError::new(format!("invalid effect configuration: {error}"))
        },
    )
}

/// VALUE as the renderer's number for PROPERTY.
fn number(property: &str, value: &EffectValue) -> Result<f32, Option<&'static str>> {
    let value = match value {
        EffectValue::Number(value) => *value,
        EffectValue::Integer(value) => px::signed64(*value),
        _ => return Err(Some("a number")),
    };
    if !value.is_finite() {
        return Err(Some("a finite number"));
    }
    if value.abs() > f64::from(f32::MAX) {
        return Err(Some("a number representable by the renderer"));
    }
    if is_unit_interval(property) && !(0.0..=1.0).contains(&value) {
        return Err(Some("a number between 0 and 1"));
    }
    if value < 0.0 {
        return Err(Some("a non-negative number"));
    }
    Ok(px::narrow(value))
}

/// VALUE as a face transition's milliseconds: a whole number up to
/// `MotionConfig::MAX_FACE_TRANSITION_MS`.
fn milliseconds(value: &EffectValue) -> Result<u32, Option<&'static str>> {
    const EXPECTED: &str = "a whole number of milliseconds from 0 to 500";
    let max = crate::visual_config::MotionConfig::MAX_FACE_TRANSITION_MS;
    match value {
        EffectValue::Integer(ms) => u32::try_from(*ms).ok().filter(|ms| *ms <= max).ok_or(Some(EXPECTED)),
        _ => Err(Some(EXPECTED)),
    }
}

/// What a numeric property's own name says about it: the rule `number`
/// enforces when a value arrives, stated ahead of time so a customization
/// widget is built with the right bounds.
#[must_use]
pub fn kind_for_number_property(property: &str) -> crate::effect_config::PropertyKind {
    if is_unit_interval(property) {
        crate::effect_config::PropertyKind::UnitInterval
    } else {
        crate::effect_config::PropertyKind::Number
    }
}

fn is_unit_interval(property: &str) -> bool {
    property.contains("opacity")
}
