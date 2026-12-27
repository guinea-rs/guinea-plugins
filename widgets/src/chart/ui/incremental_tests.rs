use super::perf_bench::draw_frame;
use super::*;
use crate::chart::d2d::ID2D1Geometry;
use crate::chart::model::{BandInterpolation, ChartGrid, GradientAxis, Interpolation, Live};
use crate::color::{hex, hex_alpha};
use crate::painted::Metrics;
use windows_canvas::{ColorF, GpuDevice, GradientStop, Path, RenderTarget};

fn chart_color(a: u8, b: u8) -> ColorF {
    hex_alpha(0x2d7ff0 | (u32::from(a) << 8) | u32::from(b), 255)
}

fn path_key(path: &Path) -> usize {
    let geometry: ID2D1Geometry = path.to_interface().unwrap();
    windows_core::Interface::as_raw(&geometry) as usize
}

fn brush_key(brush: &windows_canvas::Brush) -> usize {
    windows_core::Interface::as_raw(windows_canvas::Paint::as_raw_brush(brush)) as usize
}

fn mean_channel_diff(a: &[u8], b: &[u8]) -> f64 {
    assert_eq!(a.len(), b.len());
    a.iter()
        .zip(b)
        .map(|(x, y)| u64::from(x.abs_diff(*y)))
        .sum::<u64>() as f64
        / a.len() as f64
}

fn draw_fresh(
    drawing: &Drawing,
    device: &GpuDevice,
    target: &RenderTarget,
    metrics: Metrics,
    series: &[Series],
    options: &LineChartOptions,
    end: f64,
) -> Vec<u8> {
    target
        .draw(|session| {
            session.clear(ColorF::TRANSPARENT);
            let mut cache = paint::Cache::default();
            cache.bands = drawing.bands.borrow().clone();
            cache.highlighted = drawing.highlighted.get();
            cache.series_clips = drawing.series_clips.borrow().clone();
            cache.gradients = drawing.gradients.borrow().clone();
            cache.gradient_axes = drawing.gradient_axes.borrow().clone();
            cache.stroke_gradients = drawing.stroke_gradients.borrow().clone();
            cache.stroke_widths = drawing.stroke_widths.borrow().clone();
            cache.strokes = drawing.cache.borrow().strokes.clone();
            paint::render(
                session,
                device,
                metrics,
                series,
                options,
                Some(end),
                &mut cache,
            );
            Ok(())
        })
        .unwrap();
    target.read_pixels().unwrap()
}

fn incremental_pixels(
    chart: &Chart,
    device: &GpuDevice,
    target: &RenderTarget,
    metrics: Metrics,
    end: f64,
) -> Vec<u8> {
    draw_frame(chart, device, target, metrics, end);
    target.read_pixels().unwrap()
}

fn value_at(i: u64, series: u32) -> f32 {
    let x = i as f32 * 0.37 + series as f32 * 1.9;
    let v = (x.sin() * 28.0
        + (i as f32 * 0.071).cos() * 19.0
        + if i.is_multiple_of(17) { 24.0 } else { 0.0 })
        + 45.0;
    if (i + 1).is_multiple_of(61) {
        f32::NAN
    } else {
        v.clamp(0.0, 100.0)
    }
}

fn base_options() -> LineChartOptions {
    LineChartOptions {
        background: Some(hex(0x14161d)),
        border: Some(hex(0x303440)),
        grid: Some(ChartGrid {
            every_t: Some(5_000),
            at_v: vec![0.0, 25.0, 50.0, 75.0, 100.0],
            color: hex_alpha(0x8899aa, 50),
        }),
        x_window: Some(20_000),
        live: Some(Live {
            per_second: 1000.0,
            lag: 250,
        }),
        y_range: Some((0.0, 100.0)),
        corner_radius: Some(5.0),
    }
}

fn make_series(points0: &[(u64, f32)], points1: &[(u64, f32)]) -> Vec<Series> {
    vec![
        Series {
            color: hex(0x60a5fa),
            interpolation: Interpolation::Monotone,
            fill: Some(hex_alpha(0x60a5fa, 60)),
            points: points0.to_vec(),
        },
        Series {
            color: hex(0xf59e0b),
            interpolation: Interpolation::Linear,
            fill: None,
            points: points1.to_vec(),
        },
    ]
}

