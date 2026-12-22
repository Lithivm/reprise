//! 网易云音乐源（M4）：eapi 协议客户端 + 自适应并发下载引擎 + lofty 打标。
//!
//! 移植自 XDflight/NeteaseMusicDownloader（云音下载姬，AGPL-3.0，与本项目同许可）：
//! - [`client`]：eapi 请求编解码/会话/登录（QR·手机·cookie 导入）/目录/直链/歌词，
//!   风控仿官方桌面客户端（UA、header 对象、cookie 回传、节流带抖动、访客令牌）；
//! - [`crypto`]：eapi AES-128-ECB/PKCS7 编解码与匿名访客用户名；
//! - [`models`]：音质档位/曲目/歌单/直链/歌词模型；
//! - [`session`]：设备身份与会话（持久化 `<state>/netease.json`）；
//! - [`link`]：链接/分享文案/裸 id 解析；
//! - [`engine`]：自适应并发（AIMD）+ 分块 Range + 断点续传 + MD5 校验下载引擎；
//! - [`gd`]：GD Studio 公共解析 API（免登录取流，第三方；CC BY-NC 4.0）；
//! - [`tagging`]：lofty 打标（标签/封面/歌词）。
//!
//! 约束遵循：只用 ureq（经注入的 [`reprise_net::http::HttpAll`]，mock 可测）；不引入
//! tokio/reqwest/rand/serde-derive（设备身份抖动用 [`session::SysRng`]，模型手动 Value 解析）。

pub mod client;
pub mod crypto;
pub mod engine;
pub mod gd;
pub mod link;
pub mod models;
pub mod session;
pub mod tagging;

pub use client::{ClientOptions, Error, NeteaseClient, QrState};
pub use engine::{Engine, EngineOptions, FailKind, FetchError, TrackError, TrackResult};
pub use gd::GdStudioClient;
pub use models::{ArtistSummary, Collection, CollectionKind, Level, SongUrl, Track};
pub use session::{Account, Session};

/// 网易云取流来源：官方 eapi（登录账号 / 匿名游客）或 GD Studio 公共解析 API。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ResolveSource {
    /// 官方 eapi：已登录用账号权益；未登录走匿名访客。
    #[default]
    Official,
    /// GD Studio 公共解析 API（免登录，第三方；CC BY-NC 4.0，非商用）。
    GdStudio,
}

impl ResolveSource {
    /// 解析显式设置值（`official` / `gd`）；`auto` 或缺省返回 `None`。
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "official" | "login" => Some(Self::Official),
            "gd" | "gdstudio" | "gd_studio" => Some(Self::GdStudio),
            _ => None,
        }
    }

    /// `auto` 语义：未登录默认 GD Studio（免登录源），已登录默认官方账号源。
    pub fn auto(logged_in: bool) -> Self {
        if logged_in {
            Self::Official
        } else {
            Self::GdStudio
        }
    }

    /// 由设置值（`auto`/`official`/`gd`）+ 登录态解析实际来源；未知值按 `auto`。
    pub fn from_setting(setting: &str, logged_in: bool) -> Self {
        Self::parse(setting).unwrap_or_else(|| Self::auto(logged_in))
    }
}

#[cfg(test)]
mod resolve_source_tests {
    use super::ResolveSource;

    #[test]
    fn auto_prefers_gd_when_logged_out() {
        assert_eq!(ResolveSource::auto(false), ResolveSource::GdStudio);
        assert_eq!(ResolveSource::auto(true), ResolveSource::Official);
        assert_eq!(ResolveSource::from_setting("auto", false), ResolveSource::GdStudio);
        assert_eq!(ResolveSource::from_setting("", true), ResolveSource::Official);
        assert_eq!(ResolveSource::from_setting("gd", true), ResolveSource::GdStudio);
        assert_eq!(ResolveSource::from_setting("official", false), ResolveSource::Official);
        assert_eq!(ResolveSource::parse("GD"), Some(ResolveSource::GdStudio));
        assert_eq!(ResolveSource::parse("nope"), None);
    }
}