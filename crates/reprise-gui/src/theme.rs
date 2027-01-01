//! 视觉 token：调色板、间距与输入框样式。所有视图从这里取色与间距。

/// 4px 网格间距档位；圆角沿用 gpui 的 sm/md/lg/xl 分级（按元素尺寸选择）。
pub mod metrics {
    pub const XS: f32 = 4.0;
    pub const SM: f32 = 8.0;
    pub const MD: f32 = 12.0;
    pub const LG: f32 = 16.0;
    pub const XL: f32 = 20.0;
    pub const XXL: f32 = 24.0;

    /// 弹窗 header/body/footer 水平内边距。
    pub const MODAL_X: f32 = XL;
    /// 弹窗遮罩外边距。
    pub const OVERLAY: f32 = XXL;
}

#[derive(Clone, Copy)]
pub struct Palette {
    pub bg: u32,
    pub sidebar: u32,
    pub card: u32,
    pub card_hover: u32,
    pub border: u32,
    pub fg: u32,
    pub muted: u32,
    pub accent: u32,
    pub accent_fg: u32,
    pub accent_soft: u32,
    pub accent_text: u32,
    pub ok: u32,
    pub warn: u32,
    pub danger: u32,
    pub danger_bg: u32,
    pub bar: u32,
    pub overlay: u32,
}

