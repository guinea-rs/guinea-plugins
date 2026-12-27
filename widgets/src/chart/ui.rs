//! The chart widget: a [`Painted`] view the page owns, and a pointer over it.
//!
//! The view draws when the data moves or the image changes size - and for a
//! live chart, whenever it has moved on by a device pixel.
//!
//! What is left is what was ours to begin with: when to redraw, and where the
//! pointer is. Both live on [`Chart`], which the page keeps as a field - a
//! page is an Elm node, so its state is its struct, and a chart's state is
//! part of the page's.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use windows_canvas::{DrawingSession, GpuDevice};
use windows_reactor::{Callback, IntoPayloadCallback, View};

use super::geometry::Frame;
use super::hover::hover_at;
use super::live::{self, Clock};
use super::model::{
    BandInterpolation, ChartBand, HoverInfo, LineChartOptions, LineStroke, LiveFps, Series,
    XSelection, XSelectionEvent, newest,
};
use super::paint;
use super::selection::{Selection, Snapshot};
use crate::painted::{Metrics, Paint, Painted, Pointer};

/// One completed surface draw, including CPU wall time through native EndDraw.
/// This is not a notification of GPU completion or physical presentation.
#[derive(Clone, Copy, Debug)]
pub struct ChartFrameTiming {
    /// Starts at one and increases for each painted surface attempt, even when
    /// no observer is installed. Does not reset on pause, unmount or remount.
    pub sequence: u64,
    pub timing: crate::painted::SurfaceTiming,
}

/// Synchronous UI-thread observer. Keep it short; buffer samples rather than
/// performing I/O or requesting further rendering inside the callback.
pub type ChartFrameObserver = Rc<dyn Fn(ChartFrameTiming)>;

/// What a chart draws with.
#[derive(Default)]
struct Drawing {
    series: RefCell<Rc<Vec<Series>>>,
    options: RefCell<Rc<LineChartOptions>>,
    clock: Cell<Clock>,
    fixed_x: Cell<Option<(f64, f64)>>,
    selection_gutter: Cell<f64>,
    stroke_widths: RefCell<Rc<Vec<Option<f32>>>>,
    stroke_gradients: RefCell<Rc<Vec<Option<super::model::StrokeGradient>>>>,
    gradient_axes: RefCell<Rc<Vec<Option<super::model::GradientAxis>>>>,
    gradients: RefCell<Rc<Vec<Option<Vec<windows_canvas::GradientStop>>>>>,
    series_clips: RefCell<Rc<Vec<Option<XSelection>>>>,
    cache: RefCell<paint::Cache>,
    smooth_live: Cell<bool>,
    frame_clock: Cell<live::FrameClock>,
    live_fps: Cell<LiveFps>,
    suspended: Cell<bool>,
    timing: Cell<crate::painted::SurfaceTiming>,
    painted_sequence: Cell<u64>,
    frame_observer: RefCell<Option<ChartFrameObserver>>,
    front: RefCell<Option<Snapshot>>,
    candidate: RefCell<Option<Snapshot>>,
    selection: RefCell<Selection>,
    selection_listener: RefCell<Option<Callback<XSelectionEvent>>>,
    selection_cancelled: Cell<bool>,
    bands: RefCell<Rc<super::bands::Bands>>,
    highlighted: Cell<Option<u64>>,
    band_pointer: Cell<Option<(f32, f32)>>,
    last_band_hover: Cell<Option<u64>>,
    band_listener: RefCell<Option<Callback<Option<u64>>>>,
}

impl Paint for Drawing {
    fn prepare(&self, _device: &GpuDevice, _metrics: Metrics) -> windows_canvas::Result<bool> {
        let resized = self
            .selection
            .borrow()
            .pinned()
            .is_some_and(|s| s.metrics != _metrics);
        if resized {
            self.selection_cancelled
                .set(self.selection.borrow_mut().cancel().is_some());
            self.cache.borrow_mut().invalidate();
        }
        Ok(!self.suspended.get())
    }
    fn paint(&self, session: &DrawingSession<'_>, device: &GpuDevice, metrics: Metrics) {
        let snapshot = self.selection.borrow().pinned().cloned().or_else(|| {
            let (series, options) = (self.series.borrow().clone(), self.options.borrow().clone());
            let frame = Frame::of_in(
                &series,
                options.x_window,
                options.y_range,
                self.end(Instant::now()),
                self.fixed_x.get(),
            )?;
            Some(Snapshot {
                series,
                options,
                frame,
                metrics,
                bands: self.bands.borrow().clone(),
                highlighted: self.highlighted.get(),
                series_clips: self.series_clips.borrow().clone(),
                gradients: self.gradients.borrow().clone(),
                gradient_axes: self.gradient_axes.borrow().clone(),
                stroke_gradients: self.stroke_gradients.borrow().clone(),
                stroke_widths: self.stroke_widths.borrow().clone(),
            })
        });
        {
            let mut cache = self.cache.borrow_mut();
            match &snapshot {
                Some(s) => {
                    cache.x_range = Some((s.frame.from, s.frame.to));
                    cache.bands = s.bands.clone();
                    cache.highlighted = s.highlighted;
                    cache.series_clips = s.series_clips.clone();
                    cache.gradients = s.gradients.clone();
                    cache.gradient_axes = s.gradient_axes.clone();
                    cache.stroke_gradients = s.stroke_gradients.clone();
                    cache.stroke_widths = s.stroke_widths.clone();
                    paint::render(
                        session,
                        device,
                        metrics,
                        &s.series,
                        &s.options,
                        Some(s.frame.to),
                        &mut cache,
                    );
                }
                None => {
                    let series = self.series.borrow();
                    let options = self.options.borrow();
                    paint::render(
                        session, device, metrics, &series, &options, None, &mut cache,
                    );
                }
            }
        }
        if let (Some(snapshot), Some(range)) = (&snapshot, self.selection.borrow().range)
            && (snapshot.bands.layers.is_empty() || self.selection.borrow().pinned().is_some())
        {
            let overlay = || {
                let a = snapshot
                    .frame
                    .x(range.0, metrics.width)
                    .clamp(0.0, metrics.width);
                let b = snapshot
                    .frame
                    .x(range.1, metrics.width)
                    .clamp(0.0, metrics.width);
                if b > a
                    && let Ok(brush) =
                        session.create_solid_brush(crate::color::hex_alpha(0x6ea8fe, 60))
                {
                    session.fill_rect(
                        &windows_canvas::Rect::from_xywh(a, 0.0, b - a, metrics.height),
                        &brush,
                    );
                }
            };
            if let Some(radius) = snapshot.options.corner_radius.filter(|r| *r > 0.0) {
                paint::clipped(session, metrics.width, metrics.height, radius, overlay);
            } else {
                overlay();
            }
        }
        *self.candidate.borrow_mut() = snapshot;
    }

