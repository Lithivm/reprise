//! 账户页：三源横向大卡，展开 = 凭据表单 + 登录 + 测试连接。
//!
//! - Apple：邮箱/密码/2FA（登录回调轮询 otp_slot 等填码）；
//! - Qobuz：邮箱/密码（login 后持久化到 `<state>/qobuz.json`）；
//! - 网易云：窗口内二维码（qrcode 模块矩阵渲染）+ 轮询扫码状态。
//!
//! 登录一律用户亲自操作（agent 不经手密码）。

use gpui::{div, px, rgb, prelude::*, Context, ParentElement, SharedString, Styled};
use std::sync::Arc;

use reprise_net::http::HttpGet;

use crate::search_input::TextInput;
use crate::icons::icon;
use crate::{QrStatus, RepriseApp};
const TEST_URLS: [&str; 3] = [
    "https://music.apple.com",
    "https://www.qobuz.com",
    "https://music.163.com",
];

impl RepriseApp {
    pub fn view_account(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let cards = div()
            .flex()
            .flex_row()
            .gap_3()
            .p(px(16.0))
            .child(self.account_card(0, cx))
            .child(self.account_card(1, cx))
            .child(self.account_card(2, cx));
        div().flex_1().flex().flex_col().child(cards)
    }

    fn account_card(&mut self, idx: usize, cx: &mut Context<Self>) -> gpui::Div {
        let pal = self.pal();
        let name = ["Apple Music", "Qobuz", "网易云"][idx];
        let expanded = self.acct.expanded[idx];
        let status = self.acct.status[idx].clone();
        let busy = self.acct.busy[idx];

        let mut card = div()
            .w(px(360.0))
            .flex()
            .flex_col()
            .gap_2()
            .p(px(12.0))
            .rounded_lg()
            .bg(rgb(pal.card));

        // 卡头：名字 + 展开/收起。
        let mut head = div()
            .flex()
            .flex_row()
            .justify_between()
            .cursor_pointer()
            .child(div().text_lg().child(SharedString::from(name)));
        head.interactivity().on_mouse_down(gpui::MouseButton::Left, cx.listener(move |this, _, _, _| {
            this.acct.expanded[idx] = !this.acct.expanded[idx];
        }));
        card = card.child(head);

        if !status.is_empty() {
            card = card.child(
                div()
                    .text_sm()
                    .text_color(rgb(pal.muted))
                    .child(SharedString::from(status)),
            );
        }

        if expanded {
            match idx {
                0 => card = card.child(self.apple_form(cx)),
                1 => card = card.child(self.qobuz_form(cx)),
                _ => card = card.child(self.netease_qr(cx)),
            }
            // 测试连接（三源共用）。
            let mut test = div()
                .px(px(10.0))
                .py(px(4.0))
                .rounded_md()
                .bg(rgb(pal.card_hover))
                .cursor_pointer()
                .child(icon("signal", pal.fg, 16.0));
            if busy {
                test = test.child(SharedString::from("…"));
            }
            test.interactivity().on_mouse_down(gpui::MouseButton::Left, cx.listener(move |this, _, _, _| {
                this.acct.busy[idx] = true;
                let tx = this.events_tx.clone();
                let url = TEST_URLS[idx];
                std::thread::spawn(move || {
                    let http = reprise_net::UreqClient::new();
                    let ok = http
                        .get(url, &std::collections::BTreeMap::new(), None)
                        .is_ok();
                    let _ = tx.send(crate::UiEvent::AcctMsg {
                        idx,
                        msg: if ok { "conn: ok" } else { "conn: fail" }.to_owned(),
                    });
                });
            }));
            card = card.child(test);
        }
        card
    }

