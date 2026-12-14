//! COLR recorded-graph measurement and `tiny-skia` rasterization.

use super::super::{ColorFaceBytes, ColorGlyphRaster, ColorGlyphRequest, raster_size};
use super::{ClipSource, GraphRecorder, PaintRecord, Positioned, Step};
use crate::font_materializer::raster_sources::ColorGlyphSource;
use romacs_display_protocol::px;
use tiny_skia::{
    BlendMode, FillRule, Mask, Paint as SkiaPaint, Path, PathBuilder, Pixmap, PixmapPaint, Point,
    Shader, SpreadMode, Transform as SkiaTransform,
};
use ttf_parser::colr::{ClipBox, CompositeMode, Table as ColrTable};
use ttf_parser::{GlyphId, NormalizedCoordinate, RgbaColor};

/// Rasterize one glyph from a COLR/CPAL face.
///
/// Returns `None` when the face has no color table, the glyph has no paint
/// graph, or the graph paints nothing.
pub(in super::super) fn paint_colr_glyph(
    source: &ColorFaceBytes,
    request: &ColorGlyphRequest<'_>,
) -> Option<ColorGlyphRaster> {
    let mut face = source.face()?;
    for (tag, value) in request.variations {
        face.set_variation(*tag, *value);
    }
    let units_per_em = f32::from(face.units_per_em());
    let scale = request.px_size / units_per_em;
    if !units_per_em.is_finite() || units_per_em <= 0.0 || !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    let coords: Vec<NormalizedCoordinate> = face.variation_coordinates().to_vec();
    let recorder = record_colr_graph(&face, request, &coords)?;

    // Device space: font units scaled to pixels, y flipped so the baseline is
    // y = 0 and the glyph grows upwards, plus the sub-pixel bin offset.
    let device =
        SkiaTransform::from_row(scale, 0.0, 0.0, -scale, request.offset.0, request.offset.1);
    let bounds = measure(&recorder, device)?;
    let place = SkiaTransform::from_translate(px::signed(-i64::from(bounds.left_px)), px::signed(-i64::from(bounds.top_px)));
    // Pixel = place(device(font unit)) — the grid translation happens in
    // device space, after the graph transform has been applied.
    let placement = place.pre_concat(device);

    let mut surface = Pixmap::new(bounds.width_cells, bounds.height_cells)?;
    let mut state = RasterState::new(&recorder.paths, placement, &surface);
    if !state.replay(&recorder.steps, &mut surface) {
        return None;
    }
    let rgba = surface.take_demultiplied();
    let expected = bounds.width_cells as usize * bounds.height_cells as usize * 4;
    if rgba.len() != expected {
        return None;
    }
    Some(ColorGlyphRaster {
        left: bounds.left_px,
        top: -bounds.top_px,
        width: bounds.width_cells,
        height: bounds.height_cells,
        rgba,
        source: ColorGlyphSource::Colr,
    })
}

fn record_colr_graph<'a>(
    face: &'a ttf_parser::Face<'a>,
    request: &ColorGlyphRequest<'_>,
    coords: &'a [NormalizedCoordinate],
) -> Option<GraphRecorder<'a>> {
    let mut recorder = GraphRecorder::new(face, request.palette, coords);
    let colr: ColrTable<'_> = face.tables().colr?;
    colr.paint(
        GlyphId(request.glyph_id),
        request.palette,
        &mut recorder,
        coords,
        RgbaColor {
            red: request.foreground[0],
            green: request.foreground[1],
            blue: request.foreground[2],
            alpha: request.foreground[3],
        },
    )?;
    // Spec: a color glyph definition must be bounded — "applications must
    // confirm that the color glyph definition is bounded, and must not render
    // the color glyph if the defining graph is not bounded."
    if recorder.malformed || recorder.steps.is_empty() || !graph_is_bounded(&recorder.steps) {
        return None;
    }
    Some(recorder)
}

/// Device-space bounds of everything the graph can paint, snapped outwards.
#[derive(Clone, Copy, Debug)]
struct DeviceBounds {
    left_px: i32,
    /// Top edge in device (y-down) pixels.
    top_px: i32,
    width_cells: u32,
    height_cells: u32,
}

