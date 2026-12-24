//! 全屏背景：AMLL IsolationRenderer 的 CPU 移植。
//!
//! 着色器移植自 AMLL（amll-dev/applemusic-like-lyrics，MIT，
//! `packages/core/src/bg-render/isolation/isolation.frag.glsl`），
//! 原始实现为 Storyteller-Studios/Cirrus 的 IsolationEffect（MIT）。
//! 低分辨率逐像素渲染（240–320 宽），GUI 用 GPUI `RenderImage` 放大铺满。

use crate::cover_visual::{oklab_to_srgb, srgb_to_oklab};

const TAU: f32 = std::f32::consts::TAU;
const PI: f32 = std::f32::consts::PI;
pub const ISOLATION_MAX_WIDTH: usize = 320;
pub const ISOLATION_MAX_HEIGHT: usize = 180;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct IsolationParams {
    pub random: [f32; 3],
    pub flow: [f32; 4],
    pub angle_jitter: f32,
    pub order: [u8; 4],
}

impl IsolationParams {
    pub fn from_seed(seed: u32) -> Self {
        let rnd = |salt: u32| hash01(seed, salt);
        let random = [rnd(1) * TAU, rnd(2) * TAU, rnd(3) * TAU];
        let direction = if rnd(4) < 0.5 { -1.0 } else { 1.0 };
        let flow = [
            lerp(4.5, 5.5, rnd(5)),
            lerp(22.0, 29.0, rnd(6)),
            lerp(0.65, 0.85, rnd(7)) * direction,
            (-5.0 + (rnd(8) - 0.5) * 12.0).to_radians(),
        ];
        let angle_jitter = (rnd(9) - 0.5) * 0.3;
        let mut order = [0u8, 1, 2, 3];
        for i in (1..4).rev() {
            let j = (rnd(10 + i as u32) * (i + 1) as f32).floor() as usize;
            order.swap(i, j);
        }
        Self {
            random,
            flow,
            angle_jitter,
            order,
        }
    }
}

