//! 设置页：草稿（`editing`）表单，保存写回同一份 `reprise.toml`（合并保留 CLI 键）。
//! 主题/语言/并发/输出目录/每供应商质量链/cover/lyrics/代理。

use std::path::Path;

use gpui::{ClipboardItem, Context, InteractiveElement, ParentElement, SharedString, Styled, div, px, rgb};

use crate::RepriseApp;
use crate::i18n::Lang;
use crate::settings::{CONFIG_PATH, resolve_out_dir};
use crate::view_download::{quality_label, sources_capsules};
use crate::widgets::{self, ChainEdit};
use reprise_runtime::sources::Source;

impl RepriseApp {
    pub fn view_settings(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let pal = self.pal();
        let theme = self.editing.theme.clone();
        let family = self.editing.theme_family.clone();
        let modes: &[&str] = if family == "ayu" {
            &["dark", "light", "mirage", "system"]
        } else {
            &["dark", "light", "system"]
        };
        let segments = self.editing.concurrency.to_string();
        let tracks = self.editing.song_concurrency.to_string();
        let qobuz = self
            .editing
            .chain_qobuz
            .first()
            .cloned()
            .unwrap_or_else(|| "best".into());
        let netease_source = self.editing.netease_source.clone();
        let rg_mode = self.editing.replaygain_mode.clone();
        let rg_preamp = format!("{}", self.editing.replaygain_preamp_db.round() as i32);
        let selected_language = self.editing.language.unwrap_or_else(Lang::from_system);
        let mut language_switch = div()
            .flex()
            .rounded_full()
            .bg(rgb(pal.card_hover))
            .p(px(3.0));
        for (id, label, language) in [(0u32, "中文", Lang::Zh), (1u32, "EN", Lang::En)] {
            let selected = selected_language == language;
            language_switch = language_switch.child(widgets::click(
                div()
                    .id(("settings-language", id))
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(54.0))
                    .h(px(26.0))
                    .rounded_full()
                    .text_sm()
                    .bg(rgb(if selected { pal.focus_accent() } else { pal.card_hover }))
                    .text_color(rgb(if selected { pal.accent_fg } else { pal.fg }))
                    .child(label),
                cx,
                move |this, _, cx| {
                    this.editing.language = Some(language);
                    cx.notify();
                },
            ));
        }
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
                        "set_theme_family",
                        self.t("theme_family"),
                        &[
                            "nethub",
                            "jetbrains",
                            "jetbrains-islands",
                            "one",
                            "ayu",
                            "tokyo-night",
                            "catppuccin",
                            "nord",
                            "gruvbox",
                        ],
                        &family,
                    ))
                    .child(self.dropdown(cx, "set_theme", self.t("theme"), modes, &theme))
                    .child(div().flex().flex_col().gap_1()
                        .child(div().text_sm().child(self.t("language")))
                        .child(language_switch)),
            );
        let out_row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .child(
                div()
                    .w(px(120.0))
                    .flex_shrink_0()
                    .text_sm()
                    .text_color(rgb(pal.muted))
                    .child(self.t("out_dir")),
            )
            .child(div().flex_1().min_w_0().child(self.edit_out.clone()))
            .child(widgets::icon_button(
                "settings-out-browse",
                "folder-open",
                self.t("browse"),
                pal,
                false,
                self.picking_dir,
                cx,
                |this, _, cx| this.pick_out_dir(cx),
            ))
            .child(widgets::icon_button(
                "settings-out-open",
                "arrow-right-on-rectangle",
                self.t("open_dir"),
                pal,
                false,
                false,
                cx,
                |this, _, cx| {
                    let path = this.edit_out.read(cx).content();
                    Self::open_dir(&path);
                },
            ));
        let files = self
            .settings_group("files_group", "files_hint")
            .child(out_row)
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
            );
        // 网络卡片：代理单独成卡（不再挤在“连接与并发”里）。
        let network = self
            .settings_group("network_group", "network_hint")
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
            .child(self.chain_section(cx, 2, Source::Netease))
            .child(self.dropdown(
                cx,
                "set_netease_source",
                self.t("netease_source_group"),
                &["auto", "official", "gd"],
                &netease_source,
            ));
        let replaygain = self
            .settings_group("replaygain_group", "replaygain_hint")
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_start()
                    .gap_3()
                    .child(self.dropdown(
                        cx,
                        "set_replaygain_mode",
                        self.t("replaygain_mode"),
                        &["off", "track", "album"],
                        &rg_mode,
                    ))
                    .child(self.dropdown(
                        cx,
                        "set_replaygain_preamp",
                        self.t("replaygain_preamp"),
                        replaygain_preamp_options(),
                        &rg_preamp,
                    )),
            )
            .child(
                div().flex().flex_wrap().gap_2().child(self.toggle(
                    cx,
                    3,
                    self.t("replaygain_prevent_clipping"),
                    self.editing.replaygain_prevent_clipping,
                )),
            );
        let devices = self
            .settings_group("devices_group", "devices_hint")
            .child(self.apple_devices_body(cx));
        let update = self.update_body(cx);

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
            Some(true) if self.settings_draft(cx) == self.settings => {
                (self.t("saved").to_owned(), pal.ok)
            }
            Some(false) => (
                match self.settings_save_error.as_deref() {
                    Some(error) if !error.is_empty() => {
                        format!("{}: {error}", self.t("save_failed"))
                    }
                    _ => self.t("save_failed").to_owned(),
                },
                pal.danger,
            ),
            _ => (self.t("settings_save_hint").to_owned(), pal.muted),
        };
        let mut status_row = div()
            .flex()
            .items_center()
            .gap_2()
            .px(px(4.0))
            .text_sm()
            .text_color(rgb(color))
            .child(status);
        if self.settings_saved == Some(false) {
            let key = "settings-save-error";
            let copied = self.copied_error.as_deref() == Some(key);
            let label = if copied {
                self.t("error_copied")
            } else {
                self.t("copy_error")
            };
            let copy_text = self
                .settings_save_error
                .clone()
                .unwrap_or_else(|| self.t("save_failed").to_owned());
            status_row = status_row.child(widgets::chip(
                "settings-save-error-copy",
                label,
                false,
                pal,
                cx,
                move |this, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copy_text.clone()));
                    this.copied_error = Some("settings-save-error".to_owned());
                    cx.notify();
                },
            ));
        }
        let footer = widgets::panel(pal)
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .p(px(10.0))
            .flex_shrink_0()
            .child(status_row)
            .child(save);
        #[cfg(windows)]
        let playback = Some(self.view_playback_settings(cx));
        #[cfg(not(windows))]
        let playback = None::<gpui::Div>;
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
                        .children(playback)
                        .child(replaygain)
                        .child(appearance)
                        .child(files)
                        .child(transfer)
                        .child(network)
                        .child(quality)
                        .child(devices)
                        .child(update),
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
        draft
    }

    fn save_settings(&mut self, cx: &mut Context<Self>) {
        self.editing = self.settings_draft(cx);
        let resolved = resolve_out_dir(&self.editing.out_dir);
        if resolved != self.editing.out_dir {
            self.editing.out_dir = resolved.clone();
            self.edit_out.update(cx, |t, _| t.set_content(&resolved));
        }
        match self.editing.save(std::path::Path::new(CONFIG_PATH)) {
            Ok(()) => {
                self.settings_save_error = None;
                self.settings_saved = Some(true);
                self.settings = self.editing.clone();
                self.refresh_input_styles(cx);
                self.toast_success(self.t("saved"));
            }
            Err(error) => {
                let message = error.to_string();
                self.toast_error(self.t("save_failed"), message.clone());
                self.settings_save_error = Some(message);
                self.settings_saved = Some(false);
            }
        }
    }

    /// 原生 Windows 文件夹选择器（后台线程，结果经 UiEvent 回 UI）。
    fn pick_out_dir(&mut self, cx: &mut Context<Self>) {
        if self.picking_dir {
            return;
        }
        self.picking_dir = true;
        let current = self.edit_out.read(cx).content();
        let tx = self.events_tx.clone();
        std::thread::spawn(move || {
            let mut dialog = rfd::FileDialog::new();
            let path = Path::new(&current);
            if path.is_dir() {
                dialog = dialog.set_directory(path);
            } else if let Some(parent) = path.parent().filter(|p| p.is_dir()) {
                dialog = dialog.set_directory(parent);
            }
            let picked = dialog.pick_folder().map(|p| p.display().to_string());
            let _ = tx.send(crate::UiEvent::OutDirPicked(picked));
        });
        cx.notify();
    }

    /// 用资源管理器打开目录（不存在时退到最近存在的祖先目录）。
    fn open_dir(path: &str) {
        let mut dir = Path::new(path);
        while !dir.is_dir() {
            match dir.parent() {
                Some(parent) if !parent.as_os_str().is_empty() => dir = parent,
                _ => {
                    dir = Path::new(".");
                    break;
                }
            }
        }
        let _ = std::process::Command::new("explorer").arg(dir).spawn();
    }

    /// 通过共享浮层选择设置值。
    fn dropdown(
        &mut self,
        cx: &mut Context<Self>,
        id: &'static str,
        label: &'static str,
        options: &'static [&'static str],
        current: &str,
    ) -> gpui::Div {
        let pal = self.pal();
        let options = options
            .iter()
            .map(|&key| (key, self.option_label(id, key)))
            .collect();
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().text_sm().text_color(rgb(pal.muted)).child(label))
            .child(widgets::dropdown(
                cx,
                pal,
                id,
                current,
                options,
                apply_dropdown,
            ))
    }

    fn option_label(&self, id: &str, opt: &str) -> String {
        match (id, opt) {
            ("set_theme", "dark" | "light" | "system") => self.t(opt).to_owned(),
            ("set_theme", "mirage") => "Mirage".to_owned(),
            ("set_theme_family", "jetbrains") => "JetBrains".to_owned(),
            ("set_theme_family", "jetbrains-islands") => "JetBrains Islands".to_owned(),
            ("set_theme_family", "one") => "One".to_owned(),
            ("set_theme_family", "ayu") => "Ayu".to_owned(),
            ("set_theme_family", "tokyo-night") => "Tokyo Night".to_owned(),
            ("set_theme_family", "catppuccin") => "Catppuccin".to_owned(),
            ("set_theme_family", "nord") => "Nord".to_owned(),
            ("set_theme_family", "gruvbox") => "Gruvbox".to_owned(),
            ("set_theme_family", "nethub") => "Default".to_owned(),
            ("set_qobuz_quality", value) => quality_label(value).to_owned(),
            ("set_netease_source", "auto") => self.t("netease_source_auto").to_owned(),
            ("set_netease_source", "official") => self.t("netease_source_official").to_owned(),
            ("set_netease_source", "gd") => self.t("netease_source_gd").to_owned(),
            ("set_replaygain_mode", "off") => self.t("replaygain_off").to_owned(),
            ("set_replaygain_mode", "track") => self.t("replaygain_track").to_owned(),
            ("set_replaygain_mode", "album") => self.t("replaygain_album").to_owned(),
            ("set_replaygain_preamp", value) => {
                let db: i32 = value.parse().unwrap_or(0);
                if db > 0 {
                    format!("+{db} dB")
                } else {
                    format!("{db} dB")
                }
            }
            (_, value) => value.to_owned(),
        }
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
                2 => this.editing.overwrite = !this.editing.overwrite,
                _ => {
                    this.editing.replaygain_prevent_clipping =
                        !this.editing.replaygain_prevent_clipping
                }
            },
        )
    }
}

