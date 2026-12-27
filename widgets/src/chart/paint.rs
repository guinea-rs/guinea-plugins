//! Turning a chart into strokes and fills. Nothing here knows where the
//! surface came from or how it reaches the screen.

use std::cell::RefCell;
use std::mem::ManuallyDrop;

use windows_canvas::{
    Brush, ColorF, DashStyle, DrawingSession, GpuDevice, GradientStop, LinearGradient, Path,
    PathBuilder, Rect, Result as CanvasResult, RoundedRect, StrokeStyle, StrokeStyleBuilder,
    Vector2,
};

use windows_core::Interface;
use windows_numerics::Matrix3x2;

use super::d2d::{
    D2D_RECT_F, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_LAYER_OPTIONS1_NONE,
    D2D1_LAYER_PARAMETERS1, D2D1_ROUNDED_RECT, ID2D1DeviceContext, ID2D1Geometry,
};
use super::geometry::Frame;
use super::model::{ChartGrid, Interpolation, LineChartOptions, LineStroke, Series};
use crate::color::hex;
use crate::painted::Metrics;

const LINE_WIDTH: f32 = 1.0;
/// Vertical lines closer than this many device pixels are not drawn: they
/// would be a fill.
const GRID_LEAST_SPACING: f32 = 4.0;
pub(super) const BACKGROUND_TOP: ColorF = hex(0x1c1e26);

#[derive(Default)]
pub(super) struct Cache {
    frame: Option<Frame>,
    metrics: Option<Metrics>,
    device: Option<usize>,
    pub lines: Vec<CachedLine>,
    pub strokes: Vec<LineStroke>,
    pub stroke_widths: std::rc::Rc<Vec<Option<f32>>>,
    pub stroke_gradients: std::rc::Rc<Vec<Option<super::model::StrokeGradient>>>,
    built_stroke_gradients: std::rc::Rc<Vec<Option<super::model::StrokeGradient>>>,
    pub gradient_axes: std::rc::Rc<Vec<Option<super::model::GradientAxis>>>,
    built_axes: std::rc::Rc<Vec<Option<super::model::GradientAxis>>>,
    pub gradients: std::rc::Rc<Vec<Option<Vec<GradientStop>>>>,
    built_gradients: std::rc::Rc<Vec<Option<Vec<GradientStop>>>>,
    pub series_clips: std::rc::Rc<Vec<Option<super::model::XSelection>>>,
    pub builds: u64,
    pub path_builds: u64,
    pub bands: std::rc::Rc<super::bands::Bands>,
    pub x_range: Option<(f64, f64)>,
    pub highlighted: Option<u64>,
    pub band_cache: super::bands::Cache,
    backdrop_brush: Option<Brush>,
    border_brush: Option<Brush>,
    grid_brush: Option<Brush>,
    brush_device: Option<usize>,
    masks: MaskCache,
    scratch: Vec<Vector2>,
}

pub struct CachedLine {
    index: usize,
    pub path: Path,
    pub brush: Brush,
    stroke_gradient: Option<FillPaint>,
    style: Option<StrokeStyle>,
    style_kind: LineStroke,
    pub fill: Option<(Path, FillPaint)>,
    color: ColorF,
    fill_color: Option<ColorF>,
    points: Vec<(u64, f32)>,
    interpolation: Interpolation,
    built_from: f64,
    left_cull_limit: Option<f64>,
}

pub enum FillPaint {
    Solid(Brush),
    Gradient(LinearGradient, [Vector2; 2]),
}

impl Cache {
    pub fn invalidate(&mut self) {
        self.frame = None;
        self.lines.clear();
        self.backdrop_brush = None;
        self.grid_brush = None;
        self.border_brush = None;
        self.brush_device = None;
        self.masks.clear();
    }
}

#[derive(Default)]
struct MaskCache {
    entries: RefCell<Vec<(MaskKey, ID2D1Geometry)>>,
}

impl MaskCache {
    fn clear(&self) {
        self.entries.borrow_mut().clear();
    }
    fn get(&self, key: MaskKey) -> Option<ID2D1Geometry> {
        self.entries
            .borrow()
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, geometry)| geometry.clone())
    }

    fn insert(&self, key: MaskKey, geometry: ID2D1Geometry) {
        let mut entries = self.entries.borrow_mut();
        if entries.len() >= 8 {
            entries.remove(0);
        }
        entries.push((key, geometry));
    }
}

#[derive(Clone, Copy, PartialEq)]
struct MaskKey {
    left: u32,
    right: u32,
    height: u32,
    radius: u32,
    device: usize,
}

struct ActiveClip {
    context: ID2D1DeviceContext,
    parameters: D2D1_LAYER_PARAMETERS1,
}

fn begin_rounded_clip(
    draw: &DrawingSession<'_>,
    left: f32,
    right: f32,
    height: f32,
    radius: f32,
    masks: &MaskCache,
) -> Option<ActiveClip> {
    let result = (|| -> windows_core::Result<(ID2D1DeviceContext, ID2D1Geometry)> {
        let context: ID2D1DeviceContext = draw.to_interface()?;
        let key = MaskKey {
            left: left.to_bits(),
            right: right.to_bits(),
            height: height.to_bits(),
            radius: radius.to_bits(),
            device: windows_core::Interface::as_raw(&context) as usize,
        };
        if let Some(geometry) = masks.get(key) {
            return Ok((context, geometry));
        }
        let mut factory = None;
        unsafe { context.GetFactory(&mut factory) };
        let factory = factory.ok_or_else(windows_core::Error::empty)?;
        let geometry = unsafe {
            factory.CreateRoundedRectangleGeometry(&D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left,
                    top: 0.0,
                    right,
                    bottom: height,
                },
                radiusX: radius,
                radiusY: radius,
            })?
        };
        let geometry: ID2D1Geometry = geometry.cast()?;
        masks.insert(key, geometry.clone());
        Ok((context, geometry))
    })();

    let (context, geometry) = match result {
        Ok(found) => found,
        Err(error) => {
            tracing::warn!(%error, "line_chart: failed to create clipping layer");
            return None;
        }
    };
    let parameters = D2D1_LAYER_PARAMETERS1 {
        contentBounds: D2D_RECT_F {
            left,
            top: 0.0,
            right,
            bottom: height,
        },
        geometricMask: ManuallyDrop::new(Some(geometry)),
        maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        maskTransform: Matrix3x2::identity(),
        opacity: 1.0,
        opacityBrush: ManuallyDrop::new(None),
        layerOptions: D2D1_LAYER_OPTIONS1_NONE,
    };
    unsafe { context.PushLayer(&parameters, None) };
    Some(ActiveClip {
        context,
        parameters,
    })
}

fn end_rounded_clip(clip: Option<ActiveClip>) {
    if let Some(mut clip) = clip {
        unsafe {
            clip.context.PopLayer();
            ManuallyDrop::drop(&mut clip.parameters.geometricMask);
        }
    }
}

