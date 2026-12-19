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
//! - [`tagging`]：lofty 打标（标签/封面/歌词）。
//!
//! 约束遵循：只用 ureq（经注入的 [`reprise_net::http::HttpAll`]，mock 可测）；不引入
//! tokio/reqwest/rand/serde-derive（设备身份抖动用 [`session::SysRng`]，模型手动 Value 解析）。

pub mod client;
pub mod crypto;
pub mod engine;
pub mod link;
pub mod models;
pub mod session;
pub mod tagging;

pub use client::{ClientOptions, Error, NeteaseClient, QrState};
pub use engine::{Engine, EngineOptions, FailKind, FetchError, TrackError, TrackResult};
pub use models::{Collection, CollectionKind, Level, SongUrl, Track};
pub use session::{Account, Session};