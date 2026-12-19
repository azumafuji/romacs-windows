//! Which `(surface :id ID ...)` glyph a pointer is over, and where in it.
//!
//! The one route from a pointer position to a surface
//! ([`RenderApp::resolve_surface_hit`]): placed as the renderer draws it
//! (`surface_place`), the pointer names a point of its texture as a
//! fraction. Models, document views, a shader's `iMouse` and Lisp's surface
//! pointer events all take that point, from one hit test per pointer
//! event, so a letterbox bar takes no click and `(u, v)` is what the GPU
//! shows there under every `:fit` and `:aspect`.

use romacs_display_protocol::PresentationFramePoint;
use romacs_display_protocol::frame_glyphs::FrameGlyph;
use romacs_display_protocol::surface_fit::{SurfaceFit, surface_clip, surface_hit_uv, surface_place};

use super::super::RenderApp;
use super::super::frame_windows::{GuiFrameRenderState, GuiFrameWindowState};

/// What the hit test reads of the surfaces drawn: each one's default fit
/// and texture size, from the renderer that draws them, at SCALE device
/// pixels per logical one. A surface the renderer holds no texture for
/// draws nothing and takes no pointer; with no renderer (tests), every
/// surface stretches over its glyph.
#[derive(Clone, Copy)]
pub(in crate::render_thread) struct Surfaces<'a> {
    pub renderer: Option<&'a romacs_renderer_wgpu::WgpuRenderer>,
    pub scale: f32,
}

impl Surfaces<'_> {
    /// Surface ID's default fit and texture size, for a glyph `size`
    /// logical pixels; `None` while it draws nothing.
    #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "a glyph edge in device pixels is at most 16384 x 4")]
    fn geometry(self, id: u32, (width, height): (f32, f32)) -> Option<(SurfaceFit, (u32, u32))> {
        match self.renderer {
            Some(renderer) => renderer.surface_geometry(id),
            None => Some((SurfaceFit::Fill, ((width * self.scale).round() as u32, (height * self.scale).round() as u32))),
        }
    }
}

/// A pointer over surface `surface`: the texture point under it, `uv` in
/// `[0, 1)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::render_thread) struct SurfaceHit {
    pub surface: u32,
    pub uv: (f32, f32),
}

/// Whose a surface under the pointer is: a native model's, a document
/// view's, or anything else's (a shader's, another process's pictures),
/// whose pointer Lisp gets while it subscribed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::render_thread) enum SurfaceRole {
    Model,
    Document,
    Lisp,
}

/// A surface under the pointer: its id, the texture point under it as a
/// fraction, and whose it is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::render_thread) struct SurfaceHitAt {
    pub id: u32,
    pub u: f32,
    pub v: f32,
    pub role: SurfaceRole,
}

/// Where a window's pointer is for one event: who owns the point, the
/// frame-local place `(x, y, frame)`, and the surface under it when the
/// event asked.
pub(in crate::render_thread) struct PointerAt {
    pub owner: super::PointerOwner,
    pub place: (f32, f32, u64),
    pub hit: Option<SurfaceHitAt>,
}

/// The topmost surface glyph of ROWS under POINT (the
/// `webview_glyph_hit_test` mirror), placed as it draws (`surface_place`,
/// the renderer's own) and within its clip rect: a point on a clipped-away
/// part or a letterbox bar reaches what lies beneath. Only the rows that
/// hold a surface are looked through, the last first.
///
/// Takes the witnessed point: a raw surface position stops naming the place
/// a user points at the moment the surface's pane starts moving.
pub(in crate::render_thread) fn surface_hit(rows: &romacs_display_protocol::FrameRows, point: PresentationFramePoint, surfaces: Surfaces<'_>) -> Option<SurfaceHit> {
    let point = point.in_frame_space();
    let surface_rows = rows.rows().rev().filter(|row| row.flags().surfaces);
    surface_rows.flat_map(|row| row.glyph_refs().collect::<Vec<_>>().into_iter().rev()).find_map(|glyph| {
        let FrameGlyph::Surface { surface_id, presentation, x, y, width, height, clip_rect, .. } = &*glyph else { return None };
        let surface = surface_id.get();
        let (fit, texture) = surfaces.geometry(surface, (*width, *height))?;
        let placed = surface_place(*presentation, fit, (*x, *y, *width, *height), texture, surfaces.scale)?;
        let uv = surface_hit_uv(surface_clip(placed, clip_rect.as_ref())?, point.x(), point.y())?;
        Some(SurfaceHit { surface, uv })
    })
}