impl Palette {
    pub fn preset(family: &str, mode: &str, appearance: gpui::WindowAppearance) -> Self {
        let dark = match mode {
            "light" => false,
            "system" => !matches!(
                appearance,
                gpui::WindowAppearance::Light | gpui::WindowAppearance::VibrantLight
            ),
            _ => true,
        };
        let mut palette = Self::resolve(mode, appearance);
        let (surfaces, colors) = match (family, dark, mode) {
            ("jetbrains", false, _) => (
                [0xf7f8fa, 0xebecf0, 0xffffff, 0xf0f1f2, 0xd3d5db],
                [0x27282e, 0x5a5d6b, 0x3574f0, 0xffffff, 0xedf3ff, 0x315fbd],
            ),
            ("jetbrains-islands", true, _) => (
                [0x26282c, 0x26282c, 0x191a1c, 0x303239, 0x40434a],
                [0xd1d3d9, 0x9fa2a8, 0x3871e1, 0xffffff, 0x233558, 0x8bb2ff],
            ),
            ("one", true, _) => (
                [0x282c34, 0x21252b, 0x2c313a, 0x333842, 0x444a56],
                [0xabb2bf, 0xa1a9b6, 0x61afef, 0x21252b, 0x30435a, 0x8ac7fa],
            ),
            ("one", false, _) => (
                [0xfafafa, 0xeaeaeb, 0xffffff, 0xf0f0f1, 0xd3d3d5],
                [0x383a42, 0x5d606a, 0x4078f2, 0x141a24, 0xe1eafe, 0x315db6],
            ),
            ("ayu", false, _) => (
                [0xfafafa, 0xf3f4f5, 0xffffff, 0xf0f1f3, 0xd7dbe0],
                [0x3f4b59, 0x596573, 0xff9940, 0x2a2118, 0xffebd5, 0x85511d],
            ),
            ("ayu", true, "mirage") => (
                [0x1f2430, 0x171b24, 0x252b38, 0x303746, 0x41495a],
                [0xcccac2, 0xaab1be, 0xffcc66, 0x24201a, 0x423927, 0xffd88c],
            ),
            ("ayu", true, _) => (
                [0x0d1017, 0x0b0e14, 0x151a23, 0x1d2430, 0x343d4c],
                [0xbfbdb6, 0x9da7b6, 0xe6b450, 0x211d15, 0x382d1c, 0xf0c773],
            ),
            ("tokyo-night", true, _) => (
                [0x1a1b26, 0x16161e, 0x24283b, 0x2f3549, 0x414868],
                [0xc0caf5, 0x9aa5ce, 0x7aa2f7, 0x16161e, 0x283457, 0x9ab8ff],
            ),
            ("tokyo-night", false, _) => (
                [0xf2f3f7, 0xe4e7f0, 0xffffff, 0xedeff5, 0xc7ccd9],
                [0x343b58, 0x5a6285, 0x2e7de9, 0xffffff, 0xdbe7fb, 0x1f5fbf],
            ),
            ("catppuccin", true, _) => (
                [0x1e1e2e, 0x181825, 0x252637, 0x313244, 0x45475a],
                [0xcdd6f4, 0xa6adc8, 0x89b4fa, 0x11111b, 0x2c3550, 0xb4c8ff],
            ),
            ("catppuccin", false, _) => (
                [0xeff1f5, 0xe6e9ef, 0xffffff, 0xe9ebf2, 0xccd0da],
                [0x4c4f69, 0x5c5f76, 0x1e66f5, 0xffffff, 0xdce6fb, 0x1e5bd6],
            ),
            ("nord", true, _) => (
                [0x2e3440, 0x272c36, 0x3b4252, 0x434c5e, 0x4c566a],
                [0xeceff4, 0xd8dee9, 0x88c0d0, 0x2e3440, 0x3f4a5c, 0xb8e0ea],
            ),
            ("nord", false, _) => (
                [0xeceff4, 0xe5e9f0, 0xffffff, 0xe5e9f0, 0xd8dee9],
                [0x2e3440, 0x4c566a, 0x5e81ac, 0xffffff, 0xdbe5f0, 0x2e5f86],
            ),
            ("gruvbox", true, _) => (
                [0x282828, 0x1d2021, 0x3c3836, 0x504945, 0x665c54],
                [0xebdbb2, 0xc5b8a0, 0xfabd2f, 0x282828, 0x4d4030, 0xf7d488],
            ),
            ("gruvbox", false, _) => (
                [0xfbf1c7, 0xf2e5bc, 0xfffbdd, 0xebdbb2, 0xd5c4a1],
                [0x3c3836, 0x665c54, 0xaf3a03, 0xffffff, 0xf3dbb8, 0x8f3200],
            ),
            // Default（内部键 nethub）：映射自 Lithivm/NetHub（MIT）的 DESIGN.md / style.css 浅深 token。
            ("nethub", false, _) => (
                [0xffffff, 0xf4f4f5, 0xffffff, 0xececee, 0xdcdde1],
                [0x2a2a2a, 0x686869, 0x1e3a8a, 0xffffff, 0xeef2fb, 0x1e3a8a],
            ),
            ("nethub", true, _) => (
                [0x131313, 0x1b1b1b, 0x222222, 0x2b2b2b, 0x383838],
                [0xeaeaea, 0xb2b2b2, 0x3b82f6, 0xffffff, 0x1c2a41, 0x60a5fa],
            ),
            _ => return palette,
        };
        [
            palette.bg,
            palette.sidebar,
            palette.card,
            palette.card_hover,
            palette.border,
        ] = surfaces;
        [
            palette.fg,
            palette.muted,
            palette.accent,
            palette.accent_fg,
            palette.accent_soft,
            palette.accent_text,
        ] = colors;
        palette.bar = palette.accent;
        let status = match (family, dark) {
            ("tokyo-night", true) => (0x9ece6a, 0xe0af68, 0xf7768e, 0x3a2630),
            ("tokyo-night", false) => (0x1a7c45, 0x8c6200, 0xbb384f, 0xf9e3e7),
            ("catppuccin", true) => (0xa6e3a1, 0xf9e2af, 0xf38ba8, 0x3a2530),
            ("catppuccin", false) => (0x317921, 0x945e13, 0xd20f39, 0xfbe7ea),
            ("nord", true) => (0xabc395, 0xebcb8b, 0xdfb0b4, 0x3b2b32),
            ("nord", false) => (0x497432, 0x8a6100, 0xb0424d, 0xf6e1e5),
            ("gruvbox", true) => (0xbdc035, 0xfabd2f, 0xfda196, 0x462a28),
            ("gruvbox", false) => (0x68630c, 0x86570f, 0x9d0006, 0xf9dcd9),
            ("nethub", true) => (0x5abe74, 0xd4a42a, 0xe86b6b, 0x2e1c1c),
            ("nethub", false) => (0x2b733f, 0x8a6208, 0xb83838, 0xfbeded),
            _ => (palette.ok, palette.warn, palette.danger, palette.danger_bg),
        };
        [palette.ok, palette.warn, palette.danger, palette.danger_bg] =
            [status.0, status.1, status.2, status.3];
        palette
    }

