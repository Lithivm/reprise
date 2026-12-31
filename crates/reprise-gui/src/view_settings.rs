//! 设置页：点击即写回同一份 `reprise.toml`（合并保留 CLI 键）并立即生效。
//! 主题/语言/并发/输出目录/每供应商质量链/cover/lyrics/代理。

use std::path::Path;

use gpui::{Context, InteractiveElement, ParentElement, SharedString, Styled, div, px, rgb};

use crate::RepriseApp;
use crate::i18n::{Lang, quality_label};
use crate::settings::{CONFIG_PATH, resolve_out_dir};
use crate::view_download::sources_capsules;
use crate::widgets::{self, ButtonKind, ChainEdit};
use reprise_runtime::player::EqConfig;
use reprise_runtime::sources::Source;

impl RepriseApp {
    pub fn view_settings(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let pal = self.pal();
        let theme = self.settings.theme.clone();
        let family = self.settings.theme_family.clone();
        let modes: &[&str] = if family == "ayu" {
            &["dark", "light", "mirage", "system"]
        } else {
            &["dark", "light", "system"]
        };
        let segments = self.settings.concurrency.to_string();
        let tracks = self.settings.song_concurrency.to_string();
        let qobuz = self
            .settings
            .chain_qobuz
            .first()
            .cloned()
            .unwrap_or_else(|| "best".into());
        let netease_source = self.settings.netease_source.clone();
        let rg_mode = self.settings.replaygain_mode.clone();
        let rg_preamp = format!("{}", self.settings.replaygain_preamp_db.round() as i32);
        let selected_language = self.settings.language.unwrap_or_else(Lang::from_system);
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
                    this.settings.language = Some(language);
                    this.apply_settings(cx);
                    this.refresh_input_styles(cx);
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
                    .child(self.toggle(cx, 0, self.t("embed_cover"), self.settings.embed_cover))
                    .child(self.toggle(cx, 1, self.t("fetch_lyrics"), self.settings.fetch_lyrics))
                    .child(self.toggle(cx, 2, self.t("overwrite"), self.settings.overwrite)),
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
                    self.settings.replaygain_prevent_clipping,
                )),
            );
        let devices = self
            .settings_group("devices_group", "devices_hint")
            .child(self.apple_devices_body(cx));
        let update = self.update_body(cx);

        // 多声道下混属播放行为，从响度卡片拆出单独成卡（播放分类）。
        let downmix = self
            .settings_group("downmix_group", "downmix_hint")
            .child(
                div().flex().flex_wrap().gap_2().child(self.toggle(
                    cx,
                    4,
                    self.t("downmix_multichannel"),
                    self.settings.downmix_multichannel,
                )),
            );
        // 信号处理（SP-EXT-01）：总开关默认关，关闭时全部 DSP 旁路、比特完美输出不受影响；
        // 淡入淡出与 gapless 在引擎层互斥（fade>0 强制重协商衔接）。
        let fade_opt = self.settings.processing_fade_ms.to_string();
        let processing = self
            .settings_group("processing_group", "processing_hint")
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(self.toggle(
                        cx,
                        8,
                        self.t("processing_enable"),
                        self.settings.processing_enabled,
                    ))
                    .child(self.toggle(
                        cx,
                        9,
                        self.t("processing_gapless"),
                        self.settings.processing_enabled && self.settings.processing_gapless,
                    )),
            )
            .child(
                div().flex().flex_wrap().gap_3().child(self.dropdown(
                    cx,
                    "set_processing_fade",
                    self.t("processing_fade"),
                    processing_fade_options(),
                    &fade_opt,
                )),
            )
            .child(self.eq_row(cx));
        // 跨源搜索启用的平台（过滤条件在搜索页设置，此处只管源开关）；三开关并排一行。
        // 无卡片壳：与其他页的平铺区段一致（标题 + 提示 + 开关行）。
        let mut search_sources = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(self.t("search_sources_group")),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(pal.muted))
                            .child(self.t("search_sources_hint")),
                    ),
            )
            .child(div().flex().items_center().gap_4());
        for (which, source) in [
            (5usize, Source::Apple),
            (6, Source::Qobuz),
            (7, Source::Netease),
        ] {
            search_sources = search_sources.child(self.toggle(
                cx,
                which,
                widgets::source_name(self, source),
                self.sources[which - 5],
            ));
        }

        #[cfg(windows)]
        let playback = Some(self.view_playback_settings(cx));
        #[cfg(not(windows))]
        let playback = None::<gpui::Div>;
        // 单页滚动；更新卡片压轴在最底部。
        let mut content = div().flex().flex_col().gap_3().pb(px(8.0));
        content = content
            .child(appearance)
            .child(network)
            .child(replaygain);
        if let Some(playback) = playback {
            content = content
                .child(playback)
                .child(downmix)
                .child(processing);
        }
        content = content
            .child(files)
            .child(transfer)
            .child(quality)
            .child(devices)
            .child(search_sources)
            .child(update);
        widgets::page().child(widgets::scroll("settings-scroll").child(content))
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

    /// 设置变更后立即写盘生效；输入框内容随取随存，无草稿/保存按钮。
    pub fn apply_settings(&mut self, cx: &mut Context<Self>) {
        self.settings.out_dir = self.edit_out.read(cx).content();
        self.settings.proxy = self.edit_proxy.read(cx).content();
        let resolved = resolve_out_dir(&self.settings.out_dir);
        if resolved != self.settings.out_dir {
            self.settings.out_dir = resolved.clone();
            self.edit_out.update(cx, |t, _| t.set_content(&resolved));
        }
        if let Err(error) = self.settings.save(std::path::Path::new(CONFIG_PATH)) {
            self.toast_error(self.t("save_failed"), error.to_string());
        }
        self.sync_eq();
        cx.notify();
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
            ("set_qobuz_quality", value) => quality_label(self.lang(), value),
            ("set_netease_source", "auto") => self.t("netease_source_auto").to_owned(),
            ("set_netease_source", "official") => self.t("netease_source_official").to_owned(),
            ("set_netease_source", "gd") => self.t("netease_source_gd").to_owned(),
            ("set_replaygain_mode", "off") => self.t("replaygain_off").to_owned(),
            ("set_processing_fade", "0") => self.t("processing_fade_off").to_owned(),
            ("set_processing_fade", value) => format!("{} ms", value),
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
            0 => self.settings.chain_apple.clone(),
            1 => self.settings.chain_qobuz.clone(),
            _ => self.settings.chain_netease.clone(),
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
            self.lang(),
            move |this, cx, edit: ChainEdit| {
                let chain = match which {
                    0 => &mut this.settings.chain_apple,
                    1 => &mut this.settings.chain_qobuz,
                    _ => &mut this.settings.chain_netease,
                };
                let opts = sources_capsules(source);
                widgets::apply_chain_edit(chain, edit, &opts);
                this.apply_settings(cx);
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
        widgets::switch(
            ("settings-toggle", which),
            label.to_owned(),
            on,
            pal,
            self.switch_focus.clone(),
                        cx,
            move |this, _, cx| {
                match which {
                    0 => this.settings.embed_cover = !this.settings.embed_cover,
                    1 => this.settings.fetch_lyrics = !this.settings.fetch_lyrics,
                    2 => this.settings.overwrite = !this.settings.overwrite,
                    3 => {
                        this.settings.replaygain_prevent_clipping =
                            !this.settings.replaygain_prevent_clipping
                    }
                    4 => this.settings.downmix_multichannel = !this.settings.downmix_multichannel,
                    8 => this.settings.processing_enabled = !this.settings.processing_enabled,
                    9 => this.settings.processing_gapless = !this.settings.processing_gapless,
                    10 => this.settings.eq_enabled = !this.settings.eq_enabled,
                    5 | 6 | 7 => {
                        // 跨源搜索源开关：与搜索页共享同一份状态，走搜索态持久化。
                        let index = which - 5;
                        this.sources[index] = !this.sources[index];
                        this.persist_search_state();
                    }
                    _ => this.settings.downmix_multichannel = !this.settings.downmix_multichannel,
                }
                this.apply_settings(cx);
            },
        )
    }

    /// 信号处理卡内的参数 EQ 行：开关 + 编辑参数按钮（弹窗）。
    fn eq_row(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let pal = self.pal();
        div()
            .flex()
            .items_center()
            .gap_3()
            .child(self.toggle(cx, 10, self.t("eq_enable"), self.settings.eq_enabled))
            .child(widgets::text_button(
                "eq-edit-open",
                Some("sliders"),
                self.t("eq_edit"),
                pal,
                ButtonKind::Secondary,
                false,
                cx,
                |this, window, cx| {
                    this.eq_modal = true;
                    this.modal_focus.focus(window, cx);
                    cx.notify();
                },
            ))
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(pal.muted))
                    .child(self.t("eq_hint")),
            )
    }

    /// 设置变更后实时下发 EQ（播放中平滑交叉淡变；总开关关时下发全平坦配置）。
    fn sync_eq(&mut self) {
        let config = if self.settings.processing_enabled {
            self.settings.eq_config()
        } else {
            EqConfig::flat_16()
        };
        self.player.set_eq(config);
    }

    /// 参数 EQ 编辑弹窗：Preamp + 16 段参数表（开关/频点/类型/增益/Q）。
    pub fn render_eq_modal(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let pal = self.pal();
        let close = widgets::icon_button(
            "eq-close",
            "x-mark",
            self.t("close"),
            pal,
            false,
            false,
            cx,
            |this, _, cx| {
                this.eq_modal = false;
                cx.notify();
            },
        );

        // Preamp：整数 dB 下拉（带标题，复用弹窗下拉）。
        let preamp_current = format!("{}", self.settings.eq_preamp_db.round() as i64);
        let preamp_row = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(pal.muted))
                    .child(self.t("eq_preamp")),
            )
            .child(self.dropdown_owned_eq(
                cx,
                "eq_preamp".into(),
                "preamp",
                (-12i64..=12).map(|v| v.to_string()).collect::<Vec<_>>(),
                &preamp_current,
            ));

        // 16 段参数表：单列 16 行（开关/频点/类型/增益/Q），弹窗内滚动。
        let band_row = |this: &mut RepriseApp, cx: &mut Context<Self>, index: usize| {
            let pal = this.pal();
            let freq = eq_freq_key(this.settings.eq_band_freq[index]);
            let gain = format!("{}", this.settings.eq_band_gain_db[index].round() as i64);
            let q = eq_q_key(this.settings.eq_band_q[index]);
            let kind = this.settings.eq_band_kind[index].clone();
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(widgets::checkbox(
                    ("eq-band-check", index as u32),
                    this.settings.eq_band_enabled[index],
                    pal,
                    cx,
                    move |this, _, cx| {
                        this.settings.eq_band_enabled[index] =
                            !this.settings.eq_band_enabled[index];
                        this.apply_settings(cx);
                    },
                ))
                .child(this.dropdown_owned_eq(
                    cx,
                    format!("eq_freq_{index}").into(),
                    "eq_freq",
                    eq_freq_options(),
                    &freq,
                ))
                .child(this.dropdown_owned_eq(
                    cx,
                    format!("eq_kind_{index}").into(),
                    "eq_kind",
                    vec!["lowshelf".to_owned(), "peaking".to_owned(), "highshelf".to_owned()],
                    &kind,

                ))
                .child(this.dropdown_owned_eq(
                    cx,
                    format!("eq_gain_{index}").into(),
                    "eq_gain",
                    (-12i64..=12)
                        .map(|v| v.to_string())
                        .collect::<Vec<_>>(),
                    &gain,
                ))
                .child(this.dropdown_owned_eq(
                    cx,
                    format!("eq_q_{index}").into(),
                    "eq_q",
                    eq_q_options(),
                    &q,
                ))
        };
        let mut rows = div().flex().flex_col().gap_2().child(preamp_row);
        for index in 0..16 {
            rows = rows.child(band_row(self, cx, index));
        }
        let restore = widgets::text_button(
            "eq-restore",
            None,
            self.t("eq_restore"),
            pal,
            ButtonKind::Secondary,
            false,
            cx,
            |this, _, cx| {
                let defaults = crate::settings::Settings::default();
                this.settings.eq_enabled = defaults.eq_enabled;
                this.settings.eq_preamp_db = defaults.eq_preamp_db;
                this.settings.eq_band_enabled = defaults.eq_band_enabled;
                this.settings.eq_band_freq = defaults.eq_band_freq;
                this.settings.eq_band_kind = defaults.eq_band_kind;
                this.settings.eq_band_gain_db = defaults.eq_band_gain_db;
                this.settings.eq_band_q = defaults.eq_band_q;
                this.apply_settings(cx);
            },
        );
        let done = widgets::text_button(
            "eq-done",
            Some("check"),
            self.t("close"),
            pal,
            ButtonKind::Primary,
            false,
            cx,
            |this, _, cx| {
                this.eq_modal = false;
                cx.notify();
            },
        );
        let body = widgets::modal_body(
            widgets::scroll("eq-modal-body").child(rows),
        );
        let panel = widgets::panel(pal)
            .flex()
            .flex_col()
            .w(px(740.0))
            .h(px(560.0))
            .min_h_0()
            .shadow_lg()
            .child(widgets::modal_header(pal, self.t("eq_title"), close))
            .child(body)
            .child(widgets::modal_footer(pal, Some(restore), [done]));
        widgets::modal_base(pal, &self.modal_focus, panel).on_key_down(
            cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    this.eq_modal = false;
                    cx.notify();
                }
            }),
        )
    }

    /// 弹窗内下拉：动态 id + 共享浮层（apply_dropdown 统一处理写入）。
    fn dropdown_owned_eq(
        &mut self,
        cx: &mut Context<Self>,
        id: SharedString,
        group: &'static str,
        options: Vec<String>,
        current: &str,
    ) -> gpui::Div {
        let pal = self.pal();
        let labels: Vec<(String, String)> = options
            .iter()
            .map(|key| (key.clone(), self.eq_option_label(group, key)))
            .collect();
        div().child(widgets::dropdown_owned(
            cx,
            pal,
            id,
            current,
            labels,
            apply_dropdown,
        ))
    }

    fn eq_option_label(&self, group: &str, key: &str) -> String {
        match group {
            "eq_freq" => eq_freq_label(key),
            "eq_kind" => match key {
                "lowshelf" => self.t("eq_kind_lowshelf").to_owned(),
                "highshelf" => self.t("eq_kind_highshelf").to_owned(),
                _ => self.t("eq_kind_peaking").to_owned(),
            },
            "eq_q" => eq_q_label(key),
            _ => key.to_owned(),
        }
    }
}