    fn apple_form(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let pal = self.pal();
        let a = &self.acct;
        let mut login = div()
            .px(px(10.0))
            .py(px(4.0))
            .rounded_md()
            .bg(rgb(pal.accent))
            .cursor_pointer()
            .text_color(rgb(0xffffff))
            .child(icon("arrow-right-on-rectangle", 0xffffff, 16.0));
        login.interactivity().on_mouse_down(gpui::MouseButton::Left, cx.listener(|this, _, _, cx| {
            this.start_apple_login(cx);
        }));
        // 2FA 填码提交：写入 otp_slot 供登录回调取走。
        let mut submit_otp = div()
            .px(px(10.0))
            .py(px(4.0))
            .rounded_md()
            .bg(rgb(pal.card_hover))
            .cursor_pointer()
            .child(icon("lock-closed", pal.fg, 16.0));
        submit_otp.interactivity().on_mouse_down(gpui::MouseButton::Left, cx.listener(|this, _, _, cx| {
            let code = this.acct.apple_2fa.update(cx, |t, _| t.content());
            *this.acct.otp_slot.lock().unwrap() = Some(code);
        }));
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(self.field(&a.apple_email, self.t("email")))
            .child(self.field(&a.apple_pwd, self.t("password")))
            .child(self.field(&a.apple_2fa, self.t("two_fa")))
            .child(submit_otp)
            .child(login)
    }

    fn qobuz_form(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let pal = self.pal();
        let a = &self.acct;
        let mut login = div()
            .px(px(10.0))
            .py(px(4.0))
            .rounded_md()
            .bg(rgb(pal.accent))
            .cursor_pointer()
            .text_color(rgb(0xffffff))
            .child(icon("arrow-right-on-rectangle", 0xffffff, 16.0));
        login.interactivity().on_mouse_down(gpui::MouseButton::Left, cx.listener(|this, _, _, cx| {
            this.start_qobuz_login(cx);
        }));
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(self.field(&a.qobuz_email, self.t("email")))
            .child(self.field(&a.qobuz_pwd, self.t("password")))
            .child(login)
    }

    /// 网易云 QR：未初始化时给刷新按钮；有会话时渲染模块矩阵 + 状态。
    fn netease_qr(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let pal = self.pal();
        let Some(qr) = self.acct.qr.as_ref() else {
            let mut btn = div()
                .px(px(10.0))
                .py(px(4.0))
                .rounded_md()
                .bg(rgb(pal.card_hover))
                .cursor_pointer()
                .child(icon("arrow-path", pal.fg, 16.0));
            btn.interactivity().on_mouse_down(gpui::MouseButton::Left, cx.listener(|this, _, _, _| {
                this.start_netease_qr();
            }));
            return div().flex().flex_col().gap_2().child(btn);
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
            .w(px((qr.width as f32 * module) as f32))
            .flex()
            .flex_row()
            .flex_wrap()
            .children(qr.cells.iter().map(|black| {
                div()
                    .w(px(module))
                    .h(px(module))
                    .bg(rgb(if *black { 0x000000 } else { 0xffffff }))
            }));
        let mut refresh = div()
            .px(px(10.0))
            .py(px(4.0))
            .rounded_md()
            .bg(rgb(pal.card_hover))
            .cursor_pointer()
            .child(icon("arrow-path", pal.fg, 16.0));
        refresh.interactivity().on_mouse_down(gpui::MouseButton::Left, cx.listener(|this, _, _, _| {
            this.start_netease_qr();
        }));
        div()
            .flex()
            .flex_col()
            .gap_2()
            .items_center()
            .child(div().text_sm().child(SharedString::from(self.t("qr_hint"))))
            .child(grid)
            .child(div().text_sm().child(SharedString::from(status_text)))
            .child(refresh)
    }

    fn field(&self, entity: &gpui::Entity<TextInput>, label: &str) -> gpui::Div {
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().text_sm().text_color(rgb(self.pal().muted)).child(SharedString::from(label)))
            .child(entity.clone())
    }

