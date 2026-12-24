//! 全屏播放页背景素材：封面取色 + 预模糊封面 + 径向色斑 + LRU 缓存。
//!
//! 取色算法（直方图 / k-means / octree / auto 选优、4 色 palette、固定种子随机）
//! 移植自 AMLL（amll-dev/applemusic-like-lyrics，MIT，`packages/core/src/bg-render/palette`），
//! 其原始实现派生自 Storyteller-Studios/Impressionist（MIT）。
//! 异步加载、缓存策略在 GUI 侧；本模块只提供确定性纯函数与可单测的缓存容器。

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::Arc;

use image::DynamicImage;

pub const PALETTE_COLORS: usize = 4;
pub const SAMPLE_SIZE: u32 = 64;
pub const DEFAULT_CACHE_CAPACITY: usize = 32;
/// 调色板过渡时长（毫秒，对齐 AMLL）。
pub const PALETTE_TRANSITION_MS: f32 = 1000.0;

type ColorVec3 = [f32; 3];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ColorCount {
    color: [u8; 3],
    count: u32,
}

#[derive(Clone, Copy, Debug)]
struct ThemeColor {
    color: [u8; 3],
    is_dark: bool,
}

#[derive(Clone, Debug)]
struct PaletteResult {
    palette: [[u8; 3]; PALETTE_COLORS],
    is_dark: bool,
    theme: ThemeColor,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CoverPalette {
    pub colors: [[u8; 3]; PALETTE_COLORS],
    pub theme: [u8; 3],
    pub is_dark: bool,
}

impl Default for CoverPalette {
    // 与 AMLL IsolationRenderer 的 DEFAULT_COLORS 一致（sRGB 0..1 四舍五入到 0..255）。
    fn default() -> Self {
        Self {
            colors: [[23, 23, 28], [33, 33, 41], [18, 18, 23], [28, 28, 33]],
            theme: [23, 23, 28],
            is_dark: true,
        }
    }
}

impl CoverPalette {
    /// 保证白色文字在任一色块上对比度 ≥ 4.5 所需的黑色遮罩透明度。
    pub fn overlay_alpha(&self) -> f32 {
        let mut lo = 0.0_f32;
        let mut hi = 0.85_f32;
        for _ in 0..20 {
            let mid = (lo + hi) * 0.5;
            if self
                .colors
                .iter()
                .all(|color| white_contrast(darkened(*color, mid)) >= 4.5)
            {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        hi
    }
}

/// 在 OkLab 空间线性插值两个调色板；调用方负责对 `t` 做 smoothstep。
pub fn mix_palette(a: &CoverPalette, b: &CoverPalette, t: f32) -> CoverPalette {
    let t = t.clamp(0.0, 1.0);
    let mut colors = [[0u8; 3]; PALETTE_COLORS];
    for (out, (ca, cb)) in colors.iter_mut().zip(a.colors.iter().zip(b.colors.iter())) {
        let oa = srgb_to_oklab(rgb_unit(*ca));
        let ob = srgb_to_oklab(rgb_unit(*cb));
        let mixed = [
            oa[0] + (ob[0] - oa[0]) * t,
            oa[1] + (ob[1] - oa[1]) * t,
            oa[2] + (ob[2] - oa[2]) * t,
        ];
        *out = unit_to_rgb(oklab_to_srgb(mixed));
    }
    let theme_mix = mix_rgb_linear(a.theme, b.theme, t);
    CoverPalette {
        colors,
        theme: theme_mix,
        is_dark: if t < 0.5 { a.is_dark } else { b.is_dark },
    }
}

fn mix_rgb_linear(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    let mix = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    [mix(a[0], b[0]), mix(a[1], b[1]), mix(a[2], b[2])]
}

fn rgb_unit(color: [u8; 3]) -> ColorVec3 {
    [
        f32::from(color[0]) / 255.0,
        f32::from(color[1]) / 255.0,
        f32::from(color[2]) / 255.0,
    ]
}

fn unit_to_rgb(color: ColorVec3) -> [u8; 3] {
    let to_byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    [to_byte(color[0]), to_byte(color[1]), to_byte(color[2])]
}

fn channel_to_linear(value: f32) -> f32 {
    if value <= 0.04045 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

fn channel_to_srgb(value: f32) -> f32 {
    if value <= 0.0031308 {
        12.92 * value
    } else {
        1.055 * value.max(0.0).powf(1.0 / 2.4) - 0.055
    }
}

pub(crate) fn srgb_to_oklab(rgb: ColorVec3) -> ColorVec3 {
    let (r, g, b) = (
        channel_to_linear(rgb[0]),
        channel_to_linear(rgb[1]),
        channel_to_linear(rgb[2]),
    );
    let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt();
    let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).cbrt();
    let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).cbrt();
    [
        0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s,
        1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s,
        0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s,
    ]
}

pub(crate) fn oklab_to_srgb(lab: ColorVec3) -> ColorVec3 {
    let l_root = lab[0] + 0.3963377774 * lab[1] + 0.2158037573 * lab[2];
    let m_root = lab[0] - 0.1055613458 * lab[1] - 0.0638541728 * lab[2];
    let s_root = lab[0] - 0.0894841775 * lab[1] - 1.291485548 * lab[2];
    let (l, m, s) = (
        l_root * l_root * l_root,
        m_root * m_root * m_root,
        s_root * s_root * s_root,
    );
    let linear = [
        4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
        -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
        -0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s,
    ];
    [
        channel_to_srgb(linear[0]),
        channel_to_srgb(linear[1]),
        channel_to_srgb(linear[2]),
    ]
}

fn rgb_to_lab(rgb: [u8; 3]) -> ColorVec3 {
    let [r, g, b] = rgb_unit(rgb);
    let xyz = [
        r * 0.4124 + g * 0.3576 + b * 0.1805,
        r * 0.2126 + g * 0.7152 + b * 0.0722,
        r * 0.0193 + g * 0.1192 + b * 0.9505,
    ];
    let f = |t: f32| {
        if t > 0.008856 {
            t.cbrt()
        } else {
            7.787 * t + 16.0 / 116.0
        }
    };
    let fx = f(xyz[0] / 0.95047);
    let fy = f(xyz[1]);
    let fz = f(xyz[2] / 1.0883);
    [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
}

fn lab_to_rgb(lab: ColorVec3) -> [u8; 3] {
    let delta = 6.0 / 29.0;
    let fy = (lab[0] + 16.0) / 116.0;
    let fx = fy + lab[1] / 500.0;
    let fz = fy - lab[2] / 200.0;
    let inv = |t: f32| {
        if t > delta {
            t * t * t
        } else {
            3.0 * delta * delta * (t - 16.0 / 116.0)
        }
    };
    let x = 0.95047 * inv(fx);
    let y = inv(fy);
    let z = 1.0883 * inv(fz);
    let r = x * 3.2406 - y * 1.5372 - z * 0.4986;
    let g = -x * 0.9689 + y * 1.8758 + z * 0.0415;
    let b = x * 0.0557 - y * 0.204 + z * 1.057;
    let to_byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    [to_byte(r), to_byte(g), to_byte(b)]
}

fn rgb_l_star(rgb: [u8; 3]) -> f32 {
    let [r, g, b] = rgb_unit(rgb);
    let y = 0.2126 * channel_to_linear(r) + 0.7152 * channel_to_linear(g) + 0.0722 * channel_to_linear(b);
    if y <= 216.0 / 24389.0 {
        y * 24389.0 / 27.0
    } else {
        y.cbrt() * 116.0 - 16.0
    }
}

fn palette_l_dark(rgb: [u8; 3]) -> bool {
    rgb_l_star(rgb) <= 40.0
}

fn palette_l_light(rgb: [u8; 3]) -> bool {
    rgb_l_star(rgb) >= 60.0
}

fn rgb_l_dark(rgb: [u8; 3]) -> bool {
    rgb_l_star(rgb) <= 50.0
}

fn relative_luminance(rgb: [u8; 3]) -> f32 {
    let [r, g, b] = rgb_unit(rgb);
    0.2126 * channel_to_linear(r) + 0.7152 * channel_to_linear(g) + 0.0722 * channel_to_linear(b)
}

fn white_contrast(rgb: [u8; 3]) -> f32 {
    (1.0 + 0.05) / (relative_luminance(rgb) + 0.05)
}

fn darkened(rgb: [u8; 3], alpha: f32) -> [u8; 3] {
    let scale = 1.0 - alpha.clamp(0.0, 1.0);
    let s = |v: u8| (f32::from(v) * scale).round() as u8;
    [s(rgb[0]), s(rgb[1]), s(rgb[2])]
}

fn distance_squared(a: ColorVec3, b: ColorVec3) -> f32 {
    let (dx, dy, dz) = (a[0] - b[0], a[1] - b[1], a[2] - b[2]);
    dx * dx + dy * dy + dz * dz
}

/// 确定性伪随机（AMLL 的 mulberry32），同一封面每次得到同一调色板。
struct Random(u32);

impl Random {
    fn new(seed: u32) -> Self {
        Self(seed)
    }

    fn next_f64(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x6d2b_79f5);
        let mut t = self.0;
        t = (t ^ (t >> 15)).wrapping_mul(t | 1);
        t ^= t.wrapping_add((t ^ (t >> 7)).wrapping_mul(t | 61));
        f64::from(t ^ (t >> 14)) / 4_294_967_296.0
    }

    fn shuffle<T>(&mut self, items: &mut [T]) {
        for i in (1..items.len()).rev() {
            let j = (self.next_f64() * (i + 1) as f64) as usize;
            items.swap(i, j.min(i));
        }
    }
}

fn seed_from_histogram(entries: &[ColorCount]) -> u32 {
    let mut hash = 0x811c_9dc5u32;
    for entry in entries {
        for value in [
            entry.color[0] as u32,
            entry.color[1] as u32,
            entry.color[2] as u32,
            entry.count,
        ] {
            hash ^= value & 0xffff;
            hash = hash.wrapping_mul(0x0100_0193);
        }
    }
    hash
}

fn is_not_near_white(rgb: [u8; 3]) -> bool {
    rgb.iter().any(|&channel| channel <= 250)
}

#[derive(Clone, Copy)]
struct Entry {
    color: ColorVec3,
    count: f32,
}

fn to_entries_colors(entries: &[ColorCount]) -> Vec<Entry> {
    entries
        .iter()
        .map(|entry| Entry {
            color: rgb_unit(entry.color),
            count: entry.count as f32,
        })
        .collect()
}

fn to_entries_lab(entries: &[ColorCount]) -> Vec<Entry> {
    entries
        .iter()
        .map(|entry| Entry {
            color: rgb_to_lab(entry.color),
            count: entry.count as f32,
        })
        .collect()
}

fn find_nearest_center(color: ColorVec3, centers: &[ColorVec3]) -> usize {
    let mut best = 0;
    let mut best_dist = f32::INFINITY;
    for (i, center) in centers.iter().enumerate() {
        let dist = distance_squared(color, *center);
        if dist < best_dist {
            best = i;
            best_dist = dist;
        }
    }
    best
}

fn find_farthest_color(entries: &[Entry], centers: &[ColorVec3]) -> ColorVec3 {
    let mut farthest = [0.0; 3];
    let mut max_dist = f32::NEG_INFINITY;
    for entry in entries {
        let mut nearest = f32::INFINITY;
        for center in centers {
            nearest = nearest.min(distance_squared(entry.color, *center));
        }
        if nearest > max_dist {
            max_dist = nearest;
            farthest = entry.color;
        }
    }
    farthest
}

fn colors_close(a: ColorVec3, b: ColorVec3) -> bool {
    (a[0] - b[0]).abs() < 1e-4 && (a[1] - b[1]).abs() < 1e-4 && (a[2] - b[2]).abs() < 1e-4
}

fn kmeans_cluster(entries: &[Entry], num_clusters: usize, random: &mut Random) -> Vec<ColorVec3> {
    let cluster_count = num_clusters.min(entries.len());
    if cluster_count == 0 {
        return Vec::new();
    }
    let mut shuffled: Vec<ColorVec3> = entries.iter().map(|entry| entry.color).collect();
    random.shuffle(&mut shuffled);
    let mut centers = shuffled[..cluster_count].to_vec();
    let mut assignments = vec![0usize; entries.len()];
    let mut changed = true;
    let mut iterations = 0;
    while changed && iterations < 250 {
        changed = false;
        iterations += 1;
        for (slot, entry) in assignments.iter_mut().zip(entries.iter()) {
            *slot = find_nearest_center(entry.color, &centers);
        }
        for i in 0..cluster_count {
            let mut sum = [0.0f32; 3];
            let mut weight = 0.0f32;
            for (entry, assigned) in entries.iter().zip(assignments.iter()) {
                if *assigned != i {
                    continue;
                }
                for channel in 0..3 {
                    sum[channel] += entry.color[channel] * entry.count;
                }
                weight += entry.count;
            }
            if weight == 0.0 {
                centers[i] = find_farthest_color(entries, &centers);
                changed = true;
                continue;
            }
            let new_center = [sum[0] / weight, sum[1] / weight, sum[2] / weight];
            if !colors_close(new_center, centers[i]) {
                centers[i] = new_center;
                changed = true;
            }
        }
    }
    centers
}

fn create_theme_color(entries: &[ColorCount], ignore_white: bool) -> ThemeColor {
    let mut filtered: Vec<ColorCount> = entries.to_vec();
    if ignore_white && filtered.len() > 1 {
        let kept: Vec<ColorCount> = filtered
            .iter()
            .copied()
            .filter(|entry| is_not_near_white(entry.color))
            .collect();
        if !kept.is_empty() {
            filtered = kept;
        }
    }
    let mut random = Random::new(seed_from_histogram(entries));
    let entries_color = to_entries_colors(&filtered);
    let centers = kmeans_cluster(&entries_color, 1, &mut random);
    let first = centers.first().copied().unwrap_or([0.0; 3]);
    let color = unit_to_rgb(first);
    ThemeColor {
        color,
        is_dark: rgb_l_dark(color),
    }
}

fn filtered_for_intent(
    entries: &[ColorCount],
    theme: &ThemeColor,
    ignore_white: bool,
    intent: &str,
) -> Vec<ColorCount> {
    let effective_ignore_white = ignore_white && entries.len() != 1;
    let filtered: Vec<ColorCount> = entries
        .iter()
        .copied()
        .filter(|entry| {
            if intent == "dominant" {
                return !effective_ignore_white || is_not_near_white(entry.color);
            }
            if theme.is_dark {
                palette_l_dark(entry.color)
            } else if !effective_ignore_white {
                palette_l_light(entry.color)
            } else {
                palette_l_light(entry.color) && is_not_near_white(entry.color)
            }
        })
        .collect();
    if filtered.is_empty() {
        entries.to_vec()
    } else {
        filtered
    }
}

fn create_kmeans_palette(
    entries: &[ColorCount],
    cluster_count: usize,
    theme: ThemeColor,
    ignore_white: bool,
    to_lab: bool,
    intent: &str,
) -> PaletteResult {
    let filtered = filtered_for_intent(entries, &theme, ignore_white, intent);
    let mut random = Random::new(seed_from_histogram(entries));
    let cluster_entries = if to_lab {
        to_entries_lab(&filtered)
    } else {
        to_entries_colors(&filtered)
    };
    let centers = kmeans_cluster(&cluster_entries, cluster_count, &mut random);
    let dominant: Vec<[u8; 3]> = centers
        .iter()
        .map(|center| {
            if to_lab {
                lab_to_rgb(*center)
            } else {
                unit_to_rgb(*center)
            }
        })
        .collect();
    let mut palette = [[0u8; 3]; PALETTE_COLORS];
    for (i, slot) in palette.iter_mut().enumerate().take(cluster_count) {
        if !dominant.is_empty() {
            *slot = dominant[i % dominant.len()];
        }
    }
    PaletteResult {
        palette,
        is_dark: theme.is_dark,
        theme,
    }
}

struct OctreeNode {
    children: [Option<usize>; 8],
    child_count: usize,
    leaf_node_count: usize,
    sample_count: f32,
    parent: Option<usize>,
    index_in_parent: usize,
    sums: [f32; 3],
}

struct Octree {
    nodes: Vec<OctreeNode>,
    nodes_by_depth: [Vec<usize>; 8],
}

impl Octree {
    fn new() -> Self {
        Self {
            nodes: vec![OctreeNode {
                children: [None; 8],
                child_count: 0,
                leaf_node_count: 0,
                sample_count: 0.0,
                parent: None,
                index_in_parent: 0,
                sums: [0.0; 3],
            }],
            nodes_by_depth: std::array::from_fn(|_| Vec::new()),
        }
    }

