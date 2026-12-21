//! 账户页：三源横向大卡，展开 = 凭据表单 + 登录 + 测试连接。
//!
//! - Apple：邮箱/密码/2FA（登录回调轮询 otp_slot 等填码）；
//! - Qobuz：邮箱/密码（login 后持久化到 `<state>/qobuz.json`）；
//! - 网易云：窗口内二维码（qrcode 模块矩阵渲染）+ 轮询扫码状态。
//!
//! 登录一律用户亲自操作（agent 不经手密码）。

use gpui::{
    ClipboardItem, Context, FontWeight, KeyDownEvent, ParentElement, SharedString, Styled, div,
    prelude::*, px, rgb, rgba,
};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use reprise_net::http::HttpGet;
use reprise_runtime::sources::netease::ResolveSource;

use crate::icons::icon;
use crate::settings::CONFIG_PATH;
use crate::search_input::TextInput;
use crate::view_download::PROVIDERS;
use crate::widgets;
use crate::{AcctMsg, AcctMsgKind, QrStatus, RepriseApp, STATE_DIR};
const TEST_URLS: [&str; 3] = [
    "https://music.apple.com",
    "https://www.qobuz.com",
    "https://music.163.com",
];

impl RepriseApp {
    pub fn view_account(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let pal = self.pal();
        let cards = div()
            .flex()
            .flex_col()
            .gap_3()
            .pb(px(8.0))
            .child(self.account_card(0, cx))
            .child(self.account_card(1, cx))
            .child(self.account_card(2, cx));
        widgets::page()
            .child(widgets::page_header(
                pal,
                self.t("tab_account"),
                self.t("account_subtitle"),
            ))
            .child(widgets::scroll("account-scroll").child(cards))
    }

    fn account_logged_in(&self, idx: usize) -> bool {
        match idx {
            0 => {
                let state = Path::new(STATE_DIR);
                state.join("session.json").exists() || state.join("store.json").exists()
            }
            1 => crate::qobuz_available(),
            _ => crate::netease_available(),
        }
    }

    fn acct_msg_text(&self, msg: &AcctMsg) -> String {
        let base = match msg.kind {
            AcctMsgKind::LoggedIn => self.t("login_ok"),
            AcctMsgKind::LoginFail => self.t("login_fail"),
            AcctMsgKind::LoginCancelled => self.t("login_cancelled"),
            AcctMsgKind::TestOk => self.t("conn_ok"),
            AcctMsgKind::TestFail => self.t("conn_fail"),
            AcctMsgKind::QrLoggedIn => self.t("qr_logged_in"),
        };
        match msg.detail.as_deref().filter(|d| !d.is_empty()) {
            Some(detail) => format!("{base}: {detail}"),
            None => base.to_owned(),
        }
    }

    fn account_card(&mut self, idx: usize, cx: &mut Context<Self>) -> gpui::Div {
        let pal = self.pal();
        let source = PROVIDERS[idx];
        let expanded = self.acct.expanded[idx];
        let status = self.acct.status[idx].clone();
        let busy = self.acct.busy[idx];
        let logged_in = self.account_logged_in(idx);
        let gd_selected =
            idx == 2 && self.netease_effective_source() == ResolveSource::GdStudio;
        let (badge_fg, badge_text) = if gd_selected && !busy {
            (pal.accent_text, self.t("netease_source_badge_gd"))
        } else {
            let fg = if logged_in { pal.ok } else { pal.muted };
            let text = self.t(if busy {
                "account_working"
            } else if logged_in {
                "logged_in"
            } else {
                "not_logged_in"
            });
            (fg, text)
        };
        let account_note = if idx == 2 && gd_selected {
            "account_netease_gd"
        } else {
            ["account_apple", "account_qobuz", "account_netease"][idx]
        };

        let mut card = widgets::panel(pal).flex().flex_col().gap_3().p(px(12.0));

        // 卡头：名字 + 登录徽标 + 展开/收起。
        let head = div()
            .id(("account-provider", idx))
            .flex()
            .items_center()
            .gap_3()
            .p(px(6.0))
            .rounded_lg()
            .cursor_pointer()
            .hover(move |style| style.bg(rgb(pal.card_hover)))
            .child(crate::branding::provider(source, 44.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(widgets::source_name(self, source)),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(pal.muted))
                            .child(self.t(account_note)),
                    ),
            )
            .child(widgets::badge(pal.card_hover, badge_fg, badge_text))
            .child(icon(
                if expanded {
                    "chevron-down"
                } else {
                    "chevron-right"
                },
                pal.muted,
                15.0,
            ));
        card = card.child(widgets::click(head, cx, move |this, _, _| {
            this.acct.expanded[idx] = !this.acct.expanded[idx];
            if idx == 2
                && this.acct.expanded[idx]
                && this.netease_effective_source() == ResolveSource::Official
                && !this.account_logged_in(idx)
                && this.acct.qr.is_none()
                && this.acct.status[2].is_none()
            {
                this.start_netease_qr();
            }
        }));

