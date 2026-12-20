//! 设置页：草稿（`editing`）表单，保存写回同一份 `reprise.toml`。
//! 主题/语言/并发/输出目录/每供应商质量链/模板/cover/lyrics/代理。

use gpui::{div, px, rgb, prelude::*, Context, ParentElement, SharedString, Styled};

use crate::icons::icon;
use crate::settings::CONFIG_PATH;
use crate::view_download::sources_capsules;
use crate::RepriseApp;
use reprise_runtime::sources::Source;

impl RepriseApp {
    pub fn view_settings(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let pal = self.pal();
        let mut col = div().flex().flex_col().gap_3().p(px(16.0));

        // 主题 / 语言 下拉。
        let cur_theme = self.editing.theme.clone();
        let cur_lang = self.editing.language.clone();
        let cur_conc = self.editing.concurrency.to_string();
        let cur_song = self.editing.song_concurrency.to_string();
        col = col.child(
            div()
                .flex()
                .flex_row()
                .gap_4()
                .child(self.dropdown(cx, "set_theme", self.t("theme"), &["dark", "light", "system"], &cur_theme))
                .child(self.dropdown(cx, "set_lang", self.t("language"), &["zh", "en"], &cur_lang)),
        );

        // 字符串字段。
        col = col.child(self.row_field(cx, self.t("out_dir"), &self.edit_out));
        col = col.child(self.row_field(cx, self.t("proxy"), &self.edit_proxy));
        col = col.child(self.row_field(cx, self.t("name_tpl"), &self.edit_name_tpl));
        col = col.child(self.row_field(cx, self.t("dir_tpl"), &self.edit_dir_tpl));

        // 并发两个下拉。
        col = col.child(
            div()
                .flex()
                .flex_row()
                .gap_4()
                .child(self.dropdown(cx, "set_conc", self.t("concurrency"), conc_options(), &cur_conc))
                .child(self.dropdown(cx, "set_song_conc", self.t("song_concurrency"), conc_options(), &cur_song)),
        );

        // 每供应商质量偏好链。
        for (i, source) in [Source::Apple, Source::Qobuz, Source::Netease].iter().enumerate() {
            col = col.child(self.chain_editor(cx, i, *source));
        }

        // 开关 chips。
        col = col.child(
            div()
                .flex()
                .flex_row()
                .gap_2()
                .child(self.toggle(cx, 0, self.t("embed_cover"), self.editing.embed_cover))
                .child(self.toggle(cx, 1, self.t("fetch_lyrics"), self.editing.fetch_lyrics))
                .child(self.toggle(cx, 2, "overwrite", self.editing.overwrite)),
        );

        // 保存。
        let mut save = div()
            .px(px(14.0))
            .py(px(6.0))
            .rounded_md()
            .bg(rgb(pal.accent))
            .cursor_pointer()
            .text_color(rgb(0xffffff))
            .child(icon("check", 0xffffff, 16.0));
        save.interactivity().on_mouse_down(gpui::MouseButton::Left, cx.listener(|this, _, _, cx| {
            this.save_settings(cx);
        }));
        col = col.child(save);

        div().flex_1().flex().flex_col().child(col)
    }

    fn save_settings(&mut self, cx: &mut Context<Self>) {
        self.editing.out_dir = self.edit_out.update(cx, |t, _| t.content());
        self.editing.proxy = self.edit_proxy.update(cx, |t, _| t.content());
        self.editing.name_template = self.edit_name_tpl.update(cx, |t, _| t.content());
        self.editing.dir_template = self.edit_dir_tpl.update(cx, |t, _| t.content());
        let _ = self.editing.save(std::path::Path::new(CONFIG_PATH));
        self.settings = self.editing.clone();
    }