/// Draws the chart, its time axis ending at `end` when a live chart's clock
/// says where that is.
pub(super) fn render(
    draw: &DrawingSession<'_>,
    device: &GpuDevice,
    metrics: Metrics,
    series: &[Series],
    options: &LineChartOptions,
    end: Option<f64>,
    cache: &mut Cache,
) {
    let Metrics { width, height, .. } = metrics;
    if width <= 0.0 || height <= 0.0 {
        tracing::warn!(
            width,
            height,
            "line_chart: draw surface has zero size, skipping this frame"
        );
        return;
    }

    match options.corner_radius.filter(|radius| *radius > 0.0) {
        Some(radius) => {
            let clip = begin_rounded_clip(draw, 0.0, width, height, radius, &cache.masks);
            content(draw, device, metrics, series, options, end, cache);
            end_rounded_clip(clip);
        }
        None => content(draw, device, metrics, series, options, end, cache),
    }
}

/// Draws `inside` clipped to a rectangle of `width` by `height` rounded to
/// `radius` - or unclipped, and says so, when Direct2D will not give a layer.
pub(super) fn clipped(
    draw: &DrawingSession<'_>,
    width: f32,
    height: f32,
    radius: f32,
    inside: impl FnOnce(),
) {
    clipped_rect(draw, 0.0, width, height, radius, inside);
}

fn clipped_rect(
    draw: &DrawingSession<'_>,
    left: f32,
    right: f32,
    height: f32,
    radius: f32,
    inside: impl FnOnce(),
) {
    let mask = || -> windows_core::Result<(ID2D1DeviceContext, ID2D1Geometry)> {
        let context: ID2D1DeviceContext = draw.to_interface()?;
        let mut factory = None;
        unsafe { context.GetFactory(&mut factory) };
        let factory = factory.ok_or_else(windows_core::Error::empty)?;
        let geometry = unsafe {
            factory.CreateRoundedRectangleGeometry(&D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left,
                    top: 0.0,
                    right,
                    bottom: height,
                },
                radiusX: radius,
                radiusY: radius,
            })?
        };
        Ok((context, geometry.cast()?))
    };

    let (context, geometry) = match mask() {
        Ok(mask) => mask,
        Err(error) => {
            tracing::warn!(%error, "line_chart: failed to create clipping layer");
            if radius > 0.0 {
                inside();
            }
            return;
        }
    };

    let layer = D2D1_LAYER_PARAMETERS1 {
        contentBounds: D2D_RECT_F {
            left,
            top: 0.0,
            right,
            bottom: height,
        },
        geometricMask: ManuallyDrop::new(Some(geometry)),
        maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        maskTransform: Matrix3x2::identity(),
        opacity: 1.0,
        opacityBrush: ManuallyDrop::new(None),
        layerOptions: D2D1_LAYER_OPTIONS1_NONE,
    };
    unsafe { context.PushLayer(&layer, None) };
    inside();
    unsafe { context.PopLayer() };
    drop(ManuallyDrop::into_inner(layer.geometricMask));
}

fn content(
    draw: &DrawingSession<'_>,
    device: &GpuDevice,
    metrics: Metrics,
    series: &[Series],
    options: &LineChartOptions,
    end: Option<f64>,
    cache: &mut Cache,
) {
    let Metrics { width, height, .. } = metrics;
    let pixel = Pixel::of(metrics);
    let device_id = device.d2d_device().as_raw() as usize;

    if cache.brush_device != Some(device_id) {
        cache.backdrop_brush = None;
        cache.grid_brush = None;
        cache.border_brush = None;
        cache.brush_device = Some(device_id);
    }

    if let Some(background) = options.background
        && let Some(brush) = cached_solid_brush(draw, &mut cache.backdrop_brush, background)
    {
        draw.fill_rect(&Rect::from_xywh(0.0, 0.0, width, height), brush);
    }

    let frame = Frame::of_in(
        series,
        options.x_window,
        options.y_range,
        end,
        cache.x_range,
    );
    if let (Some(grid), Some(frame)) = (&options.grid, &frame)
        && let Some(brush) = cached_solid_brush(draw, &mut cache.grid_brush, grid.color)
    {
        draw_grid(draw, brush, grid, frame, pixel);
    }

    if let Some(border) = options.border
        && let Some(brush) = cached_solid_brush(draw, &mut cache.border_brush, border)
    {
        draw_border(draw, brush, pixel, options.corner_radius);
    }

    let Some(frame) = frame else {
        tracing::trace!("line_chart: no points in any series yet, nothing to draw");
        return;
    };

    if !ensure_lines(draw, device, series, metrics, frame, cache) {
        return;
    }

    let series_clips = &cache.series_clips;
    let stroke_widths = &cache.stroke_widths;
    let masks = &cache.masks;
    let has_bands = !cache.bands.layers.is_empty();
    let span = frame.to - frame.from;

    let paint_line = |line: &CachedLine, fill: bool, outline: bool| {
        let shift = ((line.built_from - frame.from) / span) as f32 * width;
        let transform = Matrix3x2::translation(shift, 0.0) * draw.transform();
        let stroke_width = stroke_widths
            .get(line.index)
            .copied()
            .flatten()
            .unwrap_or(LINE_WIDTH);
        let paint = || {
            draw.with_transform(&transform, || {
                if fill && let Some((path, paint)) = &line.fill {
                    match paint {
                        FillPaint::Solid(brush) => draw.fill_path(path, brush),
                        FillPaint::Gradient(brush, axis) => {
                            let axis = moved_axis(*axis, shift);
                            set_linear_gradient_axis(brush, axis[0], axis[1]);
                            draw.fill_path(path, brush);
                        }
                    }
                }
                if outline {
                    match &line.stroke_gradient {
                        Some(FillPaint::Gradient(brush, axis)) => {
                            let axis = moved_axis(*axis, shift);
                            set_linear_gradient_axis(brush, axis[0], axis[1]);
                            stroke_path(draw, line, brush, stroke_width);
                        }
                        Some(FillPaint::Solid(brush)) => {
                            stroke_path(draw, line, brush, stroke_width);
                        }
                        None => stroke_path(draw, line, &line.brush, stroke_width),
                    }
                }
            });
        };
        match series_clips.get(line.index).copied().flatten() {
            Some((from, to)) => {
                let left = frame.x(from, width).clamp(0.0, width);
                let right = frame.x(to, width).clamp(0.0, width);
                if right > left {
                    let clip = begin_rounded_clip(draw, left, right, height, 0.0, masks);
                    paint();
                    end_rounded_clip(clip);
                }
            }
            None => paint(),
        }
    };
    for line in &cache.lines {
        paint_line(line, true, !has_bands);
    }
    if has_bands {
        cache.band_cache.paint(
            draw,
            device,
            metrics,
            frame,
            &cache.bands,
            cache.highlighted,
        );
        for line in &cache.lines {
            paint_line(line, false, true);
        }
    }
}

#[derive(Clone, Copy)]
struct StylePolicies<'a> {
    strokes: &'a [LineStroke],
    gradients: &'a [Option<Vec<GradientStop>>],
    gradient_axes: &'a [Option<super::model::GradientAxis>],
    stroke_gradients: &'a [Option<super::model::StrokeGradient>],
}