/// One clip in force during measurement: its own bounds, where that coverage
/// came from, and — for a clip box — the rect a shapeless fill can adopt.
struct MeasureClip {
    own: Option<RectF>,
    source: ClipSource,
}

/// Union of every bounded fill's transformed bounds, intersected with the clip
/// stack in force when it was recorded.
///
/// A clip whose source *is* the fill's own geometry is skipped: it bounds the
/// fill by being its shape, and multiplying it in again would square every
/// antialiased edge.
fn measure(recorder: &GraphRecorder<'_>, device: SkiaTransform) -> Option<DeviceBounds> {
    let mut clips: Vec<MeasureClip> = Vec::new();
    let mut union: Option<RectF> = None;
    for step in &recorder.steps {
        match step {
            Step::Fill { shape, bounded, .. } if *bounded => {
                if let Some(clipped) = measure_fill(recorder, shape, &clips, device) {
                    union = Some(match union {
                        Some(acc) => acc.union(clipped),
                        None => clipped,
                    });
                }
            }
            Step::Fill { .. } | Step::PushLayer(_) | Step::PopLayer => {}
            Step::PushClip(positioned) => clips.push(MeasureClip {
                own: shape_bounds(recorder, positioned, device),
                source: ClipSource::Outline(*positioned),
            }),
            Step::PushClipBox {
                clip_box,
                transform,
            } => clips.push(MeasureClip {
                own: clip_box_bounds(*clip_box, *transform, device),
                source: ClipSource::Box {
                    clip_box: *clip_box,
                    transform: *transform,
                },
            }),
            Step::PopClip => {
                clips.pop();
            }
        }
    }
    snap_device_bounds(union?)
}

fn measure_fill(
    recorder: &GraphRecorder<'_>,
    shape: &Positioned,
    clips: &[MeasureClip],
    device: SkiaTransform,
) -> Option<RectF> {
    let (bounds, source) = measure_geometry(recorder, shape, clips, device)?;
    clips
        .iter()
        .filter(|clip| !clip.source.same_geometry(&source, &recorder.paths))
        .try_fold(bounds, |current, clip| {
            // An empty clip — an outline with no contours — hides
            // everything under it.
            current.intersect(clip.own?)
        })
}

fn snap_device_bounds(union: RectF) -> Option<DeviceBounds> {
    // Widths first, in the measurement's own space: casting the edges to i32
    // and subtracting them can overflow once a transform pushed the glyph
    // past the type's range.
    let left = union.x_min.floor();
    let top = union.y_min.floor();
    let width = union.x_max.ceil() - left;
    let height = union.y_max.ceil() - top;
    let (width_cells, height_cells) = raster_size(width, height)?;
    Some(DeviceBounds {
        left_px: px::whole(left),
        top_px: px::whole(top),
        width_cells,
        height_cells,
    })
}

/// The region a fill paints, per the recorded graph: its own shape, or the
/// clip in force when it has none — the spec makes that clip the fill's shape.
fn measure_geometry(
    recorder: &GraphRecorder<'_>,
    shape: &Positioned,
    clips: &[MeasureClip],
    device: SkiaTransform,
) -> Option<(RectF, ClipSource)> {
    if shape.path.is_some() {
        let bounds = shape_bounds(recorder, shape, device)?;
        return Some((bounds, ClipSource::Outline(*shape)));
    }
    match clips.last()?.source {
        ClipSource::Outline(outline) if outline.path.is_some() => {
            let bounds = shape_bounds(recorder, &outline, device)?;
            Some((bounds, ClipSource::Outline(outline)))
        }
        ClipSource::Box {
            clip_box,
            transform,
        } => {
            let bounds = clip_box_bounds(clip_box, transform, device)?;
            Some((
                bounds,
                ClipSource::Box {
                    clip_box,
                    transform,
                },
            ))
        }
        ClipSource::Outline(_) => None,
    }
}

