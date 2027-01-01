//! 自定义主题色选择器（自绘，交互形态参考 gpui-kit ColorPicker）。
//!
//! 纯计算 + 常量：HSV↔RGB、hex 编解码、预设色板。渲染与交互在 view_settings.rs。

/// 预设主题色（色圆行）。选择兼顾浅/深两模式：由 `theme::with_custom_accent`
/// 从任意 accent 派生 accent_fg/soft/text/bar，无需按模式区分。
pub const PRESETS: &[u32] = &[
    0x3871e1, // 蓝（默认）
    0x0f9d8f, // 青
    0x3f9d63, // 绿
    0xd6a219, // 黄
    0xff6b35, // 橙
    0xd95555, // 红
    0xd16ba5, // 粉
    0x8f6bd7, // 紫
    0xa4713e, // 棕
    0x8a8f98, // 灰
];

/// 色相条渐变分段的端点色相（0°..360°，6 段每段 60°）。
pub const HUE_SEGMENTS: usize = 6;

/// 可逐项覆盖的 Palette token：
/// （字段名、i18n key 后缀、分组）分组：surface=表面色，accent=主题色系，status=状态色，其他=杂项。
/// 顺序即设置页网格展示顺序。
pub const TOKENS: &[(&str, &str)] = &[
    ("bg", "bg"),
    ("sidebar", "sidebar"),
    ("card", "card"),
    ("card_hover", "card_hover"),
    ("border", "border"),
    ("fg", "fg"),
    ("muted", "muted"),
    ("accent", "accent"),
    ("accent_fg", "accent_fg"),
    ("accent_soft", "accent_soft"),
    ("accent_text", "accent_text"),
    ("bar", "bar"),
    ("ok", "ok"),
    ("warn", "warn"),
    ("danger", "danger"),
    ("danger_bg", "danger_bg"),
];

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AccentPicker {
    pub hue: f32, // 0..360
    pub sat: f32, // 0..1
    pub val: f32, // 0..1
}

impl AccentPicker {
    pub fn from_rgb(rgb: u32) -> Self {
        let (h, s, v) = rgb_to_hsv(rgb);
        Self {
            hue: h,
            sat: s,
            val: v,
        }
    }

    pub fn rgb(&self) -> u32 {
        let (r, g, b) = hsv_to_rgb(self.hue, self.sat, self.val);
        (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b)
    }

    /// `#rrggbb`（小写，无前导 #）；显示用。
    pub fn hex(&self) -> String {
        format!("{:06x}", self.rgb())
    }
}

/// HSV(0..360, 0..1, 0..1) → RGB 分量。
pub fn hsv_to_rgb(h: f32, s: f32, v: f32) -> (u8, u8, u8) {
    let h = h.rem_euclid(360.0) / 60.0;
    let i = h.floor() as i32;
    let f = h - i as f32;
    let p = v * (1.0 - s);
    let q = v * (1.0 - s * f);
    let t = v * (1.0 - s * (1.0 - f));
    let (r, g, b) = match i % 6 {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    };
    (
        (r * 255.0).round() as u8,
        (g * 255.0).round() as u8,
        (b * 255.0).round() as u8,
    )
}

/// RGB 分量 → HSV。
pub fn rgb_to_hsv(rgb: u32) -> (f32, f32, f32) {
    let r = ((rgb >> 16) & 0xff) as f32 / 255.0;
    let g = ((rgb >> 8) & 0xff) as f32 / 255.0;
    let b = (rgb & 0xff) as f32 / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    let hue = if delta <= f32::EPSILON {
        0.0
    } else if (max - r).abs() <= f32::EPSILON {
        ((g - b) / delta).rem_euclid(6.0) * 60.0
    } else if (max - g).abs() <= f32::EPSILON {
        ((b - r) / delta + 2.0) * 60.0
    } else {
        ((r - g) / delta + 4.0) * 60.0
    };
    let sat = if max <= f32::EPSILON {
        0.0
    } else {
        delta / max
    };
    (hue, sat, max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hsv_rgb_roundtrip() {
        for rgb in [0x3871e1u32, 0xff6b35, 0x000000, 0xffffff, 0x00ff88, 0x8a8f98] {
            let (h, s, v) = rgb_to_hsv(rgb);
            let (r, g, b) = hsv_to_rgb(h, s, v);
            let back = (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b);
            assert_eq!(back, rgb, "#{rgb:06x} roundtrip");
        }
    }

    #[test]
    fn picker_hex_matches_rgb() {
        let picker = AccentPicker::from_rgb(0xff6b35);
        assert_eq!(picker.hex(), "ff6b35");
        assert_eq!(picker.rgb(), 0xff6b35);
    }

    #[test]
    fn hue_wraps() {
        let (h, _, _) = rgb_to_hsv(0xff0000);
        assert_eq!(h, 0.0);
        let (h, _, _) = rgb_to_hsv(0xfe0000); // 略偏红
        assert!(h < 1.0 || h > 359.0, "h={h}");
    }
}