struct LineBuild<'a, 'b> {
    draw: &'a DrawingSession<'b>,
    device: &'a GpuDevice,
    frame: Frame,
    metrics: Metrics,
}

fn cached_solid_brush<'a>(
    draw: &DrawingSession<'_>,
    slot: &'a mut Option<Brush>,
    color: ColorF,
) -> Option<&'a Brush> {
    if let Some(brush) = slot.as_ref() {
        brush.set_color(color);
        return slot.as_ref();
    }
    match draw.create_solid_brush(color) {
        Ok(brush) => {
            *slot = Some(brush);
            slot.as_ref()
        }
        Err(error) => {
            tracing::warn!(%error, "line_chart: failed to create solid brush");
            None
        }
    }
}

fn moved_axis(axis: [Vector2; 2], shift: f32) -> [Vector2; 2] {
    if shift != 0.0 && axis[0].x != axis[1].x {
        axis.map(|p| Vector2 {
            x: p.x - shift,
            y: p.y,
        })
    } else {
        axis
    }
}

fn set_linear_gradient_axis(brush: &LinearGradient, start: Vector2, end: Vector2) {
    unsafe {
        let raw = windows_core::Interface::as_raw(windows_canvas::Paint::as_raw_brush(brush));
        if let Some(linear) = super::d2d::ID2D1LinearGradientBrush::from_raw_borrowed(&raw) {
            linear.SetStartPoint(start);
            linear.SetEndPoint(end);
        }
    }
}

fn stroke_style_for(device: &GpuDevice, pattern: LineStroke) -> CanvasResult<Option<StrokeStyle>> {
    match pattern {
        LineStroke::Solid => Ok(None),
        LineStroke::Dash | LineStroke::Dot => device
            .create_stroke_style(&StrokeStyleBuilder::default().dash_style(
                if pattern == LineStroke::Dash {
                    DashStyle::Dash
                } else {
                    DashStyle::Dot
                },
            ))
            .map(Some),
    }
}

fn wants_fill(policies: StylePolicies<'_>, index: usize, s: &Series) -> bool {
    s.fill.is_some()
        || policies
            .gradients
            .get(index)
            .and_then(Option::as_ref)
            .is_some()
}

fn cull_start(points: &[(u64, f32)], from: f64) -> (usize, Option<f64>) {
    let start = match points.iter().position(|&(t, _)| (t as f64) >= from) {
        Some(first_visible) => first_visible.saturating_sub(3),
        None => points.len().saturating_sub(2),
    };
    if start == 0 {
        return (0, None);
    }
    let limit = points[..start]
        .iter()
        .map(|p| p.0 as f64)
        .fold(f64::NEG_INFINITY, f64::max);
    (start, Some(limit))
}

fn fill_paint_matches(policies: StylePolicies<'_>, index: usize, paint: &FillPaint) -> bool {
    if policies
        .gradients
        .get(index)
        .and_then(Option::as_ref)
        .is_some()
    {
        matches!(paint, FillPaint::Gradient(..))
    } else {
        matches!(paint, FillPaint::Solid(_))
    }
}

fn build_fill_paint(
    ctx: &LineBuild<'_, '_>,
    policies: StylePolicies<'_>,
    index: usize,
    s: &Series,
) -> CanvasResult<Option<FillPaint>> {
    let width = ctx.metrics.width;
    let height = ctx.metrics.height;
    if let Some(stops) = policies.gradients.get(index).and_then(Option::as_ref) {
        let axis = policies
            .gradient_axes
            .get(index)
            .copied()
            .flatten()
            .unwrap_or([(0.0, 0.0), (0.0, 1.0)])
            .map(|(x, y)| Vector2 {
                x: x * width,
                y: y * height,
            });
        return ctx
            .draw
            .create_linear_gradient(axis[0], axis[1], stops)
            .map(|brush| Some(FillPaint::Gradient(brush, axis)));
    }
    s.fill
        .map(|color| ctx.draw.create_solid_brush(color).map(FillPaint::Solid))
        .transpose()
}

fn build_stroke_gradient(
    ctx: &LineBuild<'_, '_>,
    policies: StylePolicies<'_>,
    index: usize,
) -> CanvasResult<Option<FillPaint>> {
    policies
        .stroke_gradients
        .get(index)
        .and_then(Option::as_ref)
        .map(|(axis, stops)| {
            let axis = axis.map(|(x, y)| Vector2 {
                x: x * ctx.metrics.width,
                y: y * ctx.metrics.height,
            });
            ctx.draw
                .create_linear_gradient(axis[0], axis[1], stops)
                .map(|brush| FillPaint::Gradient(brush, axis))
        })
        .transpose()
}

fn build_line_path(
    ctx: &LineBuild<'_, '_>,
    s: &Series,
    start: usize,
    scratch: &mut Vec<Vector2>,
    filled: bool,
) -> CanvasResult<Path> {
    build_path(
        ctx.device,
        &s.points[start..],
        s.interpolation,
        scratch,
        ctx.frame,
        ctx.metrics,
        filled,
    )
}

fn create_line(
    ctx: &LineBuild<'_, '_>,
    policies: StylePolicies<'_>,
    index: usize,
    s: &Series,
    scratch: &mut Vec<Vector2>,
) -> CanvasResult<CachedLine> {
    let (start, cull_limit) = cull_start(&s.points, ctx.frame.from);
    let path = build_line_path(ctx, s, start, scratch, false)?;
    let brush = ctx.draw.create_solid_brush(s.color)?;
    let pattern = policies.strokes.get(index).copied().unwrap_or_default();
    let style = stroke_style_for(ctx.device, pattern)?;
    let stroke_gradient = build_stroke_gradient(ctx, policies, index)?;
    let fill = if wants_fill(policies, index, s) {
        let fill_path = build_line_path(ctx, s, start, scratch, true)?;
        build_fill_paint(ctx, policies, index, s)?.map(|paint| (fill_path, paint))
    } else {
        None
    };
    Ok(CachedLine {
        index,
        path,
        brush,
        stroke_gradient,
        style,
        style_kind: pattern,
        fill,
        color: s.color,
        fill_color: s.fill,
        points: s.points.clone(),
        interpolation: s.interpolation,
        built_from: ctx.frame.from,
        left_cull_limit: cull_limit,
    })
}

fn lines_match_structure(lines: &[CachedLine], series: &[Series]) -> bool {
    let mut expected = series
        .iter()
        .enumerate()
        .filter(|(_, s)| s.points.len() >= 2);
    if lines.len() != expected.clone().count() {
        return false;
    }
    lines
        .iter()
        .all(|line| expected.next().is_some_and(|(i, _)| line.index == i))
}