    /// 覆盖主题色（自定义 accent）并派生相关 token；None 原样返回。
    /// accent_fg/soft/text/bar 由 accent 与当前表面色重新派生，不沿用预设。
    pub fn with_custom_accent(mut self, accent: Option<u32>) -> Self {
        let Some(accent) = accent else {
            return self;
        };
        self.accent = accent & 0xffffff;
        self.bar = self.accent;
        // accent_fg：accent 底上的文字色，选黑/白中对比度更高的一侧
        self.accent_fg = {
            const DARK: u32 = 0x1c1d21;
            const LIGHT: u32 = 0xffffff;
            if contrast_ratio(DARK, self.accent) >= contrast_ratio(LIGHT, self.accent) {
                DARK
            } else {
                LIGHT
            }
        };
        // accent_text：普通文本底上可读的 accent 文字色，朝黑/白迭代到 ≥4.5 对比度
        // accent_soft：card 底色上 tinted 高亮底。扫混合比例，取第一个同时满足
        // fg 可读（≥4.5）且与 accent 拉开明度（≥1.5）的比例，避免 soft 变成第二个 accent。
        self.accent_soft = (50..=950)
            .step_by(5)
            .map(|i| mix_hex(self.accent, self.card, i as f64 / 1000.0))
            .find(|c| {
                contrast_ratio(self.fg, *c) >= 4.5 && contrast_ratio(self.accent, *c) >= 1.5
            })
            .unwrap_or_else(|| mix_hex(self.accent, self.card, 0.14));
        self.accent_text = ensure_contrast(self.accent, &[self.card, self.accent_soft], 4.5);
        self
    }

    /// 应用逐 token 覆盖（键 = 字段名）；未覆盖的字段保持派生/预设值。
    /// 在 with_custom_accent 之后调用：显式覆盖优先于派生。
    pub fn apply_overrides(mut self, overrides: &std::collections::BTreeMap<String, u32>) -> Self {
        for (key, value) in overrides {
            let value = value & 0xffffff;
            match key.as_str() {
                "bg" => self.bg = value,
                "sidebar" => self.sidebar = value,
                "card" => self.card = value,
                "card_hover" => self.card_hover = value,
                "border" => self.border = value,
                "fg" => self.fg = value,
                "muted" => self.muted = value,
                "accent" => {
                    self.accent = value;
                    self.bar = value;
                }
                "accent_fg" => self.accent_fg = value,
                "accent_soft" => self.accent_soft = value,
                "accent_text" => self.accent_text = value,
                "ok" => self.ok = value,
                "warn" => self.warn = value,
                "danger" => self.danger = value,
                "danger_bg" => self.danger_bg = value,
                "bar" => self.bar = value,
                "overlay" => self.overlay = (self.overlay & 0xff) | (value << 24),
                _ => {}
            }
        }
        self
    }

    pub fn resolve(theme: &str, appearance: gpui::WindowAppearance) -> Self {
        Self::for_theme(if theme == "system" {
            match appearance {
                gpui::WindowAppearance::Light | gpui::WindowAppearance::VibrantLight => "light",
                _ => "dark",
            }
        } else {
            theme
        })
    }

