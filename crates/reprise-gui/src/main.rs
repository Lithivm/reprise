//! reprised 桌面应用（GPUI 薄壳）。
//!
//! 构建前置（实测见 TODO.md 阶段 8「gpui 工具链探针」）：
//! - `GPUI_FXC_PATH` 指向 Windows SDK 的 `fxc.exe`；
//! - PATH 里有 WinLibs mingw64 的 `windres`/`gcc`（embed-resource 编译窗口 manifest 用）。

use gpui::{
    div, px, rgb, size, prelude::*, App, Bounds, Context, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, Styled, TitlebarOptions, Window, WindowBounds,
    WindowOptions,
};
use gpui_platform::application;

/// 左侧 tab 顺序即定稿顺序。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Download,
    Queue,
    Account,
    Logs,
    Settings,
}

const TABS: [(Tab, &str); 5] = [
    (Tab::Download, "下载"),
    (Tab::Queue, "队列"),
    (Tab::Account, "账户"),
    (Tab::Logs, "日志"),
    (Tab::Settings, "设置"),
];

/// 全局状态（阶段 7 逐步填充：配置/队列/搜索结果等）。
struct RepriseApp {
    tab: Tab,
}

impl Render for RepriseApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tab_bar = div()
            .flex()
            .flex_col()
            .w(px(160.0))
            .p(px(8.0))
            .gap_2()
            .children(TABS.map(|(t, label)| {
                let active = t == self.tab;
                let mut item = div()
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded_md()
                    .cursor_pointer()
                    .bg(if active { rgb(0x2f2f2f) } else { rgb(0x181818) })
                    .text_color(rgb(if active { 0xffffff } else { 0x9a9a9a }))
                    .child(SharedString::from(label));
                item.interactivity().on_click(cx.listener(move |this, _, _, _| this.tab = t));
                item
            }));

        let placeholder = match self.tab {
            Tab::Download => "下载：URL/文本搜索 + 源复选框 + 瀑布流结果（待建）",
            Tab::Queue => "队列：长条卡片 + 进度/速度 + 重试（待建）",
            Tab::Account => "账户：三源卡片 + 登录/2FA/二维码 + 测试连接（待建）",
            Tab::Logs => "日志：stderr logger 接入（待建）",
            Tab::Settings => "设置：主题/语言/并发/输出目录/质量偏好链（待建）",
        };
        let content = div()
            .flex_1()
            .p(px(16.0))
            .child(div().text_2xl().child(placeholder));

        div()
            .size_full()
            .flex()
            .bg(rgb(0x181818))
            .text_color(rgb(0xe0e0e0))
            .child(tab_bar)
            .child(content)
    }
}

fn main() {
    application().run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("reprised".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |_, cx| cx.new(|_| RepriseApp { tab: Tab::Download }),
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}