//! Pure mapping between the store's mesh-level state and what the GPU
//! paints and reports: highlight targets and layers resolved against a
//! loaded scene, their topology checked, and a GPU pick turned back into
//! a mesh, face and original-coordinate point.

use romacs_display_protocol::model::{ModelHighlightLayer, ModelHit, ModelTarget};

use romacs_display_protocol::px;

use super::gpu::{GpuHighlight, GpuLayer, GpuPaint, GpuPoint, RawPick};
use super::scene::ModelScene;

/// Map a GPU pick to the Lisp-facing hit: per-mesh face and the point in
/// original coordinates.
pub(crate) fn resolve_pick(scene: &ModelScene, raw: RawPick) -> Option<ModelHit> {
    let (global, barycentric) = raw.hit?;
    let (mesh, face) = scene.locate(global)?;
    let point = scene.point_on(mesh, face, barycentric)?;
    Some(ModelHit {
        mesh,
        face,
        barycentric,
        point,
    })
}

/// Why `target` does not fit `scene`'s topology, if it does not.
pub(crate) fn target_error(scene: &ModelScene, target: &ModelTarget) -> Option<String> {
    let mesh = target.mesh();
    let Some(m) = scene.meshes().get(mesh as usize) else {
        return Some(format!("highlight mesh {mesh} out of range"));
    };
    let faces = m.triangles.len() as u64;
    match target {
        ModelTarget::Object { .. } => None,
        ModelTarget::Point { face, .. } => {
            (u64::from(*face) >= faces).then(|| format!("highlight face {face} out of range"))
        }
        ModelTarget::Region { faces: list, .. } => list
            .iter()
            .find(|f| u64::from(**f) >= faces)
            .map(|f| format!("highlight face {f} out of range")),
    }
}

/// The same mesh, point disc or global face list is used alone or in a layer.
fn paint(scene: &ModelScene, target: &ModelTarget) -> Option<GpuPaint> {
    Some(match target {
        ModelTarget::Object { mesh } => GpuPaint::Mesh(*mesh),
        ModelTarget::Point {
            mesh,
            face,
            barycentric,
            tolerance,
        } => GpuPaint::Point(GpuPoint {
            mesh: *mesh,
            centre: scene.normalise(scene.point_on(*mesh, *face, *barycentric)?),
            radius: px::narrow(tolerance / scene.radius()),
        }),
        ModelTarget::Region { mesh, faces } => GpuPaint::Faces(
            faces
                .iter()
                .filter_map(|f| scene.global_face(*mesh, *f))
                .collect(),
        ),
    })
}

/// Resolve a (validated) highlight into what the GPU paints. A target
/// suppresses the selection entirely (canvas-3d `render.py:155`).
pub(crate) fn gpu_highlight(
    scene: &ModelScene,
    target: Option<&ModelTarget>,
    selected: Option<u16>,
) -> GpuHighlight {
    let mut out = GpuHighlight::default();
    match target {
        None => out.mesh = selected,
        Some(target) => match paint(scene, target) {
            Some(GpuPaint::Mesh(mesh)) => out.mesh = Some(mesh),
            Some(GpuPaint::Point(point)) => out.point = Some(point),
            Some(GpuPaint::Faces(faces)) => out.faces = Some(faces),
            None => {}
        },
    }
    out
}

/// Resolve (validated) coloured layers into what the GPU paints, in
/// order: a later layer wins where layers overlap. A point whose face
/// has no position paints nothing, as with a single target.
pub(crate) fn gpu_layers(scene: &ModelScene, layers: &[ModelHighlightLayer]) -> GpuHighlight {
    let layers = layers
        .iter()
        .filter_map(|layer| {
            Some(GpuLayer {
                color: layer.color,
                paint: paint(scene, &layer.target)?,
            })
        })
        .collect();
    GpuHighlight {
        layers,
        ..GpuHighlight::default()
    }
}
