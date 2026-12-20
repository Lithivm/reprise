//! 跨源统一搜索（M5①）。
//!
//! 把 Apple（iTunes 公共搜索 API，无需账号）、网易云（eapi `/cloudsearch/pc`，
//! 匿名可用）、Qobuz（`/track/search`，需 app 凭据）的搜索结果映射到统一的
//! [`SearchHit`]，逐源 best-effort：某源失败不拖垮其余源，错误随结果返回。
//!
//! Apple 走 iTunes 公共搜索 API 且**不带 `country` 参数**（缺省全球目录，避免
//!  storefront 限制漏结果）；该端点公开、无需认证。

use std::sync::Arc;

use serde_json::Value;

use reprise_net::http::{HttpAll, HttpGet};

use crate::sources::Source;
use crate::sources::netease::NeteaseClient;
use crate::sources::qobuz::QobuzClient;

/// 一条搜索结果（源无关）。
#[derive(Debug, Clone, PartialEq)]
pub struct SearchHit {
    pub source: Source,
    /// 源内 ID（Apple: trackId；网易云: song id；Qobuz: track id）。
    pub source_id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    /// 时长（毫秒）；源未提供时为 `None`。
    pub duration_ms: Option<i64>,
    /// 指向源页面的链接（Apple trackViewUrl；其余源留空，由 CLI 按 ID 拼）。
    pub url: Option<String>,
}

impl SearchHit {
    pub fn to_json(&self) -> Value {
        serde_json::json!({
            "source": self.source.to_string(),
            "source_id": self.source_id,
            "title": self.title,
            "artist": self.artist,
            "album": self.album,
            "duration_ms": self.duration_ms,
            "url": self.url,
        })
    }
}

/// 单个源的搜索结果（含 best-effort 错误）。
#[derive(Debug, Clone)]
pub struct SourceResult {
    pub source: Source,
    pub hits: Vec<SearchHit>,
    /// 该源失败时的原因（成功为 `None`）。
    pub error: Option<String>,
}

impl SourceResult {
    pub fn to_json(&self) -> Value {
        serde_json::json!({
            "source": self.source.to_string(),
            "count": self.hits.len(),
            "hits": self.hits.iter().map(SearchHit::to_json).collect::<Vec<_>>(),
            "error": self.error,
        })
    }
}

/// 聚合搜索选项。
#[derive(Debug, Clone)]
pub struct SearchOptions {
    /// 每源返回条数上限。
    pub limit: u32,
    /// 要查询的源（缺省由调用方传全部）。
    pub sources: Vec<Source>,
}

/// 跨源统一搜索。逐源 best-effort：任一源失败只影响该源的 `error`。
///
/// - `http`：用于 Apple iTunes 公共搜索（也作为各源客户端的底层传输）；
/// - `qobuz`：已带 app 凭据的客户端（`None` = 无凭据，跳过并记错误）；
/// - `netease`：网易云客户端（匿名即可搜索）。
pub fn unified_search(
    http: Arc<dyn HttpAll>,
    query: &str,
    qobuz: Option<&QobuzClient>,
    netease: Option<&NeteaseClient>,
    options: &SearchOptions,
) -> Vec<SourceResult> {
    let mut results = Vec::new();
    for &source in &options.sources {
        let result = match source {
            Source::Apple => search_apple(http.as_ref(), query, options.limit),
            Source::Netease => match netease {
                Some(client) => search_netease(client, query, options.limit),
                None => SourceResult {
                    source,
                    hits: Vec::new(),
                    error: Some("NetEase client not built".into()),
                },
            },
            Source::Qobuz => match qobuz {
                Some(client) => search_qobuz(client, query, options.limit),
                None => SourceResult {
                    source,
                    hits: Vec::new(),
                    error: Some("Qobuz missing app credentials (--app-id/--app-secret or env vars)".into()),
                },
            },
        };
        results.push(result);
    }
    results
}

// ---------------------------------------------------------------------------
// Apple：iTunes 公共搜索 API
// ---------------------------------------------------------------------------

/// iTunes 搜索端点（公开，无需认证；不带 `country`，用全球目录）。
fn itunes_search_url(query: &str, limit: u32) -> String {
    format!(
        "https://itunes.apple.com/search?term={}&entity=song&media=music&limit={}",
        url_encode(query),
        limit
    )
}

/// 百分号编码（查询词只会出现常见字符；这里保守地编码非字母数字）。
fn url_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn search_apple(http: &dyn HttpGet, query: &str, limit: u32) -> SourceResult {
    let source = Source::Apple;
    let url = itunes_search_url(query, limit);
    let headers = std::collections::BTreeMap::new();
    let response = match http.get(&url, &headers, None) {
        Ok(response) => response,
        Err(e) => {
            return SourceResult {
                source,
                hits: Vec::new(),
                error: Some(format!("iTunes search failed: {e}")),
            }
        }
    };
    if response.status != 200 {
        return SourceResult {
            source,
            hits: Vec::new(),
            error: Some(format!("iTunes search returned HTTP {}", response.status)),
        };
    }
    let body: Value = match serde_json::from_slice(&response.body) {
        Ok(body) => body,
        Err(e) => {
            return SourceResult {
                source,
                hits: Vec::new(),
                error: Some(format!("iTunes response parse failed: {e}")),
            }
        }
    };
    let hits = body
        .get("results")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| apple_hit(item))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    SourceResult {
        source,
        hits,
        error: None,
    }
}

