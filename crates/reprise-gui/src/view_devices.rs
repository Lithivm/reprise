//! 设置页：Apple ID 设备槽位管理（远程列表 / 移除）。

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{
    ClipboardItem, Context, FontWeight, KeyDownEvent, ParentElement, SharedString, Styled, div,
    prelude::*, px, rgb, rgba,
};
use serde_json::Value;

use reprise_net::HttpAll;
use reprise_runtime::runtime::Runtime;

use crate::widgets::{self, ButtonKind};
use crate::{RepriseApp, STATE_DIR, Tab, UiEvent};

#[derive(Clone)]
pub struct AppleDeviceSlot {
    pub guid: String,
    pub guid_preview: String,
    pub product_name: String,
    pub device_name: String,
    pub register_date: String,
    pub unlink_disabled: bool,
    pub removable: bool,
    pub days_remaining: Option<String>,
    pub is_current_device: bool,
}

#[derive(Clone)]
pub struct AppleDeviceSlots {
    pub slots: Vec<AppleDeviceSlot>,
    pub total: usize,
    pub limit: usize,
    pub removable_count: usize,
    pub locked_count: usize,
    pub at_limit: bool,
}

#[derive(Default)]
pub struct DeviceAdminState {
    pub loading: bool,
    pub loaded: bool,
    /// 本次运行是否已在设备卡完成 fresh 登录（不持久化；重启后需重新登录）。
    pub authenticated: bool,
    pub error: Option<String>,
    pub report: Option<AppleDeviceSlots>,
    pub unbinding: bool,
    pub confirm_guid: Option<String>,
    pub notice: Option<String>,
}

impl RepriseApp {
    fn device_reauth_context(&self) -> ReauthContext {
        ReauthContext {
            tx: self.events_tx.clone(),
            otp_slot: Arc::clone(&self.acct.otp_slot),
            otp_cancel: Arc::clone(&self.acct.otp_cancel),
        }
    }

    pub fn ensure_apple_devices_loaded(&mut self, cx: &mut Context<Self>) {
        if self.devices.loaded || self.devices.loading || self.devices.unbinding {
            return;
        }
        // 设备槽位接口要求 fresh auth：本次运行未在设备卡登录过时不自动加载。
        if !apple_logged_in() || !self.devices.authenticated {
            self.devices.report = None;
            self.devices.error = None;
            return;
        }
        self.start_load_apple_devices(cx);
    }

    fn start_load_apple_devices(&mut self, cx: &mut Context<Self>) {
        if self.devices.loading || self.devices.unbinding || !self.devices.authenticated {
            return;
        }
        self.devices.loading = true;
        self.devices.loaded = true;
        self.devices.error = None;
        self.devices.notice = None;
        self.devices.confirm_guid = None;
        let tx = self.events_tx.clone();
        let proxy = self.settings.proxy.clone();
        std::thread::spawn(move || {
            let result = load_apple_devices_blocking(&proxy);
            let _ = tx.send(crate::UiEvent::DeviceSlotsLoaded(result));
        });
        cx.notify();
    }

    /// 设备卡内嵌登录：先 fresh 登录（含 2FA 弹窗），成功后立即用同一会话加载槽位。
    fn start_device_login_and_load(&mut self, cx: &mut Context<Self>) {
        if self.devices.loading || self.devices.unbinding {
            return;
        }
        let email = self.acct.apple_email.update(cx, |t, _| t.content());
        let password = self.acct.apple_pwd.update(cx, |t, _| t.content());
        let email = email.trim().to_owned();
        if email.is_empty() || password.is_empty() {
            self.devices.error = Some(self.t("creds_required").to_owned());
            cx.notify();
            return;
        }
        self.devices.loading = true;
        self.devices.error = None;
        self.devices.notice = None;
        self.devices.confirm_guid = None;
        let tx = self.events_tx.clone();
        let proxy = self.settings.proxy.clone();
        let reauth = self.device_reauth_context();
        std::thread::spawn(move || {
            let result = device_login_and_load_blocking(&proxy, &email, &password, &reauth);
            let _ = tx.send(crate::UiEvent::DeviceSlotsLoaded(result));
        });
        cx.notify();
    }

