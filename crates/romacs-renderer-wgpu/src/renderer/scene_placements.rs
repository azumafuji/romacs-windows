//! Scene placements: one placement of a scene, drawn by its own
//! [`ScenePass`] and installed in the shader-surface cache as a
//! pipeline-less surface, so a frame shows it as an ordinary surface glyph
//! (both composite paths, the LRU touch and `mark_drawn`), as a model view is.
//! Its target holds premultiplied colour over a transparent clear, so the
//! frame composites it premultiplied: what the scene leaves undrawn shows the
//! frame beneath at the frame's own opacity.
//! Its targets are charged to the shader-surface cache's media budget charges
//! under the placement's id, never evictable.

use romacs_display_protocol::px;
use rustc_hash::FxHashMap;

use super::WgpuRenderer;
use crate::scene_graph::{CacheSources, ScenePass, SceneStats, draw::DrawList};
use crate::shader_surface_cache::ShaderSurfaceCache;
use crate::WgpuGlyphAtlas;

/// Each placement's pass and the device size of the target it installed.
#[derive(Default)]
pub(crate) struct ScenePlacements {
    passes: FxHashMap<u32, (ScenePass, Option<[u32; 2]>)>,
}

impl WgpuRenderer {
    /// Draw `list` as placement `id` at the device scale and install its root
    /// target as surface `id`. The list's samples may name the renderer's
    /// images and shader surfaces; `atlas` lends its texture bind group
    /// layout to a new placement's pass.
    ///
    /// # Errors
    /// Returns an error for a missing root, failed scene pass or rejected surface.
    pub fn render_scene_placement(
        &mut self,
        id: u32,
        list: &DrawList,
        atlas: &WgpuGlyphAtlas,
    ) -> Result<SceneStats, String> {
        let target = list.targets.last().ok_or("scene draw list has no targets")?;
        let root = target.id;
        let (pass, installed) = self.scene_placements.passes.entry(id).or_insert_with(|| {
            (ScenePass::new(&self.device, &self.queue, atlas.bind_group_layout()), None)
        });
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("Scene placement"),
        });
        let sources = CacheSources {
            images: Some(&self.caches.image),
            surfaces: Some(&self.caches.surface),
        };
        let stats = pass
            .render(
                &self.device,
                &self.queue,
                &mut encoder,
                list,
                self.scale_factor,
                &sources,
            )
            .map_err(|e| e.to_string())?;
        self.queue.submit([encoder.finish()]);
        pass.submitted();
        let texture = pass.texture(root).ok_or("scene placement drew no root")?;
        let size = [texture.width(), texture.height()];
        if *installed != Some(size) {
            let prepared = ShaderSurfaceCache::prepare_rendered(
                &self.device,
                self.caches.image.bind_group_layout(),
                self.caches.image.sampler(),
                texture.clone(),
                pass.view(root).ok_or("scene placement drew no root")?.clone(),
                (px::extent64(target.size.width.round()), px::extent64(target.size.height.round())),
                (size[0], size[1]),
            )?
            .premultiplied();
            self.caches.surface.install_prepared(id, prepared);
            *installed = Some(size);
            let bytes = usize::try_from(pass.resident_bytes()).unwrap_or(usize::MAX);
            self.caches.surface.charges.charge(id, bytes, false);
        }
        Ok(stats)
    }

    /// Forget placement `id`: its pass, its targets and its surface.
    pub fn free_scene_placement(&mut self, id: u32) {
        if self.scene_placements.passes.remove(&id).is_some() {
            self.free_surface(id);
        }
    }
}
