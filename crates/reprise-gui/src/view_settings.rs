//! 设置页：点击即写回同一份 `reprise.toml`（合并保留 CLI 键）并立即生效。
//! 主题/语言/并发/输出目录/每供应商质量链/cover/lyrics/代理。

use std::path::Path;

use gpui::prelude::FluentBuilder;
use gpui::{
    Bounds, Context, DispatchPhase, Edges, FontWeight, InteractiveElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, PathBuilder, Pixels,
    SharedString, Styled, div, fill, linear_color_stop, linear_gradient, point, px, relative, rgb,
    rgba, size, canvas,
};

use crate::RepriseApp;
use crate::i18n::{Lang, quality_label};
use crate::settings::{CONFIG_PATH, resolve_out_dir};
use crate::view_download::sources_capsules;
use crate::widgets::{self, ChainEdit};
use reprise_runtime::player::{BiquadCoeffs, EqBandKind, EqConfig, rbj_coefficients};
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
                    .bg(rgb(if selected { pal.fg } else { pal.card_hover }))
                    .text_color(rgb(if selected { pal.bg } else { pal.fg }))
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
        let accent = self.accent_section(cx);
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
        // 信号处理卡（重排）：总开关行 + 播放行为区（无缝/淡入淡出）+ 均衡器区；
        // 总开关关时两区整体灰化（禁用关系可视化，不再靠用户记规则）。
        let fade_opt = self.settings.processing_fade_ms.to_string();
        let processing = {
            let enabled = self.settings.processing_enabled;
            let behavior = div()
                .flex()
                .flex_col()
                .gap_3()
                .child(self.toggle(
                    cx,
                    9,
                    self.t("processing_gapless"),
                    self.settings.processing_gapless,
                ))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(div().text_sm().child(self.t("processing_fade")))
                        .child(widgets::dropdown(
                            cx,
                            pal,
                            "set_processing_fade",
                            &fade_opt,
                            processing_fade_options()
                                .iter()
                                .map(|&key| (key, key.to_string()))
                                .collect(),
                            apply_dropdown,
                        )),
                );
            let behavior = if enabled {
                behavior
            } else {
                behavior.opacity(0.45)
            };
            self.settings_group("processing_group", "processing_hint")
                .child(self.toggle(cx, 8, self.t("processing_enable"), enabled))
                .child(behavior)
                .child(self.eq_row(cx))
        };
        // 跨源搜索启用的平台（过滤条件在搜索页设置，此处只管源开关）；三开关并排一行。
        // 与其他设置项一致包卡片壳。
        let mut search_sources = self.settings_group("search_sources_group", "search_sources_hint")
            // 三个源开关横向并排（窄窗口可换行）。
            .child(
                {
                    let mut row = div().flex().flex_wrap().items_center().gap_6();
                    for (which, source) in [
                        (5usize, Source::Apple),
                        (6, Source::Qobuz),
                        (7, Source::Netease),
                    ] {
                        row = row.child(self.toggle(
                            cx,
                            which,
                            widgets::source_name(self, source),
                            self.sources[which - 5],
                        ));
                    }
                    row
                },
            );

        #[cfg(windows)]
        let playback = Some(self.view_playback_settings(cx));
        #[cfg(not(windows))]
        let playback = None::<gpui::Div>;
        // 单页滚动；更新卡片压轴在最底部。
        let mut content = div().flex().flex_col().gap_3().pb(px(8.0));
        content = content
            .child(appearance)
            .child(accent)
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

    // ---- 整套配色编辑器（自绘取色器，交互形态参考 gpui-kit ColorPicker 演示卡）----

    /// 配色区块：主题色快捷色圆行 + 逐 token 卡片网格 + 展开的取色卡 + 全部重置。
    fn accent_section(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let pal = self.pal();
        let mut group = self.settings_group("palette", "palette_hint");
        // 主题色快捷色圆行：直接写 overrides["accent"]。
        let mut row = div().flex().flex_wrap().items_center().gap_2();
        let accent_current = self
            .settings
            .palette_overrides
            .get("accent")
            .copied()
            .unwrap_or(pal.accent);
        for (index, preset) in crate::accent_picker::PRESETS.iter().enumerate() {
            let color = *preset;
            let selected = accent_current == color;
            row = row.child(widgets::click(
                div()
                    .id(("accent-preset", index))
                    .w(px(22.0))
                    .h(px(22.0))
                    .rounded_full()
                    .bg(rgb(color))
                    .border_2()
                    .border_color(rgb(if selected { pal.fg } else { pal.card }))
                    .when(selected, |el| el.shadow_sm()),
                cx,
                move |this, _, cx| this.set_palette_token("accent".to_owned(), color, cx),
            ));
        }
        row = row.child(widgets::click(
            div()
                .id("accent-current")
                .w(px(26.0))
                .h(px(26.0))
                .rounded_full()
                .bg(rgb(accent_current))
                .border_2()
                .border_color(rgb(if self.palette_picker.is_some() {
                    pal.fg
                } else {
                    pal.card
                }))
                .shadow_sm(),
            cx,
            |this, _, cx| this.toggle_palette_picker("accent".to_owned(), cx),
        ));
        if !self.settings.palette_overrides.is_empty() {
            row = row.child(widgets::click(
                div()
                    .id("palette-reset-all")
                    .flex()
                    .items_center()
                    .px(px(10.0))
                    .h(px(24.0))
                    .rounded(px(12.0))
                    .text_sm()
                    .text_color(rgb(pal.accent_text))
                    .bg(rgb(pal.accent_soft))
                    .child(self.t("palette_reset_all")),
                cx,
                |this, _, cx| {
                    this.settings.palette_overrides.clear();
                    this.palette_picker = None;
                    this.apply_settings(cx);
                    this.refresh_input_styles(cx);
                },
            ));
        }
        group = group.child(row);
        // 逐 token 卡片网格：名称 + 色块（色块展示当前生效值）。
        let effective = pal;
        let mut grid = div().flex().flex_wrap().gap_2();
        for (index, (key, _)) in crate::accent_picker::TOKENS.iter().enumerate() {
            let color = palette_field(&effective, key);
            let selected = self
                .palette_picker
                .as_ref()
                .is_some_and(|(selected_key, _)| selected_key == key);
            grid = grid.child(widgets::click(
                div()
                    .id(("palette-token", index))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px(px(10.0))
                    .h(px(30.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(rgb(if selected { effective.fg } else { effective.border }))
                    .bg(rgb(if selected {
                        effective.card_hover
                    } else {
                        effective.card
                    }))
                    .text_sm()
                    .text_color(rgb(effective.fg))
                    .child(self.t(&format!("pal_{key}")))
                    .child(
                        div()
                            .w(px(16.0))
                            .h(px(16.0))
                            .rounded(px(4.0))
                            .bg(rgb(color))
                            .border_1()
                            .border_color(rgb(effective.border)),
                    ),
                cx,
                move |this, _, cx| this.toggle_palette_picker((*key).to_owned(), cx),
            ));
        }
        group = group.child(grid);
        // 取色卡：绑定到当前选中的 token（gpui-kit 演示卡形态：大色块 + hex 行）。
        if let Some((key, picker)) = self.palette_picker.clone() {
            group = group.child(self.accent_card(&key, picker, cx));
        }
        group
    }

    /// 取色卡：SV 大卡 + 色相条 + hex 读数 + 重置此项 + 完成。
    fn accent_card(
        &mut self,
        key: &str,
        picker: crate::accent_picker::AccentPicker,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let pal = self.pal();
        let (r, g, b) = crate::accent_picker::hsv_to_rgb(picker.hue, picker.sat, picker.val);
        let color_hex = (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b);
        let key_for_reset = key.to_owned();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .w(px(248.0))
            .p(px(10.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(rgb(pal.border))
            .bg(rgb(pal.card))
            .child(self.accent_sv_area(picker, cx))
            .child(self.accent_hue_area(picker, cx))
            .child(
                div()
                    .w_full()
                    .h(px(64.0))
                    .rounded(px(6.0))
                    .bg(rgb(color_hex))
                    .border_1()
                    .border_color(rgb(pal.border)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(pal.muted))
                            .child(format!("#{}", picker.hex())),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(widgets::click(
                                div()
                                    .id("palette-reset-item")
                                    .flex()
                                    .items_center()
                                    .px(px(10.0))
                                    .h(px(24.0))
                                    .rounded(px(12.0))
                                    .text_sm()
                                    .text_color(rgb(pal.muted))
                                    .bg(rgb(pal.card_hover))
                                    .child(self.t("palette_reset_item")),
                                cx,
                                move |this, _, cx| {
                                    this.settings.palette_overrides.remove(&key_for_reset);
                                    this.palette_picker = None;
                                    this.apply_settings(cx);
                                    this.refresh_input_styles(cx);
                                },
                            ))
                            .child(widgets::click(
                                div()
                                    .id("accent-close")
                                    .flex()
                                    .items_center()
                                    .px(px(10.0))
                                    .h(px(24.0))
                                    .rounded(px(12.0))
                                    .text_sm()
                                    .text_color(rgb(pal.accent_fg))
                                    .bg(rgb(pal.accent))
                                    .child(self.t("accent_close")),
                                cx,
                                |this, _, cx| this.toggle_palette_picker(String::new(), cx),
                            )),
                    ),
            )
    }

    /// SV 面板：底色为纯 hue 色，上叠「白→透明」（饱和度）与「透明→黑」（明度）两渐变。
    fn accent_sv_area(
        &mut self,
        picker: crate::accent_picker::AccentPicker,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let pal = self.pal();
        let (r, g, b) = crate::accent_picker::hsv_to_rgb(picker.hue, 1.0, 1.0);
        let hue_hex = (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b);
        let bounds_rc = std::rc::Rc::clone(&self.accent_sv_bounds);
        let mut area = div()
            .id("accent-sv")
            .relative()
            .w_full()
            .h(px(140.0))
            .rounded(px(6.0))
            .overflow_hidden()
            .cursor_pointer()
            .bg(rgb(hue_hex))
            .border_1()
            .border_color(rgb(pal.border))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    this.accent_sv_pick(event.position, cx);
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if event.dragging() {
                    this.accent_sv_pick(event.position, cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| this.persist_accent(cx)),
            )
            // bounds 捕获：prepaint 时记录元素 bounds，事件换算局部坐标用
            .child(
                canvas(
                    {
                        let rc = std::rc::Rc::clone(&bounds_rc);
                        move |bounds, _, _| {
                            *rc.borrow_mut() = Some(bounds);
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .child(div().absolute().inset_0().bg(linear_gradient(
                90.0,
                linear_color_stop(rgba(0xff_ff_ff_ff), 0.0),
                linear_color_stop(rgba(0xff_ff_ff_00), 1.0),
            )))
            .child(div().absolute().inset_0().bg(linear_gradient(
                180.0,
                linear_color_stop(rgba(0x00_00_00_00), 0.0),
                linear_color_stop(rgba(0x00_00_00_ff), 1.0),
            )));
        if let Some(bounds) = *bounds_rc.borrow() {
            let left = picker.sat * f32::from(bounds.size.width);
            let top = (1.0 - picker.val) * f32::from(bounds.size.height);
            area = area.child(
                div()
                    .absolute()
                    .left(px(left - 7.0))
                    .top(px(top - 7.0))
                    .w(px(14.0))
                    .h(px(14.0))
                    .rounded_full()
                    .border_2()
                    .border_color(rgb(0xffffff))
                    .shadow_sm(),
            );
        }
        area
    }

    /// 色相条：6 段渐变拼接（gpui 线性渐变每段仅支持两端 stop）。
    fn accent_hue_area(
        &mut self,
        picker: crate::accent_picker::AccentPicker,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let pal = self.pal();
        let bounds_rc = std::rc::Rc::clone(&self.accent_hue_bounds);
        let mut strip = div()
            .id("accent-hue")
            .relative()
            .flex()
            .w_full()
            .h(px(12.0))
            .rounded_full()
            .overflow_hidden()
            .cursor_pointer()
            .border_1()
            .border_color(rgb(pal.border))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    this.accent_hue_pick(event.position, cx);
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if event.dragging() {
                    this.accent_hue_pick(event.position, cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| this.persist_accent(cx)),
            )
            .child(
                canvas(
                    {
                        let rc = std::rc::Rc::clone(&bounds_rc);
                        move |bounds, _, _| {
                            *rc.borrow_mut() = Some(bounds);
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            );
        for segment in 0..crate::accent_picker::HUE_SEGMENTS {
            let from = crate::accent_picker::hsv_to_rgb((segment * 60) as f32, 1.0, 1.0);
            let to = crate::accent_picker::hsv_to_rgb(((segment + 1) * 60) as f32, 1.0, 1.0);
            let from_hex = (u32::from(from.0) << 16) | (u32::from(from.1) << 8) | u32::from(from.2);
            let to_hex = (u32::from(to.0) << 16) | (u32::from(to.1) << 8) | u32::from(to.2);
            strip = strip.child(
                div()
                    .flex_1()
                    .h_full()
                    .bg(linear_gradient(
                        90.0,
                        linear_color_stop(rgba(from_hex << 8 | 0xff), 0.0),
                        linear_color_stop(rgba(to_hex << 8 | 0xff), 1.0),
                    )),
            );
        }
        if let Some(bounds) = *bounds_rc.borrow() {
            let left = picker.hue / 360.0 * f32::from(bounds.size.width);
            strip = strip.child(
                div()
                    .absolute()
                    .left(px(left - 5.0))
                    .top(px(0.0))
                    .w(px(10.0))
                    .h_full()
                    .rounded_full()
                    .border_2()
                    .border_color(rgb(0xffffff))
                    .shadow_sm(),
            );
        }
        strip
    }

    fn accent_sv_pick(&mut self, position: gpui::Point<Pixels>, cx: &mut Context<Self>) {
        let Some((key, picker)) = self.palette_picker.as_mut() else {
            return;
        };
        let Some(bounds) = *self.accent_sv_bounds.borrow() else {
            return;
        };
        let local = position - bounds.origin;
        picker.sat = (f32::from(local.x) / f32::from(bounds.size.width).max(1.0)).clamp(0.0, 1.0);
        picker.val =
            1.0 - (f32::from(local.y) / f32::from(bounds.size.height).max(1.0)).clamp(0.0, 1.0);
        self.settings
            .palette_overrides
            .insert(key.clone(), picker.rgb());
        cx.notify();
    }

    fn accent_hue_pick(&mut self, position: gpui::Point<Pixels>, cx: &mut Context<Self>) {
        let Some((key, picker)) = self.palette_picker.as_mut() else {
            return;
        };
        let Some(bounds) = *self.accent_hue_bounds.borrow() else {
            return;
        };
        let local = position - bounds.origin;
        picker.hue =
            (f32::from(local.x) / f32::from(bounds.size.width).max(1.0)).clamp(0.0, 0.9999) * 360.0;
        self.settings
            .palette_overrides
            .insert(key.clone(), picker.rgb());
        cx.notify();
    }

    /// 写单个 token 覆盖并持久化（色圆/预设点击路径）。
    fn set_palette_token(&mut self, key: String, rgb_value: u32, cx: &mut Context<Self>) {
        self.settings
            .palette_overrides
            .insert(key, rgb_value & 0xffffff);
        self.apply_settings(cx);
        self.refresh_input_styles(cx);
    }

    /// 取色过程只刷新 UI 不落盘；释放鼠标或收起卡片时写盘。
    fn persist_accent(&mut self, cx: &mut Context<Self>) {
        self.apply_settings(cx);
        self.refresh_input_styles(cx);
    }

    /// 展开/收起取色卡；传不同 token 切换目标，传相同 token 收起。
    fn toggle_palette_picker(&mut self, key: String, cx: &mut Context<Self>) {
        if let Some((open_key, _)) = self.palette_picker.as_ref() {
            if *open_key == key {
                self.palette_picker = None;
                self.persist_accent(cx);
                return;
            }
        }
        if key.is_empty() {
            self.palette_picker = None;
            self.persist_accent(cx);
            return;
        }
        let effective = self.pal();
        let seed = self
            .settings
            .palette_overrides
            .get(&key)
            .copied()
            .unwrap_or_else(|| palette_field(&effective, &key));
        self.palette_picker = Some((key, crate::accent_picker::AccentPicker::from_rgb(seed)));
        cx.notify();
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
    /// 信号处理卡内的参数 EQ 区：开关 + 响应曲线编辑器 + 选中段参数行
    /// （参考 Roon DSP「上曲线下参数」布局；直接铺在卡片上，不折叠弹窗）。
    fn eq_row(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let pal = self.pal();
        let eq_on = self.settings.eq_enabled;
        // 曲线 + 参数区：EQ 关时整体灰化（开关本身保持正常亮度）。
        let body = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(self.eq_curve_editor(cx))
            .child(self.eq_band_params(cx));
        let body = if eq_on { body } else { body.opacity(0.45) };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(self.toggle(cx, 10, self.t("eq_enable"), eq_on))
                    .child(widgets::ghost_icon_button(
                        "eq-restore",
                        "arrow-path",
                        self.t("eq_restore"),
                        pal,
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
                            this.eq_selected = 0;
                            this.apply_settings(cx);
                        },
                    )),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(pal.muted))
                    .child(self.t("eq_hint")),
            )
            .child(body)
    }

    /// 响应曲线编辑器：canvas 画网格/级联响应曲线/段圆点；
    /// 点击圆点选中段，拖拽横向改频点（log 轴）、纵向改增益；拖拽实时下发、松手写盘。
    fn eq_curve_editor(&mut self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let pal = self.pal();
        let enabled = self.settings.eq_enabled;
        let selected = self.eq_selected.min(15);
        let bands: Vec<EqCurveBand> = (0..16)
            .map(|index| EqCurveBand {
                freq: self.settings.eq_band_freq[index],
                gain_db: self.settings.eq_band_gain_db[index],
                kind: EqBandKind::from_key(&self.settings.eq_band_kind[index])
                    .unwrap_or(EqBandKind::Peaking),
                q: self.settings.eq_band_q[index],
                band_enabled: self.settings.eq_band_enabled[index],
                color: eq_band_color(index),
                selected: index == selected,
            })
            .collect();
        let measure = std::rc::Rc::new(std::cell::Cell::new(Bounds::<Pixels>::default()));
        let track = measure.clone();
        let track_r = measure.clone();
        let paint_bands = bands.clone();
        let hit_bands = bands.clone();
        let grid_color = pal.border;
        let zero_color = pal.muted;
        let curve_color = pal.fg;
        let canvas_bg = pal.card_hover;
        let move_cursor = {
            let track = measure.clone();
            cx.listener(move |this, event: &MouseMoveEvent, window, cx| {
                if this.eq_drag.is_none() {
                    return;
                }
                if event.pressed_button != Some(MouseButton::Left) || !window.is_window_active() {
                    this.eq_drag = None;
                    this.eq_drag_origin = None;
                    cx.notify();
                    return;
                }
                let Some(index) = this.eq_drag else { return };
                // 按下后移动超过 4px 才开始拖拽：纯点选（选中 band）不误动节点。
                match this.eq_drag_origin {
                    None => {
                        this.eq_drag_origin = Some(event.position);
                        return;
                    }
                    Some(origin) => {
                        let dx = f32::from(event.position.x - origin.x);
                        let dy = f32::from(event.position.y - origin.y);
                        if dx * dx + dy * dy < 16.0 {
                            return;
                        }
                        this.eq_drag_origin = None;
                    }
                }
                let bounds = track.get();
                let width = f32::from(bounds.size.width);
                let height = f32::from(bounds.size.height);
                if width <= 0.0 || height <= 0.0 {
                    return;
                }
                let x = (f32::from(event.position.x - bounds.origin.x) / width).clamp(0.0, 1.0);
                let y = (f32::from(event.position.y - bounds.origin.y) / height).clamp(0.0, 1.0);
                this.settings.eq_band_freq[index] = eq_curve_freq_at(x);
                this.settings.eq_band_gain_db[index] = eq_curve_gain_at(y);
                this.sync_eq();
                cx.notify();
            })
        };
        let release_cursor = cx.listener(move |this, event: &MouseUpEvent, _, cx| {
            if this.eq_drag.take().is_some() && event.button == MouseButton::Left {
                // 纯点选（未超过拖拽阈值）不写盘；真拖拽过才落盘。
                if this.eq_drag_origin.is_none() {
                    this.apply_settings(cx);
                }
                this.eq_drag_origin = None;
            }
        });
        div()
            .id("eq-curve")
            .relative()
            .h(px(240.0))
            .flex_shrink_0()
            .when(enabled, |el| el.cursor_pointer())
            .bg(rgb(canvas_bg))
            .rounded_md()
            .occlude()
            .child(
                canvas(
                    move |bounds, _, _| measure.set(bounds),
                    move |bounds, _, window, _| {
                        let width = f32::from(bounds.size.width);
                        let height = f32::from(bounds.size.height);
                        if width <= 0.0 || height <= 0.0 {
                            return;
                        }
                        let origin = bounds.origin;
                        window.paint_quad(fill(bounds, rgb(canvas_bg)));
                        // 竖网格（ISO 主刻度）
                        for freq in EQ_GRID_FREQS {
                            let x = origin.x + px(eq_curve_x(freq, width));
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(x, origin.y),
                                    size(px(1.0), bounds.size.height),
                                ),
                                rgb(grid_color),
                            ));
                        }
                        // 横网格 ±3dB 步进；0 dB 线加重
                        for gain in [-12i32, -9, -6, -3, 0, 3, 6, 9, 12] {
                            let y = origin.y + px(eq_curve_y(f64::from(gain), height));
                            let line = if gain == 0 { zero_color } else { grid_color };
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(origin.x, y),
                                    size(bounds.size.width, px(1.0)),
                                ),
                                rgb(line),
                            ));
                        }
                        // 总响应曲线（级联幅度，20 Hz→20 kHz 每 2px 采样）
                        let total = |freq: f64| -> f64 {
                            let mut db = 0.0;
                            for band in &paint_bands {
                                if band.band_enabled {
                                    let coeffs = rbj_coefficients(
                                        band.kind,
                                        EQ_CURVE_SAMPLE_RATE,
                                        band.freq,
                                        band.gain_db,
                                        band.q,
                                    );
                                    db += biquad_gain_db(&coeffs, freq);
                                }
                            }
                            db
                        };
                        let mut builder = PathBuilder::stroke(px(2.0));
                        let mut started = false;
                        let mut pixel = 0.0f32;
                        while pixel <= width {
                            let freq = eq_curve_freq_at(pixel / width);
                            let y = origin.y + px(eq_curve_y(total(freq), height));
                            let x = origin.x + px(pixel);
                            if started {
                                builder.line_to(point(x, y));
                            } else {
                                builder.move_to(point(x, y));
                                started = true;
                            }
                            pixel += 2.0;
                        }
                        if let Ok(path) = builder.build() {
                            // 曲线用 muted 色低透明度：只是节点的连线辅助，
                            // 不喧兵夺主盖过节点（全 0 增益时亮白直线尤其刺眼）。
                            let color = if enabled { zero_color } else { grid_color };
                            window.paint_path(path, rgba(((u32::from(color)) << 8) | 0x66));
                        }
                        // 段圆点：中性配色（启用 fg / 禁用 muted），选中段亮圈；不再用彩虹色。
                        for band in &paint_bands {
                            let x = origin.x + px(eq_curve_x(band.freq, width));
                            let y = origin.y + px(eq_curve_y(band.gain_db, height));
                            let radius = if band.selected { 7.0 } else { 5.5 };
                            let alpha: u32 = if band.band_enabled { 0xE6 } else { 0x55 };
                            let dot_color = if band.band_enabled { curve_color } else { zero_color };
                            let dot = Bounds::new(
                                point(x - px(radius), y - px(radius)),
                                size(px(radius * 2.0), px(radius * 2.0)),
                            );
                            window.paint_quad(
                                fill(dot, rgba(((u32::from(dot_color)) << 8) | u32::from(alpha)))
                                    .corner_radii(px(radius))
                                    .border_widths(Edges::all(px(1.0)))
                                    .border_color(if band.selected {
                                        rgb(curve_color)
                                    } else {
                                        rgba(0x00000030)
                                    }),
                            );
                        }
                        window.on_mouse_event(
                            move |event: &MouseMoveEvent, phase, window, cx| {
                                if phase == DispatchPhase::Capture {
                                    move_cursor(event, window, cx);
                                }
                            },
                        );
                        window.on_mouse_event(
                            move |event: &MouseUpEvent, phase, window, cx| {
                                if phase == DispatchPhase::Capture {
                                    release_cursor(event, window, cx);
                                }
                            },
                        );
                    },
                )
                .absolute()
                .inset_0(),
            )
            // 轴刻度文字叠加（频率主刻度，隔一个标一个）
            .children(
                EQ_GRID_FREQS
                    .iter()
                    .enumerate()
                    .filter(|(index, _)| index % 2 == 0)
                    .map(|(index, freq)| {
                        let ratio = eq_curve_x(*freq, 100.0) / 100.0;
                        div()
                            .absolute()
                            .left(relative(ratio.clamp(0.0, 0.96)))
                            .bottom(px(2.0))
                            .text_xs()
                            .text_color(rgb(pal.muted))
                            .child(eq_freq_label_short(*freq))
                            .when(index > 0, |el| el)
                    }),
            )
            .child(
                div()
                    .absolute()
                    .left(px(4.0))
                    .top(px(2.0))
                    .text_xs()
                    .text_color(rgb(pal.muted))
                    .child("+12"),
            )
            .child(
                div()
                    .absolute()
                    .left(px(4.0))
                    .bottom(px(16.0))
                    .text_xs()
                    .text_color(rgb(pal.muted))
                    .child("−12"),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    if !this.settings.eq_enabled {
                        return;
                    }
                    let bounds = track.get();
                    let width = f32::from(bounds.size.width);
                    let height = f32::from(bounds.size.height);
                    if width <= 0.0 || height <= 0.0 {
                        return;
                    }
                    let x = f32::from(event.position.x - bounds.origin.x);
                    let y = f32::from(event.position.y - bounds.origin.y);
                    // 命中最近段点（含禁用段，便于点选后重新启用）；半径 20px 便于点选。
                    let mut best: Option<(usize, f32)> = None;
                    for (index, band) in bands.iter().enumerate() {
                        let dx = x - eq_curve_x(band.freq, width);
                        let dy = y - eq_curve_y(band.gain_db, height);
                        let dist = (dx * dx + dy * dy).sqrt();
                        if dist < 20.0 && best.is_none_or(|(_, best_dist)| dist < best_dist) {
                            best = Some((index, dist));
                        }
                    }
                    if let Some((index, _)) = best {
                        // 左键点选 = 选中并启用该段。
                        this.settings.eq_band_enabled[index] = true;
                        this.eq_selected = index;
                        this.eq_drag = Some(index);
                        cx.stop_propagation();
                        cx.notify();
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    if !this.settings.eq_enabled {
                        return;
                    }
                    let bounds = track_r.get();
                    let width = f32::from(bounds.size.width);
                    let height = f32::from(bounds.size.height);
                    if width <= 0.0 || height <= 0.0 {
                        return;
                    }
                    let x = f32::from(event.position.x - bounds.origin.x);
                    let y = f32::from(event.position.y - bounds.origin.y);
                    let mut best: Option<(usize, f32)> = None;
                    for (index, band) in hit_bands.iter().enumerate() {
                        let dx = x - eq_curve_x(band.freq, width);
                        let dy = y - eq_curve_y(band.gain_db, height);
                        let dist = (dx * dx + dy * dy).sqrt();
                        if dist < 20.0 && best.is_none_or(|(_, best_dist)| dist < best_dist) {
                            best = Some((index, dist));
                        }
                    }
                    if let Some((index, _)) = best {
                        // 右键点选 = 选中并禁用该段。
                        this.settings.eq_band_enabled[index] = false;
                        this.eq_selected = index;
                        this.apply_settings(cx);
                        cx.stop_propagation();
                        cx.notify();
                    }
                }),
            )
    }

    /// 选中段参数行：段切换 + 启用开关 + 频点/类型/增益/Q 下拉 + Preamp。
    fn eq_band_params(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let pal = self.pal();
        let selected = self.eq_selected.min(15);
        let prev = widgets::icon_button(
            ("eq-band-prev", selected as u32),
            "chevron-left",
            self.t("previous").to_owned(),
            pal,
            false,
            false,
            cx,
            |this, _, cx| {
                this.eq_selected = (this.eq_selected + 15) % 16;
                cx.notify();
            },
        );
        let next = widgets::icon_button(
            ("eq-band-next", selected as u32),
            "chevron-right",
            self.t("next").to_owned(),
            pal,
            false,
            false,
            cx,
            |this, _, cx| {
                this.eq_selected = (this.eq_selected + 1) % 16;
                cx.notify();
            },
        );
        let index = selected;
        let band_enabled = self.settings.eq_band_enabled[index];
        let check = widgets::checkbox(
            ("eq-band-check", index as u32),
            band_enabled,
            pal,
            cx,
            move |this, _, cx| {
                this.settings.eq_band_enabled[index] = !this.settings.eq_band_enabled[index];
                this.apply_settings(cx);
            },
        );
        let freq = eq_freq_key(self.settings.eq_band_freq[index]);
        let mut freq_options = eq_freq_options();
        let actual_freq = format!("{}", self.settings.eq_band_freq[index]);
        if !freq_options.iter().any(|key| key == &actual_freq) {
            // 拖拽产生非 ISO 频点时追加当前值项，保证下拉回显
            freq_options.push(actual_freq);
        }
        let preamp_current = format!("{}", self.settings.eq_preamp_db.round() as i64);
        let kind_current = self.settings.eq_band_kind[index].clone();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(prev)
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(if band_enabled { pal.fg } else { pal.muted }))
                            .child(format!("Band {}", index + 1)),
                    )
                    .child(next)
                    .child(check)
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(pal.muted))
                            .child(self.t("eq_band_on")),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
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
                            )),
                    ),
            )
            // 四个下拉均分一行（频点/类型/增益/Q）。
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(self.dropdown_owned_eq(
                                cx,
                                format!("eq_freq_{index}").into(),
                                "eq_freq",
                                freq_options,
                                &freq,
                            )),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(self.dropdown_owned_eq(
                                cx,
                                format!("eq_kind_{index}").into(),
                                "eq_kind",
                                vec![
                                    "lowshelf".to_owned(),
                                    "peaking".to_owned(),
                                    "highshelf".to_owned(),
                                ],
                                &kind_current,
                            )),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(self.dropdown_owned_eq(
                                cx,
                                format!("eq_gain_{index}").into(),
                                "eq_gain",
                                (-12i64..=12).map(|v| v.to_string()).collect::<Vec<_>>(),
                                &format!(
                                    "{}",
                                    self.settings.eq_band_gain_db[index].round() as i64
                                ),
                            )),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(self.dropdown_owned_eq(
                                cx,
                                format!("eq_q_{index}").into(),
                                "eq_q",
                                eq_q_options(),
                                &eq_q_key(self.settings.eq_band_q[index]),
                            )),
                    ),
            )
    }

    /// EQ 参数下拉：动态 id + 共享浮层（apply_dropdown 统一处理写入）。
    /// 设置变更后实时下发 EQ（播放中平滑交叉淡变；总开关关时下发全平坦配置）。
    fn sync_eq(&mut self) {
        let config = if self.settings.processing_enabled {
            self.settings.eq_config()
        } else {
            EqConfig::flat_16()
        };
        self.player.set_eq(config);
    }

    /// EQ 参数下拉：动态 id + 共享浮层（apply_dropdown 统一处理写入）。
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