fn apple_hit(item: &Value) -> Option<SearchHit> {
    let source_id = item.get("trackId")?.to_string();
    Some(SearchHit {
        source: Source::Apple,
        source_id,
        title: item
            .get("trackName")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        artist: item
            .get("artistName")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        album: item
            .get("collectionName")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        duration_ms: item.get("trackTimeMillis").and_then(Value::as_i64),
        url: item
            .get("trackViewUrl")
            .and_then(Value::as_str)
            .map(str::to_owned),
    })
}

// ---------------------------------------------------------------------------
// 网易云 / Qobuz：复用各自客户端
// ---------------------------------------------------------------------------

fn search_netease(client: &NeteaseClient, query: &str, limit: u32) -> SourceResult {
    let source = Source::Netease;
    match client.search_songs(query, limit) {
        Ok(tracks) => SourceResult {
            source,
            hits: tracks
                .iter()
                .map(|t| SearchHit {
                    source,
                    source_id: t.id.to_string(),
                    title: t.name.clone(),
                    artist: t.artist_names("、"),
                    album: t.album.name.clone(),
                    duration_ms: Some(t.duration_ms as i64),
                    url: None,
                })
                .collect(),
            error: None,
        },
        Err(e) => SourceResult {
            source,
            hits: Vec::new(),
            error: Some(format!("NetEase search failed: {e}")),
        },
    }
}

fn search_qobuz(client: &QobuzClient, query: &str, limit: u32) -> SourceResult {
    let source = Source::Qobuz;
    match client.search_tracks(query, limit) {
        Ok(tracks) => SourceResult {
            source,
            hits: tracks
                .iter()
                .map(|t| SearchHit {
                    source,
                    source_id: t.source_id.clone(),
                    title: t.title.clone(),
                    artist: t.artist.clone(),
                    album: t.album.clone(),
                    duration_ms: t.duration_ms,
                    url: None,
                })
                .collect(),
            error: None,
        },
        Err(e) => SourceResult {
            source,
            hits: Vec::new(),
            error: Some(format!("Qobuz search failed: {e}")),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::io::Write;

    /// 只服务 Apple iTunes 搜索的 mock。
    struct ItunesMock {
        body: Vec<u8>,
        pub last_url: std::sync::Mutex<Option<String>>,
    }

    impl HttpGet for ItunesMock {
        fn get(
            &self,
            url: &str,
            _headers: &BTreeMap<String, String>,
            _range: Option<(u64, u64)>,
        ) -> Result<reprise_net::http::HttpResponse, reprise_net::http::HttpError> {
            *self.last_url.lock().unwrap() = Some(url.to_owned());
            Ok(reprise_net::http::HttpResponse {
                status: 200,
                body: self.body.clone(),
                headers: Vec::new(),
            })
        }
    }
    impl reprise_net::http::HttpPost for ItunesMock {
        fn post(
            &self,
            _url: &str,
            _headers: &BTreeMap<String, String>,
            _body: &[u8],
        ) -> Result<reprise_net::http::HttpResponse, reprise_net::http::HttpError> {
            Err(reprise_net::http::HttpError::new("not expected"))
        }
    }
    impl reprise_net::http::HttpStream for ItunesMock {
        fn stream_from(
            &self,
            _url: &str,
            _headers: &BTreeMap<String, String>,
            _start: u64,
            _writer: &mut dyn Write,
        ) -> Result<u64, reprise_net::http::HttpError> {
            Err(reprise_net::http::HttpError::new("not expected"))
        }
    }

    #[test]
    fn itunes_url_has_no_country_and_encodes_query() {
        let url = itunes_search_url("AC/DC", 5);
        assert!(url.starts_with("https://itunes.apple.com/search?term="));
        assert!(!url.contains("country="), "must not pin a storefront");
        assert!(url.contains("term=AC%2FDC"), "{url}");
        assert!(url.contains("entity=song"));
        assert!(url.contains("limit=5"));
    }

    #[test]
    fn apple_search_maps_results() {
        let body = serde_json::json!({
            "resultCount": 1,
            "results": [{
                "trackId": 123,
                "trackName": "Song",
                "artistName": "Artist",
                "collectionName": "Album",
                "trackTimeMillis": 200000,
                "trackViewUrl": "https://music.apple.com/song/123",
            }],
        })
        .to_string()
        .into_bytes();
        let mock = Arc::new(ItunesMock {
            body,
            last_url: std::sync::Mutex::new(None),
        });
        let http: Arc<dyn HttpAll> = mock.clone();
        let results = unified_search(
            http,
            "song",
            None,
            None,
            &SearchOptions {
                limit: 5,
                sources: vec![Source::Apple],
            },
        );
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].hits.len(), 1);
        let hit = &results[0].hits[0];
        assert_eq!(hit.source, Source::Apple);
        assert_eq!(hit.source_id, "123");
        assert_eq!(hit.title, "Song");
        assert_eq!(hit.artist, "Artist");
        assert_eq!(hit.album, "Album");
        assert_eq!(hit.duration_ms, Some(200000));
        assert_eq!(
            hit.url.as_deref(),
            Some("https://music.apple.com/song/123")
        );
        assert!(results[0].error.is_none());
    }

    #[test]
    fn missing_clients_produce_per_source_errors() {
        let mock = Arc::new(ItunesMock {
            body: br#"{"results":[]}"#.to_vec(),
            last_url: std::sync::Mutex::new(None),
        });
        let http: Arc<dyn HttpAll> = mock;
        let results = unified_search(
            http,
            "x",
            None,
            None,
            &SearchOptions {
                limit: 5,
                sources: vec![Source::Apple, Source::Netease, Source::Qobuz],
            },
        );
        assert_eq!(results.len(), 3);
        assert!(results[0].error.is_none(), "apple still searchable");
        assert!(results[1].error.is_some(), "netease missing");
        assert!(results[2].error.is_some(), "qobuz missing");
    }
}