    fn frame_driven(&self) -> bool {
        self.smooth_live.get() || self.selection.borrow().pinned().is_some()
    }
    fn frame_pending(&self) -> bool {
        self.animating()
    }
    fn frame_ready(&self, at: Instant) -> bool {
        let cancelled = self.selection.borrow_mut().cancel_lost();
        if cancelled.is_some() {
            self.cache.borrow_mut().invalidate();
        }
        self.emit_selection(cancelled);
        if self.suspended.get() {
            return false;
        }
        if !self.animating() {
            return true;
        }
        let mut clock = self.frame_clock.get();
        let ready = clock.ready(at, self.live_fps.get());
        self.frame_clock.set(clock);
        ready
    }
    fn surface_timing(&self, timing: crate::painted::SurfaceTiming) {
        self.timing.set(timing);
        let cancelled = self.selection_cancelled.replace(false);
        if !timing.painted {
            if cancelled {
                self.emit_selection(Some(XSelectionEvent::Cancelled));
            }
            return;
        }
        *self.front.borrow_mut() = self.candidate.borrow_mut().take();
        let sequence = self.painted_sequence.get().saturating_add(1);
        self.painted_sequence.set(sequence);
        let observer = self.frame_observer.borrow().clone();
        if let Some(observer) = observer {
            observer(ChartFrameTiming { sequence, timing });
        }
        if cancelled {
            self.emit_selection(Some(XSelectionEvent::Cancelled));
        }
        self.emit_band_hover();
    }
    fn released(&self) {
        self.frame_clock.set(live::FrameClock::default());
        self.cache.borrow_mut().invalidate();
        self.front.borrow_mut().take();
        self.candidate.borrow_mut().take();
        let cancelled = self.selection.borrow_mut().cancel();
        self.emit_selection(cancelled);
        self.band_pointer.set(None);
        self.emit_band_hover();
    }
    fn moving(&self) -> bool {
        self.live_enabled()
    }

    fn next_frame(&self, metrics: Metrics) -> Duration {
        let options = self.options.borrow();
        match (options.live, options.x_window) {
            (Some(live), Some(window)) => {
                live::step(window, live.per_second, metrics.width * metrics.scale)
            }
            _ => Duration::from_secs(1),
        }
    }
}

impl Drawing {
    fn animating(&self) -> bool {
        self.selection.borrow().pinned().is_none() && self.live_enabled()
    }

    fn live_enabled(&self) -> bool {
        let options = self.options.borrow();
        !self.suspended.get()
            && self.fixed_x.get().is_none()
            && options.live.is_some()
            && options.x_window.is_some()
            && self.series.borrow().iter().any(|s| !s.points.is_empty())
    }

    /// Where a live chart's time axis ends at `at`; `None` for a chart that is
    /// not live, which ends at its newest sample.
    fn end(&self, at: Instant) -> Option<f64> {
        let options = self.options.borrow();
        let live = options.live?;
        options.x_window?;
        let now = self.clock.get().now(live.per_second, at)?;
        Some(now - live.lag as f64)
    }

    /// Puts a live chart's clock on its newest sample, or forgets it for a
    /// chart that is not live.
    fn saw_newest(&self) {
        let options = self.options.borrow();
        let mut clock = self.clock.get();
        match (
            options.live,
            options.x_window,
            newest(&self.series.borrow()),
        ) {
            (Some(live), Some(window), Some(newest)) => clock.saw(
                newest as f64,
                window as f64,
                live.per_second,
                Instant::now(),
            ),
            (Some(_), Some(_), None) => {}
            _ => clock.forget(),
        }
        self.clock.set(clock);
    }

    fn band_hit(&self) -> Option<u64> {
        if self.selection.borrow().pinned().is_some() {
            return None;
        }
        let (x, y) = self.band_pointer.get()?;
        let front = self.front.borrow();
        let s = front.as_ref()?;
        if let Some(radius) = s
            .options
            .corner_radius
            .filter(|r| r.is_finite() && *r > 0.0)
        {
            let radius = radius.min(s.metrics.width.min(s.metrics.height) / 2.0);
            let cx = x.clamp(radius, s.metrics.width - radius);
            let cy = y.clamp(radius, s.metrics.height - radius);
            if (x - cx).powi(2) + (y - cy).powi(2) > radius * radius {
                return None;
            }
        }
        super::bands::hit(&s.bands, s.frame, s.metrics, x, y)
    }
    fn emit_band_hover(&self) {
        let hit = self.band_hit();
        let changed = self.last_band_hover.replace(hit) != hit;
        let listener = self.band_listener.borrow().clone();
        if changed && let Some(listener) = listener {
            listener.call(hit);
        }
    }

    fn emit_selection(&self, event: Option<XSelectionEvent>) {
        let listener = self.selection_listener.borrow().clone();
        if let (Some(event), Some(listener)) = (event, listener) {
            listener.call(event);
        }
    }

    fn hover(&self, at: f32, _width: f32) -> Option<HoverInfo> {
        let front = self.front.borrow();
        let s = front.as_ref()?;
        hover_at(&s.series, s.frame, at, s.metrics.width)
    }
}

/// A line chart, and what it needs between draws.
///
/// Held by the page rather than conjured per render: a canvas that is redrawn
/// only when its data grew has to remember what it last drew, and that
/// remembering is state like any other.
pub struct Chart {
    painted: Rc<Painted<Drawing>>,
    /// Where the pointer was last seen, or `None` when it is away.
    pointer: Rc<Cell<Option<f32>>>,
    /// Whether anything was published yet, so the first publish draws.
    published: Cell<bool>,
}

impl Default for Chart {
    fn default() -> Self {
        Self::new()
    }
}

impl Chart {
    pub fn new() -> Self {
        Self {
            painted: Rc::new(Painted::default()),
            pointer: Rc::new(Cell::new(None)),
            published: Cell::new(false),
        }
    }

    fn drawing(&self) -> &Drawing {
        self.painted.painter()
    }

    /// Opt into subpixel scrolling on WinUI Rendering. Geometry is cached
    /// between publishes; surface drawing and EndDraw still run each frame.
    pub fn set_smooth_live(&self, enabled: bool) {
        if self.drawing().smooth_live.replace(enabled) != enabled {
            self.drawing().frame_clock.set(live::FrameClock::default());
        }
        self.painted.redraw();
    }