fn ensure_lines(
    draw: &DrawingSession<'_>,
    device: &GpuDevice,
    series: &[Series],
    metrics: Metrics,
    frame: Frame,
    cache: &mut Cache,
) -> bool {
    let ctx = LineBuild {
        draw,
        device,
        frame,
        metrics,
    };
    let policies = StylePolicies {
        strokes: &cache.strokes,
        gradients: &cache.gradients,
        gradient_axes: &cache.gradient_axes,
        stroke_gradients: &cache.stroke_gradients,
    };
    let device_id = device.d2d_device().as_raw() as usize;
    let global_ok = cache.device == Some(device_id)
        && cache.metrics == Some(metrics)
        && cache.frame.is_some_and(|old| {
            old.to - old.from == frame.to - frame.from
                && old.min_v == frame.min_v
                && old.max_v == frame.max_v
        })
        && cache.built_stroke_gradients == cache.stroke_gradients
        && cache.built_axes == cache.gradient_axes
        && cache.built_gradients == cache.gradients
        && lines_match_structure(&cache.lines, series);

    if global_ok {
        let mut scratch = std::mem::take(&mut cache.scratch);
        let mut paths = 0u64;
        let mut any_built = false;
        for line in &mut cache.lines {
            let s = &series[line.index];
            let pattern = policies
                .strokes
                .get(line.index)
                .copied()
                .unwrap_or_default();
            if line.style_kind != pattern {
                match stroke_style_for(device, pattern) {
                    Ok(style) => {
                        line.style = style;
                        line.style_kind = pattern;
                    }
                    Err(error) => {
                        tracing::warn!(%error, "chart: failed to update stroke style");
                    }
                }
            }
            let want_fill = wants_fill(policies, line.index, s);
            let dirty = !super::model::points_equal(&line.points, &s.points)
                || line.interpolation != s.interpolation
                || line.left_cull_limit.is_some_and(|limit| frame.from < limit)
                || line.fill.is_some() != want_fill;
            if dirty {
                let (start, cull_limit) = cull_start(&s.points, frame.from);
                let stroke_path = match build_line_path(&ctx, s, start, &mut scratch, false) {
                    Ok(path) => path,
                    Err(error) => {
                        tracing::warn!(%error, "chart: failed to cache geometry");
                        cache.scratch = scratch;
                        return false;
                    }
                };
                let fill_path = if want_fill {
                    match build_line_path(&ctx, s, start, &mut scratch, true) {
                        Ok(path) => Some(path),
                        Err(error) => {
                            tracing::warn!(%error, "chart: failed to cache geometry");
                            cache.scratch = scratch;
                            return false;
                        }
                    }
                } else {
                    None
                };
                paths += 1;
                let new_fill = if let Some(fill_path) = fill_path {
                    paths += 1;
                    let old_paint = line.fill.take().map(|(_, paint)| paint);
                    let paint = match old_paint
                        .filter(|paint| fill_paint_matches(policies, line.index, paint))
                    {
                        Some(paint) => paint,
                        None => match build_fill_paint(&ctx, policies, line.index, s) {
                            Ok(Some(paint)) => paint,
                            Ok(None) => {
                                cache.scratch = scratch;
                                return false;
                            }
                            Err(error) => {
                                tracing::warn!(%error, "chart: failed to cache fill brush");
                                cache.scratch = scratch;
                                return false;
                            }
                        },
                    };
                    Some((fill_path, paint))
                } else {
                    None
                };
                line.path = stroke_path;
                line.fill = new_fill;
                line.points.clear();
                line.points.extend_from_slice(&s.points);
                line.interpolation = s.interpolation;
                line.built_from = frame.from;
                line.left_cull_limit = cull_limit;
                any_built = true;
            }
            if line.color != s.color {
                line.brush.set_color(s.color);
                line.color = s.color;
            }
            if line.fill_color != s.fill {
                if let Some((_, FillPaint::Solid(brush))) = &line.fill
                    && let Some(color) = s.fill
                {
                    brush.set_color(color);
                }
                line.fill_color = s.fill;
            }
        }
        cache.scratch = scratch;
        if any_built {
            cache.builds += 1;
            cache.path_builds += paths;
        }
        return true;
    }

    let mut scratch = std::mem::take(&mut cache.scratch);
    let mut lines = Vec::new();
    for (index, s) in series.iter().enumerate() {
        if s.points.len() < 2 {
            continue;
        }
        match create_line(&ctx, policies, index, s, &mut scratch) {
            Ok(line) => lines.push(line),
            Err(error) => {
                tracing::warn!(%error, "chart: failed to cache geometry");
                cache.scratch = scratch;
                return false;
            }
        }
    }
    cache.scratch = scratch;
    cache.path_builds += lines
        .iter()
        .map(|line| 1 + u64::from(line.fill.is_some()))
        .sum::<u64>();
    cache.lines = lines;
    cache.built_gradients = cache.gradients.clone();
    cache.built_axes = cache.gradient_axes.clone();
    cache.built_stroke_gradients = cache.stroke_gradients.clone();
    cache.frame = Some(frame);
    cache.metrics = Some(metrics);
    cache.device = Some(device_id);
    cache.builds += 1;
    true
}

fn stroke_path(
    draw: &DrawingSession<'_>,
    line: &CachedLine,
    brush: &impl windows_canvas::Paint,
    width: f32,
) {
    if let Some(style) = &line.style {
        draw.draw_path_styled(&line.path, brush, width, style);
    } else {
        draw.draw_path(&line.path, brush, width);
    }
}

pub(super) fn draw_backdrop(
    draw: &DrawingSession<'_>,
    width: f32,
    height: f32,
    background: ColorF,
) {
    let rect = Rect::from_xywh(0.0, 0.0, width, height);
    match draw.create_solid_brush(background) {
        Ok(brush) => draw.fill_rect(&rect, &brush),
        Err(e) => tracing::warn!(error = %e, "line_chart: failed to create background brush"),
    }
}

/// Where the surface's device pixels fall, in DIPs: a hairline one pixel wide
/// on a pixel's middle covers that pixel and no other, where one DIP wide at
/// any other place smears across two at a fractional scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Pixel {
    /// Device pixels per DIP.
    scale: f32,
    pub(super) width: f32,
    pub(super) height: f32,
}

impl Pixel {
    pub(super) fn of(metrics: Metrics) -> Self {
        Self {
            scale: if metrics.scale > 0.0 {
                metrics.scale
            } else {
                1.0
            },
            width: metrics.width,
            height: metrics.height,
        }
    }

    /// One device pixel, in DIPs.
    pub(super) fn hair(self) -> f32 {
        1.0 / self.scale
    }

    /// The middle of the pixel `at` falls in, kept within `extent`.
    pub(super) fn snap(self, at: f32, extent: f32) -> f32 {
        let last = ((extent * self.scale).ceil() - 1.0).max(0.0);
        ((at * self.scale).floor().clamp(0.0, last) + 0.5) / self.scale
    }
}

