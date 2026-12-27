use std::collections::VecDeque;
use std::fs::OpenOptions;
use std::io::Write;
use std::time::{Duration, Instant};

use windows_canvas::{ColorF, GpuDevice, RenderTarget};

use super::super::model::{BandInterpolation, ChartBand, Interpolation, Live};
use super::*;
use crate::color::{hex, hex_alpha};
use crate::painted::Metrics;

const WINDOW: u64 = 60_000;
const CAPACITY: usize = 600;
const CADENCE: u64 = 100;

struct Timings {
    update_us: Vec<f64>,
    draw_us: Vec<f64>,
    total_us: Vec<f64>,
}

impl Timings {
    fn new() -> Self {
        Self {
            update_us: Vec::new(),
            draw_us: Vec::new(),
            total_us: Vec::new(),
        }
    }

    fn push(&mut self, update: Duration, draw: Duration, total: Duration) {
        self.update_us.push(update.as_secs_f64() * 1e6);
        self.draw_us.push(draw.as_secs_f64() * 1e6);
        self.total_us.push(total.as_secs_f64() * 1e6);
    }
}

struct Counters {
    builds: u64,
    paths: u64,
    band_paths: u64,
}

fn counters(chart: &Chart) -> Counters {
    let drawing = chart.drawing();
    let cache = drawing.cache.borrow();
    Counters {
        builds: cache.builds,
        paths: cache.path_builds,
        band_paths: cache.band_cache.path_builds,
    }
}

