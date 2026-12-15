//! Applying Lisp changes to one model. Only a highlight can be accepted
//! before its topology can be checked, or fall back to a cleared value.

use romacs_display_protocol::model::{
    MODEL_EDGE_RANGE, MODEL_MAX_HIGHLIGHT_LAYERS, MODEL_MAX_MESHES, ModelChange, ModelHighlightLayer,
    ModelMeshDisplay, ModelTarget,
};

use super::{Entry, ModelEvent, ModelGpuHost, ModelScene, ModelStatus, ModelStore};
use crate::model::gpu::GpuHighlight;
use crate::model::resolve::{gpu_highlight, gpu_layers, target_error};

#[derive(Default, PartialEq)]
pub(super) struct Highlight {
    target: Option<ModelTarget>,
    selected: Option<u16>,
    layers: Vec<ModelHighlightLayer>,
}

impl Highlight {
    fn single(target: Option<ModelTarget>, selected: Option<u16>) -> Result<Self, String> {
        Ok(Self {
            target: target.map(ModelTarget::validated).transpose()?,
            selected,
            layers: Vec::new(),
        })
    }

    fn layers(layers: Vec<ModelHighlightLayer>) -> Result<Self, String> {
        if layers.len() > MODEL_MAX_HIGHLIGHT_LAYERS {
            return Err(format!(
                "at most {MODEL_MAX_HIGHLIGHT_LAYERS} highlight layers, got {}",
                layers.len()
            ));
        }
        Ok(Self {
            layers: layers
                .into_iter()
                .map(ModelHighlightLayer::validated)
                .collect::<Result<_, _>>()?,
            ..Self::default()
        })
    }

    fn topology_error(&self, scene: &ModelScene) -> Option<String> {
        self.target
            .as_ref()
            .and_then(|t| target_error(scene, t))
            .or_else(|| {
                self.selected
                    .filter(|m| usize::from(*m) >= scene.meshes().len())
                    .map(|m| format!("selected mesh {m} out of range"))
            })
            .or_else(|| {
                self.layers
                    .iter()
                    .find_map(|layer| target_error(scene, &layer.target))
            })
    }

    pub(super) fn resolved(&self, scene: &ModelScene) -> GpuHighlight {
        if self.layers.is_empty() {
            gpu_highlight(scene, self.target.as_ref(), self.selected)
        } else {
            gpu_layers(scene, &self.layers)
        }
    }
}

impl ModelStore {
    /// Apply Lisp request `req` (design §3). Every request is settled:
    /// applied, or rejected with `Error{req}`.
    pub fn update(&mut self, id: u32, req: u64, change: ModelChange, host: Option<&mut dyn ModelGpuHost>) {
        let Some(entry) = self.entries.get_mut(&id) else {
            return;
        };
        let result = if entry.status == ModelStatus::Failed {
            Err("model failed".to_owned())
        } else if entry.frozen {
            Err("model is frozen".to_owned())
        } else {
            match change {
                ModelChange::View(view) => view.validated().map(|view| {
                    entry.view = view;
                    entry.changed();
                }),
                ModelChange::Highlight { target, selected } => {
                    entry.set_highlight(req, Highlight::single(target, selected))
                }
                ModelChange::HighlightLayers(layers) => entry.set_highlight(req, Highlight::layers(layers)),
                ModelChange::Display(display) => entry.set_display(display),
                ModelChange::Resize { width, height } => entry.resize(id, (width, height), self.scale, host),
                ModelChange::Freeze => {
                    entry.freeze(id, &mut self.capture, &mut self.events);
                    Ok(())
                }
            }
        };
        if let Err(error) = result {
            self.events.push((
                id,
                ModelEvent::Error {
                    req: Some(req),
                    error,
                },
            ));
        }
        entry.readiness.settle(req);
        entry.evaluate(id, &mut self.events);
    }
}

impl Entry {
    /// Malformed highlights and topology errors have the same applied
    /// fallback (design §2): clear the highlight and report one error.
    fn set_highlight(&mut self, req: u64, highlight: Result<Highlight, String>) -> Result<(), String> {
        let (highlight, result) = match highlight {
            Ok(valid) => (valid, Ok(())),
            Err(error) => (Highlight::default(), Err(error)),
        };
        if self.highlight != highlight {
            self.highlight = highlight;
            self.changed();
        }
        if self.status == ModelStatus::Ready {
            self.validate_highlight()?;
        } else {
            self.unvalidated_highlight = Some(req);
        }
        result
    }

    pub(super) fn validate_highlight(&mut self) -> Result<(), String> {
        if let Some(scene) = self.scene.as_deref()
            && let Some(error) = self.highlight.topology_error(scene)
        {
            self.highlight = Highlight::default();
            self.changed();
            return Err(error);
        }
        Ok(())
    }

    /// Replace every mesh's display; a malformed request changes nothing.
    fn set_display(&mut self, display: Vec<ModelMeshDisplay>) -> Result<(), String> {
        if display.len() > MODEL_MAX_MESHES {
            return Err(format!(
                "at most {MODEL_MAX_MESHES} mesh displays, got {}",
                display.len()
            ));
        }
        let display = display
            .into_iter()
            .map(ModelMeshDisplay::validated)
            .collect::<Result<Vec<_>, _>>()?;
        if self.display != display {
            self.display = display;
            self.changed();
        }
        Ok(())
    }

    fn resize(
        &mut self,
        id: u32,
        logical: (u32, u32),
        scale: f32,
        host: Option<&mut dyn ModelGpuHost>,
    ) -> Result<(), String> {
        let (width, height) = logical;
        if !MODEL_EDGE_RANGE.contains(&width) || !MODEL_EDGE_RANGE.contains(&height) {
            return Err(format!("model size {width}x{height} outside 32..2048"));
        }
        if let Some(host) = host.filter(|_| self.status == ModelStatus::Ready && self.uploaded) {
            // A refused resize keeps both the old size and the old texture.
            self.size_px = host.model_resize(id, logical, scale)?;
            self.changed();
        }
        self.logical = logical;
        Ok(())
    }

    fn freeze(&mut self, id: u32, capture: &mut Option<super::Capture>, events: &mut super::Events) {
        self.frozen = true;
        self.queued_pick = None;
        self.wheel_deadline = None;
        if let Some(held) = capture.filter(|c| c.id == id) {
            *capture = None;
            if held.orbiting {
                self.settle_interaction(id, events);
            }
        }
        self.finish_view(id, events);
    }
}