/// Axis-aligned device-space bounds of a positioned path.
fn shape_bounds(
    recorder: &GraphRecorder<'_>,
    positioned: &Positioned,
    device: SkiaTransform,
) -> Option<RectF> {
    let path = positioned
        .path
        .and_then(|id| recorder.paths.get(id.0))?;
    let bounds = path.bounds();
    let matrix = device.pre_concat(positioned.transform);
    transformed_corners(
        matrix,
        [
            (bounds.left(), bounds.top()),
            (bounds.right(), bounds.top()),
            (bounds.right(), bounds.bottom()),
            (bounds.left(), bounds.bottom()),
        ],
    )
}

fn clip_box_bounds(
    clip_box: ClipBox,
    transform: SkiaTransform,
    device: SkiaTransform,
) -> Option<RectF> {
    let matrix = device.pre_concat(transform);
    transformed_corners(
        matrix,
        [
            (clip_box.x_min, clip_box.y_min),
            (clip_box.x_max, clip_box.y_min),
            (clip_box.x_max, clip_box.y_max),
            (clip_box.x_min, clip_box.y_max),
        ],
    )
}

fn transformed_corners(matrix: SkiaTransform, corners: [(f32, f32); 4]) -> Option<RectF> {
    let mut rect = RectF::empty();
    for (x, y) in corners {
        let mut point = Point::from_xy(x, y);
        matrix.map_point(&mut point);
        rect.x_min = rect.x_min.min(point.x);
        rect.y_min = rect.y_min.min(point.y);
        rect.x_max = rect.x_max.max(point.x);
        rect.y_max = rect.y_max.max(point.y);
    }
    rect.is_finite().then_some(rect)
}

/// A device-space rectangle used only for measurement.
#[derive(Clone, Copy, Debug)]
struct RectF {
    x_min: f32,
    y_min: f32,
    x_max: f32,
    y_max: f32,
}

impl RectF {
    /// An empty accumulation: minima start at `+INF`, maxima at `-INF`.
    fn empty() -> Self {
        Self {
            x_min: f32::INFINITY,
            y_min: f32::INFINITY,
            x_max: f32::NEG_INFINITY,
            y_max: f32::NEG_INFINITY,
        }
    }

    fn is_finite(self) -> bool {
        self.x_min.is_finite()
            && self.y_min.is_finite()
            && self.x_max.is_finite()
            && self.y_max.is_finite()
    }

    fn intersect(self, other: Self) -> Option<Self> {
        let rect = Self {
            x_min: self.x_min.max(other.x_min),
            y_min: self.y_min.max(other.y_min),
            x_max: self.x_max.min(other.x_max),
            y_max: self.y_max.min(other.y_max),
        };
        (rect.x_min < rect.x_max && rect.y_min < rect.y_max).then_some(rect)
    }

    fn union(self, other: Self) -> Self {
        Self {
            x_min: self.x_min.min(other.x_min),
            y_min: self.y_min.min(other.y_min),
            x_max: self.x_max.max(other.x_max),
            y_max: self.y_max.max(other.y_max),
        }
    }
}

/// One clip in force: its own coverage, the coverage of every clip down to it,
/// and where its own coverage came from.
struct ClipFrame {
    own: Mask,
    cumulative: Mask,
    source: ClipSource,
    /// The rect a `ClipBox` frame clips to, kept so a shapeless fill under it
    /// can adopt that rect as its own shape.
    box_path: Option<Path>,
}

/// Replays recorded steps onto a pixmap: clip stack, layer stack, fills.
struct RasterState<'a> {
    paths: &'a [Path],
    /// Pixel = transform(font units); graph transforms are composed per step.
    transform: SkiaTransform,
    clips: Vec<ClipFrame>,
    layers: Vec<(Pixmap, CompositeMode)>,
    size: (u32, u32),
}