#[test]
fn incremental_pop_push_and_reset_match_fresh_render_for_all_interpolations() {
    let device = GpuDevice::new_warp().unwrap();
    let target = device.create_render_target(360, 120).unwrap();
    let metrics = Metrics::new(360.0, 120.0, 1.0);

    for interpolation in [
        Interpolation::Linear,
        Interpolation::Step,
        Interpolation::Smooth,
        Interpolation::Monotone,
    ] {
        let chart = Chart::new();
        chart.set_series_stroke(1, LineStroke::Dash);
        let mut series = make_series(&[], &[]);
        let mut points0 = Vec::new();
        let mut points1 = Vec::new();
        let mut next_index = 0u64;
        for _ in 0..140 {
            let t = 1_000_000 + next_index * 250;
            points0.push((t, value_at(next_index, 0)));
            points1.push((t, value_at(next_index, 1)));
            next_index += 1;
        }
        let mut options = base_options();
        series[0].interpolation = interpolation;
        series[1].interpolation = interpolation;
        chart.publish(series, options.clone());
        let drawing = chart.drawing();
        let mut end = 1_000_000.0 + 139.0 * 250.0;
        draw_frame(&chart, &device, &target, metrics, end);

        let mut worst_mean = 0.0f64;
        for step in 0..36 {
            for _ in 0..2 {
                end += 113.75;
                let builds_before = chart.render_stats().0;
                let incremental = incremental_pixels(&chart, &device, &target, metrics, end);
                let builds_after_scroll = chart.render_stats().0;
                assert_eq!(
                    builds_before, builds_after_scroll,
                    "pure live scroll must not rebuild geometry ({interpolation:?})"
                );
                let current = drawing.series.borrow().clone();
                let opts = drawing.options.borrow().clone();
                let fresh = draw_fresh(drawing, &device, &target, metrics, &current, &opts, end);
                let mean = mean_channel_diff(&incremental, &fresh);
                worst_mean = worst_mean.max(mean);
                assert!(
                    mean < 2.0,
                    "scroll frame {step} {interpolation:?} mean diff {mean}"
                );
            }

            match step % 6 {
                0 | 3 => {
                    let drop0 = (step % 3 + 1) as usize;
                    let drop1 = ((step + 1) % 3 + 1) as usize;
                    if points0.len() > drop0 + 20 {
                        points0.drain(..drop0);
                    }
                    if points1.len() > drop1 + 20 {
                        points1.drain(..drop1);
                    }
                    let extra = (step % 2) + 1;
                    for k in 0..extra {
                        points0.push((
                            1_000_000 + next_index * 250,
                            value_at(next_index, 0) + k as f32,
                        ));
                        points1.push((1_000_000 + next_index * 250, value_at(next_index, 1)));
                        next_index += 1;
                    }
                    let mut next = make_series(&points0, &points1);
                    next[0].interpolation = interpolation;
                    next[1].interpolation = interpolation;
                    options.y_range = Some((0.0, 100.0));
                    chart.publish(next, options.clone());
                }
                1 => {
                    let t0 = 1_000_000 + next_index * 250;
                    let p0 = (t0, value_at(next_index, 0));
                    let p1 = (t0, value_at(next_index, 1));
                    next_index += 1;
                    chart.push(0, p0);
                    chart.push(1, p1);
                    points0 = drawing.series.borrow()[0].points.clone();
                    points1 = drawing.series.borrow()[1].points.clone();
                }
                2 => {
                    if points0.len() > 40 {
                        let half0 = points0.len() / 2;
                        let third0 = points0.len() / 3;
                        let half1 = points1.len() / 2;
                        points0[half0].1 = 92.0;
                        points0[third0].1 = 4.0;
                        points1[half1].1 = 85.0;
                    }
                    let mut next = make_series(&points0, &points1);
                    next[0].interpolation = interpolation;
                    next[1].interpolation = interpolation;
                    chart.publish(next, options.clone());
                }
                4 => {
                    let mut next = make_series(&points0, &points1);
                    next[0].interpolation = interpolation;
                    next[1].interpolation = interpolation;
                    next[0].color = chart_color(30, 140);
                    next[0].fill = Some(hex_alpha(0x22cc66, 70));
                    next[1].color = hex(0xee44cc);
                    chart.publish(next, options.clone());
                }
                _ => {
                    chart.publish(
                        vec![
                            Series {
                                points: Vec::new(),
                                ..make_series(&[], &[])[0].clone()
                            },
                            Series {
                                points: Vec::new(),
                                ..make_series(&[], &[])[1].clone()
                            },
                        ],
                        options.clone(),
                    );
                    draw_frame(&chart, &device, &target, metrics, end + 40.0);
                    points0.clear();
                    points1.clear();
                    next_index += 5_000;
                    for k in 0..90u64 {
                        let t = 1_000_000 + next_index * 250 + k * 250;
                        points0.push((t, value_at(next_index + k, 0)));
                        points1.push((t, value_at(next_index + k, 1)));
                    }
                    next_index += 90;
                    let mut next = make_series(&points0, &points1);
                    next[0].interpolation = interpolation;
                    next[1].interpolation = interpolation;
                    chart.publish(next, options.clone());
                }
            }

            let after_update_end = end + 37.5;
            let incremental =
                incremental_pixels(&chart, &device, &target, metrics, after_update_end);
            let current = drawing.series.borrow().clone();
            let opts = drawing.options.borrow().clone();
            let fresh = draw_fresh(
                drawing,
                &device,
                &target,
                metrics,
                &current,
                &opts,
                after_update_end,
            );
            let mean = mean_channel_diff(&incremental, &fresh);
            worst_mean = worst_mean.max(mean);
            assert!(
                mean < 2.0,
                "after update {step} {interpolation:?} mean diff {mean}"
            );
            drawing.cache.borrow_mut().invalidate();
            let rebuilt = incremental_pixels(&chart, &device, &target, metrics, after_update_end);
            assert_eq!(
                mean_channel_diff(&rebuilt, &fresh),
                0.0,
                "fresh rebuild after incremental updates must be bit-exact ({interpolation:?}, step {step})"
            );
        }
        println!("{interpolation:?} worst mean channel diff: {worst_mean:.4}");
    }
}

