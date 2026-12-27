//! What a chart is made of, before anything is drawn: the data, the knobs, and
//! the readout handed back on hover.

use windows_canvas::ColorF;
use windows_reactor::ColorScheme;

use crate::color::hex_alpha;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interpolation {
    Linear,
    Step,
    Smooth,
    /// Cubic interpolation with continuous tangents and no overshoot between
    /// finite samples with strictly increasing times. Duplicate/reversed times
    /// fall back to straight segments. Unlike `Smooth`, preserves local extrema.
    Monotone,
}

/// Stroke pattern for a line, independent of its interpolation and fill.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LineStroke {
    #[default]
    Solid,
    Dash,
    Dot,
}

/// Surface draw limit for opt-in smooth live scrolling; never forces a display
/// running below this rate to produce extra Rendering events.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LiveFps {
    Fps30,
    #[default]
    Fps60,
}

impl LiveFps {
    pub(super) fn hz(self) -> u128 {
        match self {
            Self::Fps30 => 30,
            Self::Fps60 => 60,
        }
    }
}

#[derive(Clone, PartialEq)]
pub struct Series {
    pub color: ColorF,
    pub interpolation: Interpolation,
    pub fill: Option<ColorF>,
    pub points: Vec<(u64, f32)>,
}

/// What the chart reports under the pointer.
#[derive(Clone, Debug, PartialEq)]
pub struct HoverInfo {
    pub x: u64,
    pub values: Vec<f32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LineChartOptions {
    /// Solid background color; `None` for a fully transparent background.
    pub background: Option<ColorF>,
    /// Border color; `None` for no border. Use `theme_border_color()` to match
    /// the current dark/light scheme.
    pub border: Option<ColorF>,
    /// Lines behind the data; `None` for none.
    pub grid: Option<ChartGrid>,
    /// Fixed Y range; `None` means auto-fit to the data in view.
    pub y_range: Option<(f32, f32)>,
    /// How much time the chart spans, ending at the newest sample; `None`
    /// spans all the data. With it, a history still filling up sits at the
    /// right edge instead of stretching across, and lines at every second stay
    /// a second apart.
    pub x_window: Option<u64>,
    /// Rounds the chart's corners to this radius in DIPs, and clips all it
    /// draws to them: a WinUI border does not clip its child to its own
    /// corners, so a chart in a rounded tile has to round itself.
    pub corner_radius: Option<f32>,
    /// Keeps the chart moving between publishes, with its right edge on the
    /// clock rather than on the newest sample. Needs `x_window`.
    pub live: Option<Live>,
}

/// A chart of data that arrives as it happens.
///
/// Between publishes the chart moves on by itself, one device pixel at a
/// time: it redraws when the picture has moved a whole pixel and not
/// otherwise, so a minute across a few hundred pixels costs a few redraws a
/// second, and a chart that is not on screen none.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Live {
    /// How many units of `t` pass in a second: 1000 when `t` counts
    /// milliseconds.
    pub per_second: f64,
    /// How far the right edge trails the clock, in units of `t`. About the
    /// time between two samples, so that each new one comes in from past the
    /// edge instead of appearing at it.
    pub lag: u64,
}

impl Default for LineChartOptions {
    fn default() -> Self {
        Self {
            background: Some(super::paint::BACKGROUND_TOP),
            border: Some(theme_border_color(ColorScheme::Dark)),
            grid: None,
            y_range: None,
            x_window: None,
            corner_radius: None,
            live: None,
        }
    }
}

/// Lines at places in the data, so they say something: a second, a limit.
/// Each is one device pixel wide and sits on whole pixels, so it stays sharp
/// at any scale.
#[derive(Clone, Debug, PartialEq)]
pub struct ChartGrid {
    /// A vertical line at every multiple of this on the time axis. They move
    /// with the data as it scrolls.
    pub every_t: Option<u64>,
    /// A horizontal line at each of these values, when it is in range.
    pub at_v: Vec<f32>,
    pub color: ColorF,
}

/// The border that reads as a hairline against `scheme`.
///
/// Handed the scheme rather than asking for it: the reactor used to answer
/// `current_color_scheme()` process-wide, and now tells each component through
/// `ViewContext::on_color_scheme`. A page that follows the system theme keeps
/// the last one it was told and passes it here; one that does not gets the
/// default above, which assumes the chart's own dark backdrop.
pub fn theme_border_color(scheme: ColorScheme) -> ColorF {
    match scheme {
        ColorScheme::Dark => hex_alpha(0xffffff, 36),
        ColorScheme::Light => hex_alpha(0x000000, 36),
    }
}

pub(super) fn points_equal(a: &[(u64, f32)], b: &[(u64, f32)]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(x, y)| x.0 == y.0 && x.1.to_bits() == y.1.to_bits())
}

pub(super) fn series_equal(a: &[Series], b: &[Series]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| {
            x.color == y.color
                && x.interpolation == y.interpolation
                && x.fill == y.fill
                && points_equal(&x.points, &y.points)
        })
}

/// The time of the newest sample of any series.
pub(super) fn newest(series: &[Series]) -> Option<u64> {
    series
        .iter()
        .filter_map(|s| s.points.last())
        .map(|&(t, _)| t)
        .max()
}

/// A normalized inclusive range on the chart's time axis.
pub type XSelection = (u64, u64);

/// Pointer-driven period selection. Programmatic selection changes are silent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum XSelectionEvent {
    Began(XSelection),
    Changed(XSelection),
    Ended(XSelection),
    Cancelled,
    Cleared,
}

/// An explicit area between lower and upper bounds. IDs are application-owned;
/// stacking, membership, Others and unattributed residuals are computed upstream.
#[derive(Clone, PartialEq)]
pub struct ChartBand {
    pub id: u64,
    pub color: ColorF,
    /// (time, lower, upper), strictly increasing times; adjacent valid samples
    /// use the configured band interpolation (Linear by default).
    /// Invalid samples/intervals create gaps.
    pub points: Vec<(u64, f32, f32)>,
}

/// Interpolation of explicit area boundaries. Monotone shares the line chart's
/// limited cubic tangents; Linear retains the original band behavior.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BandInterpolation {
    #[default]
    Linear,
    Monotone,
}

/// Two normalized plot endpoints for a series fill gradient.
pub type GradientAxis = [(f32, f32); 2];

/// Independent normalized axis and RGBA stops for a series stroke.
pub type StrokeGradient = (GradientAxis, Vec<windows_canvas::GradientStop>);