/// The region a fill paints, for replay: its own recorded shape, or — when it
/// has none — the clip in force, whose own path the spec makes the fill's
/// shape.
///
/// Returns the region's *graph-space* transform alongside the source identity:
/// the caller composes it with the device transform for the fill, and inverts
/// it to place the paint relative to the shape.  The identity lets the caller
/// leave that one clip out of the mask: it bounds the fill by being its shape,
/// not by narrowing it a second time.
fn replay_geometry<'a>(
    paths: &'a [Path],
    clips: &'a [ClipFrame],
    shape: &Positioned,
) -> Option<(&'a Path, SkiaTransform, ClipSource)> {
    if shape.path.is_some() {
        let path = paths.get(shape.path?.0)?;
        return Some((path, shape.transform, ClipSource::Outline(*shape)));
    }
    let frame = clips.last()?;
    match frame.source {
        ClipSource::Outline(outline) if outline.path.is_some() => {
            let path = paths.get(outline.path?.0)?;
            Some((path, outline.transform, ClipSource::Outline(outline)))
        }
        ClipSource::Box {
            clip_box,
            transform,
        } => Some((
            frame.box_path.as_ref()?,
            transform,
            ClipSource::Box {
                clip_box,
                transform,
            },
        )),
        ClipSource::Outline(_) => None,
    }
}

/// Whether the recorded graph paints a bounded region, per the spec's
/// per-format boundedness rules.
///
/// A fill is bounded by a clip in force or by its own shape; a composite is
/// bounded only per the format-32 table, which can bound a sub-graph whose
/// own fills are unbounded (or unbind one whose fills are not).  The
/// composite driver records its two layers as adjacent pushes — backdrop,
/// source — and pops them adjacently, which is what identifies a composite
/// here.
fn graph_is_bounded(steps: &[Step]) -> bool {
    // (mode of the layer, whether it contains an unbounded fill or composite)
    let mut scopes: Vec<(CompositeMode, bool)> = vec![(CompositeMode::SourceOver, false)];
    for (index, step) in steps.iter().enumerate() {
        match step {
            Step::Fill { bounded: false, .. } => {
                if let Some(scope) = scopes.last_mut() {
                    scope.1 = true;
                }
            }
            Step::PushLayer(mode) => scopes.push((*mode, false)),
            Step::PopLayer => {
                let Some((mode, source_unbounded)) = scopes.pop() else {
                    return false;
                };
                if matches!(steps.get(index + 1), Some(Step::PopLayer)) {
                    // This pops a composite's source layer; the next pops the
                    // backdrop wrapper it was composed onto.
                    let Some(backdrop) = scopes.last_mut() else {
                        return false;
                    };
                    backdrop.1 = !composite_is_bounded(mode, !source_unbounded, !backdrop.1);
                } else if let Some(parent) = scopes.last_mut() {
                    parent.1 |= source_unbounded;
                }
            }
            _ => {}
        }
    }
    // The root scope's flag: bounded when nothing unbounded escaped to it.
    scopes.first().is_some_and(|(_, unbounded)| !unbounded)
}

/// The format-32 boundedness table.
fn composite_is_bounded(mode: CompositeMode, source: bool, backdrop: bool) -> bool {
    match mode {
        // Always bounded.
        CompositeMode::Clear => true,
        // Porter-Duff output alpha: source-atop paints only where the
        // backdrop is opaque, destination-atop only where the source is —
        // stronger than the table's "all other modes" fallback, which would
        // reject these graphs even when one operand bounds them.
        CompositeMode::Destination | CompositeMode::DestinationOut | CompositeMode::SourceAtop => backdrop,
        CompositeMode::Source | CompositeMode::SourceOut | CompositeMode::DestinationAtop => source,
        CompositeMode::SourceIn | CompositeMode::DestinationIn => source || backdrop,
        _ => source && backdrop,
    }
}

/// Apply a step's graph transform on top of the device transform.
fn resolve<'p>(
    paths: &'p [Path],
    device: SkiaTransform,
    positioned: &Positioned,
) -> Option<(&'p Path, SkiaTransform)> {
    let path = positioned.path.and_then(|id| paths.get(id.0))?;
    Some((path, device.pre_concat(positioned.transform)))
}

impl<'a> RasterState<'a> {
    fn new(paths: &'a [Path], transform: SkiaTransform, surface: &Pixmap) -> Self {
        Self {
            paths,
            transform,
            clips: Vec::new(),
            layers: Vec::new(),
            size: (surface.width(), surface.height()),
        }
    }