#[test]
fn color_stroke_and_repeated_setters_reuse_paths_and_brushes() {
    let device = GpuDevice::new_warp().unwrap();
    let target = device.create_render_target(300, 90).unwrap();
    let metrics = Metrics::new(300.0, 90.0, 1.0);
    let chart = Chart::new();
    let mut first = make_series(
        &[(0, 10.0), (100, 80.0), (200, f32::NAN), (300, 60.0)],
        &[(0, 20.0), (100, 30.0), (200, 25.0), (300, 70.0)],
    );
    first[1].interpolation = Interpolation::Monotone;
    chart.publish(first.clone(), base_options());
    draw_frame(&chart, &device, &target, metrics, 200.0);

    let drawing = chart.drawing();
    let series_rc_before = drawing.series.borrow().clone();
    let (paths_before, brushes_before, path_builds) = {
        let cache = drawing.cache.borrow();
        (
            cache
                .lines
                .iter()
                .map(|l| path_key(&l.path))
                .collect::<Vec<_>>(),
            cache
                .lines
                .iter()
                .map(|l| brush_key(&l.brush))
                .collect::<Vec<_>>(),
            cache.path_builds,
        )
    };
    let before_pixels = target.read_pixels().unwrap();

    for _ in 0..5 {
        let clone = first.clone();
        chart.publish(clone, base_options());
        chart.set_series_stroke(1, LineStroke::Solid);
        chart.set_x_selection_enabled(false);
    }
    draw_frame(&chart, &device, &target, metrics, 200.0);
    assert!(Rc::ptr_eq(&series_rc_before, &drawing.series.borrow()));
    assert_eq!(
        path_builds,
        drawing.cache.borrow().path_builds,
        "NaN points and identical repeats must not rebuild paths"
    );
    assert_eq!(
        before_pixels,
        target.read_pixels().unwrap(),
        "identical repeat render is unchanged"
    );

    chart.set_series_stroke(1, LineStroke::Dash);
    chart.set_series_stroke(1, LineStroke::Dash);
    draw_frame(&chart, &device, &target, metrics, 200.0);
    let cache = drawing.cache.borrow();
    assert_eq!(
        paths_before,
        cache
            .lines
            .iter()
            .map(|l| path_key(&l.path))
            .collect::<Vec<_>>(),
        "dash change keeps stroke Path geometry"
    );
    assert_eq!(
        brushes_before,
        cache
            .lines
            .iter()
            .map(|l| brush_key(&l.brush))
            .collect::<Vec<_>>(),
        "dash change keeps brushes"
    );
    assert_eq!(path_builds, cache.path_builds);
    drop(cache);
    assert_ne!(
        before_pixels,
        target.read_pixels().unwrap(),
        "dash change updates drawn stroke"
    );

    let mut recolored = first.clone();
    recolored[0].color = hex(0xff3366);
    recolored[0].fill = Some(hex_alpha(0xff3366, 90));
    recolored[1].color = hex(0x33ff99);
    chart.publish(recolored, base_options());
    draw_frame(&chart, &device, &target, metrics, 200.0);
    let cache = drawing.cache.borrow();
    assert_eq!(
        paths_before,
        cache
            .lines
            .iter()
            .map(|l| path_key(&l.path))
            .collect::<Vec<_>>(),
        "recolor must not rebuild Path geometry"
    );
    assert_eq!(
        brushes_before,
        cache
            .lines
            .iter()
            .map(|l| brush_key(&l.brush))
            .collect::<Vec<_>>(),
        "recolor updates existing brushes in place"
    );
    assert_eq!(path_builds, cache.path_builds);
}