    /// Set the smooth-live draw limit at runtime (default 60 FPS). Changing
    /// this resets only the draw deadline, not the data or elapsed-time clock.
    /// Legacy pixel scrolling is unaffected; enable smooth mode separately.
    pub fn set_live_fps(&self, fps: LiveFps) {
        if self.drawing().live_fps.replace(fps) != fps {
            self.drawing().frame_clock.set(live::FrameClock::default());
            self.painted.redraw();
        }
    }

    /// Pause animation when the containing page/window sleeps or is hidden.
    /// Retains the displayed front; pause requests no paint and revokes Rendering.
    /// Repeated state is a no-op. Unmount releases resources. Resume follows the live clock.
    pub fn set_active(&self, active: bool) {
        let drawing = self.drawing();
        if drawing.suspended.replace(!active) == !active {
            return;
        }
        drawing.frame_clock.set(live::FrameClock::default());
        if active {
            self.painted.redraw();
        } else {
            self.painted.stop_frames();
            let event = drawing.selection.borrow_mut().cancel();
            // A pinned drag may have anchored cached paths to its old snapshot.
            // Outside a drag the retained geometry remains reusable on resume.
            if event.is_some() {
                drawing.cache.borrow_mut().invalidate();
            }
            drawing.emit_selection(event);
        }
    }

    /// Geometry build count and the latest native surface CPU wall timings.
    /// `finish` includes EndDraw; neither value measures physical presentation.
    pub fn render_stats(&self) -> (u64, crate::painted::SurfaceTiming) {
        (
            self.drawing().cache.borrow().builds,
            self.drawing().timing.get(),
        )
    }

    /// Observe every completed surface draw after timing has been recorded.
    /// Replaces the previous observer; `None` disables it. No samples are kept
    /// or replayed by the chart. Callback time is excluded from SurfaceTiming.
    pub fn set_frame_observer(&self, observer: Option<ChartFrameObserver>) {
        *self.drawing().frame_observer.borrow_mut() = observer;
    }

    /// Count completed surface draws independently of observer installation.
    pub fn painted_sequence(&self) -> u64 {
        self.drawing().painted_sequence.get()
    }

    /// Override an indexed series' stroke width in DIPs; None restores 1 DIP.
    /// Width must be finite and positive. Persists across publications and is
    /// pinned with the image during selection. Fill and geometry are unchanged.
    pub fn set_series_stroke_width(&self, index: usize, width: Option<f32>) {
        assert!(
            width.is_none_or(|w| w.is_finite() && w > 0.0),
            "stroke width must be finite and positive"
        );
        let mut widths = self.drawing().stroke_widths.borrow_mut();
        if widths.get(index).copied().flatten() == width {
            return;
        }
        let policy = Rc::make_mut(&mut widths);
        policy.resize(policy.len().max(index + 1), None);
        policy[index] = width;
        drop(widths);
        self.painted.redraw();
    }

    /// Override stroke color with a plot-anchored gradient. None restores Series.color.
    /// The axis and stops are independent from fill; stroke width/dashes are retained.
    pub fn set_series_stroke_gradient_with_axis(
        &self,
        index: usize,
        gradient: Option<super::model::StrokeGradient>,
    ) {
        if let Some((axis, stops)) = &gradient {
            assert!(
                axis[0] != axis[1]
                    && axis.iter().all(|(x, y)| x.is_finite()
                        && y.is_finite()
                        && (0.0..=1.0).contains(x)
                        && (0.0..=1.0).contains(y))
            );
            assert!(
                stops.len() >= 2
                    && stops.iter().all(|s| s.position.is_finite()
                        && (0.0..=1.0).contains(&s.position)
                        && [s.color.r, s.color.g, s.color.b, s.color.a]
                            .iter()
                            .all(|c| c.is_finite() && (0.0..=1.0).contains(c)))
                    && stops.windows(2).all(|s| s[0].position <= s[1].position)
            );
        }
        let mut gradients = self.drawing().stroke_gradients.borrow_mut();
        if gradients.get(index).cloned().flatten() == gradient {
            return;
        }
        let policy = Rc::make_mut(&mut gradients);
        policy.resize(policy.len().max(index + 1), None);
        policy[index] = gradient;
        drop(gradients);
        self.painted.redraw();
    }

    /// Set a plot-normalized gradient axis. None restores vertical (0,0)->(0,1).
    /// Both endpoints must be finite, in 0..=1 and distinct.
    pub fn set_series_fill_gradient_axis(
        &self,
        index: usize,
        axis: Option<super::model::GradientAxis>,
    ) {
        if let Some(axis) = axis {
            assert!(
                axis[0] != axis[1]
                    && axis.iter().all(|(x, y)| x.is_finite()
                        && y.is_finite()
                        && (0.0..=1.0).contains(x)
                        && (0.0..=1.0).contains(y)),
                "invalid gradient axis"
            );
        }
        let mut axes = self.drawing().gradient_axes.borrow_mut();
        if axes.get(index).copied().flatten() == axis {
            return;
        }
        let policy = Rc::make_mut(&mut axes);
        policy.resize(policy.len().max(index + 1), None);
        policy[index] = axis;
        drop(axes);
        self.painted.redraw();
    }

    /// Override the indexed series fill with a vertical full-plot-height gradient.
    /// Positions run from 0 (top) to 1 (bottom); None restores Series.fill.
    /// Persists across publications and stays pinned during selection.
    pub fn set_series_fill_gradient(
        &self,
        index: usize,
        stops: Option<Vec<windows_canvas::GradientStop>>,
    ) {
        if let Some(stops) = &stops {
            assert!(
                stops.len() >= 2
                    && stops.iter().all(|s| s.position.is_finite()
                        && (0.0..=1.0).contains(&s.position)
                        && [s.color.r, s.color.g, s.color.b, s.color.a]
                            .iter()
                            .all(|c| c.is_finite() && (0.0..=1.0).contains(c)))
                    && stops.windows(2).all(|s| s[0].position <= s[1].position),
                "gradient stops must be ordered RGBA values in 0..=1 (at least two)"
            );
        }
        let mut gradients = self.drawing().gradients.borrow_mut();
        if gradients.get(index).cloned().flatten() == stops {
            return;
        }
        let policy = Rc::make_mut(&mut gradients);
        policy.resize(policy.len().max(index + 1), None);
        policy[index] = stops;
        drop(gradients);
        self.painted.redraw();
    }

    /// Clip an indexed series' fill and stroke to normalized inclusive time bounds.
    /// None restores the whole axis. Persists across publications; geometry and
    /// tangents use all original points. Active selection pins the prior policy.
    /// HoverInfo retains its existing raw nearest-value contract for all series.
    pub fn set_series_x_clip(&self, index: usize, clip: Option<XSelection>) {
        let clip = clip.map(|(a, b)| (a.min(b), a.max(b)));
        let mut clips = self.drawing().series_clips.borrow_mut();
        if clips.get(index).copied().flatten() == clip {
            return;
        }
        let policy = Rc::make_mut(&mut clips);
        policy.resize(policy.len().max(index + 1), None);
        policy[index] = clip;
        drop(clips);
        self.painted.redraw();
    }