    fn add_color(&mut self, color: [u8; 3], count: f32) {
        if count <= 0.0 {
            return;
        }
        self.add_at(0, color, 0, count);
    }

    fn add_at(&mut self, node: usize, color: [u8; 3], depth: usize, count: f32) {
        self.nodes[node].sample_count += count;
        for channel in 0..3 {
            self.nodes[node].sums[channel] += f32::from(color[channel]) * count;
        }
        if depth == 8 {
            if self.nodes[node].leaf_node_count == 0 {
                self.nodes[node].leaf_node_count = 1;
            }
            return;
        }
        let bit_shift = 7 - depth;
        let child_index = (((color[0] as usize >> bit_shift) & 1) << 2)
            | (((color[1] as usize >> bit_shift) & 1) << 1)
            | ((color[2] as usize >> bit_shift) & 1);
        let child = if let Some(existing) = self.nodes[node].children[child_index] {
            existing
        } else {
            let id = self.nodes.len();
            self.nodes.push(OctreeNode {
                children: [None; 8],
                child_count: 0,
                leaf_node_count: 0,
                sample_count: 0.0,
                parent: Some(node),
                index_in_parent: child_index,
                sums: [0.0; 3],
            });
            self.nodes[node].children[child_index] = Some(id);
            self.nodes[node].child_count += 1;
            self.nodes_by_depth[depth].push(id);
            id
        };
        let previous_leaf_count = self.nodes[child].leaf_node_count;
        self.add_at(child, color, depth + 1, count);
        let delta = self.nodes[child].leaf_node_count - previous_leaf_count;
        self.nodes[node].leaf_node_count += delta;
    }