    /// Returns false when the step list is internally inconsistent (a clip or
    /// layer popped past its push), which means the graph was malformed.
    fn replay(&mut self, steps: &[Step], surface: &mut Pixmap) -> bool {
        for step in steps {
            let ok = match step {
                Step::Fill {
                    shape,
                    paint_transform,
                    paint,
                    bounded,
                } => {
                    self.replay_fill(shape, *paint_transform, paint, *bounded, surface);
                    true
                }
                Step::PushClip(positioned) => self.push_clip(*positioned),
                Step::PushClipBox {
                    clip_box,
                    transform,
                } => self.push_clip_box(*clip_box, *transform),
                Step::PopClip => self.clips.pop().is_some(),
                Step::PushLayer(mode) => self.push_layer(*mode),
                Step::PopLayer => self.pop_layer(surface),
            };
            if !ok {
                return false;
            }
        }
        true
    }

    fn replay_fill(
        &mut self,
        shape: &Positioned,
        paint_transform: SkiaTransform,
        paint: &PaintRecord,
        bounded: bool,
        surface: &mut Pixmap,
    ) {
        let geometry = replay_geometry(self.paths, &self.clips, shape);
        let surface_path = match (&geometry, bounded) {
            (None, false) => self.unbounded_surface_path(paint_transform),
            _ => None,
        };
        let (path, shape_transform, source) = match (&geometry, &surface_path) {
            (Some((path, transform, source)), _) => (*path, *transform, Some(*source)),
            (None, Some(path)) => (path, paint_transform, None),
            (None, None) => return,
        };
        // The paint is placed relative to the shape: inside a PaintGlyph a
        // transform moves the child paint, while the outline the shape came
        // from stays put.  The shader is evaluated in the path's own space,
        // so the shape-to-paint transform is what places its geometry.
        let Some(shader_transform) = shape_transform
            .invert()
            .map(|inverse| inverse.pre_concat(paint_transform))
        else {
            return;
        };
        let Some(paint) = build_skia_paint(paint, shader_transform) else {
            return;
        };
        let mut folded = None;
        let clip = fill_clip_mask(&self.clips, self.paths, source.as_ref(), &mut folded);
        let transform = self.transform.pre_concat(shape_transform);
        let target = match self.layers.last_mut() {
            Some((layer, _)) => layer,
            None => surface,
        };
        target.fill_path(path, &paint, FillRule::Winding, transform, clip);
    }

    /// A fill the graph leaves unbounded — which the whole graph check only
    /// lets through inside a composite whose mode bounds it by the other
    /// operand — paints the whole surface, in the space its paint was
    /// recorded in.
    fn unbounded_surface_path(&self, paint_transform: SkiaTransform) -> Option<Path> {
        let inverse = self.transform.pre_concat(paint_transform).invert()?;
        let (width, height) = self.size;
        let mut corners = [
            Point::from_xy(0.0, 0.0),
            Point::from_xy(px::of(width), 0.0),
            Point::from_xy(px::of(width), px::of(height)),
            Point::from_xy(0.0, px::of(height)),
        ];
        for corner in &mut corners {
            inverse.map_point(corner);
        }
        let x_min = corners.iter().map(|p| p.x).fold(f32::INFINITY, f32::min);
        let x_max = corners.iter().map(|p| p.x).fold(f32::NEG_INFINITY, f32::max);
        let y_min = corners.iter().map(|p| p.y).fold(f32::INFINITY, f32::min);
        let y_max = corners.iter().map(|p| p.y).fold(f32::NEG_INFINITY, f32::max);
        let rect = tiny_skia::Rect::from_ltrb(x_min, y_min, x_max, y_max)?;
        Some(PathBuilder::from_rect(rect))
    }

    fn push_clip(&mut self, positioned: Positioned) -> bool {
        let Some(mut own) = Mask::new(self.size.0, self.size.1) else {
            return false;
        };
        if let Some((path, transform)) = resolve(self.paths, self.transform, &positioned) {
            own.fill_path(path, FillRule::Winding, true, transform);
        }
        // A clip with no shape leaves its mask empty, so it hides
        // everything under it, as the record pass intends.
        let mut cumulative = own.clone();
        if let Some(parent) = self.clips.last() {
            intersect_masks(&parent.cumulative, &mut cumulative);
        }
        self.clips.push(ClipFrame {
            own,
            cumulative,
            source: ClipSource::Outline(positioned),
            box_path: None,
        });
        true
    }