    /// Set the indexed series' stroke without changing Series struct literals.
    pub fn set_series_stroke(&self, index: usize, stroke: LineStroke) {
        let mut cache = self.drawing().cache.borrow_mut();
        if cache.strokes.get(index).copied().unwrap_or_default() == stroke {
            return;
        }
        if cache.strokes.len() <= index {
            cache.strokes.resize(index + 1, LineStroke::Solid);
        }
        cache.strokes[index] = stroke;
        drop(cache);
        self.painted.redraw();
    }

    /// Hands the chart new data.
    ///
    /// A redraw is asked for only when the data or the options actually
    /// changed, and cached paths are updated only for series whose points or
    /// interpolation changed. A drawing surface presents a frame when it is
    /// drawn into rather than every vsync, so this gate is what keeps a chart
    /// that ticks twice a second from burning several percent of a core -
    /// which an unconditional animated canvas did. A live chart moves on
    /// between publishes by itself, a pixel at a time.
    pub fn publish(&self, series: Vec<Series>, options: LineChartOptions) {
        let drawing = self.drawing();
        let first = !self.published.replace(true);
        let restyled = **drawing.options.borrow() != options;
        let moved = !super::model::series_equal(&drawing.series.borrow(), &series);

        if moved {
            *drawing.series.borrow_mut() = Rc::new(series);
        }
        if restyled {
            *drawing.options.borrow_mut() = Rc::new(options);
        }
        if moved || restyled {
            drawing.saw_newest();
        }

        if first || restyled || moved {
            self.painted.redraw();
        }
    }

    /// Adds one point to the series at `series`, without handing the chart
    /// the rest again.
    ///
    /// What has scrolled out of `x_window` goes, but for the one point
    /// before its left edge that the line comes in from. A chart without a
    /// window keeps every point it is given. A series the chart was not
    /// published with is not made.
    pub fn push(&self, series: usize, point: (u64, f32)) {
        let drawing = self.drawing();
        {
            let mut all = drawing.series.borrow_mut();
            let all = Rc::make_mut(&mut all);
            let Some(line) = all.get_mut(series) else {
                return;
            };
            line.points.push(point);

            let options = drawing.options.borrow();
            if let Some(window) = options.x_window {
                let lag = options.live.map_or(0, |live| live.lag);
                let start = point.0.saturating_sub(window + lag);
                let shown = line.points.partition_point(|&(at, _)| at < start);
                line.points.drain(..shown.saturating_sub(1));
            }
        }
        drawing.saw_newest();
        self.painted.redraw();
    }

    /// New options for the series the chart already has.
    pub fn restyle(&self, options: LineChartOptions) {
        let drawing = self.drawing();
        let restyled = **drawing.options.borrow() != options;
        if restyled {
            *drawing.options.borrow_mut() = Rc::new(options);
            drawing.saw_newest();
            self.painted.redraw();
        }
    }

    /// What the readout should say right now, without the pointer having
    /// moved.
    ///
    /// The series tick on their own, and a pointer resting on the chart should
    /// follow them rather than report whatever was under it when it last
    /// moved. A page asks for this in the same breath as it publishes.
    pub fn hovered(&self) -> Option<HoverInfo> {
        hover(&self.painted, self.pointer.get()?)
    }

    /// Freeze the viewport independently of live clock/data publication.
    /// None resumes the normal axis. Capture painted_x_range on Began.
    /// Panics for non-finite bounds or a non-positive span. Fixed mode keeps
    /// data-driven redraws but does not request automatic scrolling frames.
    pub fn set_x_range(&self, range: Option<(f64, f64)>) {
        assert!(
            range.is_none_or(|(a, b)| a.is_finite() && b.is_finite() && b > a),
            "X range must be finite and increasing"
        );
        if self.drawing().fixed_x.replace(range) != range {
            self.drawing().frame_clock.set(live::FrameClock::default());
            self.drawing().cache.borrow_mut().invalidate();
            self.painted.redraw();
        }
    }

    pub fn set_band_interpolation(&self, interpolation: BandInterpolation) {
        let mut bands = self.drawing().bands.borrow_mut();
        if bands.interpolation == interpolation {
            return;
        }
        let mut next = (**bands).clone();
        next.interpolation = interpolation;
        *bands = Rc::new(next);
        drop(bands);
        self.painted.redraw();
    }

    /// Explicit cumulative areas, drawn above Series fills and below strokes. Values
    /// are never normalized; None clips only to the viewport. Invalid intervals
    /// are gaps. The total Series determines the viewport and auto Y range.
    pub fn set_bands(&self, bands: Vec<ChartBand>, clip: Option<XSelection>) {
        let bands = super::bands::Bands {
            layers: bands,
            clip: clip.map(|(a, b)| (a.min(b), a.max(b))),
            interpolation: self.drawing().bands.borrow().interpolation,
        };
        if !super::bands::bands_equal(&self.drawing().bands.borrow(), &bands) {
            *self.drawing().bands.borrow_mut() = Rc::new(bands);
            self.painted.redraw();
        }
    }
    pub fn set_highlighted_band(&self, id: Option<u64>) {
        if self.drawing().highlighted.replace(id) != id {
            self.painted.redraw();
        }
    }
    /// Layer identity under the last pointer position, on the painted snapshot.
    /// Returns None during a period-selection drag.
    pub fn hovered_band(&self) -> Option<u64> {
        self.drawing().band_hit()
    }

    pub fn view_with_bands(
        &self,
        on_hover: impl IntoPayloadCallback<Option<HoverInfo>>,
        on_selection: impl IntoPayloadCallback<XSelectionEvent>,
        on_band_hover: impl IntoPayloadCallback<Option<u64>>,
    ) -> View {
        *self.drawing().band_listener.borrow_mut() = Some(on_band_hover.into_payload_callback());
        self.selection_view(on_hover, Some(on_selection.into_payload_callback()))
    }

    /// Extra horizontal selection hit area on each side, in DIPs. Default zero.
    /// Rerender the view to apply layout changes. Compensate the wider host with
    /// a parent negative horizontal margin when the original plot must stay put.
    /// Changing this cancels a drag; finite non-negative values are required.
    pub fn set_x_selection_gutter(&self, gutter: f64) {
        assert!(
            gutter.is_finite() && gutter >= 0.0,
            "selection gutter must be finite and non-negative"
        );
        if self.drawing().selection_gutter.replace(gutter) != gutter {
            let cancelled = self.drawing().selection.borrow_mut().cancel();
            self.drawing().cache.borrow_mut().invalidate();
            self.drawing().emit_selection(cancelled);
            self.painted.redraw();
        }
    }

