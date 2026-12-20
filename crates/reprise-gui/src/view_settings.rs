//! 设置页：草稿（`editing`）表单，保存写回同一份 `reprise.toml`（合并保留 CLI 键）。
//! 主题/语言/并发/输出目录/每供应商质量链/模板/cover/lyrics/代理。

use gpui::{Context, ParentElement, SharedString, Styled, div, prelude::*, px, rgb};

use crate::RepriseApp;
use crate::icons::icon;
use crate::settings::CONFIG_PATH;
use crate::view_download::{quality_label, sources_capsules};
use crate::widgets::{self, ChainEdit};
use reprise_runtime::sources::Source;

impl RepriseApp {
    pub fn view_settings(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let pal = self.pal();
        let theme = self.editing.theme.clone();
        let language = self.editing.language.clone();
        let segments = self.editing.concurrency.to_string();
        let tracks = self.editing.song_concurrency.to_string();
        let qobuz = self
            .editing
            .chain_qobuz
            .first()
            .cloned()
            .unwrap_or_else(|| "best".into());
        let appearance = self
            .settings_group("appearance_group", "appearance_hint")
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_start()
                    .gap_3()
                    .child(self.dropdown(
                        cx,
                        "set_theme",
                        self.t("theme"),
                        &["dark", "light", "system"],
                        &theme,
                    ))
                    .child(self.dropdown(
                        cx,
                        "set_lang",
                        self.t("language"),
                        &["zh", "en"],
                        &language,
                    )),
            );
        let files = self
            .settings_group("files_group", "files_hint")
            .child(self.row_field(self.t("out_dir"), &self.edit_out))
            .child(self.row_field(self.t("name_tpl"), &self.edit_name_tpl))
            .child(self.row_field(self.t("dir_tpl"), &self.edit_dir_tpl))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(self.toggle(cx, 0, self.t("embed_cover"), self.editing.embed_cover))
                    .child(self.toggle(cx, 1, self.t("fetch_lyrics"), self.editing.fetch_lyrics))
                    .child(self.toggle(cx, 2, self.t("overwrite"), self.editing.overwrite)),
            );
        let transfer = self
            .settings_group("transfer_group", "transfer_hint")
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_start()
                    .gap_3()
                    .child(self.dropdown(
                        cx,
                        "set_conc",
                        self.t("concurrency"),
                        conc_options(),
                        &segments,
                    ))
                    .child(self.dropdown(
                        cx,
                        "set_song_conc",
                        self.t("song_concurrency"),
                        conc_options(),
                        &tracks,
                    )),
            )
            .child(self.row_field(self.t("proxy"), &self.edit_proxy));
        let quality = self
            .settings_group("quality_chain", "quality_hint")
            .child(self.chain_section(cx, 0, Source::Apple))
            .child(self.dropdown(
                cx,
                "set_qobuz_quality",
                "Qobuz",
                &["best", "hires", "cd", "mp3"],
                &qobuz,
            ))
            .child(self.chain_section(cx, 2, Source::Netease));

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
        let (status, color) = match self.settings_saved {
            Some(true) if self.settings_draft(cx) == self.settings => (self.t("saved"), pal.ok),
            Some(false) => (self.t("save_failed"), pal.danger),
            _ => (self.t("settings_save_hint"), pal.muted),
        };
        let footer = widgets::panel(pal)
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .p(px(10.0))
            .flex_shrink_0()
            .child(
                div()
                    .px(px(4.0))
                    .text_sm()
                    .text_color(rgb(color))
                    .child(status),
            )
            .child(save);
        widgets::page()
            .child(widgets::page_header(
                pal,
                self.t("tab_settings"),
                self.t("settings_subtitle"),
            ))
            .child(
                widgets::scroll("settings-scroll").child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .pb(px(8.0))
                        .child(appearance)
                        .child(files)
                        .child(transfer)
                        .child(quality),
                ),
            )
            .child(footer)
    }

    fn settings_group(&self, label: &str, hint: &str) -> gpui::Div {
        let pal = self.pal();
        widgets::panel(pal)
            .flex()
            .flex_col()
            .gap_3()
            .p(px(16.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(self.t(label)),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(pal.muted))
                            .child(self.t(hint)),
                    ),
            )
    }

    fn settings_draft(&self, cx: &Context<Self>) -> crate::settings::Settings {
        let mut draft = self.editing.clone();
        draft.out_dir = self.edit_out.read(cx).content();
        draft.proxy = self.edit_proxy.read(cx).content();
        draft.name_template = self.edit_name_tpl.read(cx).content();
        draft.dir_template = self.edit_dir_tpl.read(cx).content();
        draft
    }

    fn save_settings(&mut self, cx: &mut Context<Self>) {
        self.editing = self.settings_draft(cx);
        let ok = self.editing.save(std::path::Path::new(CONFIG_PATH)).is_ok();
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
        let mut drop = div()
            .flex()
            .flex_col()
            .gap_1()
            .min_w(px(152.0))
            .child(div().text_sm().text_color(rgb(pal.muted)).child(label));
        let display = self.option_label(id, current);
        let btn = div()
            .id(id)
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .px(px(10.0))
            .py(px(7.0))
            .rounded_md()
            .bg(rgb(pal.card_hover))
            .cursor_pointer()
            .hover(move |s| s.bg(rgb(pal.border)))
            .child(display)
            .child(icon("chevron-down", pal.muted, 12.0));
        drop = drop.child(widgets::click(btn, cx, move |this, _, _| {
            this.open_drop = if this.open_drop.as_deref() == Some(id) {
                None
            } else {
                Some(id.into())
            };
        }));
        if self.open_drop.as_deref() == Some(id) {
            let mut items = div().flex().flex_wrap().gap_1();
            for (index, opt) in options.iter().enumerate() {
                let opt = *opt;
                let label = self.option_label(id, opt);
                items = items.child(widgets::chip(
                    (id, index),
                    label,
                    opt == current,
                    pal,
                    cx,
                    move |this, _, _| {
                        apply_dropdown(this, id, opt);
                        this.open_drop = None;
                    },
                ));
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

    fn option_label(&self, id: &str, opt: &str) -> String {
        match (id, opt) {
            ("set_theme", "dark" | "light" | "system") => self.t(opt),
            ("set_lang", "zh") => "简体中文",
            ("set_lang", "en") => "English",
            ("set_qobuz_quality", value) => quality_label(value),
            (_, value) => value,
        }
        .to_owned()
    }

    fn row_field(
        &self,
        label: &str,
        entity: &gpui::Entity<crate::search_input::TextInput>,
    ) -> gpui::Div {
        div()
            .flex()
            .flex_row()
            .gap_2()
            .items_center()
            .child(
                div()
                    .w(px(120.0))
                    .flex_shrink_0()
                    .text_sm()
                    .text_color(rgb(self.pal().muted))
                    .child(SharedString::from(label)),
            )
            .child(div().flex_1().min_w_0().child(entity.clone()))
    }

    /// 第 `which` 个供应商（0 Apple / 1 Qobuz / 2 网易云）的横向拖拽链编辑器。
    fn chain_section(&mut self, cx: &mut Context<Self>, which: usize, source: Source) -> gpui::Div {
        let pal = self.pal();
        let heading = widgets::source_name(self, source);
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

    fn toggle(
        &mut self,
        cx: &mut Context<Self>,
        which: usize,
        label: &str,
        on: bool,
    ) -> gpui::Stateful<gpui::Div> {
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
        "set_qobuz_quality" => this.editing.chain_qobuz = vec![opt.to_owned()],
        _ => {}
    }
}

fn conc_options() -> &'static [&'static str] {
    &["1", "2", "3", "4", "5", "6", "7", "8"]
}