fn apply_dropdown(this: &mut RepriseApp, cx: &mut Context<RepriseApp>, id: &str, opt: &str) {
    let theme_changed = matches!(id, "set_theme" | "set_theme_family");
    match id {
        "set_theme_family" => {
            this.settings.theme_family = opt.to_owned();
            if opt != "ayu" && this.settings.theme == "mirage" {
                this.settings.theme = "dark".into();
            }
        }
        "set_theme" => this.settings.theme = opt.to_owned(),
        "set_conc" => this.settings.concurrency = opt.parse().unwrap_or(4),
        "set_song_conc" => this.settings.song_concurrency = opt.parse().unwrap_or(4),
        "set_qobuz_quality" => this.settings.chain_qobuz = vec![opt.to_owned()],
        "set_netease_source" => this.settings.netease_source = opt.to_owned(),
        "set_replaygain_mode" => this.settings.replaygain_mode = opt.to_owned(),
        "set_processing_fade" => {
            this.settings.processing_fade_ms = opt.parse().unwrap_or(0);
        }
        "set_replaygain_preamp" => {
            this.settings.replaygain_preamp_db = opt.parse().unwrap_or(0.0);
        }
        "eq_preamp" => {
            this.settings.eq_preamp_db = opt.parse().unwrap_or(0.0) as f64;
        }
        id if id.starts_with("eq_freq_") => {
            if let Ok(index) = id["eq_freq_".len()..].parse::<usize>() {
                if index < 16 {
                    this.settings.eq_band_freq[index] = opt.parse().unwrap_or(0.0);
                }
            }
        }
        id if id.starts_with("eq_kind_") => {
            if let Ok(index) = id["eq_kind_".len()..].parse::<usize>() {
                if index < 16 {
                    this.settings.eq_band_kind[index] = opt.to_owned();
                }
            }
        }
        id if id.starts_with("eq_gain_") => {
            if let Ok(index) = id["eq_gain_".len()..].parse::<usize>() {
                if index < 16 {
                    this.settings.eq_band_gain_db[index] = opt.parse().unwrap_or(0.0);
                }
            }
        }
        id if id.starts_with("eq_q_") => {
            if let Ok(index) = id["eq_q_".len()..].parse::<usize>() {
                if index < 16 {
                    this.settings.eq_band_q[index] = opt.parse().unwrap_or(1.1);
                }
            }
        }
        _ => {}
    }
    this.apply_settings(cx);
    if theme_changed {
        this.refresh_input_styles(cx);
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

fn processing_fade_options() -> &'static [&'static str] {
    &["0", "50", "100", "250", "500"]
}

/// ISO 266 1/3 倍频程中心频率序列（20 Hz–20 kHz，与 EQ 引擎默认 16 段同源）。
fn eq_freq_options() -> Vec<String> {
    [
        "20", "25", "31.5", "40", "50", "63", "80", "100", "125", "160", "200", "250", "315",
        "400", "500", "630", "800", "1000", "1250", "1600", "2000", "2500", "3150", "4000",
        "5000", "6300", "8000", "10000", "12500", "16000", "20000",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

/// 频点 key 归一化（与 eq_freq_options 的字符串格式一致，否则下拉无法匹配当前值）。
fn eq_freq_key(freq: f64) -> String {
    let mut best = (f64::INFINITY, "1000".to_owned());
    for key in eq_freq_options() {
        let value = key.parse::<f64>().unwrap_or(0.0);
        let diff = (value - freq).abs();
        if diff < best.0 {
            best = (diff, key);
        }
    }
    best.1
}

fn eq_freq_label(key: &str) -> String {
    format!("{} Hz", key)
}

/// Q 选项（key 与值同格式，保留两位以内小数）。
fn eq_q_options() -> Vec<String> {
    ["0.5", "0.71", "1", "1.1", "1.41", "2", "4"]
        .iter()
        .map(|s| s.to_string())
        .collect()
}

fn eq_q_key(q: f64) -> String {
    let rounded = (q * 100.0).round() / 100.0;
    let exact = format!("{}", rounded);
    let trimmed = exact.trim_end_matches('0').trim_end_matches('.');
    eq_q_options()
        .into_iter()
        .find(|key| key.parse::<f64>().is_ok_and(|v| (v - rounded).abs() < 0.005))
        .unwrap_or_else(|| trimmed.to_string())
}

fn eq_q_label(key: &str) -> String {
    key.to_string()
}