    fn collect(&self, node: usize, out: &mut Vec<([u8; 3], f32)>) {
        let n = &self.nodes[node];
        if n.leaf_node_count == 0 {
            return;
        }
        if n.child_count == 0 {
            let color = if n.sample_count > 0.0 {
                let to_byte = |v: f32| (v / n.sample_count).clamp(0.0, 255.0).round() as u8;
                [
                    to_byte(n.sums[0]),
                    to_byte(n.sums[1]),
                    to_byte(n.sums[2]),
                ]
            } else {
                [0, 0, 0]
            };
            out.push((color, n.sample_count));
            return;
        }
        for child in n.children.iter().flatten() {
            self.collect(*child, out);
        }
    }

    fn merge_children_into(&mut self, node: usize) {
        if self.nodes[node].child_count == 0 || self.nodes[node].leaf_node_count <= 1 {
            return;
        }
        let previous = self.nodes[node].leaf_node_count;
        self.nodes[node].children = [None; 8];
        self.nodes[node].child_count = 0;
        self.nodes[node].leaf_node_count = if self.nodes[node].sample_count > 0.0 { 1 } else { 0 };
        let reduction = previous - self.nodes[node].leaf_node_count;
        let mut parent = self.nodes[node].parent;
        while let Some(p) = parent {
            self.nodes[p].leaf_node_count -= reduction;
            parent = self.nodes[p].parent;
        }
    }

