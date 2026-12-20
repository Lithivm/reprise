//! 设置页：草稿（`editing`）表单，保存写回同一份 `reprise.toml`（合并保留 CLI 键）。
//! 主题/语言/并发/输出目录/每供应商质量链/模板/cover/lyrics/代理。

use gpui::{div, px, rgb, prelude::*, Context, ParentElement, SharedString, Styled};

use crate::settings::CONFIG_PATH;
use crate::view_download::sources_capsules;
use crate::widgets::{self, ChainEdit};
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
                .flex_wrap()
                .gap_4()
                .child(self.dropdown(cx, "set_theme", self.t("theme"), &["dark", "light", "system"], &cur_theme))
                .child(self.dropdown(cx, "set_lang", self.t("language"), &["zh", "en"], &cur_lang)),
        );

        // 字符串字段。
        col = col.child(self.row_field(self.t("out_dir"), &self.edit_out));
        col = col.child(self.row_field(self.t("proxy"), &self.edit_proxy));
        col = col.child(self.row_field(self.t("name_tpl"), &self.edit_name_tpl));
        col = col.child(self.row_field(self.t("dir_tpl"), &self.edit_dir_tpl));

        // 并发两个下拉。
        col = col.child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap_4()
                .child(self.dropdown(cx, "set_conc", self.t("concurrency"), conc_options(), &cur_conc))
                .child(self.dropdown(cx, "set_song_conc", self.t("song_concurrency"), conc_options(), &cur_song)),
        );

        // 每供应商质量偏好链（横向拖拽）。
        for (i, source) in [Source::Apple, Source::Qobuz, Source::Netease].iter().enumerate() {
            col = col.child(self.chain_section(cx, i, *source));
        }

        // 开关 chips。
        col = col.child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap_2()
                .child(self.toggle(cx, 0, self.t("embed_cover"), self.editing.embed_cover))
                .child(self.toggle(cx, 1, self.t("fetch_lyrics"), self.editing.fetch_lyrics))
                .child(self.toggle(cx, 2, self.t("overwrite"), self.editing.overwrite)),
        );

        // 保存 + 结果提示。
        let save = widgets::icon_button(
            "settings-save",
            "check",
            self.t("save"),
            pal,
            true,
            false,
            cx,
            |this, _, cx| this.save_settings(cx),
        );
        let mut save_row = div().flex().flex_row().gap_2().items_center().child(save);
        if let Some(ok) = self.settings_saved {
            let (text, color) = if ok {
                (self.t("saved"), pal.ok)
            } else {
                (self.t("save_failed"), pal.danger)
            };
            save_row = save_row.child(
                div()
                    .text_sm()
                    .text_color(rgb(color))
                    .child(SharedString::from(text)),
            );
        }
        col = col.child(save_row);

        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .id("settings-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(col),
            )
    }

    fn save_settings(&mut self, cx: &mut Context<Self>) {
        self.editing.out_dir = self.edit_out.update(cx, |t, _| t.content());
        self.editing.proxy = self.edit_proxy.update(cx, |t, _| t.content());
        self.editing.name_template = self.edit_name_tpl.update(cx, |t, _| t.content());
        self.editing.dir_template = self.edit_dir_tpl.update(cx, |t, _| t.content());
        let ok = self
            .editing
            .save(std::path::Path::new(CONFIG_PATH))
            .is_ok();
        self.settings_saved = Some(ok);
        if ok {
            self.settings = self.editing.clone();
            self.refresh_input_styles(cx);
        }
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
        let display = self.option_label(current);
        let btn = div()
            .px(px(10.0))
            .py(px(4.0))
            .rounded_md()
            .bg(rgb(pal.card_hover))
            .cursor_pointer()
            .hover(move |s| s.bg(rgb(pal.border)))
            .child(SharedString::from(format!("{label}: {display}")));
        drop = drop.child(widgets::click(btn, cx, move |this, _, _| {
            this.open_drop = if this.open_drop.as_deref() == Some(id) { None } else { Some(id.into()) };
        }));
        if self.open_drop.as_deref() == Some(id) {
            let mut items = div().flex().flex_col();
            for opt in options.iter() {
                let opt = *opt;
                let label = self.option_label(opt);
                let id = id.to_owned();
                let item = div()
                    .px(px(10.0))
                    .py(px(4.0))
                    .rounded_sm()
                    .cursor_pointer()
                    .hover(move |s| s.bg(rgb(pal.card_hover)))
                    .child(SharedString::from(label));
                items = items.child(widgets::click(item, cx, move |this, _, _| {
                    apply_dropdown(this, &id, opt);
                    this.open_drop = None;
                }));
            }
            drop = drop.child(
                div()
                    .flex()
                    .flex_col()
                    .bg(rgb(pal.card))
                    .rounded_md()
                    .p(px(4.0))
                    .child(items),
            );
        }
        drop
    }

    fn option_label(&self, opt: &str) -> String {
        match opt {
            "dark" | "light" | "system" => self.t(opt).to_owned(),
            _ => opt.to_owned(),
        }
    }

    fn row_field(&self, label: &str, entity: &gpui::Entity<crate::search_input::TextInput>) -> gpui::Div {
        div()
            .flex()
            .flex_row()
            .gap_2()
            .items_center()
            .child(div().w(px(120.0)).flex_shrink_0().text_sm().text_color(rgb(self.pal().muted)).child(SharedString::from(label)))
            .child(div().flex_1().min_w_0().child(entity.clone()))
    }

    /// 第 `which` 个供应商（0 Apple / 1 Qobuz / 2 网易云）的横向拖拽链编辑器。
    fn chain_section(&mut self, cx: &mut Context<Self>, which: usize, source: Source) -> gpui::Div {
        let pal = self.pal();
        let heading = format!("{} · {}", self.t("quality_chain"), source);
        let hint = self.t("chain_hint");
        let chain = match which {
            0 => self.editing.chain_apple.clone(),
            1 => self.editing.chain_qobuz.clone(),
            _ => self.editing.chain_netease.clone(),
        };
        let owner = match which {
            0 => "settings-chain-0",
            1 => "settings-chain-1",
            _ => "settings-chain-2",
        };
        let editor = widgets::chain_editor(
            cx,
            pal,
            owner,
            &chain,
            hint,
            move |this, edit: ChainEdit| {
                let chain = match which {
                    0 => &mut this.editing.chain_apple,
                    1 => &mut this.editing.chain_qobuz,
                    _ => &mut this.editing.chain_netease,
                };
                let opts = sources_capsules(source);
                widgets::apply_chain_edit(chain, edit, &opts);
            },
        );
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(pal.muted))
                    .child(SharedString::from(heading)),
            )
            .child(editor)
    }

    fn toggle(&mut self, cx: &mut Context<Self>, which: usize, label: &str, on: bool) -> gpui::Stateful<gpui::Div> {
        let pal = self.pal();
        widgets::chip(
            ("settings-toggle", which),
            label.to_owned(),
            on,
            pal,
            cx,
            move |this, _, _| match which {
                0 => this.editing.embed_cover = !this.editing.embed_cover,
                1 => this.editing.fetch_lyrics = !this.editing.fetch_lyrics,
                _ => this.editing.overwrite = !this.editing.overwrite,
            },
        )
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