fn hash01(seed: u32, salt: u32) -> f32 {
    let mut x = seed ^ salt.wrapping_mul(0x9e37_79b9);
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^= x >> 16;
    (x >> 8) as f32 / 16_777_216.0
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn rotate(point: [f32; 2], angle: f32) -> [f32; 2] {
    let (sin, cos) = angle.sin_cos();
    [
        point[0] * cos - point[1] * sin,
        point[0] * sin + point[1] * cos,
    ]
}

fn gradient_hash(point: [f32; 2]) -> [f32; 2] {
    let x = (point[0] * 127.1 + point[1] * 311.7).sin() * 43758.5453;
    let y = (point[0] * 269.5 + point[1] * 183.3).sin() * 43758.5453;
    [x - x.floor(), y - y.floor()]
}

fn gradient_noise(point: [f32; 2]) -> f32 {
    let cell = [point[0].floor(), point[1].floor()];
    let offset = [point[0] - cell[0], point[1] - cell[1]];
    let eased = [
        offset[0] * offset[0] * (3.0 - 2.0 * offset[0]),
        offset[1] * offset[1] * (3.0 - 2.0 * offset[1]),
    ];
    let dot = |v: [f32; 2], o: [f32; 2]| v[0] * o[0] + v[1] * o[1];
    let corner = |cx: f32, cy: f32, o: [f32; 2]| {
        let h = gradient_hash([cx, cy]);
        dot([-1.0 + 2.0 * h[0], -1.0 + 2.0 * h[1]], o)
    };
    let lower = lerp(
        corner(cell[0], cell[1], offset),
        corner(cell[0] + 1.0, cell[1], [offset[0] - 1.0, offset[1]]),
        eased[0],
    );
    let upper = lerp(
        corner(cell[0], cell[1] + 1.0, [offset[0], offset[1] - 1.0]),
        corner(
            cell[0] + 1.0,
            cell[1] + 1.0,
            [offset[0] - 1.0, offset[1] - 1.0],
        ),
        eased[0],
    );
    0.5 + 0.5 * lerp(lower, upper, eased[1])
}

fn interleaved_gradient_noise(position: [f32; 2]) -> f32 {
    let v = 52.982_918_f32 * (position[0] * 0.067_110_56 + position[1] * 0.005_837_15).fract();
    v.fract()
}

fn rgb_unit(color: [u8; 3]) -> [f32; 3] {
    [
        f32::from(color[0]) / 255.0,
        f32::from(color[1]) / 255.0,
        f32::from(color[2]) / 255.0,
    ]
}

fn apply_light_wave(color: &mut [f32; 3], uv: [f32; 2], time: f32, random: [f32; 3]) {
    let point = [
        -1.0 + 1.5 * uv[0],
        -1.0 + 1.5 * uv[1],
    ];
    let x = point[0];
    let y = point[1];
    let t = time * 0.2;
    let y_phase = y / 0.3;
    let x_phase = x / 0.2;
    let time_warp = (t.sin() * 2.0).cos() * 0.1;
    let movement = (x + y) * 0.001 + time_warp + (x * 0.01).sin();
    let wave1 = (y_phase + 2.0 * t + random[0]).sin() * 0.5 - y_phase - x_phase * 0.5;
    let wave2 = (wave1
        + (movement + t).sin()
        + (y * 0.025 + t).sin()
        + ((x + y) * 0.01).sin() * 3.0
        + random[1])
        .cos();
    let wave3 = (wave2
        + (y_phase + t + x_phase + wave2).cos()
        + x_phase.cos()
        + (x * 0.001).sin()
        + random[2])
        .abs()
        .sin()
        .abs();
    color[0] = (color[0] * (1.1 - 0.1 * wave3)).clamp(0.0, 1.0);
}

#[allow(clippy::too_many_arguments)]
fn render_pixel(
    x: usize,
    row: usize,
    width: usize,
    height: usize,
    time: f32,
    colors: &[[f32; 3]; 4],
    params: &IsolationParams,
    energy: f32,
    light_wave: bool,
    dithering: bool,
) -> [u8; 4] {
    let uv = [
        (x as f32 + 0.5) / width as f32,
        1.0 - (row as f32 + 0.5) / height as f32,
    ];
    let mut gradient_point = [uv[0] - 0.5, uv[1] - 0.5];
    let degree = gradient_noise([
        time * 0.1 + params.random[0] * 0.07,
        gradient_point[0] * gradient_point[1] + params.random[1] * 0.07,
    ]);
    let noise_angle = ((degree - 0.5) * 720.0 + 180.0) * PI / 180.0;
    let volume = energy.clamp(0.0, 1.0) * 0.1;
    gradient_point = rotate(
        gradient_point,
        noise_angle + params.angle_jitter + volume * 2.0,
    );
    let scale = (1.0 - volume * 2.0).max(0.001);
    gradient_point[0] *= scale;
    gradient_point[1] *= scale;

    let frequency = params.flow[0];
    let amplitude = params.flow[1];
    let speed = time * params.flow[2];
    gradient_point[0] += (gradient_point[1] * frequency + speed).sin() / amplitude;
    gradient_point[1] +=
        (gradient_point[0] * frequency * 1.5 + speed).sin() / (amplitude * 0.5);

    let rotated_x = rotate(gradient_point, params.flow[3])[0];
    let horizontal = smoothstep(-0.3, 0.2, rotated_x);
    let lower = mix3(colors[0], colors[1], horizontal);
    let upper = mix3(colors[2], colors[3], horizontal);
    let vertical = 1.0 - smoothstep(-0.3, 0.5, gradient_point[1]);
    let mut color = mix3(lower, upper, vertical);

    if light_wave {
        apply_light_wave(&mut color, uv, time, params.random);
    }
    let mut srgb = oklab_to_srgb(color);
    let alpha_volume = (1.0 - volume * 0.5).max(0.5);
    for channel in &mut srgb {
        *channel = (*channel * alpha_volume).clamp(0.0, 1.0);
    }
    if dithering {
        let pos = [x as f32, (height - 1 - row) as f32];
        let offset = [params.random[0] * 97.0, params.random[1] * 97.0];
        for (c, delta) in srgb.iter_mut().zip([
            [pos[0] + offset[0], pos[1] + offset[1]],
            [pos[0] + offset[0] + 17.0, pos[1] + offset[1] + 59.0],
            [pos[0] + offset[0] + 71.0, pos[1] + offset[1] + 23.0],
        ]) {
            *c += (interleaved_gradient_noise(delta) - 0.5) / 255.0;
        }
    }
    [
        (srgb[0].clamp(0.0, 1.0) * 255.0).round() as u8,
        (srgb[1].clamp(0.0, 1.0) * 255.0).round() as u8,
        (srgb[2].clamp(0.0, 1.0) * 255.0).round() as u8,
        255,
    ]
}

fn mix3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

#[allow(clippy::too_many_arguments)]
fn render_band(
    out: &mut [u8],
    start_row: usize,
    rows: usize,
    width: usize,
    height: usize,
    time: f32,
    colors: &[[f32; 3]; 4],
    params: &IsolationParams,
    energy: f32,
    light_wave: bool,
    dithering: bool,
) {
    for local_row in 0..rows {
        let row = start_row + local_row;
        for x in 0..width {
            let pixel = render_pixel(
                x, row, width, height, time, colors, params, energy, light_wave, dithering,
            );
            let offset = (local_row * width + x) * 4;
            out[offset..offset + 4].copy_from_slice(&pixel);
        }
    }
}

pub fn is_default_gradient(colors: &[[u8; 3]; 4]) -> bool {
    *colors == crate::cover_visual::CoverPalette::default().colors
}

#[allow(clippy::too_many_arguments)]
pub fn render_isolation(
    width: usize,
    height: usize,
    time: f32,
    palette: &[[u8; 3]; 4],
    params: &IsolationParams,
    energy: f32,
    light_wave: bool,
    dithering: bool,
) -> Vec<u8> {
    let width = width.max(1);
    let height = height.max(1);
    let colors = [
        srgb_to_oklab(rgb_unit(palette[params.order[0] as usize])),
        srgb_to_oklab(rgb_unit(palette[params.order[1] as usize])),
        srgb_to_oklab(rgb_unit(palette[params.order[2] as usize])),
        srgb_to_oklab(rgb_unit(palette[params.order[3] as usize])),
    ];
    let mut out = vec![0u8; width * height * 4];
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(4)
        .min(height)
        .max(1);
    if threads == 1 {
        render_band(
            &mut out,
            0,
            height,
            width,
            height,
            time,
            &colors,
            params,
            energy,
            light_wave,
            dithering,
        );
    } else {
        let rows_per_band = height.div_ceil(threads);
        let band_bytes = rows_per_band * width * 4;
        std::thread::scope(|scope| {
            for (index, chunk) in out.chunks_mut(band_bytes).enumerate() {
                let start_row = index * rows_per_band;
                let rows = chunk.len() / (width * 4);
                let colors = &colors;
                scope.spawn(move || {
                    render_band(
                        chunk,
                        start_row,
                        rows,
                        width,
                        height,
                        time,
                        colors,
                        params,
                        energy,
                        light_wave,
                        dithering,
                    );
                });
            }
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn params_are_stable_and_in_ranges() {
        let a = IsolationParams::from_seed(42);
        let b = IsolationParams::from_seed(42);
        assert_eq!(a, b);
        assert!(a.flow[0] >= 4.5 && a.flow[0] <= 5.5);
        assert!(a.flow[1] >= 22.0 && a.flow[1] <= 29.0);
        assert!(a.flow[2].abs() >= 0.65 && a.flow[2].abs() <= 0.85);
        assert!(a.angle_jitter >= -0.15 && a.angle_jitter <= 0.15);
        let mut order = a.order;
        order.sort_unstable();
        assert_eq!(order, [0, 1, 2, 3]);
        assert_ne!(IsolationParams::from_seed(7).order, a.order);
    }

    #[test]
    fn renders_opaque_pixels_with_palette_energy_and_time_changes() {
        let palette = [[200, 60, 40], [30, 80, 200], [240, 220, 180], [20, 20, 30]];
        let params = IsolationParams::from_seed(9);
        let first = render_isolation(64, 36, 0.0, &palette, &params, 0.0, true, false);
        assert_eq!(first.len(), 64 * 36 * 4);
        assert!(first.chunks_exact(4).all(|p| p[3] == 255));
        let later = render_isolation(64, 36, 1.2, &palette, &params, 0.0, true, false);
        assert_ne!(first, later);
        let louder = render_isolation(64, 36, 0.0, &palette, &params, 1.0, true, false);
        assert_ne!(first, louder);
        let no_wave = render_isolation(64, 36, 0.0, &palette, &params, 0.0, false, false);
        assert_ne!(first, no_wave);
        let dither = render_isolation(64, 36, 0.0, &palette, &params, 0.0, true, true);
        assert_ne!(first, dither);
        let default = render_isolation(
            32,
            18,
            0.0,
            &crate::cover_visual::CoverPalette::default().colors,
            &params,
            0.0,
            true,
            false,
        );
        assert_eq!(default.len(), 32 * 18 * 4);
    }
}