    /// Enable primary-pointer horizontal brushing (disabled by default).
    pub fn set_x_selection_enabled(&self, enabled: bool) {
        let mut selection = self.drawing().selection.borrow_mut();
        if selection.enabled == enabled {
            return;
        }
        selection.enabled = enabled;
        let event = if !enabled { selection.cancel() } else { None };
        drop(selection);
        if !enabled {
            self.drawing().cache.borrow_mut().invalidate();
            self.drawing().emit_selection(event);
        }
        self.painted.redraw();
    }

    /// Set or clear a normalized inclusive time range, without emitting input
    /// events. A different range ends an active drag; echoing the same range
    /// preserves it. The range is clipped only when drawn.
    pub fn set_x_selection(&self, range: Option<XSelection>) {
        let range = range.map(|(a, b)| (a.min(b), a.max(b)));
        let mut selection = self.drawing().selection.borrow_mut();
        if selection.range == range {
            return;
        }
        selection.cancel();
        selection.range = range;
        drop(selection);
        self.drawing().cache.borrow_mut().invalidate();
        self.painted.redraw();
    }

    pub fn x_selection(&self) -> Option<XSelection> {
        self.drawing().selection.borrow().range
    }

    /// Exact X axis of the last successful surface paint, not the latest
    /// publication/clock. Capture this on Began, alongside application data;
    /// keep it through Ended. None before first paint or after unmount. The
    /// floating bounds preserve fractional live time and padding before zero.
    pub fn painted_x_range(&self) -> Option<(f64, f64)> {
        self.drawing()
            .front
            .borrow()
            .as_ref()
            .map(|s| (s.frame.from, s.frame.to))
    }

    /// Hover and horizontal selection events. Configure selection separately.
    pub fn view_with_selection(
        &self,
        on_hover: impl IntoPayloadCallback<Option<HoverInfo>>,
        on_selection: impl IntoPayloadCallback<XSelectionEvent>,
    ) -> View {
        self.drawing().band_listener.borrow_mut().take();
        self.selection_view(on_hover, Some(on_selection.into_payload_callback()))
    }

    /// The chart, drawn.
    ///
    /// `on_hover` takes what every reactor widget takes: a plain closure, or a
    /// `Callback` a segment already made with `cx.on(..)`.
    pub fn view(&self, on_hover: impl IntoPayloadCallback<Option<HoverInfo>>) -> View {
        self.drawing().band_listener.borrow_mut().take();
        self.selection_view(on_hover, None)
    }

    fn selection_view(
        &self,
        on_hover: impl IntoPayloadCallback<Option<HoverInfo>>,
        on_selection: Option<Callback<XSelectionEvent>>,
    ) -> View {
        *self.drawing().selection_listener.borrow_mut() = on_selection;
        let on_hover = on_hover.into_payload_callback();
        let painted = self.painted.clone();
        let pointer = self.pointer.clone();

        let gutter = self.drawing().selection_gutter.get();
        self.painted
            .view_with_horizontal_gutter(gutter, move |event: Pointer| {
                let drawing = painted.painter();
                match &event {
                    Pointer::Moved(info) | Pointer::Pressed(info) | Pointer::Released(info) => {
                        drawing
                            .band_pointer
                            .set(Some((info.x as f32, info.y as f32)))
                    }
                    Pointer::Exited => drawing.band_pointer.set(None),
                    _ => {}
                }
                let was_pinned = drawing.selection.borrow().pinned().is_some();
                let front = drawing
                    .front
                    .borrow()
                    .clone()
                    .filter(|s| Some(s.metrics) == painted.metrics());
                let selection_event = drawing.selection.borrow_mut().take(&event, front.as_ref());
                if was_pinned != drawing.selection.borrow().pinned().is_some() {
                    drawing.cache.borrow_mut().invalidate();
                }
                // Give the consumer a chance to capture the actual front window
                // before a synchronous legacy repaint can advance it after Ended.
                drawing.emit_selection(selection_event);
                if selection_event.is_some() || (was_pinned && matches!(event, Pointer::Lost)) {
                    painted.redraw();
                }
                drawing.emit_band_hover();
                match event {
                    Pointer::Moved(info) => {
                        let at = info.x as f32;
                        let outside = gutter > 0.0
                            && painted.metrics().is_none_or(|m| {
                                at < 0.0 || at > m.width || info.y < 0.0 || info.y > m.height as f64
                            });
                        pointer.set((!outside).then_some(at));
                        on_hover.call(if outside { None } else { hover(&painted, at) });
                    }
                    Pointer::Exited => {
                        pointer.set(None);
                        on_hover.call(None);
                    }
                    _ => {}
                }
            })
    }
}

fn hover(painted: &Painted<Drawing>, at: f32) -> Option<HoverInfo> {
    let width = painted.metrics().map_or(0.0, |metrics| metrics.width);
    painted.painter().hover(at, width)
}

#[cfg(test)]
mod incremental_tests;
#[cfg(test)]
mod perf_bench;

#[cfg(test)]
mod tests {
    use super::super::model::Interpolation;
    use super::*;

    #[test]
    fn frame_observer_reports_each_painted_attempt_and_can_remove_itself() {
        let drawing = Rc::new(Drawing::default());
        let painted = crate::painted::SurfaceTiming {
            painted: true,
            finish: Duration::from_micros(42),
            ..Default::default()
        };
        drawing.surface_timing(painted);
        let samples = Rc::new(RefCell::new(Vec::new()));
        let weak = Rc::downgrade(&drawing);
        let received = samples.clone();
        *drawing.frame_observer.borrow_mut() = Some(Rc::new(move |frame| {
            received.borrow_mut().push(frame);
            // Observer is invoked outside the observer RefCell borrow.
            weak.upgrade().unwrap().frame_observer.borrow_mut().take();
        }));
        drawing.surface_timing(crate::painted::SurfaceTiming::default());
        assert_eq!(drawing.painted_sequence.get(), 1);
        assert!(samples.borrow().is_empty());
        drawing.surface_timing(painted);
        drawing.surface_timing(painted);
        drawing.released();
        assert_eq!(drawing.painted_sequence.get(), 3);
        let samples = samples.borrow();
        assert_eq!(samples.len(), 1);
        assert_eq!(samples[0].sequence, 2);
        assert_eq!(samples[0].timing.finish, Duration::from_micros(42));
    }

