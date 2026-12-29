//! 设置页「关于与更新」：只读检查、用户点击后下载校验替换并重启。

use gpui::{Context, Div, FontWeight, ParentElement, Styled, div, prelude::*, px, rgb};
use reprise_runtime::update::UpdateInfo;

use crate::{RepriseApp, UiEvent, widgets};

#[derive(Default)]
pub struct UpdateState {
    pub info: Option<UpdateInfo>,
    pub checking: bool,
    pub applying: bool,
    pub error: Option<String>,
    /// 侧栏「发现新版本」行被关掉（本次运行不再提示）。
    pub dismissed: bool,
    /// 更新包下载进度：（已下载字节，预期总字节）。
    pub progress: Option<(u64, Option<u64>)>,
}

impl RepriseApp {
    pub fn start_update_check(&mut self, manual: bool, cx: &mut Context<Self>) {
        if self.update.checking || self.update.applying {
            return;
        }
        self.update.checking = true;
        self.update.error = None;
        let proxy = self.settings.proxy.clone();
        let tx = self.events_tx.clone();
        std::thread::spawn(move || {
            let http = crate::build_http_client(&proxy);
            let result = reprise_runtime::update::check_for_update(&http);
            let _ = tx.send(UiEvent::UpdateChecked { result, manual });
        });
        cx.notify();
    }

    pub fn start_update_install(&mut self, cx: &mut Context<Self>) {
        if self.update.applying || self.update.checking {
            return;
        }
        let Some(info) = self.update.info.clone() else {
            return;
        };
        if !info.has_new {
            return;
        }
        let has_digest = info
            .asset
            .as_ref()
            .is_some_and(|asset| asset.sha256.is_some());
        if !has_digest {
            let title = self.t("update_apply_failed");
            let detail = self.t("update_sha_missing");
            self.update.error = Some(detail.to_owned());
            self.toast_error(title, detail);
            cx.notify();
            return;
        }
        self.update.applying = true;
        self.update.error = None;
        self.update.progress = None;
        let proxy = self.settings.proxy.clone();
        let tx = self.events_tx.clone();
        std::thread::spawn(move || {
            let result = (|| -> Result<(), String> {
                let http = crate::build_http_client(&proxy);
                let running = std::env::current_exe()
                    .map_err(|error| format!("无法定位当前程序: {error}"))?;
                let install_dir = running
                    .parent()
                    .ok_or_else(|| "无法定位程序目录".to_owned())?;
                let mut progress = |done: u64, total: Option<u64>| {
                    let _ = tx.send(UiEvent::UpdateProgress { done, total });
                };
                let staged = reprise_runtime::update::download_and_stage(
                    &http,
                    &info,
                    install_dir,
                    &mut progress,
                )?;
                let old = reprise_runtime::update::swap_running_exe(&staged, &running)?;
                if let Err(error) = reprise_runtime::update::launch_replacement(&running) {
                    return match reprise_runtime::update::restore_old_exe(&running, &old) {
                        Ok(()) => Err(error),
                        Err(restore_error) => Err(format!("{error}; {restore_error}")),
                    };
                }
                Ok(())
            })();
            let _ = tx.send(UiEvent::UpdateApplied(result));
        });
        cx.notify();
    }

    pub fn update_apply_event(&mut self, result: Result<(), String>, cx: &mut Context<Self>) {
        self.update.applying = false;
        self.update.progress = None;
        match result {
            Ok(()) => {
                self.update.error = None;
                self.toast_success(self.t("update_restarting"));
                cx.quit();
            }
            Err(error) => {
                self.update.error = Some(error.clone());
                self.toast_error(self.t("update_apply_failed"), error);
                cx.notify();
            }
        }
    }

    pub fn update_check_event(&mut self, result: Result<UpdateInfo, String>, manual: bool) {
        self.update.checking = false;
        match result {
            Ok(info) => {
                self.update.error = None;
                if info.has_new {
                    self.update.dismissed = false;
                    if manual {
                        let title = format!("{} {}", self.t("update_available"), info.latest);
                        self.toast_success(title);
                    }
                } else if manual {
                    self.toast_success(self.t("update_up_to_date"));
                }
                self.update.info = Some(info);
            }
            Err(error) => {
                if manual {
                    self.update.error = Some(error.clone());
                    self.toast_error(self.t("update_check_failed"), error);
                }
            }
        }
    }