    fn push_clip_box(&mut self, clip_box: ClipBox, transform: SkiaTransform) -> bool {
        let Some(mut own) = Mask::new(self.size.0, self.size.1) else {
            return false;
        };
        let matrix = self.transform.pre_concat(transform);
        // A degenerate box has no rect to clip to, which leaves
        // the mask empty: nothing inside the box renders.
        let box_path = tiny_skia::Rect::from_ltrb(
            clip_box.x_min,
            clip_box.y_min,
            clip_box.x_max,
            clip_box.y_max,
        )
        .map(PathBuilder::from_rect);
        if let Some(path) = &box_path {
            own.fill_path(path, FillRule::Winding, true, matrix);
        }
        let mut cumulative = own.clone();
        if let Some(parent) = self.clips.last() {
            intersect_masks(&parent.cumulative, &mut cumulative);
        }
        self.clips.push(ClipFrame {
            own,
            cumulative,
            source: ClipSource::Box {
                clip_box,
                transform,
            },
            box_path,
        });
        true
    }

    fn push_layer(&mut self, mode: CompositeMode) -> bool {
        let Some(layer) = Pixmap::new(self.size.0, self.size.1) else {
            return false;
        };
        self.layers.push((layer, mode));
        true
    }

    fn pop_layer(&mut self, surface: &mut Pixmap) -> bool {
        let Some((layer, mode)) = self.layers.pop() else {
            return false;
        };
        // No extra masking here: every fill already carried the clip when it
        // was painted, so the layer holds the clip's coverage exactly once,
        // and compositing two clipped bitmaps confines the result to the clip
        // for every mode.
        let target = match self.layers.last_mut() {
            Some((parent, _)) => parent,
            None => surface,
        };
        target.draw_pixmap(
            0,
            0,
            layer.as_ref(),
            &PixmapPaint {
                opacity: 1.0,
                blend_mode: blend_mode(mode),
                quality: tiny_skia::FilterQuality::Nearest,
            },
            SkiaTransform::identity(),
            None,
        );
        true
    }
}

/// The fill's own clip is left out of the mask: the fill's path already
/// carries its coverage, and multiplying it in again would square every
/// antialiased edge.
fn fill_clip_mask<'m>(
    clips: &'m [ClipFrame],
    paths: &[Path],
    source: Option<&ClipSource>,
    folded: &'m mut Option<Mask>,
) -> Option<&'m Mask> {
    let source = source?;
    if !clips
        .iter()
        .any(|frame| frame.source.same_geometry(source, paths))
    {
        return clips.last().map(|frame| &frame.cumulative);
    }
    for frame in clips {
        if frame.source.same_geometry(source, paths) {
            continue;
        }
        match folded {
            Some(mask) => intersect_masks(&frame.own, mask),
            None => *folded = Some(frame.own.clone()),
        }
    }
    folded.as_ref()
}

/// Narrow `child`'s coverage by `parent`'s.
///
/// The clips in force on one fill are a conjunction: nested `PaintGlyph` clips
/// and a `ClipBox` all bound it.  Multiplying coverages approximates the
/// intersection and keeps paint-time clipping identical to the measurement
/// pass, which intersects the same clips.  The one clip that *is* the fill's
/// own geometry is left out by both passes: it bounds the fill by being the
/// shape it paints, and multiplying it in again would square every edge.
fn intersect_masks(parent: &Mask, child: &mut Mask) {
    for (child_byte, parent_byte) in child.data_mut().iter_mut().zip(parent.data()) {
        let product = u16::from(*child_byte) * u16::from(*parent_byte);
        *child_byte = u8::try_from((product + 127) / 255).unwrap_or(u8::MAX);
    }
}

fn skia_gradient_stops(stops: &[(f32, RgbaColor)]) -> Vec<tiny_skia::GradientStop> {
    stops
        .iter()
        .map(|(offset, color)| tiny_skia::GradientStop::new(*offset, to_skia_color(*color)))
        .collect()
}