        if let Some(msg) = status {
            let (color, bg) = match msg.kind {
                AcctMsgKind::LoggedIn | AcctMsgKind::TestOk | AcctMsgKind::QrLoggedIn => {
                    (pal.ok, pal.card_hover)
                }
                AcctMsgKind::LoginCancelled => (pal.muted, pal.card_hover),
                _ => (pal.danger, pal.danger_bg),
            };
            let text = self.acct_msg_text(&msg);
            let is_error = matches!(msg.kind, AcctMsgKind::LoginFail | AcctMsgKind::TestFail);
            let mut row = div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .rounded_md()
                .p(px(10.0))
                .bg(rgb(bg))
                .text_sm()
                .text_color(rgb(color))
                .child(div().flex_1().min_w_0().child(SharedString::from(text.clone())));
            if is_error {
                let key = format!("acct-error-{idx}");
                let copied = self.copied_error.as_deref() == Some(key.as_str());
                let label = if copied {
                    self.t("error_copied")
                } else {
                    self.t("copy_error")
                };
                let copy_text = text.clone();
                let key_for_click = key.clone();
                row = row.child(widgets::chip(
                    ("acct-error-copy", idx),
                    label,
                    false,
                    pal,
                    cx,
                    move |this, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copy_text.clone()));
                        this.copied_error = Some(key_for_click.clone());
                        cx.notify();
                    },
                ));
            }
            card = card.child(row);
        }

        if expanded {
            let form = match idx {
                0 => self.apple_form(cx),
                1 => self.qobuz_form(cx),
                _ => self.netease_form(cx),
            };
            // 测试连接（三源共用）。
            let test = widgets::icon_button(
                ("acct-test", idx),
                "signal",
                self.t("test_conn"),
                pal,
                false,
                busy,
                cx,
                move |this, _, _| {
                    this.acct.busy[idx] = true;
                    let tx = this.events_tx.clone();
                    let url = TEST_URLS[idx];
                    let proxy = this.settings.proxy.clone();
                    std::thread::spawn(move || {
                        let http = crate::build_http_client(&proxy);
                        let ok = http
                            .get(url, &std::collections::BTreeMap::new(), None)
                            .is_ok();
                        let _ = tx.send(crate::UiEvent::AcctMsg {
                            idx,
                            kind: if ok {
                                AcctMsgKind::TestOk
                            } else {
                                AcctMsgKind::TestFail
                            },
                            detail: None,
                        });
                    });
                },
            );
            card = card.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p(px(14.0))
                    .rounded_lg()
                    .bg(rgb(pal.bg))
                    .child(form)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .pt(px(10.0))
                            .border_t_1()
                            .border_color(rgb(pal.border))
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(rgb(pal.muted))
                                    .child(self.t("test_conn")),
                            )
                            .child(test),
                    ),
            );
        }
        card
    }

    fn apple_form(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let pal = self.pal();
        let login = widgets::text_button(
            "apple-login",
            None,
            self.t("login"),
            pal,
            widgets::ButtonKind::Primary,
            self.acct.busy[0],
            cx,
            |this, _, cx| this.start_apple_login(cx),
        );
        let a = &self.acct;
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(self.field(&a.apple_email, self.t("apple_id")))
            .child(self.field(&a.apple_pwd, self.t("password")))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .w_full()
                    .max_w(px(520.0))
                    .child(login),
            )
    }

    fn qobuz_form(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let pal = self.pal();
        let login = widgets::text_button(
            "qobuz-login",
            None,
            self.t("login"),
            pal,
            widgets::ButtonKind::Primary,
            self.acct.busy[1],
            cx,
            |this, _, cx| this.start_qobuz_login(cx),
        );
        let a = &self.acct;
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(self.field(&a.qobuz_email, self.t("email")))
            .child(self.field(&a.qobuz_pwd, self.t("password")))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .w_full()
                    .max_w(px(520.0))
                    .child(login),
            )
    }

    pub fn render_apple_otp_modal(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let pal = self.pal();
        let field = self.field(&self.acct.apple_2fa, self.t("two_fa"));
        let error = if self.acct.apple_otp_error {
            let key = "acct-error-2fa";
            let copied = self.copied_error.as_deref() == Some(key);
            let label = if copied {
                self.t("error_copied")
            } else {
                self.t("copy_error")
            };
            let text = self.t("two_fa_invalid").to_owned();
            let copy_text = text.clone();
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .text_sm()
                .text_color(rgb(pal.danger))
                .child(text)
                .child(widgets::chip(
                    "acct-error-2fa-copy",
                    label,
                    false,
                    pal,
                    cx,
                    move |this, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copy_text.clone()));
                        this.copied_error = Some(key.to_owned());
                        cx.notify();
                    },
                ))
        } else {
            div()
        };
        let cancel = widgets::text_button(
            "apple-otp-cancel",
            None,
            self.t("cancel"),
            pal,
            widgets::ButtonKind::Secondary,
            false,
            cx,
            |this, window, cx| this.cancel_apple_login(window, cx),
        );
        let submit = widgets::text_button(
            "apple-otp-submit",
            None,
            self.t("submit_otp"),
            pal,
            widgets::ButtonKind::Primary,
            false,
            cx,
            |this, window, cx| this.submit_apple_otp(window, cx),
        );
        let body = div()
            .flex()
            .flex_col()
            .gap_3()
            .px(px(20.0))
            .pb(px(18.0))
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(pal.muted))
                    .child(self.t("two_fa_prompt")),
            )
            .child(field)
            .child(error);
        let panel = widgets::panel(pal)
            .w(px(400.0))
            .max_w_full()
            .flex()
            .flex_col()
            .shadow_lg()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(20.0))
                    .pt(px(18.0))
                    .pb(px(10.0))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.t("two_fa_title")),
                    ),
            )
            .child(body)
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
                    .child(submit),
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
                    this.cancel_apple_login(window, cx);
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .child(widgets::swallow(panel));
        widgets::click(overlay, cx, |this, window, cx| {
            this.cancel_apple_login(window, cx)
        })
    }

    fn submit_apple_otp(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        let code = self.acct.apple_2fa.update(cx, |t, _| t.content());
        let code = code.trim().to_owned();
        if code.len() != 6 || !code.chars().all(|c| c.is_ascii_digit()) {
            self.acct.apple_otp_error = true;
            cx.notify();
            return;
        }
        *self.acct.otp_slot.lock().unwrap() = Some(code);
        self.acct.apple_otp_open = false;
        self.acct.apple_otp_error = false;
        window.blur(cx);
        cx.notify();
    }

    fn cancel_apple_login(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        if !self.acct.apple_otp_open {
            return;
        }
        self.acct.otp_cancel.store(true, Ordering::SeqCst);
        self.acct.apple_otp_open = false;
        self.acct.apple_otp_error = false;
        self.acct.apple_2fa.update(cx, |t, _| t.set_content(""));
        window.blur(cx);
        cx.notify();
    }

    fn netease_effective_source(&self) -> ResolveSource {
        ResolveSource::from_setting(&self.settings.netease_source, crate::netease_logged_in())
    }

    /// 网易云取流源：互斥打勾复选框（扫码登录 / GD Studio API）+ 对应内容区。
    fn netease_form(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let pal = self.pal();
        let effective = self.netease_effective_source();
        let official =
            self.netease_source_row(ResolveSource::Official, "netease_source_official", cx);
        let gd = self.netease_source_row(ResolveSource::GdStudio, "netease_source_gd", cx);
        let body = if effective == ResolveSource::GdStudio {
            div()
                .flex()
                .flex_col()
                .gap_2()
                .p(px(10.0))
                .rounded_lg()
                .bg(rgb(pal.card_hover))
                .child(
                    div()
                        .text_sm()
                        .text_color(rgb(pal.fg))
                        .child(self.t("netease_gd_notice")),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(rgb(pal.muted))
                        .child(self.t("netease_gd_search_note")),
                )
        } else {
            div().flex().flex_col().gap_2().child(self.netease_qr(cx))
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(pal.muted))
                    .child(self.t("netease_source_group")),
            )
            .child(official)
            .child(gd)
            .child(body)
    }

    /// 互斥打勾复选框行（选中态打勾；点选即切换）。
    fn netease_source_row(
        &mut self,
        target: ResolveSource,
        label_key: &'static str,
        cx: &mut Context<Self>,
    ) -> impl gpui::IntoElement + use<> {
        let pal = self.pal();
        let active = self.netease_effective_source() == target;
        let boxed = div()
            .flex()
            .items_center()
            .justify_center()
            .size(px(16.0))
            .rounded(px(3.0))
            .border_1()
            .border_color(rgb(pal.control_border()))
            .when(active, |el| el.bg(rgb(pal.accent_soft)))
            .when(active, |el| el.child(icon("check", pal.accent_text, 12.0)));
        let row = div()
            .id((
                "netease-source",
                usize::from(target == ResolveSource::GdStudio),
            ))
            .flex()
            .items_center()
            .gap_2()
            .p(px(6.0))
            .rounded_md()
            .cursor_pointer()
            .hover(move |style| style.bg(rgb(pal.card_hover)))
            .child(boxed)
            .child(div().text_sm().child(self.t(label_key)));
        widgets::click(row, cx, move |this, _, cx| {
            this.select_netease_source(target, cx)
        })
    }

    fn select_netease_source(&mut self, target: ResolveSource, cx: &mut Context<Self>) {
        let setting = match target {
            ResolveSource::Official => "official",
            ResolveSource::GdStudio => "gd",
        };
        self.settings.netease_source = setting.to_owned();
        self.editing.netease_source = setting.to_owned();
        if let Err(error) = self.settings.save(Path::new(CONFIG_PATH)) {
            eprintln!("netease source save failed: {error}");
        }
        if target == ResolveSource::GdStudio {
            // 切到 GD 源：让进行中的二维码轮询失效并清理界面状态。
            self.qr_gen = self.qr_gen.wrapping_add(1);
            self.qr_polling = false;
            self.acct.qr = None;
            self.acct.busy[2] = false;
            self.acct.status[2] = None;
        } else if !crate::netease_logged_in()
            && self.acct.qr.is_none()
            && self.acct.status[2].is_none()
        {
            self.start_netease_qr();
        }
        cx.notify();
    }

    /// 网易云 QR：未初始化时给刷新按钮；有会话时渲染模块矩阵 + 状态。
    fn netease_qr(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let pal = self.pal();
        let Some(qr) = self.acct.qr.as_ref() else {
            let btn = widgets::icon_button(
                "netease-qr-refresh",
                "arrow-path",
                self.t("refresh_qr"),
                pal,
                false,
                self.acct.busy[2],
                cx,
                |this, _, _| this.start_netease_qr(),
            );
            return div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(div().text_sm().text_color(rgb(pal.muted)).child(self.t(
                    if self.acct.busy[2] {
                        "qr_loading"
                    } else {
                        "qr_generate"
                    },
                )))
                .child(btn);
        };
        let status_text = match qr.status {
            QrStatus::Waiting => self.t("qr_waiting"),
            QrStatus::Scanned => self.t("qr_scanned"),
            QrStatus::Confirmed => self.t("qr_confirmed"),
            QrStatus::Expired => self.t("qr_expired"),
            QrStatus::None => "",
        };
        // 模块矩阵 → 像素网格（每模块 4px）。
        let module = 4.0f32;
        let grid = div()
            .w(px(qr.width as f32 * module))
            .flex()
            .flex_col()
            .flex_shrink_0()
            .children(qr.cells.chunks_exact(qr.width).map(|row| {
                div()
                    .flex()
                    .flex_shrink_0()
                    .children(row.iter().map(|black| {
                        div().size(px(module)).flex_shrink_0().bg(rgb(if *black {
                            0x000000
                        } else {
                            0xffffff
                        }))
                    }))
            }));
        let refresh = widgets::icon_button(
            "netease-qr-refresh",
            "arrow-path",
            self.t("refresh_qr"),
            pal,
            false,
            false,
            cx,
            |this, _, _| this.start_netease_qr(),
        );
        let status_color = match qr.status {
            QrStatus::Confirmed => pal.ok,
            QrStatus::Expired => pal.danger,
            _ => pal.muted,
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .items_center()
            .child(div().text_sm().child(SharedString::from(self.t("qr_hint"))))
            .child(
                div()
                    .bg(rgb(0xffffff))
                    .p(px(module * 4.0))
                    .rounded_md()
                    .child(grid),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(status_color))
                    .child(SharedString::from(status_text)),
            )
            .child(refresh)
    }

    fn field(&self, entity: &gpui::Entity<TextInput>, label: &str) -> gpui::Div {
        div()
            .flex()
            .flex_col()
            .gap_1()
            .max_w(px(520.0))
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(self.pal().muted))
                    .child(SharedString::from(label)),
            )
            .child(entity.clone())
    }

    /// Apple 登录：Runtime::login，2FA 回调通知界面弹窗取码。
    fn start_apple_login(&mut self, cx: &mut Context<Self>) {
        let email = self.acct.apple_email.update(cx, |t, _| t.content());
        let password = self.acct.apple_pwd.update(cx, |t, _| t.content());
        if email.trim().is_empty() || password.is_empty() {
            self.acct.status[0] = Some(AcctMsg {
                kind: AcctMsgKind::LoginFail,
                detail: Some(self.t("creds_required").to_owned()),
            });
            return;
        }
        self.acct.otp_cancel.store(false, Ordering::SeqCst);
        *self.acct.otp_slot.lock().unwrap() = None;
        self.acct.apple_otp_open = false;
        self.acct.apple_otp_error = false;
        self.acct.apple_2fa.update(cx, |t, _| t.set_content(""));
        self.acct.busy[0] = true;
        let tx = self.events_tx.clone();
        let otp = self.acct.otp_slot.clone();
        let cancel = self.acct.otp_cancel.clone();
        let proxy = self.settings.proxy.clone();
        std::thread::spawn(move || {
            let result = (|| -> Result<String, String> {
                let http: Arc<dyn reprise_net::HttpAll> =
                    Arc::new(crate::build_http_client(&proxy));
                let runtime = reprise_runtime::runtime::Runtime::create_with(
                    STATE_DIR,
                    &reprise_runtime::runtime::CreateOptions {
                        http: Some(http),
                        backend: "port",
                        ..Default::default()
                    },
                )
                .map_err(|e| e.to_string())?;
                let otp2 = otp.clone();
                let cancel2 = cancel.clone();
                let tx_otp = tx.clone();
                let summary = runtime
                    .login(reprise_runtime::resilience::LoginOptions {
                        email: &email,
                        password: &password,
                        two_factor: Some(&mut move || {
                            let _ = tx_otp.send(crate::UiEvent::AppleOtpRequired);
                            for _ in 0..600 {
                                if cancel2.load(Ordering::SeqCst) {
                                    return String::new();
                                }
                                if let Some(code) = otp2.lock().unwrap().take() {
                                    if !code.trim().is_empty() {
                                        return code;
                                    }
                                }
                                std::thread::sleep(std::time::Duration::from_millis(200));
                            }
                            String::new()
                        }),
                        store_state: Some(STATE_DIR),
                        session_out: None,
                    })
                    .map_err(|e| e.to_string())?;
                Ok(format!("{} | {}", summary.dsid, summary.storefront))
            })();
            let (kind, detail) = match result {
                Ok(msg) => (AcctMsgKind::LoggedIn, Some(msg)),
                Err(_) if cancel.load(Ordering::SeqCst) => (AcctMsgKind::LoginCancelled, None),
                Err(e) => (AcctMsgKind::LoginFail, Some(e)),
            };
            let _ = tx.send(crate::UiEvent::AcctMsg {
                idx: 0,
                kind,
                detail,
            });
        });
    }

    /// Qobuz 登录：login 后持久化会话。
    fn start_qobuz_login(&mut self, cx: &mut Context<Self>) {
        let email = self.acct.qobuz_email.update(cx, |t, _| t.content());
        let password = self.acct.qobuz_pwd.update(cx, |t, _| t.content());
        if email.trim().is_empty() || password.is_empty() {
            self.acct.status[1] = Some(AcctMsg {
                kind: AcctMsgKind::LoginFail,
                detail: Some(self.t("creds_required").to_owned()),
            });
            return;
        }
        self.acct.busy[1] = true;
        let tx = self.events_tx.clone();
        let proxy = self.settings.proxy.clone();
        std::thread::spawn(move || {
            let result = (|| -> Result<String, String> {
                let (id, secret) = crate::qobuz_app_credentials()
                    .ok_or_else(|| "Qobuz app credentials missing".to_owned())?;
                let http: Arc<dyn reprise_net::HttpAll> =
                    Arc::new(crate::build_http_client(&proxy));
                let mut client = reprise_runtime::sources::qobuz::QobuzClient::new(
                    http,
                    reprise_runtime::sources::qobuz::QobuzSession::unauthenticated(id, secret),
                )
                .map_err(|e| e.to_string())?;
                let session = client.login(&email, &password).map_err(|e| e.to_string())?;
                session
                    .save(Path::new(STATE_DIR))
                    .map_err(|e| e.to_string())?;
                Ok(format!("user {}", session.user_id))
            })();
            let (kind, detail) = match result {
                Ok(msg) => (AcctMsgKind::LoggedIn, Some(msg)),
                Err(e) => (AcctMsgKind::LoginFail, Some(e)),
            };
            let _ = tx.send(crate::UiEvent::AcctMsg {
                idx: 1,
                kind,
                detail,
            });
        });
    }

    /// 网易云 QR：取 key + 编模块矩阵，回 UI 后由 QrInit 启动轮询。
    fn start_netease_qr(&mut self) {
        if self.acct.busy[2] {
            return;
        }
        self.qr_gen += 1;
        let generation = self.qr_gen;
        self.qr_polling = false;
        self.acct.qr = None;
        self.acct.status[2] = None;
        self.acct.busy[2] = true;
        let tx = self.events_tx.clone();
        let proxy = self.settings.proxy.clone();
        std::thread::spawn(move || {
            let fail = |detail: String| {
                let _ = tx.send(crate::UiEvent::AcctMsg {
                    idx: 2,
                    kind: AcctMsgKind::LoginFail,
                    detail: Some(detail),
                });
            };
            let http = match crate::netease_qr_http(&proxy) {
                Ok(http) => http,
                Err(detail) => {
                    fail(detail.into());
                    return;
                }
            };
            let client = reprise_runtime::sources::netease::NeteaseClient::new(
                Arc::new(http),
                reprise_runtime::sources::netease::session::Session::load(Path::new(STATE_DIR))
                    .unwrap_or_default(),
                reprise_runtime::sources::netease::ClientOptions::default(),
            );
            let key = match client.qr_login_key() {
                Ok(key) => key,
                Err(error) => {
                    fail(crate::qr_request_error(&error));
                    return;
                }
            };
            let text = reprise_runtime::sources::netease::NeteaseClient::qr_login_url(&key);
            let Ok(code) = qrcode::QrCode::new(text) else {
                let _ = tx.send(crate::UiEvent::AcctMsg {
                    idx: 2,
                    kind: AcctMsgKind::LoginFail,
                    detail: Some("qr: encode failed".to_owned()),
                });
                return;
            };
            let width = code.width();
            let cells = code
                .to_colors()
                .iter()
                .map(|c| matches!(c, qrcode::types::Color::Dark))
                .collect();
            let _ = tx.send(crate::UiEvent::QrInit {
                generation,
                key,
                width,
                cells,
            });
        });
    }
}