    /// Apple 登录：Runtime::login，2FA 回调轮询 otp_slot。
    fn start_apple_login(&mut self, cx: &mut Context<Self>) {
        let email = self.acct.apple_email.update(cx, |t, _| t.content());
        let password = self.acct.apple_pwd.update(cx, |t, _| t.content());
        if email.trim().is_empty() || password.is_empty() {
            self.acct.status[0] = "email/password required".to_owned();
            return;
        }
        self.acct.busy[0] = true;
        let tx = self.events_tx.clone();
        let otp = self.acct.otp_slot.clone();
        std::thread::spawn(move || {
            let result = (|| -> Result<String, String> {
                let http: Arc<dyn reprise_net::HttpAll> = Arc::new(reprise_net::UreqClient::new());
                let runtime = reprise_runtime::runtime::Runtime::create_with(
                    "state",
                    &reprise_runtime::runtime::CreateOptions {
                        http: Some(http),
                        backend: "port",
                        ..Default::default()
                    },
                )
                .map_err(|e| e.to_string())?;
                let otp2 = otp.clone();
                let summary = runtime
                    .login(reprise_runtime::resilience::LoginOptions {
                        email: &email,
                        password: &password,
                        two_factor: Some(&mut move || {
                            // 轮询等用户在 2FA 框填码（最多 120s）。
                            for _ in 0..600 {
                                if let Some(code) = otp2.lock().unwrap().take() {
                                    if !code.trim().is_empty() {
                                        return code;
                                    }
                                }
                                std::thread::sleep(std::time::Duration::from_millis(200));
                            }
                            String::new()
                        }),
                        store_state: Some("state"),
                        session_out: None,
                    })
                    .map_err(|e| e.to_string())?;
                Ok(format!("login ok: {} | {}", summary.dsid, summary.storefront))
            })();
            let (idx, msg) = match result {
                Ok(msg) => (0usize, msg),
                Err(e) => (0usize, format!("login fail: {e}")),
            };
            let _ = tx.send(crate::UiEvent::AcctMsg { idx, msg });
        });
    }

    /// Qobuz 登录：login 后持久化会话。
    fn start_qobuz_login(&mut self, cx: &mut Context<Self>) {
        let email = self.acct.qobuz_email.update(cx, |t, _| t.content());
        let password = self.acct.qobuz_pwd.update(cx, |t, _| t.content());
        if email.trim().is_empty() || password.is_empty() {
            self.acct.status[1] = "email/password required".to_owned();
            return;
        }
        self.acct.busy[1] = true;
        let tx = self.events_tx.clone();
        std::thread::spawn(move || {
            let result = (|| -> Result<String, String> {
                let id = std::env::var("QOBUZ_APP_ID").unwrap_or_default();
                let secret = std::env::var("QOBUZ_APP_SECRET").unwrap_or_default();
                if id.is_empty() || secret.is_empty() {
                    return Err("Qobuz app credentials missing".to_owned());
                }
                let http: Arc<dyn reprise_net::HttpAll> = Arc::new(reprise_net::UreqClient::new());
                let mut client = reprise_runtime::sources::qobuz::QobuzClient::new(
                    http,
                    reprise_runtime::sources::qobuz::QobuzSession::unauthenticated(id, secret),
                )
                .map_err(|e| e.to_string())?;
                let session = client.login(&email, &password).map_err(|e| e.to_string())?;
                session
                    .save(std::path::Path::new("state"))
                    .map_err(|e| e.to_string())?;
                Ok(format!("login ok: user {}", session.user_id))
            })();
            let msg = match result {
                Ok(msg) => msg,
                Err(e) => format!("login fail: {e}"),
            };
            let _ = tx.send(crate::UiEvent::AcctMsg { idx: 1, msg });
        });
    }

    /// 网易云 QR：取 key + 编模块矩阵，回 UI 后由 QrInit 启动轮询。
    fn start_netease_qr(&mut self) {
        let tx = self.events_tx.clone();
        std::thread::spawn(move || {
            let client = reprise_runtime::sources::netease::NeteaseClient::new(
                Arc::new(reprise_net::UreqClient::new()),
                reprise_runtime::sources::netease::session::Session::load(
                    std::path::Path::new("state"),
                )
                .unwrap_or_default(),
                reprise_runtime::sources::netease::ClientOptions::default(),
            );
            let Ok(key) = client.qr_login_key() else {
                let _ = tx.send(crate::UiEvent::AcctMsg {
                    idx: 2,
                    msg: "qr: fetch key failed".to_owned(),
                });
                return;
            };
            let text = reprise_runtime::sources::netease::NeteaseClient::qr_login_url(&key);
            let Ok(code) = qrcode::QrCode::new(text) else {
                let _ = tx.send(crate::UiEvent::AcctMsg {
                    idx: 2,
                    msg: "qr: encode failed".to_owned(),
                });
                return;
            };
            let width = code.width();
            let cells = code.to_colors().iter().map(|c| matches!(c, qrcode::types::Color::Dark)).collect();
            let _ = tx.send(crate::UiEvent::QrInit { key, width, cells });
        });
    }
}