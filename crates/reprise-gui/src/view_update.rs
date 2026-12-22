//! 设置页「关于与更新」：只读检查、用户点击后下载校验替换并重启。

use gpui::{Context, Div, ParentElement, Styled, div, rgb};
use reprise_runtime::update::UpdateInfo;

use crate::{RepriseApp, UiEvent, widgets};

#[derive(Default)]
pub struct UpdateState {
    pub info: Option<UpdateInfo>,
    pub checking: bool,
    pub applying: bool,
    pub error: Option<String>,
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
                let staged =
                    reprise_runtime::update::download_and_stage(&http, &info, install_dir)?;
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
                    let title = format!("{} {}", self.t("update_available"), info.latest);
                    let text = format!("{} v{}", self.t("update_current"), info.current);
                    self.set_notice(crate::feedback::NoticeBar {
                        id: "update-available",
                        tone: crate::feedback::Tone::Info,
                        title: title.clone(),
                        text: Some(text),
                        action: Some(crate::feedback::NoticeAction::OpenSettings),
                    });
                    if manual {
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

    pub fn update_body(&mut self, cx: &mut Context<Self>) -> Div {
        let pal = self.pal();
        let current = reprise_runtime::update::current_version();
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
        let mut actions = div().flex().items_center().gap_2().child(widgets::text_button(
            "update-check",
            Some("arrow-path"),
            self.t("update_check"),
            pal,
            widgets::ButtonKind::Secondary,
            self.update.checking || self.update.applying,
            cx,
            |this, _, cx| this.start_update_check(true, cx),
        ));
        if has_new {
            actions = actions.child(widgets::text_button(
                "update-install",
                Some("arrow-down-tray"),
                self.t("update_install"),
                pal,
                widgets::ButtonKind::Primary,
                self.update.checking || self.update.applying || !has_digest,
                cx,
                |this, _, cx| this.start_update_install(cx),
            ));
        }
        let mut body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(widgets::badge(
                        pal.accent_soft,
                        pal.accent_text,
                        format!("v{current}"),
                    ))
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(status.1))
                            .child(status.0),
                    ),
            )
            .child(actions);
        if has_new && !has_digest {
            body = body.child(
                div()
                    .text_sm()
                    .text_color(rgb(pal.danger))
                    .child(self.t("update_sha_missing")),
            );
        }
        body
    }
}