    #[test]
    fn drag_uses_committed_image_and_retains_it_across_epoch_publications() {
        let chart = Chart::new();
        chart.set_x_selection_enabled(true);
        let options = LineChartOptions {
            x_window: Some(1000),
            y_range: Some((0.0, 100.0)),
            ..Default::default()
        };
        chart.publish(vec![series(&[(1000, 20.0), (2000, 80.0)])], options.clone());
        let device = GpuDevice::new_warp().unwrap();
        let target = device.create_render_target(100, 40).unwrap();
        let metrics = Metrics::new(100.0, 40.0, 1.0);
        let drawing = chart.drawing();
        let draw = || {
            target
                .draw(|session| {
                    drawing.paint(session, &device, metrics);
                    Ok(())
                })
                .unwrap();
            drawing.surface_timing(crate::painted::SurfaceTiming {
                painted: true,
                ..Default::default()
            });
            target.read_pixels().unwrap()
        };
        assert!(drawing.front.borrow().is_none());
        assert_eq!(chart.painted_x_range(), None);
        chart.set_series_fill_gradient(
            0,
            Some(vec![
                windows_canvas::GradientStop::new(0.0, crate::color::hex(0xff0000)),
                windows_canvas::GradientStop::new(1.0, crate::color::hex(0x0000ff)),
            ]),
        );
        chart.set_series_stroke_width(0, Some(2.0));
        chart.set_series_x_clip(0, Some((1800, 1200)));
        let before = draw();
        assert_eq!(
            drawing.front.borrow().as_ref().unwrap().series_clips[0],
            Some((1200, 1800))
        );
        assert_eq!(chart.painted_x_range(), Some((1000.0, 2000.0)));
        let front = drawing.front.borrow().clone().unwrap();
        let pointer = |x| windows_reactor::PointerEventInfo {
            x,
            is_left_button_pressed: true,
            ..Default::default()
        };
        drawing
            .selection
            .borrow_mut()
            .take(&Pointer::Pressed(pointer(20.0)), Some(&front));
        chart.set_x_selection(Some((1200, 1200)));
        assert!(drawing.selection.borrow().pinned().is_some());
        chart.set_series_stroke_width(0, Some(3.0));
        chart.set_series_fill_gradient(0, None);
        chart.set_series_x_clip(0, None);
        chart.publish(vec![series(&[(9000, 80.0), (10_000, 10.0)])], options);
        assert_eq!(drawing.front.borrow().as_ref().unwrap().frame.to, 2000.0);
        assert_eq!(chart.painted_x_range(), Some((1000.0, 2000.0)));
        assert_eq!(
            draw(),
            before,
            "the held image must not pick up a new epoch"
        );
        assert_eq!(drawing.hover(20.0, 100.0).unwrap().x, 1200);
        let event = drawing.selection.borrow_mut().take(
            &Pointer::Released(windows_reactor::PointerEventInfo {
                is_left_button_pressed: false,
                ..pointer(80.0)
            }),
            None,
        );
        assert_eq!(event, Some(XSelectionEvent::Ended((1200, 1800))));
        drawing.cache.borrow_mut().invalidate();
        let after = draw();
        assert_ne!(after, before);
        assert_eq!(drawing.front.borrow().as_ref().unwrap().frame.to, 10_000.0);
        assert_eq!(chart.painted_x_range(), Some((9000.0, 10_000.0)));
        assert_eq!(drawing.hover(20.0, 100.0).unwrap().x, 9200);
        chart.set_x_selection(Some((9800, 9200)));
        assert_eq!(chart.x_selection(), Some((9200, 9800)));
        assert_ne!(
            draw(),
            after,
            "selected period is painted into the existing chart"
        );
        chart.set_x_selection(None);
        assert_eq!(chart.x_selection(), None);
        assert_eq!(
            draw(),
            after,
            "clear removes the highlight without a second renderer"
        );
        drawing.released();
        assert_eq!(chart.painted_x_range(), None);
    }

    #[test]
    fn fixed_painted_range_preserves_fractional_axis_with_live_clock_running() {
        let chart = Chart::new();
        chart.set_smooth_live(true);
        chart.publish(
            vec![series(&[(0, 10.0), (30_000, 70.0), (60_000, 20.0)])],
            LineChartOptions {
                x_window: Some(60_000),
                live: Some(super::super::Live {
                    per_second: 1000.0,
                    lag: 1000,
                }),
                y_range: Some((0.0, 100.0)),
                ..Default::default()
            },
        );
        let device = GpuDevice::new_warp().unwrap();
        let target = device.create_render_target(100, 40).unwrap();
        let metrics = Metrics::new(100.0, 40.0, 1.0);
        let drawing = chart.drawing();
        let render = || {
            target
                .draw(|d| {
                    d.clear(windows_canvas::ColorF::TRANSPARENT);
                    drawing.paint(d, &device, metrics);
                    Ok(())
                })
                .unwrap();
            drawing.surface_timing(crate::painted::SurfaceTiming {
                painted: true,
                ..Default::default()
            });
            target.read_pixels().unwrap()
        };
        let original = render();
        let window = chart.painted_x_range().unwrap();
        chart.set_x_range(Some(window));
        let mut clock = drawing.clock.get();
        clock.saw(900_000.0, 60_000.0, 1000.0, Instant::now());
        drawing.clock.set(clock);
        assert!(!drawing.frame_pending());
        assert!(!drawing.moving());
        assert!(
            render() == original,
            "frozen axis altered the original total"
        );
        assert_eq!(chart.painted_x_range(), Some(window));
        chart.set_x_selection_gutter(12.0);
        assert!(
            render() == original,
            "gutter must not change painted geometry"
        );
        assert_eq!(chart.painted_x_range(), Some(window));
        chart.set_x_range(Some((-0.25, 0.25)));
        render();
        assert_eq!(chart.painted_x_range(), Some((-0.25, 0.25)));
        chart.set_x_range(None);
        assert!(drawing.frame_pending());
        render();
        assert!(chart.painted_x_range().unwrap().1 > 800_000.0);
    }

