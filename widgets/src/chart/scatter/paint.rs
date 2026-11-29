//! Turning a scatter chart into strokes, fills and labels.

use windows_canvas::{Bitmap, Brush, ColorF, DrawingSession, Ellipse, Rect, Vector2};

use windows_canvas::{ParagraphAlignment, TextAlignment, TextFormat, WordWrapping};

use super::super::paint::{Pixel, clipped, draw_backdrop, draw_border};
use super::model::{
    Area, Hit, Key, Level, Marker, ScatterData, ScatterOptions, ScatterPoint, SeriesStyle,
};
use super::plot::{LABELS_WIDE, Plot};
use crate::painted::Metrics;

const LABEL_SIZE: f32 = 11.0;
/// How tall a label's line is: it is kept inside the band or the scale it
/// names, so that labels at an edge of each do not run into one another.
const LABEL_TALL: f32 = 14.0;
const LABEL_GAP: f32 = 6.0;
const TICK_LONG: f32 = 4.0;
/// How wide a time's label may be; one at either end of the chart is kept
/// inside it rather than centred on its mark.
const TICK_LABEL_WIDE: f32 = 64.0;
const RING_WIDTH: f32 = 1.25;
const HOVER_GAP: f32 = 3.0;

/// The text formats labels are set in, made once.
pub(super) struct Labels {
    left: TextFormat,
    under: TextFormat,
}

impl Labels {
    pub fn new() -> Option<Self> {
        let made = || -> windows_canvas::Result<Self> {
            Ok(Self {
                left: TextFormat::new("Segoe UI", LABEL_SIZE)?
                    .with_alignment(TextAlignment::Leading)
                    .with_paragraph_alignment(ParagraphAlignment::Center)
                    .with_word_wrapping(WordWrapping::NoWrap),
                under: TextFormat::new("Segoe UI", LABEL_SIZE)?
                    .with_alignment(TextAlignment::Center)
                    .with_paragraph_alignment(ParagraphAlignment::Top)
                    .with_word_wrapping(WordWrapping::NoWrap),
            })
        };
        made()
            .inspect_err(|error| tracing::warn!(%error, "scatter: no text format for labels"))
            .ok()
    }
}

/// What is drawn besides the data: the rectangle being dragged and the point
/// under the pointer.
pub(super) struct Pointing<'a, K> {
    pub brush: Option<((f32, f32), (f32, f32))>,
    pub hovered: Option<&'a Hit<K>>,
}

pub(super) fn render<K: Key>(
    draw: &DrawingSession<'_>,
    metrics: Metrics,
    plot: &Plot,
    series: &dyn ScatterData<K>,
    options: &ScatterOptions,
    pointing: &Pointing<'_, K>,
    labels: Option<&Labels>,
) {
    render_with(draw, metrics, plot, options, pointing, labels, || {
        draw_points(draw, plot, series, pointing.hovered, options.ink);
    });
}

pub(super) fn render_bitmap<K: Key>(
    draw: &DrawingSession<'_>,
    metrics: Metrics,
    plot: &Plot,
    content: (&dyn ScatterData<K>, Option<&Bitmap>),
    options: &ScatterOptions,
    pointing: &Pointing<'_, K>,
    labels: Option<&Labels>,
) -> std::time::Duration {
    let (series, bitmap) = content;
    let copy = std::cell::Cell::new(std::time::Duration::ZERO);
    render_with(draw, metrics, plot, options, pointing, labels, || {
        if let Some(bitmap) = bitmap {
            let started = std::time::Instant::now();
            draw.draw_image(bitmap);
            copy.set(started.elapsed());
        }
        if let Some(hit) = pointing.hovered.filter(|hit| hit.series < series.series())
            && let Some(ink) = brush(draw, options.ink)
        {
            let radius = series.style(hit.series).size / 2.0 + HOVER_GAP;
            draw.draw_ellipse(
                &Ellipse::new(Vector2 { x: hit.x, y: hit.y }, radius, radius),
                &ink,
                RING_WIDTH,
            );
        }
    });
    copy.get()
}