    fn is_attached_to_root(&self, node: usize) -> bool {
        let mut current = node;
        while let Some(parent) = self.nodes[current].parent {
            if self.nodes[parent].children[self.nodes[current].index_in_parent] != Some(current) {
                return false;
            }
            current = parent;
        }
        true
    }

    fn find_best_merge_candidate(&self) -> Option<usize> {
        let mut best: Option<usize> = None;
        let mut best_reduction = f32::INFINITY;
        let mut best_samples = f32::INFINITY;
        for depth in (0..7).rev() {
            for &candidate in &self.nodes_by_depth[depth] {
                if !self.is_attached_to_root(candidate) {
                    continue;
                }
                let n = &self.nodes[candidate];
                if n.child_count == 0 || n.leaf_node_count <= 1 {
                    continue;
                }
                let reduction = (n.leaf_node_count - 1) as f32;
                if reduction < best_reduction
                    || (reduction == best_reduction && n.sample_count < best_samples)
                {
                    best = Some(candidate);
                    best_reduction = reduction;
                    best_samples = n.sample_count;
                }
            }
        }
        best
    }

    fn reduce_to_color_count(&mut self, target: usize) {
        if target == 0 || self.nodes[0].leaf_node_count <= target {
            return;
        }
        let mut remaining = self.nodes[0].leaf_node_count - target;
        for depth in (0..7).rev() {
            if remaining == 0 {
                break;
            }
            self.nodes_by_depth[depth].sort_by(|&a, &b| {
                let na = &self.nodes[a];
                let nb = &self.nodes[b];
                na.leaf_node_count
                    .cmp(&nb.leaf_node_count)
                    .then(na.sample_count.total_cmp(&nb.sample_count))
            });
            let candidates = self.nodes_by_depth[depth].clone();
            for candidate in candidates {
                if remaining == 0 {
                    break;
                }
                let n = &self.nodes[candidate];
                if n.child_count == 0 || n.leaf_node_count <= 1 {
                    continue;
                }
                let reduction = n.leaf_node_count - 1;
                if reduction > remaining {
                    continue;
                }
                remaining -= reduction;
                self.merge_children_into(candidate);
            }
        }
        while self.nodes[0].leaf_node_count > target {
            let Some(candidate) = self.find_best_merge_candidate() else {
                break;
            };
            self.merge_children_into(candidate);
        }
    }

