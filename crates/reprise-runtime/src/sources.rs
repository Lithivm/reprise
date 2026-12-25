//! 多源抽象（M1 地基）。
//!
//! reprised 最初只支持 Apple Music。为扩展网易云音乐 / Qobuz 等源，本模块提供：
//! - [`Source`]：源枚举 + 按链接 host 分发（[`Source::from_url`]）；
//! - [`SourceTrack`]：源无关的统一曲目模型——各源 resolve 的结果映射到它，
//!   再走统一的下载与打标流程（标签载荷仍用 AMDL 对齐的 `TrackMetadata`，
//!   见 `reprise-auth::live::catalog::CatalogTrack::to_track_metadata`）。
//!
//! 设计背景与已确认决策见仓库根 `MULTI_SOURCE.md` 与 `TODO.md` 的「多源扩展」节。
//! 实现路线：借参考逻辑 + ureq 自实现（不引 tokio/reqwest）。

use std::fmt;

pub mod naming;
pub mod netease;
pub mod proxy;
pub mod qobuz;
pub mod search;

/// 支持的音乐源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Source {
    /// Apple Music（music.apple.com / itunes.apple.com）——现有主源。
    Apple,
    /// 网易云音乐（music.163.com）——中文曲库。
    Netease,
    /// Qobuz（qobuz.com）——hifi / hi-res FLAC。
    Qobuz,
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Source::Apple => f.write_str("Apple Music"),
            Source::Netease => f.write_str("NetEase Cloud Music"),
            Source::Qobuz => f.write_str("Qobuz"),
        }
    }
}

impl Source {
    /// 按链接 host 分发到对应的源；无法识别时返回 `None`。
    ///
    /// 只匹配各源的官方域名（含子域），大小写不敏感；
    /// `music.apple.com.evil.com` 这类「前缀伪装」不会误判（见单元测试）。
    pub fn from_url(url: &str) -> Option<Source> {
        let host = url_host(url)?;
        if in_domain(&host, &["music.apple.com", "itunes.apple.com"]) {
            Some(Source::Apple)
        } else if in_domain(&host, &["music.163.com"]) {
            Some(Source::Netease)
        } else if in_domain(&host, &["qobuz.com"]) {
            Some(Source::Qobuz)
        } else {
            None
        }
    }
}

/// 从 URL 提取 host（小写）。无 scheme 或 host 为空时返回 `None`。
///
/// reprised 不引入 `url` crate，这里沿用仓库一贯的手动解析风格
/// （对照 `reprise-auth::store::url_host_path` / `reprise-net::urls::parse_link`）。
fn url_host(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    // 去掉 userinfo（user:pass@）与端口（:443）。
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    let host = authority.split(':').next().unwrap_or(authority);
    if host.is_empty() {
        None
    } else {
        Some(host.to_ascii_lowercase())
    }
}

/// `host` 是否等于 `domains` 中某个域名，或是其子域。
fn in_domain(host: &str, domains: &[&str]) -> bool {
    domains
        .iter()
        .any(|d| host == *d || host.ends_with(&format!(".{d}")))
}

/// 源无关的统一曲目模型。
///
/// 各源（Apple / 网易云 / Qobuz）的 resolve 结果都映射到它，再走统一的下载与
/// 打标流程。只保留「跨源都有意义」的字段；源特有 ID 放 [`SourceTrack::source_id`]
/// （Apple 为 adam_id、网易云为 song id、Qobuz 为 track id）。
/// 标签载荷不直接用本结构，而是映射到 AMDL 对齐的 `TrackMetadata`。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SourceTrack {
    /// 源内唯一 ID（Apple: adam_id；网易云: song id；Qobuz: track id）。
    pub source_id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    /// 时长（毫秒）。
    pub duration_ms: Option<i64>,
    pub isrc: String,
    pub track_number: Option<i64>,
    pub disc_number: Option<i64>,
    /// 封面图 URL（源提供）。
    pub artwork_url: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apple_urls_dispatch_to_apple() {
        assert_eq!(
            Source::from_url("https://music.apple.com/cn/album/x/123"),
            Some(Source::Apple)
        );
        assert_eq!(
            Source::from_url("https://itunes.apple.com/us/album/x/123"),
            Some(Source::Apple)
        );
        // 大小写不敏感。
        assert_eq!(
            Source::from_url("HTTPS://Music.Apple.com/cn/album/x"),
            Some(Source::Apple)
        );
    }

    #[test]
    fn netease_urls_dispatch_to_netease() {
        assert_eq!(
            Source::from_url("https://music.163.com/#/album?id=123"),
            Some(Source::Netease)
        );
        assert_eq!(
            Source::from_url("https://music.163.com/song?id=456"),
            Some(Source::Netease)
        );
    }

    #[test]
    fn qobuz_urls_dispatch_to_qobuz() {
        assert_eq!(
            Source::from_url("https://www.qobuz.com/us-en/album/x/1234567890"),
            Some(Source::Qobuz)
        );
        assert_eq!(
            Source::from_url("https://open.qobuz.com/album/x"),
            Some(Source::Qobuz)
        );
    }

    #[test]
    fn unknown_or_malformed_urls_dispatch_none() {
        assert_eq!(Source::from_url("https://example.com/album/x"), None);
        assert_eq!(Source::from_url("not a url"), None);
        // 「前缀伪装」子域不应误判为 Apple。
        assert_eq!(Source::from_url("https://music.apple.com.evil.com/x"), None);
    }

    #[test]
    fn source_track_default_is_empty() {
        let t = SourceTrack::default();
        assert_eq!(t.source_id, "");
        assert_eq!(t.title, "");
        assert!(t.duration_ms.is_none());
        assert!(t.track_number.is_none());
    }
}