#[test]
fn unchanged_nan_bands_and_line_samples_keep_band_geometry() {
    let device = GpuDevice::new_warp().unwrap();
    let target = device.create_render_target(400, 120).unwrap();
    let metrics = Metrics::new(400.0, 120.0, 1.0);
    let chart = Chart::new();
    chart.set_band_interpolation(BandInterpolation::Monotone);
    let template: Vec<ChartBand> = (0..4)
        .map(|band| {
            let mut points = Vec::new();
            for i in 0..120u64 {
                let t = 10_000 + i * 300;
                if i % 29 == 28 {
                    points.push((t, f32::NAN, f32::NAN));
                } else {
                    points.push((
                        t,
                        12.0 * (band + 1) as f32,
                        12.0 * (band + 1) as f32 + 5.0 + (i as f32 * 0.2).sin() * 3.0,
                    ));
                }
            }
            ChartBand {
                id: 10 + band as u64,
                color: hex_alpha(0x4488dd + band as u32 * 0x112200, 130),
                points,
            }
        })
        .collect();
    chart.set_bands(template.clone(), None);
    let mut data: Vec<(u64, f32)> = (0..140)
        .map(|i| (10_000 + i * 250, 40.0 + (i as f32 * 0.1).sin() * 20.0))
        .collect();
    chart.publish(
        vec![Series {
            color: hex(0xffffff),
            interpolation: Interpolation::Monotone,
            fill: Some(hex_alpha(0xffffff, 40)),
            points: data.clone(),
        }],
        LineChartOptions {
            x_window: Some(30_000),
            y_range: Some((0.0, 100.0)),
            corner_radius: Some(4.0),
            live: Some(Live {
                per_second: 1000.0,
                lag: 200,
            }),
            ..Default::default()
        },
    );
    let drawing = chart.drawing();
    draw_frame(&chart, &device, &target, metrics, 45_000.0);
    let band_paths_initial = drawing.cache.borrow().band_cache.path_builds;
    assert!(band_paths_initial >= 4);
    let bands_ptr_before = Rc::as_ptr(&drawing.bands.borrow());
    let line_paths_initial = drawing.cache.borrow().path_builds;

    let mut end = 45_000.0;
    for i in 0..20u64 {
        for _ in 0..3 {
            end += 33.33;
            draw_frame(&chart, &device, &target, metrics, end);
        }
        let line_paths = drawing.cache.borrow().path_builds;
        for _ in 0..4 {
            draw_frame(&chart, &device, &target, metrics, end + 5.0);
        }
        assert_eq!(
            line_paths,
            drawing.cache.borrow().path_builds,
            "line scroll frames between samples must not rebuild line paths"
        );
        assert_eq!(
            band_paths_initial,
            drawing.cache.borrow().band_cache.path_builds,
            "band paths must survive live scroll and line updates"
        );

        data.remove(0);
        data.push((data.last().map_or(46_000, |p| p.0) + 250, 55.0 + i as f32));
        chart.set_bands(template.clone(), None);
        chart.set_x_selection_enabled(false);
        chart.set_series_stroke(0, LineStroke::Solid);
        chart.publish(
            vec![Series {
                color: hex(0xffffff),
                interpolation: Interpolation::Monotone,
                fill: Some(hex_alpha(0xffffff, 40)),
                points: data.clone(),
            }],
            (**drawing.options.borrow()).clone(),
        );
        end += 100.0;
        draw_frame(&chart, &device, &target, metrics, end);
    }
    assert_eq!(
        bands_ptr_before,
        Rc::as_ptr(&drawing.bands.borrow()),
        "equal NaN-containing bands must keep their Rc allocation"
    );
    assert_eq!(
        band_paths_initial,
        drawing.cache.borrow().band_cache.path_builds
    );
    assert!(drawing.cache.borrow().path_builds > line_paths_initial);
}