    #[test]
    fn stationary_band_hover_follows_commits_and_deduplicates_callbacks() {
        let drawing = Drawing::default();
        let snapshot = |id| Snapshot {
            series: Rc::new(vec![series(&[(0, 80.0), (100, 80.0)])]),
            options: Rc::default(),
            frame: Frame {
                from: 0.0,
                to: 100.0,
                min_v: 0.0,
                max_v: 100.0,
            },
            metrics: Metrics::new(100.0, 100.0, 1.0),
            bands: Rc::new(super::super::bands::Bands {
                layers: vec![ChartBand {
                    id,
                    color: crate::color::hex(0xff0000),
                    points: vec![(0, 0.0, 100.0), (100, 0.0, 100.0)],
                }],
                clip: None,
                ..Default::default()
            }),
            highlighted: None,
            series_clips: Rc::default(),
            gradients: Rc::default(),
            gradient_axes: Rc::default(),
            stroke_gradients: Rc::default(),
            stroke_widths: Rc::default(),
        };
        let heard = Rc::new(RefCell::new(Vec::new()));
        let target = heard.clone();
        *drawing.band_listener.borrow_mut() =
            Some(Callback::new(move |id| target.borrow_mut().push(id)));
        drawing.band_pointer.set(Some((50.0, 50.0)));
        *drawing.front.borrow_mut() = Some(snapshot(1));
        drawing.emit_band_hover();
        drawing.emit_band_hover();
        *drawing.candidate.borrow_mut() = Some(snapshot(2));
        assert_eq!(drawing.band_hit(), Some(1));
        drawing.surface_timing(crate::painted::SurfaceTiming {
            painted: true,
            ..Default::default()
        });
        drawing.released();
        assert_eq!(*heard.borrow(), vec![Some(1), Some(2), None]);
    }

    #[test]
    fn band_front_and_highlight_freeze_during_brush_then_use_latest_identity() {
        let chart = Chart::new();
        chart.set_x_selection_enabled(true);
        chart.publish(
            vec![series(&[(0, 80.0), (100, 80.0)])],
            LineChartOptions {
                y_range: Some((0.0, 100.0)),
                corner_radius: Some(10.0),
                ..Default::default()
            },
        );
        let band = |id, lo, hi| ChartBand {
            id,
            color: crate::color::hex(0xee5533),
            points: vec![(0, lo, hi), (100, lo, hi)],
        };
        chart.set_bands(vec![band(42, 20.0, 50.0)], Some((25, 75)));
        chart.set_highlighted_band(Some(42));
        let device = GpuDevice::new_warp().unwrap();
        let target = device.create_render_target(100, 100).unwrap();
        let metrics = Metrics::new(100.0, 100.0, 1.0);
        let drawing = chart.drawing();
        let render = || {
            target
                .draw(|d| {
                    d.clear(windows_canvas::ColorF::TRANSPARENT);
                    drawing.paint(d, &device, metrics);
                    Ok(())
                })
                .unwrap();
            drawing.surface_timing(crate::painted::SurfaceTiming {
                painted: true,
                ..Default::default()
            });
            target.read_pixels().unwrap()
        };
        let before = render();
        let front = drawing.front.borrow().clone().unwrap();
        drawing.selection.borrow_mut().take(
            &Pointer::Pressed(windows_reactor::PointerEventInfo {
                x: 20.0,
                is_left_button_pressed: true,
                ..Default::default()
            }),
            Some(&front),
        );
        chart.set_bands(vec![band(99, 60.0, 70.0)], Some((25, 75)));
        chart.set_highlighted_band(Some(99));
        drawing.band_pointer.set(Some((50.0, 60.0)));
        assert_eq!(chart.hovered_band(), None);
        assert!(render() == before, "frozen band image changed");
        drawing.selection.borrow_mut().take(
            &Pointer::Released(windows_reactor::PointerEventInfo {
                x: 80.0,
                ..Default::default()
            }),
            None,
        );
        drawing.cache.borrow_mut().invalidate();
        assert_ne!(render(), before);
        drawing.band_pointer.set(Some((50.0, 35.0)));
        assert_eq!(chart.hovered_band(), Some(99));
        chart.set_bands(vec![], None);
        assert_eq!(chart.hovered_band(), Some(99));
        render();
        assert_eq!(chart.hovered_band(), None);
        chart.set_bands(vec![band(99, 0.0, 100.0)], None);
        render();
        drawing.band_pointer.set(Some((0.0, 0.0)));
        assert_eq!(chart.hovered_band(), None);
        drawing.band_pointer.set(Some((5.0, 5.0)));
        assert_eq!(chart.hovered_band(), Some(99));
        drawing.released();
        assert_eq!(drawing.band_pointer.get(), None);
        assert_eq!(chart.hovered_band(), None);
    }

    #[test]
    fn resize_cancels_a_pinned_drag_and_pending_pixels_do_not_commit_without_a_paint() {
        let drawing = Drawing::default();
        let options = Rc::new(LineChartOptions::default());
        let series = Rc::new(vec![series(&[(0, 10.0), (1000, 20.0)])]);
        let metrics = Metrics::new(100.0, 40.0, 1.0);
        let snapshot = Snapshot {
            frame: Frame::of(&series, None, None, None).unwrap(),
            options,
            series,
            metrics,
            bands: Rc::default(),
            highlighted: None,
            series_clips: Rc::default(),
            gradients: Rc::default(),
            gradient_axes: Rc::default(),
            stroke_gradients: Rc::default(),
            stroke_widths: Rc::default(),
        };
        *drawing.candidate.borrow_mut() = Some(snapshot.clone());
        drawing.surface_timing(crate::painted::SurfaceTiming::default());
        assert!(drawing.front.borrow().is_none());
        drawing.surface_timing(crate::painted::SurfaceTiming {
            painted: true,
            ..Default::default()
        });
        let mut selection = drawing.selection.borrow_mut();
        selection.enabled = true;
        selection.range = Some((100, 200));
        selection.take(
            &Pointer::Pressed(windows_reactor::PointerEventInfo {
                x: 30.0,
                is_left_button_pressed: true,
                ..Default::default()
            }),
            Some(&snapshot),
        );
        drop(selection);
        let device = GpuDevice::new_warp().unwrap();
        drawing
            .prepare(&device, Metrics::new(200.0, 40.0, 1.0))
            .unwrap();
        assert!(drawing.selection.borrow().pinned().is_none());
        assert_eq!(drawing.selection.borrow().range, Some((100, 200)));
        assert!(drawing.selection_cancelled.get());
        drawing.released();
        assert!(drawing.front.borrow().is_none());
    }

    fn series(points: &[(u64, f32)]) -> Series {
        Series {
            color: windows_canvas::ColorF {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 1.0,
            },
            interpolation: Interpolation::Linear,
            fill: None,
            points: points.to_vec(),
        }
    }

    fn windowed(window: u64) -> LineChartOptions {
        LineChartOptions {
            x_window: Some(window),
            ..LineChartOptions::default()
        }
    }

    fn points(chart: &Chart) -> Vec<(u64, f32)> {
        chart.drawing().series.borrow()[0].points.clone()
    }