fn render_with<K>(
    draw: &DrawingSession<'_>,
    metrics: Metrics,
    plot: &Plot,
    options: &ScatterOptions,
    pointing: &Pointing<'_, K>,
    labels: Option<&Labels>,
    points: impl Fn(),
) {
    let Metrics { width, height, .. } = metrics;
    if width <= 0.0 || height <= 0.0 {
        return;
    }

    let content = || {
        let pixel = Pixel::of(metrics);
        if let Some(background) = options.background {
            draw_backdrop(draw, width, height, background);
        }
        if let Some(grid) = brush(draw, options.grid) {
            draw_grid(draw, &grid, plot, options, pixel);
        }
        if let Some(area) = options.selection {
            draw_area(draw, plot, area, options.accent, pixel);
        }
        points();
        if let Some((a, b)) = pointing.brush {
            draw_area(draw, plot, plot.area(a, b), options.accent, pixel);
        }
        if let (Some(labels), Some(ink)) = (labels, brush(draw, options.ink)) {
            draw_labels(draw, &ink, labels, plot, options, height);
        }
        if let Some(border) = options.border.and_then(|border| brush(draw, border)) {
            draw_border(draw, &border, pixel, options.corner_radius);
        }
    };

    match options.corner_radius.filter(|radius| *radius > 0.0) {
        Some(radius) => clipped(draw, width, height, radius, content),
        None => content(),
    }
}

/// One marker, shared by eager and progressive rendering.
pub(super) fn point<K>(
    draw: &DrawingSession<'_>,
    plot: &Plot,
    style: SeriesStyle,
    paint: &Brush,
    point: &ScatterPoint<K>,
) -> Option<Vector2> {
    let half = style.size / 2.0;
    let x = plot.x(point.at);
    if x < plot.left - half || x > plot.right + half {
        return None;
    }
    let y = plot.y(point.value);
    let center = Vector2 { x, y };
    match style.marker {
        Marker::Dot => draw.fill_ellipse(&Ellipse::new(center, half, half), paint),
        Marker::Ring => draw.draw_ellipse(
            &Ellipse::new(center, half - RING_WIDTH / 2.0, half - RING_WIDTH / 2.0),
            paint,
            RING_WIDTH,
        ),
        Marker::Tick => draw.draw_line(
            Vector2 { x, y: y - half },
            Vector2 { x, y: y + half },
            paint,
            RING_WIDTH,
        ),
    }
    Some(center)
}

fn brush(draw: &DrawingSession<'_>, color: ColorF) -> Option<Brush> {
    draw.create_solid_brush(color)
        .inspect_err(|error| tracing::warn!(%error, "scatter: no brush"))
        .ok()
}

fn draw_grid(
    draw: &DrawingSession<'_>,
    grid: &Brush,
    plot: &Plot,
    options: &ScatterOptions,
    pixel: Pixel,
) {
    let across = |y: f32| {
        let y = pixel.snap(y, pixel.height);
        draw.draw_line(
            Vector2 { x: plot.left, y },
            Vector2 { x: plot.right, y },
            grid,
            pixel.hair(),
        );
    };

    for &(value, _) in &options.y_lines {
        across(plot.y(Level::Value(value)));
    }
    for band in 0..plot.above {
        across(plot.scale_top - band as f32 * plot.band_height);
    }
    for band in 0..plot.below {
        across(plot.scale_bottom + band as f32 * plot.band_height);
    }
    for &(at, _) in &options.x_ticks {
        let x = plot.x(at);
        if x < plot.left || x > plot.right {
            continue;
        }
        let x = pixel.snap(x, pixel.width);
        draw.draw_line(
            Vector2 { x, y: plot.bottom },
            Vector2 {
                x,
                y: plot.bottom + TICK_LONG,
            },
            grid,
            pixel.hair(),
        );
    }
}

