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
                bg: 0xf6f7f4,
                sidebar: 0xedf0ea,
                card: 0xffffff,
                card_hover: 0xf0f3ee,
                border: 0xd9e1d9,
                fg: 0x1a2923,
                muted: 0x55665d,
                accent: 0x185f4b,
                accent_fg: 0xffffff,
                accent_soft: 0xdceee4,
                accent_text: 0x185f4b,
                ok: 0x226749,
                warn: 0xb45309,
                danger: 0xb91c1c,
                danger_bg: 0xfde8e8,
                bar: 0x267960,
                overlay: 0x00000080,
            }
        } else {
            Palette {
                bg: 0x141a18,
                sidebar: 0x101613,
                card: 0x1c2521,
                card_hover: 0x26332d,
                border: 0x33433b,
                fg: 0xeaf1ec,
                muted: 0xa3b5ab,
                accent: 0x98e2bd,
                accent_fg: 0x122a20,
                accent_soft: 0x253f34,
                accent_text: 0xa6e5c6,
                ok: 0x84d5a9,
                warn: 0xefbd77,
                danger: 0xffa5a0,
                danger_bg: 0x392627,
                bar: 0x8bdcbe,
                overlay: 0x080e0bb8,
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
