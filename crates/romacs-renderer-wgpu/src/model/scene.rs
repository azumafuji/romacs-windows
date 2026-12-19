//! Scene normalisation for the native model view, shared via
//! [`romacs_model::scene`].

pub use romacs_model::scene::{
    MAX_MODEL_MESHES, MAX_MODEL_TRIANGLES, MAX_MODEL_VERTICES, ModelScene, SceneError, face_normal,
    remaining_limits,
};
#[cfg(test)]
pub(crate) use romacs_model::obj::ObjMesh;
#[cfg(test)]
pub(crate) use romacs_model::scene::CHECK_EVERY;

#[cfg(test)]
mod tests;
