//! 视觉 token：调色板与输入框样式。所有视图从这里取色，不散落硬编码 RGB。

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

    /// 输入框主题样式（字号 14 / 行高 20，随主题取色）。
    pub fn input_style(&self, masked: bool) -> InputStyle {
        InputStyle {
            font_size: 14.0,
            line_height: 20.0,
            bg: self.card,
            fg: self.fg,
            placeholder: self.muted,
            border: self.border,
            border_focus: self.accent,
            cursor: self.accent,
            selection: (self.accent << 8) | 0x55,
            masked,
        }
    }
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
}