    #[test]
    fn pausing_retains_front_geometry_and_does_not_request_surface_work() {
        let chart = Chart::new();
        chart.publish(
            vec![series(&[(0, 1.0), (1000, 2.0)])],
            LineChartOptions::default(),
        );
        let device = GpuDevice::new_warp().unwrap();
        let metrics = Metrics::new(100.0, 40.0, 1.0);
        let target = device.create_render_target(100, 40).unwrap();
        target
            .draw(|session| {
                chart.drawing().paint(session, &device, metrics);
                Ok(())
            })
            .unwrap();
        chart
            .drawing()
            .surface_timing(crate::painted::SurfaceTiming {
                painted: true,
                ..Default::default()
            });
        let front = chart
            .drawing()
            .front
            .borrow()
            .as_ref()
            .unwrap()
            .series
            .clone();
        let builds = chart.render_stats().0;
        chart.set_active(false);
        chart.set_active(false);
        assert_eq!(chart.painted_sequence(), 1);
        assert!(Rc::ptr_eq(
            &front,
            &chart.drawing().front.borrow().as_ref().unwrap().series
        ));
        assert_eq!(chart.render_stats().0, builds);
        assert!(!chart.drawing().prepare(&device, metrics).unwrap());
        chart.set_active(true);
        target
            .draw(|session| {
                chart.drawing().paint(session, &device, metrics);
                Ok(())
            })
            .unwrap();
        assert_eq!(
            chart.render_stats().0,
            builds,
            "resume reuses retained geometry"
        );
    }

    #[test]
    fn paused_live_chart_stops_frames_and_preserves_stroke_indices() {
        let chart = Chart::new();
        chart.set_smooth_live(true);
        chart.publish(
            vec![series(&[(0, 1.0), (1000, 2.0)])],
            LineChartOptions {
                x_window: Some(60_000),
                live: Some(super::super::Live {
                    per_second: 1000.0,
                    lag: 1000,
                }),
                ..Default::default()
            },
        );
        chart.set_series_stroke(1, LineStroke::Dash);
        chart.set_series_stroke(0, LineStroke::Dot);
        assert_eq!(
            chart.drawing().cache.borrow().strokes,
            [LineStroke::Dot, LineStroke::Dash]
        );
        assert!(chart.drawing().frame_pending());
        let at = Instant::now();
        assert!(chart.drawing().frame_ready(at));
        chart.set_active(true);
        chart.set_smooth_live(true);
        assert!(!chart.drawing().frame_ready(at + Duration::from_millis(1)));
        chart.set_active(false);
        assert!(!chart.drawing().moving());
        assert!(!chart.drawing().frame_pending());
        assert!(!chart.drawing().frame_ready(at + Duration::from_secs(1)));
        let device = GpuDevice::new_warp().unwrap();
        assert!(
            !chart
                .drawing()
                .prepare(&device, Metrics::new(100.0, 40.0, 1.0))
                .unwrap()
        );
        chart.set_active(true);
        assert!(chart.drawing().frame_pending());
        assert!(chart.drawing().frame_ready(at + Duration::from_secs(1)));
        assert!(!chart.drawing().frame_ready(at + Duration::from_secs(1)));
    }

    #[test]
    fn changing_live_fps_resets_only_deadline_not_data_clock() {
        let chart = Chart::new();
        chart.set_smooth_live(true);
        chart.publish(
            vec![series(&[(0, 1.0), (1000, 2.0)])],
            LineChartOptions {
                x_window: Some(60_000),
                live: Some(super::super::Live {
                    per_second: 1000.0,
                    lag: 1000,
                }),
                ..Default::default()
            },
        );
        let at = Instant::now();
        let clock = chart.drawing().clock.get();
        assert_eq!(chart.drawing().live_fps.get(), LiveFps::Fps60);
        assert!(chart.drawing().frame_ready(at));
        chart.set_live_fps(LiveFps::Fps30);
        assert!(chart.drawing().frame_ready(at));
        chart.set_live_fps(LiveFps::Fps30);
        assert!(!chart.drawing().frame_ready(at + Duration::from_millis(20)));
        assert!(chart.drawing().frame_ready(at + Duration::from_millis(34)));
        chart.set_live_fps(LiveFps::Fps60);
        assert!(chart.drawing().frame_ready(at + Duration::from_millis(34)));
        assert!(!chart.drawing().frame_ready(at + Duration::from_millis(35)));
        assert!(chart.drawing().frame_ready(at + Duration::from_millis(51)));
        assert_eq!(chart.drawing().clock.get(), clock);
        assert_eq!(points(&chart), [(0, 1.0), (1000, 2.0)]);
    }

    #[test]
    fn a_pushed_point_joins_its_series() {
        let chart = Chart::new();
        chart.publish(
            vec![series(&[(0, 0.0), (1, 1.0)])],
            LineChartOptions::default(),
        );

        chart.push(0, (2, 2.0));
        assert_eq!(points(&chart), [(0, 0.0), (1, 1.0), (2, 2.0)]);
    }

    #[test]
    fn what_scrolled_out_of_the_window_goes_but_the_point_the_line_comes_in_from() {
        let chart = Chart::new();
        let published: Vec<_> = (0..=4).map(|at| (at * 5, at as f32)).collect();
        chart.publish(vec![series(&published)], windowed(10));

        chart.push(0, (27, 5.0));
        assert_eq!(
            points(&chart),
            [(15, 3.0), (20, 4.0), (27, 5.0)],
            "the window starts at 17: 15 is where the line comes in from, 10 is gone"
        );
    }

    #[test]
    fn a_live_chart_keeps_what_its_lag_still_shows() {
        let chart = Chart::new();
        let published: Vec<_> = (0..=4).map(|at| (at * 5, at as f32)).collect();
        chart.publish(
            vec![series(&published)],
            LineChartOptions {
                live: Some(super::super::model::Live {
                    per_second: 1000.0,
                    lag: 5,
                }),
                ..windowed(10)
            },
        );

        chart.push(0, (27, 5.0));
        assert_eq!(
            points(&chart),
            [(10, 2.0), (15, 3.0), (20, 4.0), (27, 5.0)],
            "trailing the clock by 5, the window may start as early as 12"
        );
    }

    #[test]
    fn a_series_the_chart_was_not_given_is_not_made() {
        let chart = Chart::new();
        chart.publish(vec![series(&[(0, 0.0)])], LineChartOptions::default());

        chart.push(1, (1, 1.0));
        assert_eq!(chart.drawing().series.borrow().len(), 1);
        assert_eq!(points(&chart), [(0, 0.0)]);
    }

    #[test]
    fn restyled_the_chart_keeps_its_series() {
        let chart = Chart::new();
        chart.publish(vec![series(&[(0, 0.0)])], LineChartOptions::default());

        chart.restyle(windowed(10));
        assert_eq!(chart.drawing().options.borrow().x_window, Some(10));
        assert_eq!(points(&chart), [(0, 0.0)]);
    }
}
