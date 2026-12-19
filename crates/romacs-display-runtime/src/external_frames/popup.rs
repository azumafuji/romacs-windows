//! A page's popup widget (an open `<select>` list, a date picker), drawn
//! over the page's texture on the GPU.
//!
//! CEF paints the popup apart from the view, and the view without it. The
//! page's texture is what the render thread shows, so while a popup shows
//! it holds the view with the popup copied over it, and the view as CEF
//! painted it is kept in a base texture beside: a view paint goes to the
//! base and is composed again, a popup paint is composed over the base,
//! and closing copies the base back, so the page under the popup returns
//! at once. Without a popup the view goes straight to the page's texture,
//! as before, and no base exists.
//!
//! Each composition is one submission on the renderer's queue, so the
//! render thread samples the page with the popup whole or not at all. The
//! popup is clipped to the view: what lies outside is never copied.

use romacs_browser_proto::frame;

use super::Gpu;

/// The popup over a page: its last paint, at ORIGIN in the view, and the
/// view under it.
#[derive(Clone)]
pub(crate) struct Popup {
    pub texture: wgpu::Texture,
    pub origin: (i32, i32),
    /// The view as CEF last painted it, the page texture's size and format.
    pub base: wgpu::Texture,
}

/// Where the view is when a composition starts.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ViewIn {
    /// The page's texture holds the view: keep it as the base first.
    Page,
    /// The base holds the view: copy it to the page's texture.
    Base,
}

/// A texture of PAGE's size and format, to keep the view under a popup.
pub(super) fn base_for(gpu: &Gpu, page: &wgpu::Texture) -> wgpu::Texture {
    romacs_renderer_wgpu::renderer::external_surfaces::texture(&gpu.device, (page.width(), page.height()), page.format())
}

/// Draw POPUP over PAGE, the view coming from where VIEW is.
///
/// # Errors
/// The popup's format is not the page's, or the device refused the copies.
pub(super) fn compose(gpu: &Gpu, page: &wgpu::Texture, popup: &Popup, view: ViewIn) -> Result<(), String> {
    if popup.texture.format().remove_srgb_suffix() != page.format().remove_srgb_suffix() {
        return Err(format!("a {:?} popup over a {:?} page", popup.texture.format(), page.format()));
    }
    submit(gpu, |encoder| {
        let whole = page.size();
        match view {
            ViewIn::Page => encoder.copy_texture_to_texture(page.as_image_copy(), popup.base.as_image_copy(), whole),
            ViewIn::Base => encoder.copy_texture_to_texture(popup.base.as_image_copy(), page.as_image_copy(), whole),
        }
        if let Some(clip) = frame::clip(popup.origin, (popup.texture.width(), popup.texture.height()), (page.width(), page.height())) {
            let source = at(&popup.texture, clip.source);
            let size = wgpu::Extent3d { width: clip.size.0, height: clip.size.1, depth_or_array_layers: 1 };
            encoder.copy_texture_to_texture(source, at(page, clip.target), size);
        }
    })
}

/// Copy BASE, the view under a popup that closed, back to PAGE.
///
/// # Errors
/// The device refused the copy.
pub(super) fn restore(gpu: &Gpu, page: &wgpu::Texture, base: &wgpu::Texture) -> Result<(), String> {
    if base.size() != page.size() || base.format() != page.format() {
        return Err("the base is not the page's size".to_owned());
    }
    submit(gpu, |encoder| encoder.copy_texture_to_texture(base.as_image_copy(), page.as_image_copy(), page.size()))
}

fn at(texture: &wgpu::Texture, (x, y): (u32, u32)) -> wgpu::TexelCopyTextureInfo<'_> {
    wgpu::TexelCopyTextureInfo { texture, mip_level: 0, origin: wgpu::Origin3d { x, y, z: 0 }, aspect: wgpu::TextureAspect::All }
}

/// Record with RECORD into one command buffer and submit it, refused
/// copies an error.
fn submit(gpu: &Gpu, record: impl FnOnce(&mut wgpu::CommandEncoder)) -> Result<(), String> {
    let scope = gpu.device.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut encoder = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("Romacs browser popup") });
    record(&mut encoder);
    gpu.queue.submit([encoder.finish()]);
    match pollster::block_on(scope.pop()) {
        Some(error) => Err(format!("the popup's copies were refused: {error}")),
        None => Ok(()),
    }
}
