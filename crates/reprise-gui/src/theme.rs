//! 视觉 token：调色板与输入框样式。所有视图从这里取色，不散落硬编码 RGB。

#[derive(Clone, Copy)]
pub struct Palette {
    pub bg: u32,
    pub card: u32,
    pub card_hover: u32,
    pub border: u32,
    pub fg: u32,
    pub muted: u32,
    pub accent: u32,
    pub accent_fg: u32,
    pub ok: u32,
    pub warn: u32,
    pub danger: u32,
    pub danger_bg: u32,
    pub bar: u32,
    pub overlay: u32,
}

impl Palette {
    /// `system` 暂回落 dark（跟随系统检测待补，见 DESIGN 未决项）。
    pub fn for_theme(theme: &str) -> Self {
        if theme == "light" {
            Palette {
                bg: 0xf5f5f5,
                card: 0xffffff,
                card_hover: 0xe8e8e8,
                border: 0xd4d4d4,
                fg: 0x1a1a1a,
                muted: 0x6a6a6a,
                accent: 0x2f6f3f,
                accent_fg: 0xffffff,
                ok: 0x2f6f3f,
                warn: 0xb45309,
                danger: 0xb91c1c,
                danger_bg: 0xfde8e8,
                bar: 0x3f6f8f,
                overlay: 0x00000080,
            }
        } else {
            Palette {
                bg: 0x181818,
                card: 0x222222,
                card_hover: 0x2f2f2f,
                border: 0x3a3a3a,
                fg: 0xe0e0e0,
                muted: 0x9a9a9a,
                accent: 0x2f6f3f,
                accent_fg: 0xffffff,
                ok: 0x3d8b5a,
                warn: 0xe0a44a,
                danger: 0xe06c6c,
                danger_bg: 0x3a2222,
                bar: 0x3f6f8f,
                overlay: 0x00000099,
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