fn percentiles(values: &[f64]) -> (f64, f64, f64) {
    if values.is_empty() {
        return (0.0, 0.0, 0.0);
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let mean = sorted.iter().sum::<f64>() / sorted.len() as f64;
    let median = if sorted.len() % 2 == 1 {
        sorted[sorted.len() / 2]
    } else {
        (sorted[sorted.len() / 2 - 1] + sorted[sorted.len() / 2]) / 2.0
    };
    let p99 = sorted[(sorted.len() * 99 / 100).min(sorted.len() - 1)];
    (mean, median, p99)
}

fn emit_timings(out: &mut Vec<String>, row: &str, t: &Timings) {
    for (phase, values) in [
        ("update", &t.update_us),
        ("draw", &t.draw_us),
        ("total", &t.total_us),
    ] {
        let (mean, median, p99) = percentiles(values);
        out.push(format!(
            "{row},{phase},{},{mean:.3},{median:.3},{p99:.3}",
            values.len()
        ));
    }
}

fn emit_counters(out: &mut Vec<String>, row: &str, before: &Counters, after: &Counters) {
    out.push(format!(
        "{row},counters,0,{},{},{}",
        after.builds - before.builds,
        after.paths - before.paths,
        after.band_paths - before.band_paths
    ));
}

fn options() -> LineChartOptions {
    LineChartOptions {
        background: None,
        border: None,
        grid: None,
        x_window: Some(WINDOW),
        live: Some(Live {
            per_second: 1000.0,
            lag: CADENCE,
        }),
        y_range: Some((0.0, 100.0)),
        corner_radius: Some(4.0),
    }
}

fn sample_at(index: u64, scale: f32, phase: f32) -> (u64, f32) {
    let t = 10_000_000 + index * CADENCE;
    let wave = ((index as f32 * 0.13 + phase).sin() * 20.0
        + (index as f32 * 0.031 + phase).cos() * 12.0
        + 45.0)
        * scale;
    (t, wave.clamp(0.0, 100.0))
}

fn initial_history(scale: f32, phase: f32) -> VecDeque<(u64, f32)> {
    (0..CAPACITY as u64)
        .map(|i| sample_at(i, scale, phase))
        .collect()
}

fn push_history(history: &mut VecDeque<(u64, f32)>, point: (u64, f32)) {
    if history.len() == CAPACITY {
        history.pop_front();
    }
    history.push_back(point);
}

fn build_series(total: &VecDeque<(u64, f32)>, kernel: &VecDeque<(u64, f32)>) -> Vec<Series> {
    vec![
        Series {
            color: hex_alpha(0x60a5fa, 255),
            interpolation: Interpolation::Monotone,
            fill: Some(hex_alpha(0x60a5fa, 40)),
            points: total.iter().copied().collect(),
        },
        Series {
            color: hex_alpha(0x60a5fa, 255),
            interpolation: Interpolation::Monotone,
            fill: None,
            points: kernel.iter().copied().collect(),
        },
    ]
}

fn uniproc_publish(chart: &Chart, total: &VecDeque<(u64, f32)>, kernel: &VecDeque<(u64, f32)>) {
    chart.set_smooth_live(true);
    chart.set_live_fps(LiveFps::Fps30);
    chart.set_series_stroke(1, LineStroke::Solid);
    chart.publish(build_series(total, kernel), options());
}

pub(super) fn draw_frame(
    chart: &Chart,
    device: &GpuDevice,
    target: &RenderTarget,
    metrics: Metrics,
    end: f64,
) -> Duration {
    let drawing = chart.drawing();
    let series = drawing.series.borrow().clone();
    let options = drawing.options.borrow().clone();
    let started = Instant::now();
    target
        .draw(|session| {
            session.clear(ColorF::TRANSPARENT);
            let mut cache = drawing.cache.borrow_mut();
            cache.x_range = None;
            cache.bands = drawing.bands.borrow().clone();
            cache.highlighted = drawing.highlighted.get();
            cache.series_clips = drawing.series_clips.borrow().clone();
            cache.gradients = drawing.gradients.borrow().clone();
            cache.gradient_axes = drawing.gradient_axes.borrow().clone();
            cache.stroke_gradients = drawing.stroke_gradients.borrow().clone();
            cache.stroke_widths = drawing.stroke_widths.borrow().clone();
            paint::render(
                session,
                device,
                metrics,
                &series,
                &options,
                Some(end),
                &mut cache,
            );
            Ok(())
        })
        .unwrap();
    started.elapsed()
}

fn composition_bands(base_t: u64) -> Vec<ChartBand> {
    (0..6)
        .map(|layer| {
            let mut points = Vec::with_capacity(180);
            for i in 0..150u64 {
                if i % 37 == 36 {
                    points.push((base_t - WINDOW / 2 + i * 500, f32::NAN, f32::NAN));
                    continue;
                }
                let upper =
                    15.0 * (layer + 1) as f32 + (i as f32 * 0.09 + layer as f32).sin() * 4.0;
                points.push((base_t - WINDOW / 2 + i * 500, upper - 8.0, upper));
            }
            ChartBand {
                id: 100 + layer as u64,
                color: hex_alpha(0x3388cc + layer as u32 * 0x111100, 120),
                points,
            }
        })
        .collect()
}

fn run_device(adapter: &str, device: &GpuDevice, out: &mut Vec<String>) {
    for (width, height) in [(800u32, 180u32), (220u32, 52u32)] {
        let metrics = Metrics::new(width as f64, height as f64, 1.0);
        let target = device.create_render_target(width, height).unwrap();

        {
            let chart = Chart::new();
            uniproc_publish(
                &chart,
                &initial_history(1.0, 0.0),
                &initial_history(0.5, 1.0),
            );
            let base_end = 10_000_000.0 + CAPACITY as f64 * CADENCE as f64 - CADENCE as f64;
            for i in 0..20 {
                draw_frame(
                    &chart,
                    device,
                    &target,
                    metrics,
                    base_end + i as f64 * 16.6667,
                );
            }
            let before = counters(&chart);
            let mut times = Vec::with_capacity(300);
            for i in 0..300 {
                times.push(draw_frame(
                    &chart,
                    device,
                    &target,
                    metrics,
                    base_end + 333.33 + i as f64 * 16.6667,
                ));
            }
            let after = counters(&chart);
            let mut timing = Timings::new();
            for draw in times {
                timing.draw_us.push(draw.as_secs_f64() * 1e6);
                timing.total_us.push(draw.as_secs_f64() * 1e6);
            }
            let tag = format!("{adapter},{width}x{height},scroll_only");
            emit_timings(out, &tag, &timing);
            emit_counters(out, &tag, &before, &after);
        }

        {
            let chart = Chart::new();
            let mut total = initial_history(1.0, 0.0);
            let mut kernel = initial_history(0.5, 1.0);
            uniproc_publish(&chart, &total, &kernel);
            let base_end = 10_000_000.0 + CAPACITY as f64 * CADENCE as f64 - CADENCE as f64;
            for i in 0..20 {
                draw_frame(
                    &chart,
                    device,
                    &target,
                    metrics,
                    base_end + i as f64 * 16.6667,
                );
            }
            let before = counters(&chart);
            let mut all = Timings::new();
            let mut scroll = Timings::new();
            let mut sample = Timings::new();
            let mut next_t = total.back().unwrap().0;
            let mut end = base_end;
            for frame in 0..300 {
                let is_sample = frame % 3 == 2;
                if is_sample {
                    next_t += CADENCE;
                    push_history(&mut total, sample_at(next_t / CADENCE - 100_000, 1.0, 0.0));
                    push_history(&mut kernel, sample_at(next_t / CADENCE - 100_000, 0.5, 1.0));
                }
                end += 33.3333;
                let start = Instant::now();
                uniproc_publish(&chart, &total, &kernel);
                let updated = Instant::now();
                draw_frame(&chart, device, &target, metrics, end);
                let drawn = Instant::now();
                all.push(updated - start, drawn - updated, drawn - start);
                let target_times = if is_sample { &mut sample } else { &mut scroll };
                target_times.push(updated - start, drawn - updated, drawn - start);
            }
            let after = counters(&chart);
            for (name, timing) in [("all", &all), ("scroll", &scroll), ("sample", &sample)] {
                let tag = format!("{adapter},{width}x{height},uniproc_30fps_{name}");
                emit_timings(out, &tag, timing);
                emit_counters(out, &tag, &before, &after);
            }
        }

        {
            let chart = Chart::new();
            chart.publish(
                build_series(&initial_history(1.0, 0.0), &initial_history(0.5, 1.0)),
                options(),
            );
            let base_end = 10_000_000.0 + CAPACITY as f64 * CADENCE as f64 - CADENCE as f64;
            for i in 0..20 {
                draw_frame(
                    &chart,
                    device,
                    &target,
                    metrics,
                    base_end + i as f64 * 16.6667,
                );
            }
            let before = counters(&chart);
            let mut times = Timings::new();
            for i in 0..150u64 {
                let next = sample_at(CAPACITY as u64 + i, 1.0, 0.0);
                let next_kernel = (next.0, next.1 * 0.5);
                let start = Instant::now();
                chart.push(0, next);
                chart.push(1, next_kernel);
                let updated = Instant::now();
                draw_frame(&chart, device, &target, metrics, next.0 as f64);
                let drawn = Instant::now();
                times.push(updated - start, drawn - updated, drawn - start);
            }
            let after = counters(&chart);
            let tag = format!("{adapter},{width}x{height},push_sample");
            emit_timings(out, &tag, &times);
            emit_counters(out, &tag, &before, &after);
        }

        {
            let chart = Chart::new();
            let step_ms = 1000u64;
            let base_t = 1_000_000u64;
            let mut history: VecDeque<(u64, f32)> = (0..CAPACITY as u64)
                .map(|i| {
                    (
                        base_t + i * step_ms,
                        (45.0 + (i as f32 * 0.11).sin() * 22.0 + (i as f32 * 0.37).cos() * 9.0)
                            .clamp(0.0, 100.0),
                    )
                })
                .collect();
            let opts_1s = || LineChartOptions {
                live: Some(Live {
                    per_second: 1000.0,
                    lag: step_ms,
                }),
                ..options()
            };
            let publish_1s = |chart: &Chart, h: &VecDeque<(u64, f32)>| {
                chart.set_smooth_live(true);
                chart.set_live_fps(LiveFps::Fps30);
                chart.set_series_stroke(1, LineStroke::Solid);
                let mut series = build_series(h, h);
                series[1].points = h.iter().map(|&(t, v)| (t, v * 0.5)).collect();
                chart.publish(series, opts_1s());
            };
            publish_1s(&chart, &history);
            let mut end = history.back().unwrap().0 as f64;
            for _ in 0..20 {
                draw_frame(&chart, device, &target, metrics, end);
            }
            let before = counters(&chart);
            let mut sample = Timings::new();
            let mut scroll = Timings::new();
            for i in 0..90u64 {
                let t = history.back().unwrap().0 + step_ms;
                let v = (45.0
                    + ((600 + i) as f32 * 0.11).sin() * 22.0
                    + ((600 + i) as f32 * 0.37).cos() * 9.0)
                    .clamp(0.0, 100.0);
                push_history(&mut history, (t, v));
                let start = Instant::now();
                publish_1s(&chart, &history);
                let updated = Instant::now();
                end += 333.33;
                draw_frame(&chart, device, &target, metrics, end);
                let drawn = Instant::now();
                sample.push(updated - start, drawn - updated, drawn - start);
                for _ in 0..2 {
                    end += 333.33;
                    let s0 = Instant::now();
                    draw_frame(&chart, device, &target, metrics, end);
                    let s1 = Instant::now();
                    scroll.push(Duration::ZERO, s1 - s0, s1 - s0);
                }
            }
            let after = counters(&chart);
            for (name, timing) in [("sample", &sample), ("scroll", &scroll)] {
                let tag = format!("{adapter},{width}x{height},uniproc_1s_{name}");
                emit_timings(out, &tag, timing);
                emit_counters(out, &tag, &before, &after);
            }
        }

        {
            let chart = Chart::new();
            chart.set_band_interpolation(BandInterpolation::Monotone);
            let mut total = initial_history(1.0, 0.0);
            let base_end = 10_000_000.0 + CAPACITY as f64 * CADENCE as f64 - CADENCE as f64;
            let bands_template = composition_bands(base_end as u64);
            for i in 0..10u64 {
                let bands = bands_template.clone();
                chart.set_bands(bands, None);
                uniproc_publish(&chart, &total, &total);
                draw_frame(
                    &chart,
                    device,
                    &target,
                    metrics,
                    base_end + i as f64 * 100.0,
                );
            }
            let before = counters(&chart);
            let mut times = Timings::new();
            for i in 0..120u64 {
                let next = sample_at(CAPACITY as u64 + i, 1.0, 0.0);
                push_history(&mut total, next);
                let start = Instant::now();
                let bands = bands_template.clone();
                chart.set_bands(bands, None);
                chart.set_highlighted_band(Some(102));
                chart.set_series_stroke(0, LineStroke::Solid);
                chart.publish(
                    vec![Series {
                        color: hex(0x77aaee),
                        interpolation: Interpolation::Monotone,
                        fill: Some(hex_alpha(0x77aaee, 50)),
                        points: total.iter().copied().collect(),
                    }],
                    options(),
                );
                let updated = Instant::now();
                draw_frame(&chart, device, &target, metrics, next.0 as f64);
                let drawn = Instant::now();
                times.push(updated - start, drawn - updated, drawn - start);
            }
            let after = counters(&chart);
            let tag = format!("{adapter},{width}x{height},composition_bands");
            emit_timings(out, &tag, &times);
            emit_counters(out, &tag, &before, &after);
        }
    }
}

#[test]
#[ignore = "manual offscreen incremental benchmark"]
fn line_chart_incremental_benchmark() {
    let mut out = vec!["adapter,size,scenario,phase,n,mean_us,median_us,p99_us".to_string()];
    match GpuDevice::new() {
        Ok(device) => run_device("hardware", &device, &mut out),
        Err(error) => out.push(format!("hardware,skip,error,{error:?},0,0,0")),
    }
    let warp = GpuDevice::new_warp().unwrap();
    run_device("warp", &warp, &mut out);

    for line in &out {
        println!("{line}");
    }
    if let Ok(path) = std::env::var("UNIPROC_CHART_BENCH_OUT") {
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        for line in &out {
            writeln!(file, "{line}").unwrap();
        }
    }
}