    fn get_palette(&self, max_color_count: usize) -> Vec<[u8; 3]> {
        if max_color_count == 0 || self.nodes[0].leaf_node_count == 0 {
            return Vec::new();
        }
        let mut palette = Vec::new();
        self.collect(0, &mut palette);
        if palette.len() <= max_color_count {
            return palette.into_iter().map(|(color, _)| color).collect();
        }
        palette.sort_by(|a, b| {
            b.1.total_cmp(&a.1)
                .then(a.0[0].cmp(&b.0[0]))
                .then(a.0[1].cmp(&b.0[1]))
                .then(a.0[2].cmp(&b.0[2]))
        });
        palette
            .into_iter()
            .take(max_color_count)
            .map(|(color, _)| color)
            .collect()
    }
}

fn create_octree_palette(
    entries: &[ColorCount],
    cluster_count: usize,
    theme: ThemeColor,
    ignore_white: bool,
    intent: &str,
) -> PaletteResult {
    let effective_ignore_white = ignore_white && entries.len() != 1;
    let filtered: Vec<ColorCount> = entries
        .iter()
        .copied()
        .filter(|entry| {
            if effective_ignore_white && is_not_near_white(entry.color) == false {
                return false;
            }
            if intent == "dominant" {
                return true;
            }
            if theme.is_dark {
                palette_l_dark(entry.color)
            } else {
                palette_l_light(entry.color)
            }
        })
        .collect();
    let filtered = if filtered.is_empty() {
        entries.to_vec()
    } else {
        filtered
    };
    let mut quantizer = Octree::new();
    for entry in &filtered {
        quantizer.add_color(entry.color, entry.count as f32);
    }
    quantizer.reduce_to_color_count(cluster_count);
    let quantized = quantizer.get_palette(cluster_count);
    let mut palette = [[0u8; 3]; PALETTE_COLORS];
    for (i, slot) in palette.iter_mut().enumerate().take(cluster_count) {
        if !quantized.is_empty() {
            *slot = quantized[i % quantized.len()];
        }
    }
    PaletteResult {
        palette,
        is_dark: theme.is_dark,
        theme,
    }
}

fn palette_distinct(count: &[[u8; 3]; PALETTE_COLORS]) -> usize {
    let mut seen: Vec<[u8; 3]> = Vec::new();
    for color in count {
        if !seen.contains(color) {
            seen.push(*color);
        }
    }
    seen.len()
}

fn palette_diversity(palette: &[[u8; 3]; PALETTE_COLORS]) -> f32 {
    let labs: Vec<ColorVec3> = palette.iter().map(|color| rgb_to_lab(*color)).collect();
    let mut centroid = [0.0f32; 3];
    for lab in &labs {
        for channel in 0..3 {
            centroid[channel] += lab[channel];
        }
    }
    for value in &mut centroid {
        *value /= labs.len() as f32;
    }
    let mut sum = 0.0;
    for lab in &labs {
        sum += distance_squared(*lab, centroid);
    }
    sum / labs.len() as f32
}

fn create_auto_palette(
    entries: &[ColorCount],
    cluster_count: usize,
    ignore_white: bool,
    to_lab: bool,
    intent: &str,
) -> PaletteResult {
    let theme = create_theme_color(entries, ignore_white);
    let kmeans = create_kmeans_palette(entries, cluster_count, theme, ignore_white, to_lab, intent);
    let octree = create_octree_palette(entries, cluster_count, theme, ignore_white, intent);
    let k_distinct = palette_distinct(&kmeans.palette);
    let o_distinct = palette_distinct(&octree.palette);
    if k_distinct != o_distinct {
        return if k_distinct > o_distinct {
            kmeans
        } else {
            octree
        };
    }
    let k_div = palette_diversity(&kmeans.palette);
    let o_div = palette_diversity(&octree.palette);
    if intent == "dominant" || kmeans.is_dark {
        if k_div >= o_div {
            kmeans
        } else {
            octree
        }
    } else if o_div == 0.0 || k_div <= o_div {
        kmeans
    } else {
        octree
    }
}

fn histogram_from_image(image: &DynamicImage) -> Vec<ColorCount> {
    let (width, height) = (image.width(), image.height());
    if width == 0 || height == 0 {
        return Vec::new();
    }
    let scale = f32::min(1.0, SAMPLE_SIZE as f32 / width.max(height) as f32);
    let target_w = ((width as f32 * scale).round() as u32).max(1);
    let target_h = ((height as f32 * scale).round() as u32).max(1);
    let small = image
        .resize_exact(target_w, target_h, image::imageops::FilterType::Triangle)
        .to_rgba8();
    let mut counts: HashMap<u32, u32> = HashMap::new();
    for pixel in small.pixels() {
        if pixel[3] == 0 {
            continue;
        }
        let key = (u32::from(pixel[0]) << 16) | (u32::from(pixel[1]) << 8) | u32::from(pixel[2]);
        *counts.entry(key).or_insert(0) += 1;
    }
    let mut entries: Vec<ColorCount> = counts
        .into_iter()
        .map(|(key, count)| ColorCount {
            color: [
                ((key >> 16) & 0xff) as u8,
                ((key >> 8) & 0xff) as u8,
                (key & 0xff) as u8,
            ],
            count,
        })
        .collect();
    entries.sort_by_key(|entry| entry.color);
    entries
}

fn palette_from_image(image: &DynamicImage) -> CoverPalette {
    let entries = histogram_from_image(image);
    if entries.is_empty() {
        return CoverPalette::default();
    }
    let result = create_auto_palette(
        &entries,
        PALETTE_COLORS,
        false,
        false,
        "dominant",
    );
    CoverPalette {
        colors: result.palette,
        theme: result.theme.color,
        is_dark: result.is_dark,
    }
}

/// 一次解码得到全屏背景需要的取色（AMLL IsolationRenderer 的调色板）。
#[derive(Clone)]
pub struct CoverVisual {
    pub palette: CoverPalette,
}

impl CoverVisual {
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let decoded = image::load_from_memory(bytes).ok()?;
        Some(Self {
            palette: palette_from_image(&decoded),
        })
    }