#[test]
fn diagonal_gradients_and_clips_match_fresh_render_after_updates() {
    let device = GpuDevice::new_warp().unwrap();
    let target = device.create_render_target(260, 100).unwrap();
    let metrics = Metrics::new(260.0, 100.0, 1.0);
    let chart = Chart::new();
    let axis: GradientAxis = [(0.0, 0.0), (0.88, 0.97)];
    let fill_stops = vec![
        GradientStop::new(0.0, hex(0xffaa00)),
        GradientStop::new(0.45, hex(0x4488ff)),
        GradientStop::new(1.0, hex(0x2211aa)),
    ];
    let stroke_stops = vec![
        GradientStop::new(0.0, hex(0x33ffcc)),
        GradientStop::new(1.0, hex(0xee44aa)),
    ];
    chart.set_series_fill_gradient(0, Some(fill_stops.clone()));
    chart.set_series_fill_gradient_axis(0, Some(axis));
    chart.set_series_stroke_gradient_with_axis(0, Some((axis, stroke_stops)));
    chart.set_series_stroke_width(0, Some(2.0));
    chart.set_series_x_clip(0, Some((12_000, 28_000)));

    let mut points: Vec<(u64, f32)> = (0..90)
        .map(|i| (10_000 + i * 250, 45.0 + (i as f32 * 0.25).sin() * 35.0))
        .collect();
    let mut options = base_options();
    options.background = None;
    options.grid = None;
    options.x_window = Some(25_000);
    chart.publish(
        vec![Series {
            color: hex(0xffffff),
            interpolation: Interpolation::Monotone,
            fill: Some(hex(0x123456)),
            points: points.clone(),
        }],
        options.clone(),
    );
    let drawing = chart.drawing();
    let mut end = 32_000.0;
    draw_frame(&chart, &device, &target, metrics, end);

    for step in 0..15 {
        points.remove(0);
        let next_t = points.last().map_or(32_000, |p| p.0) + 250;
        points.push((next_t, 50.0 + ((step * 7) % 30) as f32));
        chart.publish(
            vec![Series {
                color: hex(0xffffff),
                interpolation: Interpolation::Monotone,
                fill: Some(hex(0x123456)),
                points: points.clone(),
            }],
            options.clone(),
        );
        for frame in 0..3 {
            end += 19.375 + frame as f64 * 3.125;
            let incremental = incremental_pixels(&chart, &device, &target, metrics, end);
            let fresh = draw_fresh(
                drawing,
                &device,
                &target,
                metrics,
                &points_to_series(&points),
                &options,
                end,
            );
            let mean = mean_channel_diff(&incremental, &fresh);
            assert!(
                mean < 0.25,
                "gradient/clip step {step} frame {frame} mean diff {mean}"
            );
        }
    }
}

fn points_to_series(points: &[(u64, f32)]) -> Vec<Series> {
    vec![Series {
        color: hex(0xffffff),
        interpolation: Interpolation::Monotone,
        fill: Some(hex(0x123456)),
        points: points.to_vec(),
    }]
}