/// 取 Palette 当前生效的 token 值（含预设派生与覆盖）。
fn palette_field(pal: &crate::theme::Palette, key: &str) -> u32 {
    match key {
        "bg" => pal.bg,
        "sidebar" => pal.sidebar,
        "card" => pal.card,
        "card_hover" => pal.card_hover,
        "border" => pal.border,
        "fg" => pal.fg,
        "muted" => pal.muted,
        "accent" => pal.accent,
        "accent_fg" => pal.accent_fg,
        "accent_soft" => pal.accent_soft,
        "accent_text" => pal.accent_text,
        "ok" => pal.ok,
        "warn" => pal.warn,
        "danger" => pal.danger,
        "danger_bg" => pal.danger_bg,
        "bar" => pal.bar,
        "overlay" => pal.overlay >> 24,
        _ => 0,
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

// ==================== 响应曲线编辑器辅助 ====================

/// 曲线参考采样率：RBJ 形状与真实采样率仅差 Nyquist 折算，取常用 48k 即可。
const EQ_CURVE_SAMPLE_RATE: f64 = 48_000.0;
const EQ_FREQ_MIN: f64 = 20.0;
const EQ_FREQ_MAX: f64 = 20_000.0;
/// 曲线增益范围（±dB）。
const EQ_GAIN_RANGE: f64 = 12.0;
/// 网格竖线用 ISO 主刻度。
const EQ_GRID_FREQS: [f64; 10] = [
    20.0, 50.0, 100.0, 200.0, 500.0, 1_000.0, 2_000.0, 5_000.0, 10_000.0, 20_000.0,
];

/// 曲线段数据快照（paint 闭包只能捕获所有权）。
#[derive(Clone, Copy)]
struct EqCurveBand {
    freq: f64,
    gain_db: f64,
    kind: EqBandKind,
    q: f64,
    band_enabled: bool,
    color: u32,
    selected: bool,
}

/// 归一化横向坐标（0..1）→ 频率：20 Hz–20 kHz 三个十倍程对数轴。
fn eq_curve_freq_at(ratio: f32) -> f64 {
    let ratio = f64::from(ratio).clamp(0.0, 1.0);
    EQ_FREQ_MIN * (EQ_FREQ_MAX / EQ_FREQ_MIN).powf(ratio)
}

/// 频率 → 归一化横向坐标。
fn eq_curve_x(freq: f64, width: f32) -> f32 {
    let ratio = ((freq.clamp(EQ_FREQ_MIN, EQ_FREQ_MAX) / EQ_FREQ_MIN).log10()) / 3.0;
    (ratio as f32) * width
}

/// 归一化纵向坐标（0=顶部）→ 增益 dB（顶部 +12、底部 −12）。
fn eq_curve_gain_at(ratio: f32) -> f64 {
    (1.0 - 2.0 * f64::from(ratio).clamp(0.0, 1.0)) * EQ_GAIN_RANGE
}

/// 增益 dB → 归一化纵向坐标（0=顶部）。
fn eq_curve_y(gain_db: f64, height: f32) -> f32 {
    let ratio = (1.0 - gain_db.clamp(-EQ_GAIN_RANGE, EQ_GAIN_RANGE) / EQ_GAIN_RANGE) / 2.0;
    (ratio as f32) * height
}

/// 双二阶解析幅度 |H(e^jw)|（dB）：EQ 曲线与测试共用同一公式口径。
fn biquad_gain_db(coeffs: &BiquadCoeffs, freq: f64) -> f64 {
    let w = 2.0 * std::f64::consts::PI * (freq / EQ_CURVE_SAMPLE_RATE).min(0.99);
    let (sin_w, cos_w) = w.sin_cos();
    let (sin_2w, cos_2w) = (2.0 * w).sin_cos();
    let n_re = coeffs.b0 + coeffs.b1 * cos_w + coeffs.b2 * cos_2w;
    let n_im = -(coeffs.b1 * sin_w + coeffs.b2 * sin_2w);
    let d_re = 1.0 + coeffs.a1 * cos_w + coeffs.a2 * cos_2w;
    let d_im = -(coeffs.a1 * sin_w + coeffs.a2 * sin_2w);
    let ratio = (n_re * n_re + n_im * n_im) / (d_re * d_re + d_im * d_im).max(1e-30);
    10.0 * ratio.max(1e-30).log10()
}

/// 段颜色：16 段均匀色相环（HSL 中等饱和度/亮度 → RGB）。
fn eq_band_color(index: usize) -> u32 {
    let hue = (index % 16) as f32 / 16.0;
    let (r, g, b) = hsl_to_rgb(hue, 0.55, 0.55);
    ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> (u8, u8, u8) {
    if s <= 0.0 {
        let v = (l * 255.0).round() as u8;
        return (v, v, v);
    }
    let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
    let p = 2.0 * l - q;
    let channel = |t: f32| {
        let mut t = t;
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        let v = if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        };
        (v * 255.0).round() as u8
    };
    (
        channel(h + 1.0 / 3.0),
        channel(h),
        channel(h - 1.0 / 3.0),
    )
}

/// 频率刻度短标签（1k/2k/…）。
fn eq_freq_label_short(freq: f64) -> &'static str {
    match freq as u32 {
        20 => "20",
        100 => "100",
        500 => "500",
        1_000 => "1k",
        2_000 => "2k",
        5_000 => "5k",
        10_000 => "10k",
        _ => "20k",
    }
}