fn draw_area(draw: &DrawingSession<'_>, plot: &Plot, area: Area, accent: ColorF, pixel: Pixel) {
    let left = plot.x(area.x.0).clamp(plot.left, plot.right);
    let right = plot.x(area.x.1).clamp(plot.left, plot.right);
    let top = plot.edge(area.y.1, true);
    let bottom = plot.edge(area.y.0, false);
    if right <= left || bottom <= top {
        return;
    }

    let rect = Rect::new(left, top, right, bottom);
    if let Some(fill) = brush(draw, ColorF { a: 0.16, ..accent }) {
        draw.fill_rect(&rect, &fill);
    }
    if let Some(edge) = brush(draw, ColorF { a: 0.7, ..accent }) {
        draw.draw_rect(&rect, &edge, pixel.hair());
    }
}

fn draw_points<K: Key>(
    draw: &DrawingSession<'_>,
    plot: &Plot,
    series: &dyn ScatterData<K>,
    hovered: Option<&Hit<K>>,
    ink: ColorF,
) {
    let mut ring = None;
    for index in 0..series.series() {
        let style = series.style(index);
        let Some(paint) = brush(draw, style.color) else {
            continue;
        };
        let half = style.size / 2.0;
        let (from, to) = plot.times_within(
            (plot.left + plot.right) / 2.0,
            (plot.right - plot.left) / 2.0 + half,
        );
        series.points_between(index, from, to, &mut |point| {
            let Some(center) = self::point(draw, plot, style, &paint, point) else {
                return;
            };
            if hovered.is_some_and(|hit| hit.series == index && hit.key == point.key) {
                ring = Some((center, half + HOVER_GAP));
            }
        });
    }

    if let (Some((center, radius)), Some(ink)) = (ring, brush(draw, ink)) {
        draw.draw_ellipse(&Ellipse::new(center, radius, radius), &ink, RING_WIDTH);
    }
}

fn draw_labels(
    draw: &DrawingSession<'_>,
    ink: &Brush,
    labels: &Labels,
    plot: &Plot,
    options: &ScatterOptions,
    height: f32,
) {
    let half = LABEL_TALL / 2.0;
    let left = |text: &str, middle: f32| {
        let rect = Rect::new(0.0, middle - half, LABELS_WIDE - LABEL_GAP, middle + half);
        draw.draw_text(text, &labels.left, &rect, ink);
    };
    let within =
        |y: f32, (top, bottom): (f32, f32)| y.clamp(top + half, (bottom - half).max(top + half));

    for (value, text) in &options.y_lines {
        let y = plot.y(Level::Value(*value));
        left(text, plot.line_label(y, LABEL_TALL, options));
    }
    for (band, name) in options.above.iter().enumerate() {
        let level = Level::Above(band);
        left(
            name,
            within(
                plot.y(level),
                (plot.edge(level, true), plot.edge(level, false)),
            ),
        );
    }
    for (band, name) in options.below.iter().enumerate() {
        let level = Level::Below(band);
        left(
            name,
            within(
                plot.y(level),
                (plot.edge(level, true), plot.edge(level, false)),
            ),
        );
    }

    for (at, text) in &options.x_ticks {
        let x = plot.x(*at);
        if x < plot.left || x > plot.right {
            continue;
        }
        let middle = tick_label_middle(x, plot.right);
        let rect = Rect::new(
            middle - TICK_LABEL_WIDE / 2.0,
            plot.bottom + TICK_LONG,
            middle + TICK_LABEL_WIDE / 2.0,
            height,
        );
        draw.draw_text(text, &labels.under, &rect, ink);
    }
}

/// Where the label of a tick at `x` is centred, kept inside `0..right`.
fn tick_label_middle(x: f32, right: f32) -> f32 {
    if right < TICK_LABEL_WIDE {
        return right.max(0.0) / 2.0;
    }
    x.clamp(TICK_LABEL_WIDE / 2.0, right - TICK_LABEL_WIDE / 2.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tick_label_stays_inside_the_chart_and_one_narrower_than_a_label_centres_it() {
        let placed = |x: f32, right: f32| {
            std::panic::catch_unwind(|| tick_label_middle(x, right)).map_err(|_| "panicked")
        };

        assert_eq!(
            [
                placed(10.0, 500.0),
                placed(200.0, 500.0),
                placed(490.0, 500.0),
                placed(10.0, 50.0),
            ],
            [Ok(32.0), Ok(200.0), Ok(468.0), Ok(25.0)]
        );
    }
}