    /// 侧栏「发现新版本」行：不常驻，点「更新」直接下载安装，x 关掉本次运行不再提示。
    pub fn view_sidebar_update(
        &mut self,
        pal: crate::theme::Palette,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if self.update.applying || self.update.dismissed {
            return None;
        }
        let latest = self.update.info.as_ref().filter(|info| info.has_new)?.latest.clone();
        let label = format!("{} v{latest}", self.t("update_new_version"));
        let go = widgets::click(
            div()
                .id("sidebar-update-go")
                .flex_shrink_0()
                .rounded_full()
                .px(px(9.0))
                .py(px(3.0))
                .text_size(px(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .bg(rgb(pal.accent_soft))
                .text_color(rgb(pal.accent_text))
                .hover(move |s| {
                    s.bg(rgb(pal.accent_text)).text_color(rgb(pal.accent_fg))
                })
                .cursor_pointer()
                .child(self.t("update_now")),
            cx,
            |this, _, cx| this.start_update_install(cx),
        );
        let close = widgets::click(
            div()
                .id("sidebar-update-close")
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .size(px(18.0))
                .rounded_md()
                .hover(move |s| s.bg(rgb(pal.card_hover)))
                .cursor_pointer()
                .child(crate::icons::icon("x-mark", pal.muted, 12.0)),
            cx,
            |this, _, cx| {
                this.update.dismissed = true;
                cx.notify();
            },
        );
        Some(
            div()
                .flex()
                .items_center()
                .gap_2()
                .px(px(10.0))
                .pb(px(8.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.0))
                        .text_color(rgb(pal.fg))
                        .child(label),
                )
                .child(go)
                .child(close),
        )
    }

    pub fn update_body(&mut self, cx: &mut Context<Self>) -> Div {
        let pal = self.pal();
        let current = reprise_runtime::update::current_version();
        let has_new = self
            .update
            .info
            .as_ref()
            .is_some_and(|info| info.has_new);
        let has_digest = self.update.info.as_ref().is_some_and(|info| {
            info.asset
                .as_ref()
                .is_some_and(|asset| asset.sha256.is_some())
        });
        let (button_label, button_kind, button_disabled) = if self.update.applying {
            (
                self.t("update_applying"),
                widgets::ButtonKind::Secondary,
                true,
            )
        } else if self.update.checking {
            (
                self.t("update_checking"),
                widgets::ButtonKind::Secondary,
                true,
            )
        } else if has_new {
            (
                self.t("update_install"),
                widgets::ButtonKind::Primary,
                !has_digest,
            )
        } else {
            (self.t("update_check"), widgets::ButtonKind::Secondary, false)
        };
        let check_button = widgets::text_button(
            "update-check",
            Some("arrow-path"),
            button_label,
            pal,
            button_kind,
            button_disabled,
            cx,
            move |this, _, cx| {
                if has_new {
                    this.start_update_install(cx);
                } else {
                    this.start_update_check(true, cx);
                }
            },
        );
        let header = div()
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .h(px(36.0))
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_size(px(16.0))
                    .child(self.t("update_group")),
            )
            .child(
                div()
                    .absolute()
                    .right(px(0.0))
                    .child(check_button),
            );
        let repo = reprise_runtime::update::REPO;
        let url = format!("https://github.com/{repo}");
        let repo_link = widgets::click(
            div()
                .id("about-repo-link")
                .flex()
                .items_center()
                .gap(px(8.0))
                .cursor_pointer()
                .text_color(rgb(pal.fg))
                .hover(|style| style.text_color(rgb(pal.accent_text)))
                .child(crate::icons::github_brand(pal.fg, 18.0))
                .child(
                    div()
                        .font_family("Consolas")
                        .text_sm()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(format!("github.com/{repo}")),
                ),
            cx,
            move |_, _, _| open_url(&url),
        );
        let version_row = div()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(8.0))
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(pal.muted))
                    .child(self.t("update_current")),
            )
            .child(
                div()
                    .rounded_full()
                    .bg(rgb(pal.card_hover))
                    .px(px(9.0))
                    .py(px(3.0))
                    .font_family("Consolas")
                    .text_sm()
                    .child(current),
            );
        let status = if self.update.applying {
            (self.t("update_applying").to_owned(), pal.accent_text)
        } else if self.update.checking {
            (self.t("update_checking").to_owned(), pal.muted)
        } else if let Some(error) = &self.update.error {
            (
                format!("{}: {error}", self.t("update_apply_failed")),
                pal.danger,
            )
        } else if let Some(info) = &self.update.info {
            if info.has_new {
                (
                    format!("{} v{}", self.t("update_available"), info.latest),
                    pal.ok,
                )
            } else {
                (self.t("update_up_to_date").to_owned(), pal.muted)
            }
        } else {
            (self.t("update_idle").to_owned(), pal.muted)
        };
        let mut body = div()
            .flex()
            .flex_col()
            .items_center()
            .gap_3()
            .w_full()
            .text_center()
            .child(repo_link)
            .child(version_row)
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(status.1))
                    .child(status.0),
            );
        if has_new && !has_digest {
            body = body.child(
                div()
                    .text_sm()
                    .text_color(rgb(pal.danger))
                    .child(self.t("update_sha_missing")),
            );
        }
        body = body.child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .text_size(px(12.0))
                .text_color(rgb(pal.muted))
                .child("© 2026 Lithivm. Released under the AGPL-3.0 License.")
                .child("Built with Rust and GPUI."),
        );
        div().child(
            widgets::panel(pal)
                .flex()
                .flex_col()
                .gap_3()
                .p(px(16.0))
                .child(header)
                .child(body),
        )
    }
}

fn open_url(url: &str) {
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .spawn();
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = url;
    }
}