#[test]
fn pause_with_publications_and_theme_change_resume_consistently() {
    let device = GpuDevice::new_warp().unwrap();
    let target = device.create_render_target(320, 100).unwrap();
    let metrics = Metrics::new(320.0, 100.0, 1.0);
    let chart = Chart::new();
    chart.set_smooth_live(true);
    chart.set_live_fps(LiveFps::Fps30);
    let mut data: Vec<(u64, f32)> = (0..120u64)
        .map(|i| (50_000 + i * 500, 40.0 + (i as f32 * 0.2).sin() * 30.0))
        .collect();
    let series = |data: &[(u64, f32)]| {
        vec![Series {
            color: hex(0x66bbff),
            interpolation: Interpolation::Monotone,
            fill: Some(hex_alpha(0x66bbff, 50)),
            points: data.to_vec(),
        }]
    };
    let options = |color_scheme_dark: bool| LineChartOptions {
        background: Some(if color_scheme_dark {
            hex(0x1c1e26)
        } else {
            hex(0xf5f5f5)
        }),
        border: Some(if color_scheme_dark {
            hex(0x555555)
        } else {
            hex(0xbbbbbb)
        }),
        grid: Some(ChartGrid {
            every_t: Some(10_000),
            at_v: vec![0.0, 50.0, 100.0],
            color: if color_scheme_dark {
                hex_alpha(0xffffff, 40)
            } else {
                hex_alpha(0x000000, 40)
            },
        }),
        x_window: Some(60_000),
        y_range: Some((0.0, 100.0)),
        corner_radius: Some(6.0),
        ..Default::default()
    };
    chart.publish(series(&data), options(true));
    let drawing = chart.drawing();
    let end = 105_000.0;
    draw_frame(&chart, &device, &target, metrics, end);

    chart.set_active(false);
    assert!(!drawing.prepare(&device, metrics).unwrap());
    for i in 0..5u64 {
        data.push((105_000 + i * 500, 60.0 + i as f32 * 3.0));
        chart.publish(series(&data), options(true));
    }
    let builds_while_paused = chart.render_stats().0;
    chart.set_active(true);
    assert!(drawing.prepare(&device, metrics).unwrap());
    draw_frame(&chart, &device, &target, metrics, end + 250.0);
    let builds_after_resume = chart.render_stats().0;
    assert!(builds_after_resume > builds_while_paused);
    for k in 1..10 {
        draw_frame(
            &chart,
            &device,
            &target,
            metrics,
            end + 250.0 + k as f64 * 16.67,
        );
    }
    assert_eq!(
        builds_after_resume,
        chart.render_stats().0,
        "post-resume live scroll frames reuse rebuilt geometry"
    );

    chart.publish(series(&data), options(true));
    draw_frame(&chart, &device, &target, metrics, end + 250.0);
    let builds_before_restyle = chart.render_stats().0;
    let dark_pixels = incremental_pixels(&chart, &device, &target, metrics, end + 250.0);
    chart.restyle(options(false));
    draw_frame(&chart, &device, &target, metrics, end + 250.0);
    assert_eq!(
        builds_before_restyle,
        chart.render_stats().0,
        "theme/option colors must not rebuild line geometry"
    );
    let light_fresh = draw_fresh(
        drawing,
        &device,
        &target,
        metrics,
        &series(&data),
        &options(false),
        end + 250.0,
    );
    let light_pixels = target.read_pixels().unwrap();
    assert_eq!(
        mean_channel_diff(&light_pixels, &light_fresh),
        0.0,
        "restyle colors match fresh render bit-for-bit"
    );
    assert_ne!(dark_pixels, light_pixels, "dark and light themes differ");
}

#[test]
fn offscreen_history_outside_window_is_culled_from_path_but_kept_in_data() {
    let device = GpuDevice::new_warp().unwrap();
    let target = device.create_render_target(400, 100).unwrap();
    let metrics = Metrics::new(400.0, 100.0, 1.0);
    let chart = Chart::new();
    let points: Vec<(u64, f32)> = (0..600u64)
        .map(|i| (i * 1000, 20.0 + (i as f32 * 0.07).sin() * 15.0))
        .collect();
    chart.publish(
        vec![Series {
            color: hex(0xffffff),
            interpolation: Interpolation::Monotone,
            fill: Some(hex_alpha(0xffffff, 40)),
            points: points.clone(),
        }],
        LineChartOptions {
            x_window: Some(60_000),
            y_range: Some((0.0, 100.0)),
            ..Default::default()
        },
    );
    draw_frame(&chart, &device, &target, metrics, 599_000.0);
    let drawing = chart.drawing();
    assert_eq!(drawing.series.borrow()[0].points.len(), 600);
    let cache = drawing.cache.borrow();
    let left = cache.lines[0]
        .fill
        .as_ref()
        .unwrap()
        .0
        .compute_bounds()
        .left;
    assert!(left < 0.0 && left > -100.0, "culled fill left bound {left}");
}