fn apply_dropdown(this: &mut RepriseApp, id: &str, opt: &str) {
    match id {
        "set_theme_family" => {
            this.editing.theme_family = opt.to_owned();
            if opt != "ayu" && this.editing.theme == "mirage" {
                this.editing.theme = "dark".into();
            }
        }
        "set_theme" => this.editing.theme = opt.to_owned(),
        "set_conc" => this.editing.concurrency = opt.parse().unwrap_or(4),
        "set_song_conc" => this.editing.song_concurrency = opt.parse().unwrap_or(4),
        "set_qobuz_quality" => this.editing.chain_qobuz = vec![opt.to_owned()],
        "set_netease_source" => this.editing.netease_source = opt.to_owned(),
        "set_replaygain_mode" => this.editing.replaygain_mode = opt.to_owned(),
        "set_replaygain_preamp" => {
            this.editing.replaygain_preamp_db = opt.parse().unwrap_or(0.0);
        }
        _ => {}
    }
}

fn conc_options() -> &'static [&'static str] {
    &["1", "2", "3", "4", "5", "6", "7", "8"]
}

fn replaygain_preamp_options() -> &'static [&'static str] {
    &[
        "-12", "-11", "-10", "-9", "-8", "-7", "-6", "-5", "-4", "-3", "-2", "-1", "0", "1", "2",
        "3", "4", "5", "6", "7", "8", "9", "10", "11", "12",
    ]
}