pub(super) fn draw_border(
    draw: &DrawingSession<'_>,
    brush: &Brush,
    pixel: Pixel,
    radius: Option<f32>,
) {
    let half = pixel.hair() / 2.0;
    let rect = Rect::new(half, half, pixel.width - half, pixel.height - half);
    match radius.filter(|radius| *radius > 0.0) {
        Some(radius) => draw.draw_rounded_rect(
            &RoundedRect::uniform(rect, (radius - half).max(0.0)),
            brush,
            pixel.hair(),
        ),
        None => draw.draw_rect(&rect, brush, pixel.hair()),
    }
}

fn draw_grid(
    draw: &DrawingSession<'_>,
    brush: &Brush,
    grid: &ChartGrid,
    frame: &Frame,
    pixel: Pixel,
) {
    let Pixel { width, height, .. } = pixel;

    for &v in &grid.at_v {
        if v < frame.min_v || v > frame.max_v {
            continue;
        }
        let y = pixel.snap(frame.y(v, height), height);
        draw.draw_line(
            Vector2 { x: 0.0, y },
            Vector2 { x: width, y },
            brush,
            pixel.hair(),
        );
    }

    let Some(every) = grid.every_t else {
        return;
    };
    let spacing = every as f64 / (frame.to - frame.from) * (width * pixel.scale) as f64;
    if spacing < GRID_LEAST_SPACING as f64 {
        return;
    }
    for t in frame.multiples(every) {
        let x = pixel.snap(frame.x(t, width), width);
        draw.draw_line(
            Vector2 { x, y: 0.0 },
            Vector2 { x, y: height },
            brush,
            pixel.hair(),
        );
    }
}

fn build_path(
    device: &GpuDevice,
    points: &[(u64, f32)],
    interpolation: Interpolation,
    screen_points: &mut Vec<Vector2>,
    frame: Frame,
    metrics: Metrics,
    filled: bool,
) -> CanvasResult<Path> {
    let Metrics { width, height, .. } = metrics;
    screen_points.clear();
    screen_points.reserve(points.len());
    for &(t, v) in points {
        screen_points.push(Vector2 {
            x: frame.x(t, width),
            y: frame.y(v, height),
        });
    }
    let mut builder = PathBuilder::new(device)?;
    for run in screen_points
        .split(|p| !p.x.is_finite() || !p.y.is_finite())
        .filter(|run| run.len() >= 2)
    {
        let first = run[0];
        let mut figure = if filled {
            builder
                .begin(Vector2 {
                    x: first.x,
                    y: height,
                })
                .line_to(first)
        } else {
            builder.begin_hollow(first)
        };

        let last_idx = run.len() - 1;
        for i in 0..last_idx {
            let prev = run[i];
            let next = run[i + 1];
            figure = match interpolation {
                Interpolation::Linear => figure.line_to(next),
                Interpolation::Step => figure
                    .line_to(Vector2 {
                        x: next.x,
                        y: prev.y,
                    })
                    .line_to(next),
                Interpolation::Monotone if next.x <= prev.x => figure.line_to(next),
                Interpolation::Monotone => {
                    let (c1, c2) = monotone_controls(run, i);
                    figure.bezier_to(c1, c2, next)
                }
                Interpolation::Smooth => {
                    let before = if i == 0 { prev } else { run[i - 1] };
                    let after = if i + 1 == last_idx { next } else { run[i + 2] };
                    let c1 = Vector2 {
                        x: prev.x + (next.x - before.x) / 6.0,
                        y: prev.y + (next.y - before.y) / 6.0,
                    };
                    let c2 = Vector2 {
                        x: next.x - (after.x - prev.x) / 6.0,
                        y: next.y - (after.y - prev.y) / 6.0,
                    };
                    figure.bezier_to(c1, c2, next)
                }
            };
        }

        builder = if filled {
            let last = *run.last().expect("checked len >= 2 above");
            figure
                .line_to(Vector2 {
                    x: last.x,
                    y: height,
                })
                .close()
        } else {
            figure.end_open()
        };
    }
    builder.build()
}