    pub fn for_theme(theme: &str) -> Self {
        if theme == "light" {
            Palette {
                bg: 0xf7f8f9,
                sidebar: 0xe9eaee,
                card: 0xffffff,
                card_hover: 0xf0f1f2,
                border: 0xd1d3d9,
                fg: 0x27282e,
                muted: 0x5f6269,
                accent: 0x3871e1,
                accent_fg: 0xffffff,
                accent_soft: 0xe3ebfe,
                accent_text: 0x2f5eb9,
                ok: 0x2a6e47,
                warn: 0x875817,
                danger: 0xa4414a,
                danger_bg: 0xfff6f5,
                bar: 0x3871e1,
                overlay: 0x00000080,
            }
        } else {
            Palette {
                bg: 0x1e1f22,
                sidebar: 0x2b2d30,
                card: 0x2b2d30,
                card_hover: 0x393b40,
                border: 0x43454a,
                fg: 0xdfe1e5,
                muted: 0xb4b8bf,
                accent: 0x3574f0,
                accent_fg: 0xffffff,
                accent_soft: 0x25324d,
                accent_text: 0x99bbff,
                ok: 0x89cc8e,
                warn: 0xd6ae58,
                danger: 0xeb938d,
                danger_bg: 0x402929,
                bar: 0x467ff2,
                overlay: 0x000000b8,
            }
        }
    }

    /// 控件边界色：把装饰性的 `border` 调到对 card/bg/sidebar 均 ≥3:1（WCAG 1.4.11）。
    pub fn control_border(&self) -> u32 {
        ensure_contrast(
            self.border,
            &[self.card, self.bg, self.sidebar],
            MIN_NON_TEXT_CONTRAST,
        )
    }

    /// 焦点/主按钮强调色：`accent` 在 card/bg/sidebar 上不足 3:1 时向黑白微调。
    pub fn focus_accent(&self) -> u32 {
        ensure_contrast(
            self.accent,
            &[self.card, self.bg, self.sidebar],
            MIN_NON_TEXT_CONTRAST,
        )
    }

    /// 输入框主题样式（字号 14 / 行高 20，随主题取色）。
    pub fn input_style(&self, masked: bool) -> InputStyle {
        InputStyle {
            font_size: 14.0,
            line_height: 20.0,
            bg: self.card,
            fg: self.fg,
            placeholder: self.muted,
            border: self.control_border(),
            // 聚焦描边/光标/选区用中性 fg，不用 accent 蓝（gpui kit 风格）。
            border_focus: self.fg,
            cursor: self.fg,
            selection: (self.fg << 8) | 0x40,
            masked,
        }
    }
}

/// 线性混合两个 hex 颜色（t 为 b 的占比）。
fn mix_hex(a: u32, b: u32, t: f64) -> u32 {
    let channel = |shift| {
        let from = f64::from((a >> shift) & 0xffu32);
        let to = f64::from((b >> shift) & 0xffu32);
        (((from + (to - from) * t).round() as u32) & 0xff) << shift
    };
    channel(16) | channel(8) | channel(0)
}

/// WCAG 1.4.11 非文本对比度下限。
const MIN_NON_TEXT_CONTRAST: f64 = 3.0;