/// Build the tiny-skia paint for one recorded shader.
///
/// `shader_transform` places the shader's geometry relative to the fill's
/// path: tiny-skia evaluates shader coordinates in the *path's own* space,
/// which is the space this module records geometry in (font units, before the
/// graph transform).  It is the shape-to-paint transform — the identity
/// whenever the shape and the paint sit under the same graph transform, and
/// otherwise exactly the transform pushed between them.
fn build_skia_paint(
    record: &PaintRecord,
    shader_transform: SkiaTransform,
) -> Option<SkiaPaint<'static>> {
    let shader = match record {
        PaintRecord::Solid(color) => Shader::SolidColor(to_skia_color(*color)),
        PaintRecord::Linear {
            start,
            end,
            stops,
            spread,
        } => tiny_skia::LinearGradient::new(
            *start,
            *end,
            skia_gradient_stops(stops),
            *spread,
            shader_transform,
        )?,
        PaintRecord::Radial {
            start,
            start_radius,
            end,
            end_radius,
            stops,
            spread,
        } => tiny_skia::RadialGradient::new(
            *start,
            *start_radius,
            *end,
            *end_radius,
            skia_gradient_stops(stops),
            *spread,
            shader_transform,
        )?,
        PaintRecord::Sweep { center, stops } => {
            // The arc is already folded into `stops` over a full turn; a
            // full-circle sweep is the one form tiny-skia evaluates without
            // its angle scale/bias stage.
            tiny_skia::SweepGradient::new(
                *center,
                0.0,
                360.0,
                skia_gradient_stops(stops),
                SpreadMode::Pad,
                shader_transform,
            )?
        }
    };
    Some(SkiaPaint {
        shader,
        ..SkiaPaint::default()
    })
}

fn to_skia_color(color: RgbaColor) -> tiny_skia::Color {
    tiny_skia::Color::from_rgba8(color.red, color.green, color.blue, color.alpha)
}

/// COLR composition modes onto tiny-skia's blend modes.
///
/// The match is exhaustive on purpose: a mode added upstream must fail to
/// compile here instead of silently compositing as source-over.
fn blend_mode(mode: CompositeMode) -> BlendMode {
    match mode {
        CompositeMode::Clear => BlendMode::Clear,
        CompositeMode::Source => BlendMode::Source,
        CompositeMode::Destination => BlendMode::Destination,
        CompositeMode::SourceOver => BlendMode::SourceOver,
        CompositeMode::DestinationOver => BlendMode::DestinationOver,
        CompositeMode::SourceIn => BlendMode::SourceIn,
        CompositeMode::DestinationIn => BlendMode::DestinationIn,
        CompositeMode::SourceOut => BlendMode::SourceOut,
        CompositeMode::DestinationOut => BlendMode::DestinationOut,
        CompositeMode::SourceAtop => BlendMode::SourceAtop,
        CompositeMode::DestinationAtop => BlendMode::DestinationAtop,
        CompositeMode::Xor => BlendMode::Xor,
        CompositeMode::Plus => BlendMode::Plus,
        CompositeMode::Screen => BlendMode::Screen,
        CompositeMode::Overlay => BlendMode::Overlay,
        CompositeMode::Darken => BlendMode::Darken,
        CompositeMode::Lighten => BlendMode::Lighten,
        CompositeMode::ColorDodge => BlendMode::ColorDodge,
        CompositeMode::ColorBurn => BlendMode::ColorBurn,
        CompositeMode::HardLight => BlendMode::HardLight,
        CompositeMode::SoftLight => BlendMode::SoftLight,
        CompositeMode::Difference => BlendMode::Difference,
        CompositeMode::Exclusion => BlendMode::Exclusion,
        CompositeMode::Multiply => BlendMode::Multiply,
        CompositeMode::Hue => BlendMode::Hue,
        CompositeMode::Saturation => BlendMode::Saturation,
        CompositeMode::Color => BlendMode::Color,
        CompositeMode::Luminosity => BlendMode::Luminosity,
    }
}