/// A minmod-limited Hermite tangent. Both controls stay within the endpoint
/// rectangle, so the cubic's convex hull cannot introduce a new extremum.
/// Adjacent segments share the same tangent at every strictly ordered knot.
pub(super) fn monotone_controls(points: &[Vector2], i: usize) -> (Vector2, Vector2) {
    let slope = |a: usize, b: usize| {
        let dx = points[b].x - points[a].x;
        if dx > 0.0 {
            (points[b].y - points[a].y) / dx
        } else {
            0.0
        }
    };
    let tangent = |k: usize| {
        if k == 0 {
            return slope(0, 1);
        }
        if k + 1 == points.len() {
            return slope(k - 1, k);
        }
        let (left, right) = (slope(k - 1, k), slope(k, k + 1));
        if left * right <= 0.0 {
            0.0
        } else {
            left.signum() * left.abs().min(right.abs())
        }
    };
    let (a, b) = (points[i], points[i + 1]);
    let dx = (b.x - a.x) / 3.0;
    (
        Vector2 {
            x: a.x + dx,
            y: a.y + dx * tangent(i),
        },
        Vector2 {
            x: b.x - dx,
            y: b.y - dx * tangent(i + 1),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monotone_controls_preserve_extrema_with_irregular_spacing() {
        let points = [
            Vector2 { x: 0.0, y: 0.0 },
            Vector2 { x: 1.0, y: 100.0 },
            Vector2 { x: 20.0, y: 100.0 },
            Vector2 { x: 21.0, y: 1.0 },
            Vector2 { x: 99.0, y: 2.0 },
        ];
        for i in 0..points.len() - 1 {
            let (a, b) = (points[i], points[i + 1]);
            let (c1, c2) = monotone_controls(&points, i);
            for step in 0..=100 {
                let t = step as f32 / 100.0;
                let s = 1.0 - t;
                let y = s * s * s * a.y
                    + 3.0 * s * s * t * c1.y
                    + 3.0 * s * t * t * c2.y
                    + t * t * t * b.y;
                assert!(y >= a.y.min(b.y) - 0.0001 && y <= a.y.max(b.y) + 0.0001);
            }
            if i + 2 < points.len() {
                let (next, _) = monotone_controls(&points, i + 1);
                let left = (b.y - c2.y) / (b.x - c2.x);
                let right = (next.y - b.y) / (next.x - b.x);
                assert!((left - right).abs() < 0.0001);
            }
        }
    }

    #[test]
    fn per_series_width_changes_only_stroke_without_rebuilding_geometry() {
        let device = GpuDevice::new_warp().unwrap();
        let target = device.create_render_target(100, 80).unwrap();
        let metrics = Metrics::new(100.0, 80.0, 1.0);
        let line = Series {
            color: hex(0xffffff),
            fill: None,
            interpolation: Interpolation::Linear,
            points: vec![(0, 50.0), (1000, 50.0)],
        };
        let mut empty = line.clone();
        empty.points.clear();
        let series = [empty, line];
        let options = LineChartOptions {
            background: None,
            border: None,
            grid: None,
            y_range: Some((0.0, 100.0)),
            ..Default::default()
        };
        let mut cache = Cache::default();
        let render_at = |cache: &mut Cache| {
            target
                .draw(|draw| {
                    draw.clear(ColorF::TRANSPARENT);
                    render(draw, &device, metrics, &series, &options, None, cache);
                    Ok(())
                })
                .unwrap();
            target.read_pixels().unwrap()
        };
        let normal = render_at(&mut cache);
        cache.stroke_widths = std::rc::Rc::new(vec![Some(10.0), Some(2.0)]);
        let thick = render_at(&mut cache);
        assert_eq!(cache.builds, 1);
        let pixel = (39 * 100 + 50) * 4;
        assert!(normal[pixel + 3] >= 126 && normal[pixel + 3] <= 129);
        assert_eq!(
            thick[pixel + 3],
            255,
            "two DIP stroke covers this row fully"
        );
        assert_eq!(
            &thick[(38 * 100 + 50) * 4..(38 * 100 + 50) * 4 + 4],
            &[0, 0, 0, 0]
        );
        cache.stroke_widths = std::rc::Rc::new(vec![Some(10.0), None]);
        assert_eq!(
            normal,
            render_at(&mut cache),
            "None restores one DIP, ignoring empty series index"
        );
        assert_eq!(cache.builds, 1);
    }

    #[test]
    fn stroke_gradient_preserves_path_and_plot_anchor_with_solid_fallback() {
        let device = GpuDevice::new_warp().unwrap();
        let target = device.create_render_target(200, 80).unwrap();
        let metrics = Metrics::new(200.0, 80.0, 1.0);
        let series = [Series {
            color: hex(0xffffff),
            fill: None,
            interpolation: Interpolation::Linear,
            points: vec![(0, 50.0), (3000, 50.0)],
        }];
        let options = LineChartOptions {
            background: None,
            border: None,
            grid: None,
            x_window: Some(1000),
            y_range: Some((0.0, 100.0)),
            ..Default::default()
        };
        let stops = vec![
            GradientStop::new(0.0, hex(0x22aaff)),
            GradientStop::new(1.0, hex(0x9999ff)),
        ];
        let mut cache = Cache {
            stroke_gradients: std::rc::Rc::new(vec![Some((
                [(0.0, 0.0), (0.88, 0.97)],
                stops.clone(),
            ))]),
            ..Default::default()
        };
        let render_at = |cache: &mut Cache, end| {
            target
                .draw(|draw| {
                    draw.clear(ColorF::TRANSPARENT);
                    render(draw, &device, metrics, &series, &options, Some(end), cache);
                    Ok(())
                })
                .unwrap();
            target.read_pixels().unwrap()
        };
        let first = render_at(&mut cache, 1000.0);
        let moved = render_at(&mut cache, 1013.25);
        assert_eq!(cache.builds, 1);
        assert_eq!(first, moved);
        target
            .draw(|draw| {
                draw.clear(ColorF::TRANSPARENT);
                let brush = draw.create_linear_gradient(
                    Vector2 { x: 0.0, y: 0.0 },
                    Vector2 { x: 176.0, y: 77.6 },
                    &stops,
                )?;
                draw.draw_line(
                    Vector2 { x: 0.0, y: 40.0 },
                    Vector2 { x: 200.0, y: 40.0 },
                    &brush,
                    1.0,
                );
                Ok(())
            })
            .unwrap();
        let reference = target.read_pixels().unwrap();
        for x in 10..190 {
            for y in 39..41 {
                let at = (y * 200 + x) * 4;
                assert!(
                    first[at..at + 4]
                        .iter()
                        .zip(&reference[at..at + 4])
                        .all(|(a, b)| a.abs_diff(*b) <= 2),
                    "at {x},{y}: {:?} vs {:?}",
                    &first[at..at + 4],
                    &reference[at..at + 4]
                );
            }
        }
        cache.stroke_gradients = Default::default();
        assert_eq!(
            render_at(&mut cache, 1013.25),
            render_at(&mut Cache::default(), 1013.25)
        );
        assert_eq!(cache.builds, 2);
    }

    #[test]
    fn vertical_gradient_matches_full_height_brush_and_reuses_live_cache() {
        let device = GpuDevice::new_warp().unwrap();
        let metrics = Metrics::new(200.0, 80.0, 1.0);
        let target = device.create_render_target(200, 80).unwrap();
        let series = [Series {
            color: hex(0xffffff),
            fill: Some(hex(0x123456)),
            interpolation: Interpolation::Monotone,
            points: vec![(0, 100.0), (3000, 100.0)],
        }];
        let options = LineChartOptions {
            x_window: Some(1000),
            y_range: Some((0.0, 100.0)),
            ..Default::default()
        };
        let stops = vec![
            GradientStop::new(0.0, hex(0xff0000)),
            GradientStop::new(0.4, hex(0x00ff00)),
            GradientStop::new(1.0, hex(0x0000ff)),
        ];
        let mut cache = Cache {
            gradients: std::rc::Rc::new(vec![Some(stops.clone())]),
            ..Default::default()
        };
        let draw = |cache: &mut Cache, end| {
            target
                .draw(|draw| {
                    draw.clear(ColorF::TRANSPARENT);
                    render(draw, &device, metrics, &series, &options, Some(end), cache);
                    Ok(())
                })
                .unwrap();
            target.read_pixels().unwrap()
        };
        let first = draw(&mut cache, 1000.0);
        let moved = draw(&mut cache, 1013.25);
        assert_eq!(
            first, moved,
            "horizontal live shift does not move vertical gradient"
        );
        assert_eq!(cache.builds, 1);
        target
            .draw(|draw| {
                draw.clear(ColorF::TRANSPARENT);
                let brush = draw.create_linear_gradient(
                    Vector2 { x: 0.0, y: 0.0 },
                    Vector2 { x: 0.0, y: 80.0 },
                    &stops,
                )?;
                draw.fill_rect(&Rect::from_xywh(0.0, 0.0, 200.0, 80.0), &brush);
                Ok(())
            })
            .unwrap();
        let reference = target.read_pixels().unwrap();
        for y in 2..78 {
            let at = (y * 200 + 100) * 4;
            assert!(
                first[at..at + 4]
                    .iter()
                    .zip(&reference[at..at + 4])
                    .all(|(a, b)| a.abs_diff(*b) <= 2),
                "native path/rect rasterization roundoff"
            );
        }
        cache.gradients = Default::default();
        let solid = draw(&mut cache, 1013.25);
        assert_eq!(cache.builds, 2);
        assert_ne!(solid, first);
        assert_eq!(
            solid,
            draw(&mut Cache::default(), 1013.25),
            "None restores original fill"
        );
    }

    #[test]
    fn diagonal_gradient_matches_full_height_brush_and_reuses_live_cache() {
        let device = GpuDevice::new_warp().unwrap();
        let metrics = Metrics::new(200.0, 80.0, 1.0);
        let target = device.create_render_target(200, 80).unwrap();
        let series = [Series {
            color: hex(0xffffff),
            fill: Some(hex(0x123456)),
            interpolation: Interpolation::Monotone,
            points: vec![(0, 100.0), (3000, 100.0)],
        }];
        let options = LineChartOptions {
            x_window: Some(1000),
            y_range: Some((0.0, 100.0)),
            ..Default::default()
        };
        let stops = vec![
            GradientStop::new(0.0, hex(0xff0000)),
            GradientStop::new(0.4, hex(0x00ff00)),
            GradientStop::new(1.0, hex(0x0000ff)),
        ];
        let mut cache = Cache {
            gradients: std::rc::Rc::new(vec![Some(stops.clone())]),
            gradient_axes: std::rc::Rc::new(vec![Some([(0.0, 0.0), (0.88, 0.97)])]),
            ..Default::default()
        };
        let draw = |cache: &mut Cache, end| {
            target
                .draw(|draw| {
                    draw.clear(ColorF::TRANSPARENT);
                    render(draw, &device, metrics, &series, &options, Some(end), cache);
                    Ok(())
                })
                .unwrap();
            target.read_pixels().unwrap()
        };
        let first = draw(&mut cache, 1000.0);
        let moved = draw(&mut cache, 1013.25);
        assert_eq!(
            first, moved,
            "horizontal live shift does not move vertical gradient"
        );
        assert_eq!(cache.builds, 1);
        target
            .draw(|draw| {
                draw.clear(ColorF::TRANSPARENT);
                let brush = draw.create_linear_gradient(
                    Vector2 { x: 0.0, y: 0.0 },
                    Vector2 { x: 176.0, y: 77.6 },
                    &stops,
                )?;
                draw.fill_rect(&Rect::from_xywh(0.0, 0.0, 200.0, 80.0), &brush);
                Ok(())
            })
            .unwrap();
        let reference = target.read_pixels().unwrap();
        for y in 2..78 {
            let at = (y * 200 + 100) * 4;
            assert!(
                first[at..at + 4]
                    .iter()
                    .zip(&reference[at..at + 4])
                    .all(|(a, b)| a.abs_diff(*b) <= 2),
                "native path/rect rasterization roundoff"
            );
        }
        cache.gradients = Default::default();
        let solid = draw(&mut cache, 1013.25);
        assert_eq!(cache.builds, 2);
        assert_ne!(solid, first);
        assert_eq!(
            solid,
            draw(&mut Cache::default(), 1013.25),
            "None restores original fill"
        );
    }

    #[test]
    fn missing_line_samples_split_strokes_and_fills_without_bridging() {
        let device = GpuDevice::new_warp().unwrap();
        let metrics = Metrics::new(100.0, 60.0, 1.0);
        let target = device.create_render_target(100, 60).unwrap();
        let options = LineChartOptions {
            x_window: Some(100),
            y_range: Some((0.0, 100.0)),
            ..Default::default()
        };
        let series = Series {
            color: hex(0xffffff),
            fill: Some(hex(0x885533)),
            interpolation: Interpolation::Monotone,
            points: vec![
                (0, f32::NAN),
                (5, 20.0),
                (25, 70.0),
                (50, f32::NAN),
                (75, 60.0),
                (95, 30.0),
                (100, f32::INFINITY),
            ],
        };
        let render_series = |input: &[Series]| {
            target
                .draw(|draw| {
                    draw.clear(ColorF::TRANSPARENT);
                    render(
                        draw,
                        &device,
                        metrics,
                        input,
                        &options,
                        Some(100.0),
                        &mut Cache::default(),
                    );
                    Ok(())
                })
                .unwrap();
            target.read_pixels().unwrap()
        };
        let gapped = render_series(std::slice::from_ref(&series));
        let mut left = series.clone();
        left.points = series.points[1..3].to_vec();
        let mut right = series.clone();
        right.points = series.points[4..6].to_vec();
        assert_eq!(gapped, render_series(&[left, right]));
        let mut missing = series;
        missing.points = vec![(0, f32::NAN), (50, 50.0), (100, f32::NAN)];
        assert_eq!(render_series(&[missing]), render_series(&[]));
    }

    #[test]
    fn series_clip_preserves_full_curves_and_original_indices_during_live_translation() {
        let device = GpuDevice::new_warp().unwrap();
        let metrics = Metrics::new(200.0, 80.0, 1.0);
        let target = device.create_render_target(200, 80).unwrap();
        let main = Series {
            color: hex(0x226688),
            interpolation: Interpolation::Monotone,
            fill: Some(hex(0x112233)),
            points: vec![(0, 20.0), (1000, 80.0), (2000, 40.0), (3000, 60.0)],
        };
        let mut overlay = main.clone();
        overlay.color = hex(0xff8855);
        overlay.fill = Some(hex(0x663322));
        let mut empty = main.clone();
        empty.points.clear();
        let all = [main.clone(), empty, overlay];
        let options = LineChartOptions {
            x_window: Some(3000),
            y_range: Some((0.0, 100.0)),
            ..Default::default()
        };
        let mut cache = Cache::default();
        let draw = |cache: &mut Cache, series: &[Series], end| {
            target
                .draw(|draw| {
                    draw.clear(ColorF::TRANSPARENT);
                    render(draw, &device, metrics, series, &options, Some(end), cache);
                    Ok(())
                })
                .unwrap();
            target.read_pixels().unwrap()
        };
        let complete = draw(&mut cache, &all, 2500.0);
        cache.series_clips = std::rc::Rc::new(vec![None, None, Some((1000, 2000))]);
        let limited = draw(&mut cache, &all, 2500.0);
        assert_eq!(cache.builds, 1, "clip does not rebuild paths or tangents");
        let mut base_cache = Cache::default();
        let base = draw(&mut base_cache, &[main], 2500.0);
        for y in 0..80 {
            for x in 0..200 {
                let offset = (y * 200 + x) * 4;
                if (102..164).contains(&x) {
                    assert!(
                        limited[offset..offset + 4]
                            .iter()
                            .zip(&complete[offset..offset + 4])
                            .all(|(a, b)| a.abs_diff(*b) <= 2),
                        "native layer compositing roundoff"
                    );
                } else if !(98..169).contains(&x) {
                    assert_eq!(&limited[offset..offset + 4], &base[offset..offset + 4]);
                }
            }
        }
        assert_ne!(limited, base);
        let translated = draw(&mut cache, &all, 2513.25);
        assert_eq!(cache.builds, 1);
        cache.invalidate();
        let fresh = draw(&mut cache, &all, 2513.25);
        let mean = translated
            .iter()
            .zip(&fresh)
            .map(|(a, b)| a.abs_diff(*b) as u64)
            .sum::<u64>() as f64
            / fresh.len() as f64;
        assert!(mean < 0.25, "mean difference {mean}");
        cache.series_clips = std::rc::Rc::new(vec![None, None, Some((1000, 1000))]);
        let zero = draw(&mut cache, &all, 2500.0);
        assert_eq!(zero, base, "zero-width clip hides only the indexed overlay");
    }

    #[test]
    fn cached_subpixel_translation_matches_fresh_geometry() {
        let device = GpuDevice::new_warp().unwrap();
        let metrics = Metrics::new(200.0, 80.0, 1.0);
        let series = [Series {
            color: hex(0x77aaee),
            interpolation: Interpolation::Monotone,
            fill: Some(hex(0x223344)),
            points: vec![(0, 20.0), (1000, 80.0), (2000, 40.0), (3000, 60.0)],
        }];
        let options = LineChartOptions {
            x_window: Some(3000),
            y_range: Some((0.0, 100.0)),
            ..Default::default()
        };
        let target = device.create_render_target(200, 80).unwrap();
        let mut cache = Cache {
            strokes: vec![LineStroke::Solid, LineStroke::Dash],
            ..Default::default()
        };
        let mut draw = |end, invalidate| {
            if invalidate {
                cache.invalidate();
            }
            target
                .draw(|draw| {
                    draw.clear(ColorF::TRANSPARENT);
                    render(
                        draw,
                        &device,
                        metrics,
                        &series,
                        &options,
                        Some(end),
                        &mut cache,
                    );
                    Ok(())
                })
                .unwrap();
            target.read_pixels().unwrap()
        };
        draw(2500.0, false);
        let cached = draw(2513.25, false);
        let fresh = draw(2513.25, true);
        let mean = cached
            .iter()
            .zip(&fresh)
            .map(|(a, b)| a.abs_diff(*b) as u64)
            .sum::<u64>() as f64
            / cached.len() as f64;
        assert!(mean < 0.25, "mean channel difference {mean}");
        assert_eq!(cache.builds, 2);
    }

    #[test]
    #[ignore = "manual hardware offscreen CPU-wall diagnostic; no window or presentation"]
    fn line_cache_diagnostic() {
        use std::time::{Duration, Instant};
        let device = GpuDevice::new().expect("hardware adapter required for this diagnostic");
        let series: Vec<_> = (0..2)
            .map(|k| Series {
                color: hex(0x5588dd + k * 0x220000),
                interpolation: Interpolation::Monotone,
                fill: None,
                points: (0..60)
                    .map(|i| (i * 1000, ((i * 13 + k as u64 * 17) % 100) as f32))
                    .collect(),
            })
            .collect();
        let options = LineChartOptions {
            x_window: Some(60_000),
            y_range: Some((0.0, 100.0)),
            corner_radius: Some(4.0),
            ..Default::default()
        };

        println!("width,height,rebuild,builds,mean_us,p95_us,max_us,finish_p95_us");
        for (width, height) in [(800, 180), (220, 52)] {
            let metrics = Metrics::new(width as f64, height as f64, 1.0);
            let target = device.create_render_target(width, height).unwrap();
            for rebuild in [true, false] {
                let mut cache = Cache {
                    strokes: vec![LineStroke::Solid, LineStroke::Dash],
                    ..Default::default()
                };
                let mut times = Vec::new();
                let mut tails = Vec::new();
                for frame in 0..660 {
                    if rebuild || frame % 60 == 0 {
                        cache.invalidate();
                    }
                    let mut end_submit = Instant::now();
                    let start = Instant::now();
                    target
                        .draw(|draw| {
                            draw.clear(ColorF::TRANSPARENT);
                            render(
                                draw,
                                &device,
                                metrics,
                                &series,
                                &options,
                                Some(58_000.0 + frame as f64 * 1000.0 / 60.0),
                                &mut cache,
                            );
                            end_submit = Instant::now();
                            Ok(())
                        })
                        .unwrap();
                    let end = Instant::now();
                    if frame >= 60 {
                        times.push(end.duration_since(start));
                        tails.push(end.duration_since(end_submit));
                    }
                }
                times.sort();
                tails.sort();
                let mean = times.iter().sum::<Duration>().as_secs_f64() * 1e6 / times.len() as f64;
                println!(
                    "{width},{height},{rebuild},{},{mean:.3},{:.3},{:.3},{:.3}",
                    cache.builds,
                    times[570].as_secs_f64() * 1e6,
                    times[599].as_secs_f64() * 1e6,
                    tails[570].as_secs_f64() * 1e6
                );
            }
        }
    }

    fn at(scale: f32) -> Pixel {
        Pixel::of(Metrics {
            width: 100.0,
            height: 40.0,
            scale,
        })
    }

    #[test]
    fn culled_window_keeps_exact_monotone_and_smooth_tangents() {
        let data: Vec<(u64, f32)> = (0..300u64)
            .map(|i| {
                (
                    1_000 + i * 137 + (i % 5) * 11,
                    50.0 + ((i * 29 % 71) as f32 - 35.0),
                )
            })
            .collect();
        let frame = Frame {
            from: 20_000.0,
            to: 40_000.0,
            min_v: 0.0,
            max_v: 100.0,
        };
        let (start, limit) = cull_start(&data, frame.from);
        assert!(start > 3);
        let limit = limit.unwrap();
        assert!(limit < frame.from);
        for p in &data[..start] {
            assert!((p.0 as f64) < limit || (p.0 as f64) < frame.from);
        }

        let project = |p: &(u64, f32)| Vector2 {
            x: frame.x(p.0, 320.0),
            y: frame.y(p.1, 100.0),
        };
        let full: Vec<Vector2> = data.iter().map(project).collect();
        let culled: Vec<Vector2> = data[start..].iter().map(project).collect();
        let smooth_controls = |points: &[Vector2], i: usize| {
            let prev = points[i];
            let next = points[i + 1];
            let last_idx = points.len() - 1;
            let before = if i == 0 { prev } else { points[i - 1] };
            let after = if i + 1 == last_idx {
                next
            } else {
                points[i + 2]
            };
            (
                Vector2 {
                    x: prev.x + (next.x - before.x) / 6.0,
                    y: prev.y + (next.y - before.y) / 6.0,
                },
                Vector2 {
                    x: next.x - (after.x - prev.x) / 6.0,
                    y: next.y - (after.y - prev.y) / 6.0,
                },
            )
        };
        for i in 1..culled.len() - 2 {
            assert_eq!(
                monotone_controls(&culled, i),
                monotone_controls(&full, start + i),
                "monotone segment {i} differs after cull"
            );
            assert_eq!(
                smooth_controls(&culled, i),
                smooth_controls(&full, start + i),
                "smooth segment {i} differs after cull"
            );
        }
    }

    #[test]
    fn a_hairline_sits_in_the_middle_of_one_device_pixel() {
        let pixel = at(1.25);
        assert_eq!(pixel.hair(), 0.8);
        let x = pixel.snap(10.3, 100.0);
        assert_eq!(x * 1.25, 12.5, "pixel 12, across its middle");
        assert_eq!(at(1.0).snap(10.9, 100.0), 10.5);
        assert_eq!(at(2.0).snap(10.3, 100.0), 10.25);
    }

    #[test]
    fn a_hairline_at_an_edge_stays_on_the_surface() {
        let pixel = at(1.25);
        assert_eq!(pixel.snap(100.0, 100.0) * 1.25, 124.5);
        assert_eq!(pixel.snap(-3.0, 100.0) * 1.25, 0.5);
        assert_eq!(at(0.0).hair(), 1.0, "no scale yet reads as one");
    }
}