    /// 通用下拉：按钮 + 展开列表（open_drop 槽互斥）。
    fn dropdown(
        &mut self,
        cx: &mut Context<Self>,
        id: &'static str,
        label: &'static str,
        options: &'static [&'static str],
        current: &str,
    ) -> gpui::Div {
        let pal = self.pal();
        let mut drop = div().flex().flex_col().gap_1();
        let mut btn = div()
            .px(px(10.0))
            .py(px(4.0))
            .rounded_md()
            .bg(rgb(pal.card_hover))
            .cursor_pointer()
            .child(SharedString::from(label))
            .child(SharedString::from(format!(": {current}")));
        btn.interactivity().on_mouse_down(gpui::MouseButton::Left, cx.listener(move |this, _, _, _| {
            this.open_drop = if this.open_drop.as_deref() == Some(id) { None } else { Some(id.into()) };
        }));
        drop = drop.child(btn);
        if self.open_drop.as_deref() == Some(id) {
            let mut items = div();
            for opt in options.iter() {
                let opt = opt.to_owned();
                let mut item = div()
                    .px(px(10.0))
                    .py(px(4.0))
                    .rounded_sm()
                    .bg(rgb(pal.card))
                    .cursor_pointer()
                    .child(SharedString::from(&*opt));
                item.interactivity().on_mouse_down(gpui::MouseButton::Left, cx.listener(move |this, _, _, _| {
                    apply_dropdown(this, id, &opt);
                    this.open_drop = None;
                }));
                items = items.child(item);
            }
            drop = drop.child(div().flex().flex_col().gap_1().bg(rgb(pal.card)).rounded_md().p(px(4.0)).child(items));
        }
        drop
    }

    fn row_field(&self, _cx: &mut Context<Self>, label: &str, entity: &gpui::Entity<crate::search_input::TextInput>) -> gpui::Div {
        div()
            .flex()
            .flex_row()
            .gap_2()
            .items_center()
            .child(div().w(px(120.0)).text_sm().text_color(rgb(self.pal().muted)).child(SharedString::from(label)))
            .child(entity.clone())
    }

    /// 第 `which` 个供应商（0 Apple / 1 Qobuz / 2 网易云）的链编辑器。
    fn chain_editor(&mut self, cx: &mut Context<Self>, which: usize, source: Source) -> gpui::Div {
        let pal = self.pal();
        let mut row = div().flex().flex_col().gap_1();
        row = row.child(
            div()
                .text_sm()
                .text_color(rgb(pal.muted))
                .child(SharedString::from(format!("{} · {}", self.t("quality_chain"), source))),
        );
        let mut capsules = div().flex().flex_row().gap_1().items_center().flex_wrap();
        let chain = match which {
            0 => &self.editing.chain_apple,
            1 => &self.editing.chain_qobuz,
            _ => &self.editing.chain_netease,
        };
        for (i, q) in chain.clone().iter().enumerate() {
            let mut cap = div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .px(px(8.0))
                .py(px(2.0))
                .rounded_full()
                .bg(rgb(pal.accent));
            let mut left = div().px(px(4.0)).cursor_pointer().child("◀");
            let mut right = div().px(px(4.0)).cursor_pointer().child("▶");
            let mut rm = div().px(px(4.0)).cursor_pointer().child("×");
            let left_c = cx.listener(move |this, _, _, _| move_chain(this, which, i, Move::Left));
            let right_c = cx.listener(move |this, _, _, _| move_chain(this, which, i, Move::Right));
            let rm_c = cx.listener(move |this, _, _, _| move_chain(this, which, i, Move::Remove));
            left.interactivity().on_mouse_down(gpui::MouseButton::Left, left_c);
            right.interactivity().on_mouse_down(gpui::MouseButton::Left, right_c);
            rm.interactivity().on_mouse_down(gpui::MouseButton::Left, rm_c);
            cap = cap.child(SharedString::from(q.clone())).child(left).child(right).child(rm);
            capsules = capsules.child(cap);
        }
        let mut add = div()
            .px(px(8.0))
            .py(px(2.0))
            .rounded_full()
            .bg(rgb(pal.card_hover))
            .cursor_pointer()
            .child(SharedString::from(self.t("add")));
        add.interactivity().on_mouse_down(gpui::MouseButton::Left, cx.listener(move |this, _, _, _| {
            let chain = match which {
                0 => &mut this.editing.chain_apple,
                1 => &mut this.editing.chain_qobuz,
                _ => &mut this.editing.chain_netease,
            };
            let options = sources_capsules(source);
            if let Some(q) = options.iter().copied().find(|q| !chain.contains(&q.to_string())) {
                chain.push(q.to_owned());
            }
        }));
        capsules = capsules.child(add);
        row.child(capsules)
            .child(div().text_sm().text_color(rgb(pal.muted)).child(SharedString::from(self.t("chain_hint"))))
    }

    fn toggle(&mut self, cx: &mut Context<Self>, which: usize, label: &str, on: bool) -> gpui::Div {
        let pal = self.pal();
        let mut chip = div()
            .px(px(10.0))
            .py(px(4.0))
            .rounded_md()
            .cursor_pointer()
            .bg(rgb(if on { pal.accent } else { pal.card }))
            .child(SharedString::from(label));
        chip.interactivity().on_mouse_down(gpui::MouseButton::Left, cx.listener(move |this, _, _, _| {
            match which {
                0 => this.editing.embed_cover = !this.editing.embed_cover,
                1 => this.editing.fetch_lyrics = !this.editing.fetch_lyrics,
                _ => this.editing.overwrite = !this.editing.overwrite,
            }
        }));
        chip
    }
}

enum Move {
    Left,
    Right,
    Remove,
}

fn move_chain(this: &mut RepriseApp, which: usize, i: usize, mv: Move) {
    let chain = match which {
        0 => &mut this.editing.chain_apple,
        1 => &mut this.editing.chain_qobuz,
        _ => &mut this.editing.chain_netease,
    };
    match mv {
        Move::Left => {
            if i > 0 {
                chain.swap(i - 1, i);
            }
        }
        Move::Right => {
            if i + 1 < chain.len() {
                chain.swap(i, i + 1);
            }
        }
        Move::Remove => {
            chain.remove(i);
        }
    }
}

fn apply_dropdown(this: &mut RepriseApp, id: &str, opt: &str) {
    match id {
        "set_theme" => this.editing.theme = opt.to_owned(),
        "set_lang" => this.editing.language = opt.to_owned(),
        "set_conc" => this.editing.concurrency = opt.parse().unwrap_or(4),
        "set_song_conc" => this.editing.song_concurrency = opt.parse().unwrap_or(1),
        _ => {}
    }
}

fn conc_options() -> &'static [&'static str] {
    &["1", "2", "3", "4", "5", "6", "7", "8"]
}