fn relative_luminance(color: u32) -> f64 {
    let linear = |shift| {
        let channel = f64::from((color >> shift) & 0xffu32) / 255.0;
        if channel <= 0.04045 {
            channel / 12.92
        } else {
            ((channel + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(16) + 0.7152 * linear(8) + 0.0722 * linear(0)
}

fn contrast_ratio(foreground: u32, background: u32) -> f64 {
    let foreground = relative_luminance(foreground);
    let background = relative_luminance(background);
    (foreground.max(background) + 0.05) / (foreground.min(background) + 0.05)
}

/// 色板不得篡改：只在组件使用时把颜色朝黑/白微调到指定对比度，保留原色相。
fn ensure_contrast(color: u32, backgrounds: &[u32], min_ratio: f64) -> u32 {
    if backgrounds
        .iter()
        .all(|background| contrast_ratio(color, *background) >= min_ratio)
    {
        return color;
    }
    let target = if relative_luminance(backgrounds[0]) < 0.4 {
        0xffffff
    } else {
        0x000000
    };
    let mix = |permille: u32| -> u32 {
        let amount = f64::from(permille) / 1000.0;
        let channel = |shift| {
            let from = f64::from((color >> shift) & 0xffu32);
            let to = f64::from((target >> shift) & 0xffu32);
            ((from + (to - from) * amount).round() as u32) << shift
        };
        channel(16) | channel(8) | channel(0)
    };
    let mut best = target;
    for permille in 1..=1000 {
        let candidate = mix(permille);
        if backgrounds
            .iter()
            .all(|background| contrast_ratio(candidate, *background) >= min_ratio)
        {
            best = candidate;
            break;
        }
    }
    best
}

/// `TextInput` 的主题参数（由 `Palette::input_style` 生成）。
#[derive(Clone, Copy)]
pub struct InputStyle {
    pub font_size: f32,
    pub line_height: f32,
    pub bg: u32,
    pub fg: u32,
    pub placeholder: u32,
    pub border: u32,
    pub border_focus: u32,
    pub cursor: u32,
    /// 0xRRGGBBAA（含 alpha）。
    pub selection: u32,
    pub masked: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::WindowAppearance;

    fn luminance(color: u32) -> f64 {
        let linear = |shift| {
            let channel = f64::from((color >> shift) & 0xffu32) / 255.0;
            if channel <= 0.04045 {
                channel / 12.92
            } else {
                ((channel + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(16) + 0.7152 * linear(8) + 0.0722 * linear(0)
    }

    fn contrast(foreground: u32, background: u32) -> f64 {
        let foreground = luminance(foreground);
        let background = luminance(background);
        (foreground.max(background) + 0.05) / (foreground.min(background) + 0.05)
    }

    #[test]
    fn text_and_action_icons_remain_legible() {
        for theme in ["light", "dark"] {
            let pal = Palette::for_theme(theme);
            for (foreground, background) in [
                (pal.fg, pal.bg),
                (pal.fg, pal.card),
                (pal.fg, pal.accent_soft),
                (pal.muted, pal.sidebar),
                (pal.muted, pal.card_hover),
                (pal.accent_text, pal.accent_soft),
                (pal.ok, pal.card_hover),
                (pal.warn, pal.card_hover),
                (pal.danger, pal.danger_bg),
            ] {
                assert!(
                    contrast(foreground, background) >= 4.5,
                    "{theme}: #{foreground:06X} on #{background:06X}"
                );
            }
            assert!(contrast(pal.accent_fg, pal.accent) >= 3.0, "{theme}");
        }
    }

    #[test]
    fn custom_accent_overrides_and_derives_tokens() {
        for theme in ["light", "dark"] {
            let base = Palette::for_theme(theme);
            let pal = base
                .clone()
                .with_custom_accent(Some(0xff6b35));
            assert_eq!(pal.accent, 0xff6b35);
            assert_eq!(pal.bar, pal.accent);
            assert_ne!(pal.accent_soft, base.accent_soft);
            assert!(contrast(pal.accent_fg, pal.accent) >= 3.0, "{theme}: accent_fg on accent");
            assert!(contrast(pal.accent_text, pal.card) >= 4.5, "{theme}: accent_text on card");
            assert!(contrast(pal.fg, pal.accent_soft) >= 4.5, "{theme}");
            assert_ne!(pal.accent_soft, pal.accent);
            let untouched = base;
            assert_eq!(untouched.with_custom_accent(None).accent, untouched.accent);
        }
    }

    #[test]
    fn apply_overrides_sets_matching_fields() {
        let mut overrides = std::collections::BTreeMap::new();
        overrides.insert("fg".to_owned(), 0x112233);
        overrides.insert("accent".to_owned(), 0x445566);
        overrides.insert("unknown_key".to_owned(), 0x000000);
        let pal = Palette::for_theme("dark").apply_overrides(&overrides);
        assert_eq!(pal.fg, 0x112233);
        assert_eq!(pal.accent, 0x445566);
        assert_eq!(pal.bar, 0x445566);
        assert_eq!(pal.bg, Palette::for_theme("dark").bg);
    }

    fn all_palettes() -> Vec<(String, Palette)> {
        let mut list = vec![
            ("light".to_owned(), Palette::for_theme("light")),
            ("dark".to_owned(), Palette::for_theme("dark")),
        ];
        for (family, mode) in [
            ("jetbrains", "light"),
            ("jetbrains-islands", "dark"),
            ("one", "light"),
            ("one", "dark"),
            ("ayu", "light"),
            ("ayu", "mirage"),
            ("ayu", "dark"),
            ("tokyo-night", "light"),
            ("tokyo-night", "dark"),
            ("catppuccin", "light"),
            ("catppuccin", "dark"),
            ("nord", "light"),
            ("nord", "dark"),
            ("gruvbox", "light"),
            ("gruvbox", "dark"),
            ("nethub", "light"),
            ("nethub", "dark"),
        ] {
            list.push((
                format!("{family}/{mode}"),
                Palette::preset(family, mode, WindowAppearance::Dark),
            ));
        }
        list
    }

    #[test]
    fn all_palettes_meet_contrast_standards() {
        for (name, pal) in all_palettes() {
            for (foreground, background) in [
                (pal.fg, pal.bg),
                (pal.fg, pal.card),
                (pal.fg, pal.sidebar),
                (pal.fg, pal.accent_soft),
                (pal.muted, pal.bg),
                (pal.muted, pal.card),
                (pal.muted, pal.sidebar),
                (pal.muted, pal.card_hover),
                (pal.accent_text, pal.bg),
                (pal.accent_text, pal.card),
                (pal.accent_text, pal.accent_soft),
                (pal.accent_text, pal.card_hover),
                (pal.ok, pal.card),
                (pal.ok, pal.card_hover),
                (pal.warn, pal.card),
                (pal.warn, pal.card_hover),
                (pal.danger, pal.danger_bg),
                (pal.danger, pal.card),
                (pal.danger, pal.card_hover),
            ] {
                assert!(
                    contrast(foreground, background) >= 4.5,
                    "{name}: #{foreground:06X} on #{background:06X}"
                );
            }
            let border = pal.control_border();
            let accent = pal.focus_accent();
            for surface in [
                ("card", pal.card),
                ("bg", pal.bg),
                ("sidebar", pal.sidebar),
            ] {
                assert!(
                    contrast(border, surface.1) >= 3.0,
                    "{name}: control_border #{border:06X} on {} #{:06X}",
                    surface.0,
                    surface.1
                );
                assert!(
                    contrast(accent, surface.1) >= 3.0,
                    "{name}: focus_accent #{accent:06X} on {} #{:06X}",
                    surface.0,
                    surface.1
                );
            }
            assert!(
                contrast(pal.accent_fg, accent) >= 3.0,
                "{name}: accent_fg icon on focus_accent"
            );
        }
    }

    #[test]
    fn theme_only_tracks_system_when_requested() {
        let dark = Palette::for_theme("dark").bg;
        let light = Palette::for_theme("light").bg;
        assert_ne!(dark, light);
        assert_eq!(Palette::resolve("system", WindowAppearance::Dark).bg, dark);
        assert_eq!(
            Palette::resolve("system", WindowAppearance::VibrantLight).bg,
            light
        );
        assert_eq!(Palette::resolve("light", WindowAppearance::Dark).bg, light);
    }

    #[test]
    fn theme_families_support_both_modes_and_ayu_mirage() {
        for family in [
            "jetbrains",
            "jetbrains-islands",
            "one",
            "ayu",
            "tokyo-night",
            "catppuccin",
            "nord",
            "gruvbox",
            "nethub",
        ] {
            let light = Palette::preset(family, "light", WindowAppearance::Dark);
            let dark = Palette::preset(family, "dark", WindowAppearance::Light);
            assert_ne!(light.bg, dark.bg);
            assert_eq!(
                Palette::preset(family, "system", WindowAppearance::Light).bg,
                light.bg
            );
            for palette in [light, dark] {
                assert!(contrast(palette.fg, palette.card) >= 4.5, "{family}");
                assert!(
                    contrast(palette.accent_fg, palette.accent) >= 3.0,
                    "{family}"
                );
            }
        }
        assert_ne!(
            Palette::preset("ayu", "mirage", WindowAppearance::Dark).bg,
            Palette::preset("ayu", "dark", WindowAppearance::Dark).bg
        );
    }
}
