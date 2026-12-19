//! Wavefront OBJ models: parsing, scene budgets, camera fitting and Gnosis
//! scene manifest validation.
//!
//! Pure functions over bytes already read: no file I/O, no evaluator, no
//! GPU. The values a model exchanges with the display (`ModelView`,
//! `ModelChange`, `ModelEvent`) stay in `romacs_display_protocol::model`.

pub mod camera;
pub mod obj;
pub mod scene;
pub mod validate;

#[cfg(test)]
mod geometry_tests;