/// Whether POINT falls on any chrome pill (`rounded_fills`) drawn over the
/// frame's media, as it is drawn and as the VM hits it
/// (`RoundedFill::contains`, its corners' cutouts outside), so surface
/// clicks never fire through a floating pill and do through its corners.
fn covered_by_pill(frame: &romacs_display_protocol::FrameGlyphBuffer, point: PresentationFramePoint) -> bool {
    let p = point.in_frame_space();
    let at = romacs_display_protocol::Point::new(p.x(), p.y());
    frame.rounded_fills.iter().any(|fill| fill.contains(at))
}

impl RenderApp {
    /// The surface under a pointer at frame-local `(x, y)` of frame
    /// `target_fid`, as SURFACES draws it, and the texture point under it:
    /// `(surface_id, u, v)`.
    pub(in crate::render_thread) fn surface_target_for_frame_window(
        render: &GuiFrameRenderState,
        target_fid: u64,
        (x, y): (f32, f32),
        surfaces: Surfaces<'_>,
    ) -> Option<(u32, f32, f32)> {
        let (frame, point) = render.glyph_hit_target(target_fid, x, y)?;
        if covered_by_pill(frame, point) { return None; }
        surface_hit(&frame.rows, point, surfaces).map(|hit| (hit.surface, hit.uv.0, hit.uv.1))
    }

    /// The one surface hit test of a pointer event: the surface glyph
    /// under PLACE, the frame-local `(x, y, frame)` of `window_state`, as
    /// this app's renderer draws it, and whose it is. Press, hover and
    /// wheel all come through here, so they cannot answer differently
    /// about the same pixel, and no store asks again.
    pub(in crate::render_thread) fn resolve_surface_hit(&self, window_state: &GuiFrameWindowState, (x, y, frame): (f32, f32, u64)) -> Option<SurfaceHitAt> {
        let surfaces = Self::surfaces_of(self.renderer.as_ref(), window_state);
        let (id, u, v) = Self::surface_target_for_frame_window(&window_state.render, frame, (x, y), surfaces)?;
        let role = if self.models.contains(id) {
            SurfaceRole::Model
        } else if self.documents.contains(id) {
            SurfaceRole::Document
        } else {
            SurfaceRole::Lisp
        };
        Some(SurfaceHitAt { id, u, v, role })
    }

    /// Where the window's pointer is, and, when WANTED, the surface under it.
    pub(in crate::render_thread) fn pointer_at(&self, window_id: winit::window::WindowId, wanted: bool) -> Option<PointerAt> {
        let window_state = self.frame_windows.get_by_winit(window_id)?;
        let (x, y) = window_state.render.mouse_pos;
        let owner = Self::pointer_owner(window_state, x, y);
        let place = owner.raw_target();
        let hit = if wanted { self.resolve_surface_hit(window_state, place) } else { None };
        Some(PointerAt { owner, place, hit })
    }

    /// What the hit test reads of this app's surfaces, at `window_state`'s scale.
    pub(in crate::render_thread) fn surfaces_of<'a>(renderer: Option<&'a romacs_renderer_wgpu::WgpuRenderer>, window_state: &GuiFrameWindowState) -> Surfaces<'a> {
        Surfaces { renderer, scale: scale_of(window_state) }
    }
}

/// `window_state`'s device pixels per logical one, as placement reads it.
#[expect(clippy::cast_possible_truncation, reason = "a display scale factor fits in f32")]
pub(in crate::render_thread) fn scale_of(window_state: &GuiFrameWindowState) -> f32 { window_state.scale_factor() as f32 }