    pub fn from_path(path: &Path) -> Option<Self> {
        let bytes = std::fs::read(path).ok()?;
        Self::from_bytes(&bytes)
    }
}

pub enum CacheLookup<T = CoverVisual> {
    Hit(Option<Arc<T>>),
    Miss,
}

/// 按封面路径缓存素材（LRU 上限，默认 32 条，对齐 AMLL 调色板缓存）。
pub struct CoverVisualCache<T = CoverVisual> {
    capacity: usize,
    entries: HashMap<String, Option<Arc<T>>>,
    order: VecDeque<String>,
}

impl<T> Default for CoverVisualCache<T> {
    fn default() -> Self {
        Self::new(DEFAULT_CACHE_CAPACITY)
    }
}

impl<T> CoverVisualCache<T> {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            entries: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    fn touch(&mut self, key: &str) {
        if let Some(position) = self.order.iter().position(|item| item == key) {
            self.order.remove(position);
        }
        self.order.push_back(key.to_owned());
    }

    pub fn get(&mut self, key: &str) -> CacheLookup<T> {
        let Some(value) = self.entries.get(key).cloned() else {
            return CacheLookup::Miss;
        };
        self.touch(key);
        CacheLookup::Hit(value)
    }

    pub fn insert(&mut self, key: String, value: Option<Arc<T>>) {
        if self.entries.contains_key(&key) {
            self.entries.insert(key.clone(), value);
            self.touch(&key);
            return;
        }
        self.entries.insert(key.clone(), value);
        self.order.push_back(key);
        while self.entries.len() > self.capacity {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.entries.remove(&oldest);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, RgbaImage};

    fn solid_image(r: u8, g: u8, b: u8) -> DynamicImage {
        DynamicImage::ImageRgba8(RgbaImage::from_pixel(32, 32, image::Rgba([r, g, b, 255])))
    }

    fn two_tone_image(left: [u8; 3], right: [u8; 3]) -> DynamicImage {
        let mut image = RgbaImage::new(32, 32);
        for (x, _, pixel) in image.enumerate_pixels_mut() {
            let color = if x < 16 { left } else { right };
            *pixel = image::Rgba([color[0], color[1], color[2], 255]);
        }
        DynamicImage::ImageRgba8(image)
    }

    fn encode_test_image(image: &DynamicImage) -> Vec<u8> {
        let mut cursor = std::io::Cursor::new(Vec::new());
        image
            .write_to(&mut cursor, ImageFormat::Png)
            .expect("encode png");
        cursor.into_inner()
    }

    #[test]
    fn palette_is_deterministic_for_same_cover() {
        let bytes = encode_test_image(&two_tone_image([200, 30, 40], [20, 60, 190]));
        let a = CoverVisual::from_bytes(&bytes).expect("visual a");
        let b = CoverVisual::from_bytes(&bytes).expect("visual b");
        assert_eq!(a.palette, b.palette);
    }

    #[test]
    fn solid_dark_and_light_cover_classification() {
        let dark = palette_from_image(&solid_image(24, 20, 30));
        assert!(dark.is_dark);
        assert_eq!(dark.colors[0], [24, 20, 30]);

        let light = palette_from_image(&solid_image(245, 240, 235));
        assert!(!light.is_dark);
        assert_eq!(light.colors[0], [245, 240, 235]);
    }

    #[test]
    fn two_tone_palette_keeps_both_colors() {
        let palette = palette_from_image(&two_tone_image([220, 40, 40], [30, 70, 210]));
        assert!(palette.colors.contains(&[220, 40, 40]) || palette.colors.iter().any(|c| c[0] > 180));
        assert!(palette.colors.contains(&[30, 70, 210]) || palette.colors.iter().any(|c| c[2] > 170));
    }

    #[test]
    fn overlay_alpha_keeps_white_text_readable() {
        for image in [
            solid_image(255, 255, 255),
            solid_image(250, 240, 120),
            solid_image(128, 128, 128),
            two_tone_image([240, 40, 40], [240, 240, 40]),
        ] {
            let palette = palette_from_image(&image);
            let alpha = palette.overlay_alpha();
            for color in palette.colors {
                let contrast = white_contrast(darkened(color, alpha));
                assert!(
                    contrast >= 4.499,
                    "contrast {contrast} for {color:?} with alpha {alpha}"
                );
            }
        }
    }

    #[test]
    fn mix_palette_endpoints_and_midpoint() {
        let a = CoverPalette::default();
        let b = CoverPalette {
            colors: [[200, 100, 50], [30, 180, 90], [240, 240, 240], [10, 10, 60]],
            theme: [200, 100, 50],
            is_dark: false,
        };
        assert_eq!(mix_palette(&a, &b, 0.0), a);
        assert_eq!(mix_palette(&a, &b, 1.0), b);
        let mid = mix_palette(&a, &b, 0.5);
        assert!(!mid.is_dark);
        assert_ne!(mid.colors[0], a.colors[0]);
        assert_ne!(mid.colors[0], b.colors[0]);
    }

    #[test]
    fn invalid_bytes_fail_cleanly() {
        assert!(CoverVisual::from_bytes(b"not an image").is_none());
    }

    #[test]
    fn histogram_ignores_transparent_pixels() {
        let mut image = RgbaImage::from_pixel(16, 16, image::Rgba([10, 20, 30, 0]));
        image.put_pixel(0, 0, image::Rgba([200, 50, 60, 255]));
        let entries = histogram_from_image(&DynamicImage::ImageRgba8(image));
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].color, [200, 50, 60]);
    }

    #[test]
    fn cache_evicts_lru_and_keeps_touched_entries() {
        let mut cache = CoverVisualCache::new(2);
        let visual = Arc::new(CoverVisual {
            palette: CoverPalette::default(),
        });
        cache.insert("a".into(), Some(visual.clone()));
        cache.insert("b".into(), None);
        assert!(matches!(cache.get("b"), CacheLookup::Hit(None)));
        assert!(matches!(cache.get("missing"), CacheLookup::Miss));
        // 触碰 a 后 b 变成最旧，插入 c 淘汰 b。
        assert!(matches!(cache.get("a"), CacheLookup::Hit(Some(_))));
        cache.insert("c".into(), Some(visual));
        assert!(matches!(cache.get("a"), CacheLookup::Hit(Some(_))));
        assert!(matches!(cache.get("c"), CacheLookup::Hit(Some(_))));
        assert!(matches!(cache.get("b"), CacheLookup::Miss));
        assert_eq!(cache.len(), 2);
    }

    #[test]
    fn default_cache_capacity_matches_amll() {
        assert_eq!(CoverVisualCache::<CoverVisual>::default().capacity(), 32);
    }
}