    fn start_unbind_apple_device(&mut self, guid: String, cx: &mut Context<Self>) {
        if self.devices.unbinding || guid.is_empty() {
            return;
        }
        self.devices.unbinding = true;
        self.devices.confirm_guid = None;
        self.devices.error = None;
        self.devices.notice = None;
        let tx = self.events_tx.clone();
        let proxy = self.settings.proxy.clone();
        std::thread::spawn(move || {
            let unbind = unbind_apple_device_blocking(&proxy, &guid);
            let report = unbind
                .as_ref()
                .ok()
                .map(|_| load_apple_devices_blocking(&proxy));
            let _ = tx.send(crate::UiEvent::DeviceUnbound {
                target: guid,
                error: unbind.err(),
                report,
            });
        });
        cx.notify();
    }

    fn confirm_device_unbind(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        let Some(guid) = self.devices.confirm_guid.clone() else {
            return;
        };
        self.start_unbind_apple_device(guid, cx);
        window.blur(cx);
    }

    fn cancel_device_unbind(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        if self.devices.unbinding || self.devices.confirm_guid.is_none() {
            return;
        }
        self.devices.confirm_guid = None;
        window.blur(cx);
        cx.notify();
    }

    /// 设备卡的错误块：原始错误文本 + 复制按钮 +（5008 时）说明与重新登录入口。
    fn device_error_block(
        &mut self,
        pal: crate::Palette,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Div> {
        let error = self.devices.error.clone()?;
        let reauth = reprise_runtime::device_remote::is_reauth_error(&error);
        let copy = widgets::chip(
            "devices-error-copy",
            self.t("devices_copy_error"),
            false,
            pal,
            cx,
            |this, _, cx| {
                let Some(error) = this.devices.error.clone() else {
                    return;
                };
                cx.write_to_clipboard(ClipboardItem::new_string(error));
                this.devices.notice = Some(this.t("devices_error_copied").to_owned());
                cx.notify();
            },
        );
        let reauth_hint = reauth.then(|| self.t("devices_reauth_hint"));
        let mut actions = div().flex().items_center().gap_2().flex_shrink_0().child(copy);
        if reauth {
            actions = actions.child(widgets::chip(
                "devices-relogin",
                self.t("devices_relogin"),
                false,
                pal,
                cx,
                |this, window, cx| {
                    this.tab = Tab::Account;
                    this.acct.expanded[0] = true;
                    window.blur(cx);
                    cx.notify();
                },
            ));
        }
        Some(
            div()
                .flex()
                .items_start()
                .gap_3()
                .rounded_md()
                .p(px(10.0))
                .bg(rgb(pal.danger_bg))
                .text_sm()
                .text_color(rgb(pal.danger))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .when_some(reauth_hint, |el, hint| {
                            el.child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(SharedString::from(hint)),
                            )
                        })
                        .child(SharedString::from(error)),
                )
                .child(actions),
        )
    }

    /// 设备卡内嵌登录表单（每次进设备卡/重启后需先登录一次）。
    fn device_login_form(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let pal = self.pal();
        let loading = self.devices.loading;
        let email = self.acct.apple_email.clone();
        let password = self.acct.apple_pwd.clone();
        let login = widgets::text_button(
            "devices-login",
            None,
            self.t("devices_login_and_load"),
            pal,
            ButtonKind::Primary,
            loading,
            cx,
            |this, _, cx| this.start_device_login_and_load(cx),
        );
        let mut body = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(pal.muted))
                    .child(self.t("devices_login_required")),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .max_w(px(520.0))
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(pal.muted))
                            .child(self.t("apple_id")),
                    )
                    .child(email),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .max_w(px(520.0))
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(pal.muted))
                            .child(self.t("password")),
                    )
                    .child(password),
            )
            .child(
                div().flex().justify_end().w_full().max_w(px(520.0)).child(login),
            );
        if let Some(error_block) = self.device_error_block(pal, cx) {
            body = body.child(error_block);
        }
        body
    }

    pub fn apple_devices_body(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let pal = self.pal();
        let logged_in = apple_logged_in();
        let loading = self.devices.loading;
        let unbinding = self.devices.unbinding;
        let refresh = widgets::text_button(
            "devices-refresh",
            Some("arrow-path"),
            self.t("refresh"),
            pal,
            ButtonKind::Secondary,
            loading || unbinding || !logged_in,
            cx,
            |this, _, cx| this.start_load_apple_devices(cx),
        );
        let mut body = div().flex().flex_col().gap_3();
        if !logged_in {
            return body.child(
                div()
                    .text_sm()
                    .text_color(rgb(pal.muted))
                    .child(self.t("devices_login_hint")),
            );
        }
        if !self.devices.authenticated {
            return self.device_login_form(cx);
        }

        let mut summary = div().flex().items_center().flex_wrap().gap_2();
        let has_report = self.devices.report.is_some();
        if let Some(report) = self.devices.report.clone() {
            summary = summary
                .child(widgets::badge(
                    pal.accent_soft,
                    pal.accent_text,
                    format!("{}/{}", report.total, report.limit),
                ))
                .child(
                    div()
                        .text_sm()
                        .text_color(rgb(pal.muted))
                        .child(self.t("devices_slots")),
                )
                .child(widgets::badge(
                    pal.card_hover,
                    pal.ok,
                    format!("{} {}", report.removable_count, self.t("devices_removable")),
                ))
                .child(widgets::badge(
                    pal.card_hover,
                    pal.muted,
                    format!("{} {}", report.locked_count, self.t("devices_locked_count")),
                ))
                .when(report.at_limit, |el| {
                    el.child(widgets::badge(
                        pal.danger_bg,
                        pal.danger,
                        self.t("devices_at_limit"),
                    ))
                });
        }
        if loading || unbinding {
            let status = if loading {
                self.t("devices_loading")
            } else {
                self.t("devices_removing")
            };
            summary = summary.child(div().text_sm().text_color(rgb(pal.muted)).child(status));
        } else if !has_report {
            summary = summary.child(
                div()
                    .text_sm()
                    .text_color(rgb(pal.muted))
                    .child(self.t("devices_ready")),
            );
        }

        body = body.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .child(summary)
                .child(refresh),
        );

        if let Some(error_block) = self.device_error_block(pal, cx) {
            body = body.child(error_block);
        }
        if let Some(notice) = self.devices.notice.clone() {
            body = body.child(
                div()
                    .rounded_md()
                    .p(px(10.0))
                    .bg(rgb(pal.card_hover))
                    .text_sm()
                    .text_color(rgb(pal.ok))
                    .child(SharedString::from(notice)),
            );
        }

        let Some(report) = self.devices.report.clone() else {
            return body;
        };
        if report.slots.is_empty() {
            return body.child(
                div()
                    .text_sm()
                    .text_color(rgb(pal.muted))
                    .child(self.t("devices_empty")),
            );
        }

        let mut list = div().flex().flex_col().gap_2();
        for (index, slot) in report.slots.iter().enumerate() {
            let name = if slot.device_name.trim().is_empty() {
                slot.product_name.clone()
            } else {
                slot.device_name.clone()
            };
            let mut badges = div().flex().items_center().flex_wrap().gap_1();
            if slot.is_current_device {
                badges = badges.child(widgets::badge(
                    pal.accent_soft,
                    pal.accent_text,
                    self.t("devices_current"),
                ));
            }
            if let Some(days) = &slot.days_remaining {
                badges = badges.child(widgets::badge(pal.card_hover, pal.muted, days.clone()));
            }
            if !slot.removable {
                badges = badges.child(widgets::badge(
                    pal.card_hover,
                    pal.muted,
                    self.t("devices_unremovable"),
                ));
            }
            let mut meta_parts = Vec::new();
            if !slot.product_name.is_empty() {
                meta_parts.push(slot.product_name.clone());
            }
            if !slot.guid_preview.is_empty() {
                meta_parts.push(slot.guid_preview.clone());
            }
            if !slot.register_date.is_empty() {
                meta_parts.push(format!(
                    "{} {}",
                    self.t("devices_registered"),
                    slot.register_date.trim_end_matches(" Etc/GMT")
                ));
            }
            let meta = meta_parts.join(" · ");
            let can_remove = slot.removable && !slot.guid.is_empty() && !unbinding;
            let guid = slot.guid.clone();
            let remove = widgets::text_button(
                ("device-remove", index),
                None,
                self.t("devices_remove"),
                pal,
                ButtonKind::Danger,
                !can_remove,
                cx,
                move |this, window, cx| {
                    this.devices.confirm_guid = Some(guid.clone());
                    this.modal_focus.focus(window, cx);
                },
            );
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .p(px(10.0))
                    .rounded_lg()
                    .border_1()
                    .border_color(rgb(pal.border))
                    .bg(rgb(pal.bg))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .flex_wrap()
                                    .gap_2()
                                    .child(
                                        div()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(SharedString::from(name)),
                                    )
                                    .child(badges),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(rgb(pal.muted))
                                    .child(SharedString::from(meta)),
                            ),
                    )
                    .child(remove),
            );
        }
        body.child(list)
    }

    pub fn render_device_confirm(&mut self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let guid = self.devices.confirm_guid.clone()?;
        let slot = self
            .devices
            .report
            .as_ref()?
            .slots
            .iter()
            .find(|slot| slot.guid == guid)?
            .clone();
        let pal = self.pal();
        let unbinding = self.devices.unbinding;
        let name = if slot.device_name.trim().is_empty() {
            slot.product_name.clone()
        } else {
            slot.device_name.clone()
        };
        let cancel = widgets::text_button(
            "device-confirm-cancel",
            None,
            self.t("cancel"),
            pal,
            ButtonKind::Secondary,
            unbinding,
            cx,
            |this, window, cx| this.cancel_device_unbind(window, cx),
        );
        let confirm_label = if unbinding {
            self.t("devices_removing")
        } else {
            self.t("devices_confirm_action")
        };
        let confirm = widgets::text_button(
            "device-confirm-remove",
            None,
            confirm_label,
            pal,
            ButtonKind::Danger,
            unbinding,
            cx,
            |this, window, cx| this.confirm_device_unbind(window, cx),
        );
        let mut content = div()
            .flex()
            .flex_col()
            .gap_3()
            .px(px(20.0))
            .pb(px(18.0))
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(pal.muted))
                    .child(self.t("devices_confirm_body")),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p(px(10.0))
                    .rounded_lg()
                    .border_1()
                    .border_color(rgb(pal.border))
                    .bg(rgb(pal.bg))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(name))
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(pal.muted))
                            .child(format!("{} · {}", slot.product_name, slot.guid_preview)),
                    ),
            );
        if slot.is_current_device {
            content = content.child(
                div()
                    .rounded_md()
                    .p(px(10.0))
                    .bg(rgb(pal.danger_bg))
                    .text_sm()
                    .text_color(rgb(pal.danger))
                    .child(self.t("devices_current_warning")),
            );
        }
        let panel = widgets::panel(pal)
            .w(px(440.0))
            .max_w_full()
            .flex()
            .flex_col()
            .shadow_lg()
            .child(
                div()
                    .px(px(20.0))
                    .pt(px(18.0))
                    .pb(px(10.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.t("devices_confirm_title")),
            )
            .child(content)
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .px(px(20.0))
                    .py(px(14.0))
                    .border_t_1()
                    .border_color(rgb(pal.border))
                    .child(cancel)
                    .child(confirm),
            );
        let overlay = div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .p(px(24.0))
            .bg(rgba(pal.overlay))
            .occlude()
            .track_focus(&self.modal_focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.cancel_device_unbind(window, cx);
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .child(widgets::swallow(panel));
        Some(widgets::click(overlay, cx, |this, window, cx| {
            this.cancel_device_unbind(window, cx)
        }))
    }
}

fn apple_logged_in() -> bool {
    Path::new(STATE_DIR).join("store.json").exists()
}

#[derive(Clone)]
struct ReauthContext {
    tx: Sender<UiEvent>,
    otp_slot: Arc<Mutex<Option<String>>>,
    otp_cancel: Arc<AtomicBool>,
}

impl ReauthContext {
    fn login(&self, runtime: &Runtime, email: &str, password: &str) -> Result<(), String> {
        self.otp_cancel.store(false, Ordering::SeqCst);
        *self.otp_slot.lock().unwrap() = None;
        let tx_otp = self.tx.clone();
        let otp_slot = Arc::clone(&self.otp_slot);
        let otp_cancel = Arc::clone(&self.otp_cancel);
        let result = runtime.login(reprise_runtime::resilience::LoginOptions {
            email,
            password,
            two_factor: Some(&mut move || {
                let _ = tx_otp.send(UiEvent::AppleOtpRequired);
                for _ in 0..600 {
                    if otp_cancel.load(Ordering::SeqCst) {
                        return String::new();
                    }
                    if let Some(code) = otp_slot.lock().unwrap().take() {
                        if !code.trim().is_empty() {
                            return code;
                        }
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
                String::new()
            }),
            store_state: Some(STATE_DIR),
            session_out: None,
        });
        let _ = self.tx.send(UiEvent::AppleReauthDone);
        result.map(|_| ()).map_err(|error| error.to_string())
    }
}

fn make_runtime(proxy: &str) -> Result<Runtime, String> {
    let http: Arc<dyn HttpAll> = Arc::new(crate::build_http_client(proxy));
    reprise_runtime::runtime::Runtime::create_with(
        STATE_DIR,
        &reprise_runtime::runtime::CreateOptions {
            http: Some(http),
            backend: "port",
            store_state: Some(STATE_DIR),
            ..Default::default()
        },
    )
    .map_err(|error| error.to_string())
}

fn load_apple_devices_blocking(proxy: &str) -> Result<AppleDeviceSlots, String> {
    let runtime = make_runtime(proxy)?;
    let value = reprise_runtime::device_remote::list_device_slots(
        &runtime,
        Some(STATE_DIR),
        true,
        &[Some(Path::new(STATE_DIR))],
    )
    .map_err(|error| error.to_string())?;
    Ok(parse_device_slots(&value))
}

/// 设备卡内嵌登录：fresh 登录（含 2FA 弹窗）后立即用同一会话加载槽位。
fn device_login_and_load_blocking(
    proxy: &str,
    email: &str,
    password: &str,
    reauth: &ReauthContext,
) -> Result<AppleDeviceSlots, String> {
    let runtime = make_runtime(proxy)?;
    reauth.login(&runtime, email, password)?;
    let value = reprise_runtime::device_remote::list_device_slots(
        &runtime,
        Some(STATE_DIR),
        true,
        &[Some(Path::new(STATE_DIR))],
    )
    .map_err(|error| error.to_string())?;
    Ok(parse_device_slots(&value))
}

fn unbind_apple_device_blocking(proxy: &str, guid: &str) -> Result<(), String> {
    let runtime = make_runtime(proxy)?;
    reprise_runtime::device_remote::remove_device_slot(
        &runtime,
        Some(STATE_DIR),
        Some(guid),
        None,
        false,
        true,
        &[Some(Path::new(STATE_DIR))],
    )
    .map(|_| ())
    .map_err(|error| error.to_string())
}

fn text_field(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned()
}

fn count_field(value: &Value, key: &str) -> usize {
    value.get(key).and_then(Value::as_u64).unwrap_or(0) as usize
}

fn parse_device_slots(value: &Value) -> AppleDeviceSlots {
    let slots = value
        .get("slots")
        .and_then(Value::as_array)
        .map(|slots| {
            slots
                .iter()
                .map(|slot| AppleDeviceSlot {
                    guid: text_field(slot, "guid"),
                    guid_preview: text_field(slot, "guid_preview"),
                    product_name: text_field(slot, "product_name"),
                    device_name: text_field(slot, "device_name"),
                    register_date: text_field(slot, "register_date"),
                    unlink_disabled: slot
                        .get("unlink_disabled")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    removable: slot
                        .get("removable")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    days_remaining: slot
                        .get("days_remaining")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    is_current_device: slot
                        .get("is_current_device")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let limit = count_field(value, "limit");
    AppleDeviceSlots {
        total: count_field(value, "total"),
        limit: if limit == 0 { 10 } else { limit },
        removable_count: count_field(value, "removable_count"),
        locked_count: count_field(value, "locked_count"),
        at_limit: value
            .get("at_limit")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        slots,
    }
}
