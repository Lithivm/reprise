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

/// 搜索结果类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchKind {
    Track,
    Album,
    Artist,
}

impl SearchKind {
    pub fn as_str(self) -> &'static str {
        match self {
            SearchKind::Track => "track",
            SearchKind::Album => "album",
            SearchKind::Artist => "artist",
        }
    }

    pub fn is_album(self) -> bool {
        matches!(self, SearchKind::Album)
    }

    pub fn is_artist(self) -> bool {
        matches!(self, SearchKind::Artist)
    }
}

/// 一条搜索结果（源无关）。
#[derive(Debug, Clone, PartialEq)]
pub struct SearchHit {
    pub source: Source,
    pub kind: SearchKind,
    /// 源内 ID（Apple: trackId；网易云: song id；Qobuz: track id）。
    pub source_id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    /// 时长（毫秒）；源未提供时为 `None`。
    pub duration_ms: Option<i64>,
    /// 指向源页面的链接（Apple trackViewUrl；其余源留空，由 CLI 按 ID 拼）。
    pub url: Option<String>,
    /// 封面图 URL（源提供时）。
    pub cover_url: Option<String>,
}

impl SearchHit {
    pub fn to_json(&self) -> Value {
        serde_json::json!({
            "source": self.source.to_string(),
            "kind": self.kind.as_str(),
            "source_id": self.source_id,
            "title": self.title,
            "artist": self.artist,
            "album": self.album,
            "duration_ms": self.duration_ms,
            "url": self.url,
            "cover_url": self.cover_url,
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
    /// 是否查询单曲。
    pub include_tracks: bool,
    /// 是否查询专辑。
    pub include_albums: bool,
    /// 是否查询歌手。
    pub include_artists: bool,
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
            Source::Apple => search_apple(
                http.as_ref(),
                query,
                options.limit,
                options.include_tracks,
                options.include_albums,
                options.include_artists,
            ),
            Source::Netease => match netease {
                Some(client) => search_netease(
                    client,
                    query,
                    options.limit,
                    options.include_tracks,
                    options.include_albums,
                    options.include_artists,
                ),
                None => SourceResult {
                    source,
                    hits: Vec::new(),
                    error: Some("NetEase client not built".into()),
                },
            },
            Source::Qobuz => match qobuz {
                Some(client) => search_qobuz(
                    client,
                    query,
                    options.limit,
                    options.include_tracks,
                    options.include_albums,
                    options.include_artists,
                ),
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
// 专辑曲目列表（确认专辑用）
// ---------------------------------------------------------------------------

/// 取专辑内曲目列表：Apple 走 iTunes lookup，Qobuz / 网易云走各自详情接口。
pub fn album_tracks(
    http: &dyn HttpGet,
    hit: &SearchHit,
    qobuz: Option<&QobuzClient>,
    netease: Option<&NeteaseClient>,
) -> Result<Vec<SearchHit>, String> {
    match hit.source {
        Source::Apple => apple_album_tracks(http, &hit.source_id, hit.cover_url.as_deref()),
        Source::Qobuz => {
            let client = qobuz.ok_or_else(|| {
                "Qobuz missing app credentials (--app-id/--app-secret or env vars)".to_owned()
            })?;
            let detail = client
                .get_album(&hit.source_id)
                .map_err(|e| format!("Qobuz album tracks failed: {e}"))?;
            let album = if detail.album.title.is_empty() {
                hit.title.as_str()
            } else {
                detail.album.title.as_str()
            };
            let cover = detail
                .album
                .cover_url
                .as_deref()
                .filter(|u| !u.is_empty())
                .or(hit.cover_url.as_deref().filter(|u| !u.is_empty()));
            Ok(detail
                .tracks
                .iter()
                .map(|track| qobuz_track_hit(track, album, cover))
                .collect())
        }
        Source::Netease => {
            let client = netease.ok_or_else(|| "NetEase client not built".to_owned())?;
            let id = hit
                .source_id
                .parse::<u64>()
                .map_err(|_| format!("invalid NetEase album id: {}", hit.source_id))?;
            let collection = client
                .album(id)
                .map_err(|e| format!("NetEase album tracks failed: {e}"))?;
            let cover = collection
                .cover_url
                .as_deref()
                .filter(|u| !u.is_empty())
                .or(hit.cover_url.as_deref().filter(|u| !u.is_empty()));
            Ok(collection
                .tracks
                .iter()
                .map(|track| netease_track_hit(track, &collection.name, cover))
                .collect())
        }
    }
}

/// 取歌手专辑列表：Apple 走 iTunes lookup，Qobuz / 网易云走各自接口。
pub fn artist_albums(
    http: &dyn HttpGet,
    hit: &SearchHit,
    qobuz: Option<&QobuzClient>,
    netease: Option<&NeteaseClient>,
) -> Result<Vec<SearchHit>, String> {
    match hit.source {
        Source::Apple => apple_artist_albums(http, &hit.source_id),
        Source::Qobuz => {
            let client = qobuz.ok_or_else(|| {
                "Qobuz missing app credentials (--app-id/--app-secret or env vars)".to_owned()
            })?;
            let albums = client
                .artist_albums(&hit.source_id, 100)
                .map_err(|e| format!("Qobuz artist albums failed: {e}"))?;
            Ok(albums.iter().map(qobuz_album_hit).collect())
        }
        Source::Netease => {
            let client = netease.ok_or_else(|| "NetEase client not built".to_owned())?;
            let id = hit
                .source_id
                .parse::<u64>()
                .map_err(|_| format!("invalid NetEase artist id: {}", hit.source_id))?;
            let albums = client
                .artist_albums(id, 100)
                .map_err(|e| format!("NetEase artist albums failed: {e}"))?;
            Ok(albums.iter().map(netease_album_hit).collect())
        }
    }
}

fn itunes_lookup_url(collection_id: &str) -> String {
    format!(
        "https://itunes.apple.com/lookup?id={}&entity=song&limit=200",
        url_encode(collection_id)
    )
}

fn apple_artist_albums(http: &dyn HttpGet, artist_id: &str) -> Result<Vec<SearchHit>, String> {
    let url = format!(
        "https://itunes.apple.com/lookup?id={}&entity=album&limit=200",
        url_encode(artist_id)
    );
    let items = fetch_itunes_results(http, &url)?;
    Ok(items.iter().filter_map(apple_album_hit).collect())
}

fn qobuz_album_hit(album: &crate::sources::qobuz::AlbumHit) -> SearchHit {
    SearchHit {
        source: Source::Qobuz,
        kind: SearchKind::Album,
        source_id: album.id.clone(),
        title: album.title.clone(),
        artist: album.artist.clone(),
        album: album.title.clone(),
        duration_ms: None,
        url: album.url.clone(),
        cover_url: album.cover_url.clone(),
    }
}

fn netease_album_hit(album: &crate::sources::netease::models::AlbumSummary) -> SearchHit {
    SearchHit {
        source: Source::Netease,
        kind: SearchKind::Album,
        source_id: album.id.to_string(),
        title: album.name.clone(),
        artist: album.artist.clone(),
        album: album.name.clone(),
        duration_ms: None,
        url: None,
        cover_url: album.cover_url.clone(),
    }
}

fn apple_album_tracks(
    http: &dyn HttpGet,
    collection_id: &str,
    fallback_cover: Option<&str>,
) -> Result<Vec<SearchHit>, String> {
    let items = fetch_itunes_results(http, &itunes_lookup_url(collection_id))?;
    Ok(items
        .iter()
        .filter_map(|item| {
            let mut hit = apple_hit(item)?;
            if hit.cover_url.as_deref().is_none_or(str::is_empty) {
                hit.cover_url = fallback_cover
                    .filter(|url| !url.is_empty())
                    .map(str::to_owned);
            }
            Some(hit)
        })
        .collect())
}

fn qobuz_track_hit(
    track: &crate::sources::qobuz::TrackHit,
    album: &str,
    cover: Option<&str>,
) -> SearchHit {
    SearchHit {
        source: Source::Qobuz,
        kind: SearchKind::Track,
        source_id: track.id.to_string(),
        title: track.title.clone(),
        artist: track.artist.clone(),
        album: if track.album.is_empty() {
            album.to_owned()
        } else {
            track.album.clone()
        },
        duration_ms: track.duration_ms,
        url: track.url.clone(),
        cover_url: track
            .cover_url
            .clone()
            .filter(|u| !u.is_empty())
            .or_else(|| cover.map(str::to_owned)),
    }
}

fn netease_track_hit(
    track: &crate::sources::netease::Track,
    album: &str,
    cover: Option<&str>,
) -> SearchHit {
    SearchHit {
        source: Source::Netease,
        kind: SearchKind::Track,
        source_id: track.id.to_string(),
        title: track.name.clone(),
        artist: track.artist_names("、"),
        album: if track.album.name.is_empty() {
            album.to_owned()
        } else {
            track.album.name.clone()
        },
        duration_ms: Some(track.duration_ms as i64),
        url: None,
        cover_url: track
            .album
            .pic_url
            .clone()
            .filter(|u| !u.is_empty())
            .or_else(|| cover.map(str::to_owned)),
    }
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

/// iTunes 专辑搜索端点（同样不带 `country`）。
fn itunes_album_url(query: &str, limit: u32) -> String {
    format!(
        "https://itunes.apple.com/search?term={}&entity=album&media=music&limit={}",
        url_encode(query),
        limit
    )
}

/// iTunes 歌手搜索端点（同样不带 `country`）。
fn itunes_artist_url(query: &str, limit: u32) -> String {
    format!(
        "https://itunes.apple.com/search?term={}&entity=musicArtist&media=music&limit={}",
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

fn fetch_itunes_results(http: &dyn HttpGet, url: &str) -> Result<Vec<Value>, String> {
    let headers = std::collections::BTreeMap::new();
    let response = http
        .get(url, &headers, None)
        .map_err(|e| format!("iTunes search failed: {e}"))?;
    if response.status != 200 {
        return Err(format!("iTunes search returned HTTP {}", response.status));
    }
    let body: Value = serde_json::from_slice(&response.body)
        .map_err(|e| format!("iTunes response parse failed: {e}"))?;
    Ok(body
        .get("results")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default())
}

fn search_apple(
    http: &dyn HttpGet,
    query: &str,
    limit: u32,
    include_tracks: bool,
    include_albums: bool,
    include_artists: bool,
) -> SourceResult {
    let source = Source::Apple;
    let mut hits = Vec::new();
    let mut error = None;
    if include_tracks {
        match fetch_itunes_results(http, &itunes_search_url(query, limit)) {
            Ok(items) => hits.extend(items.iter().filter_map(apple_hit)),
            Err(e) => error = Some(e),
        }
    }
    if include_albums {
        match fetch_itunes_results(http, &itunes_album_url(query, limit)) {
            Ok(items) => hits.extend(items.iter().filter_map(apple_album_hit)),
            Err(e) => {
                if error.is_none() {
                    error = Some(e);
                }
            }
        }
    }
    if include_artists {
        match fetch_itunes_results(http, &itunes_artist_url(query, limit)) {
            Ok(items) => hits.extend(items.iter().filter_map(apple_artist_hit)),
            Err(e) => {
                if error.is_none() {
                    error = Some(e);
                }
            }
        }
    }
    SourceResult {
        source,
        hits,
        error,
    }
}

fn apple_hit(item: &Value) -> Option<SearchHit> {
    let source_id = item.get("trackId")?.to_string();
    Some(SearchHit {
        source: Source::Apple,
        kind: SearchKind::Track,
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
        cover_url: item
            .get("artworkUrl100")
            .and_then(Value::as_str)
            .map(str::to_owned),
    })
}

fn apple_album_hit(item: &Value) -> Option<SearchHit> {
    let source_id = item.get("collectionId")?.to_string();
    let name = item
        .get("collectionName")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    Some(SearchHit {
        source: Source::Apple,
        kind: SearchKind::Album,
        source_id,
        title: name.clone(),
        artist: item
            .get("artistName")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        album: name,
        duration_ms: None,
        url: item
            .get("collectionViewUrl")
            .and_then(Value::as_str)
            .map(str::to_owned),
        cover_url: item
            .get("artworkUrl100")
            .and_then(Value::as_str)
            .map(str::to_owned),
    })
}

fn apple_artist_hit(item: &Value) -> Option<SearchHit> {
    let name = item
        .get("artistName")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?
        .to_owned();
    Some(SearchHit {
        source: Source::Apple,
        kind: SearchKind::Artist,
        source_id: item.get("artistId")?.to_string(),
        title: name,
        artist: String::new(),
        album: String::new(),
        duration_ms: None,
        url: item
            .get("artistLinkUrl")
            .and_then(Value::as_str)
            .map(str::to_owned),
        cover_url: None,
    })
}

// ---------------------------------------------------------------------------
// 网易云 / Qobuz：复用各自客户端
// ---------------------------------------------------------------------------

fn search_netease(
    client: &NeteaseClient,
    query: &str,
    limit: u32,
    include_tracks: bool,
    include_albums: bool,
    include_artists: bool,
) -> SourceResult {
    let source = Source::Netease;
    let mut hits = Vec::new();
    let mut error = None;
    if include_tracks {
        match client.search_songs(query, limit) {
            Ok(tracks) => hits.extend(
                tracks
                    .iter()
                    .map(|t| SearchHit {
                        source,
                        kind: SearchKind::Track,
                        source_id: t.id.to_string(),
                        title: t.name.clone(),
                        artist: t.artist_names("、"),
                        album: t.album.name.clone(),
                        duration_ms: Some(t.duration_ms as i64),
                        url: None,
                        cover_url: t.album.pic_url.clone(),
                    }),
            ),
            Err(e) => error = Some(format!("NetEase search failed: {e}")),
        }
    }
    if include_albums {
        match client.search_albums(query, limit) {
            Ok(albums) => hits.extend(albums.iter().map(|a| SearchHit {
                source,
                kind: SearchKind::Album,
                source_id: a.id.to_string(),
                title: a.name.clone(),
                artist: a.artist.clone(),
                album: a.name.clone(),
                duration_ms: None,
                url: None,
                cover_url: a.cover_url.clone(),
            })),
            Err(e) => {
                if error.is_none() {
                    error = Some(format!("NetEase album search failed: {e}"));
                }
            }
        }
    }
    if include_artists {
        match client.search_artists(query, limit) {
            Ok(artists) => hits.extend(artists.iter().map(|a| SearchHit {
                source,
                kind: SearchKind::Artist,
                source_id: a.id.to_string(),
                title: a.name.clone(),
                artist: String::new(),
                album: String::new(),
                duration_ms: None,
                url: None,
                cover_url: None,
            })),
            Err(e) => {
                if error.is_none() {
                    error = Some(format!("NetEase artist search failed: {e}"));
                }
            }
        }
    }
    SourceResult { source, hits, error }
}

fn search_qobuz(
    client: &QobuzClient,
    query: &str,
    limit: u32,
    include_tracks: bool,
    include_albums: bool,
    include_artists: bool,
) -> SourceResult {
    let source = Source::Qobuz;
    let mut hits = Vec::new();
    let mut error = None;
    if include_tracks {
        match client.search_tracks(query, limit) {
            Ok(tracks) => hits.extend(tracks.iter().map(|t| SearchHit {
                source,
                kind: SearchKind::Track,
                source_id: t.source_id.clone(),
                title: t.title.clone(),
                artist: t.artist.clone(),
                album: t.album.clone(),
                duration_ms: t.duration_ms,
                url: None,
                cover_url: Some(t.artwork_url.clone()).filter(|u| !u.is_empty()),
            })),
            Err(e) => error = Some(format!("Qobuz search failed: {e}")),
        }
    }
    if include_albums {
        match client.search_albums(query, limit) {
            Ok(albums) => hits.extend(albums.iter().map(|a| SearchHit {
                source,
                kind: SearchKind::Album,
                source_id: a.id.clone(),
                title: a.title.clone(),
                artist: a.artist.clone(),
                album: a.title.clone(),
                duration_ms: None,
                url: a.url.clone(),
                cover_url: a.cover_url.clone(),
            })),
            Err(e) => {
                if error.is_none() {
                    error = Some(format!("Qobuz album search failed: {e}"));
                }
            }
        }
    }
    if include_artists {
        match client.search_artists(query, limit) {
            Ok(artists) => hits.extend(artists.iter().map(|a| SearchHit {
                source,
                kind: SearchKind::Artist,
                source_id: a.id.clone(),
                title: a.name.clone(),
                artist: String::new(),
                album: String::new(),
                duration_ms: None,
                url: None,
                cover_url: None,
            })),
            Err(e) => {
                if error.is_none() {
                    error = Some(format!("Qobuz artist search failed: {e}"));
                }
            }
        }
    }
    SourceResult { source, hits, error }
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
                "artworkUrl100": "https://img.example/100x100bb.jpg",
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
                include_tracks: true,
                include_albums: false,
                include_artists: false,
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
        assert_eq!(hit.kind, SearchKind::Track);
        assert_eq!(
            hit.cover_url.as_deref(),
            Some("https://img.example/100x100bb.jpg")
        );
        assert_eq!(
            hit.url.as_deref(),
            Some("https://music.apple.com/song/123")
        );
        assert!(results[0].error.is_none());
    }

    #[test]
    fn apple_album_maps_album_fields_and_cover() {
        let item = serde_json::json!({
            "collectionId": 456,
            "collectionName": "Album",
            "artistName": "Artist",
            "collectionViewUrl": "https://music.apple.com/album/456",
            "artworkUrl100": "https://img.example/cover.jpg",
        });
        let hit = apple_album_hit(&item).unwrap();
        assert_eq!(hit.kind, SearchKind::Album);
        assert_eq!(hit.source_id, "456");
        assert_eq!(hit.title, "Album");
        assert_eq!(hit.artist, "Artist");
        assert_eq!(hit.album, "Album");
        assert_eq!(hit.duration_ms, None);
        assert_eq!(
            hit.cover_url.as_deref(),
            Some("https://img.example/cover.jpg")
        );
        let url = itunes_album_url("AC/DC", 5);
        assert!(url.contains("entity=album"));
        assert!(!url.contains("country="));
        assert!(url.contains("term=AC%2FDC"));
    }

    #[test]
    fn apple_album_only_search_returns_only_albums() {
        let body = serde_json::json!({
            "results": [{
                "collectionId": 456,
                "collectionName": "Album",
                "artistName": "Artist",
                "collectionViewUrl": "https://music.apple.com/album/456",
                "artworkUrl100": "https://img.example/cover.jpg",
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
            "album",
            None,
            None,
            &SearchOptions {
                limit: 5,
                sources: vec![Source::Apple],
                include_tracks: false,
                include_albums: true,
                include_artists: false,
            },
        );
        assert_eq!(results[0].hits.len(), 1);
        assert_eq!(results[0].hits[0].kind, SearchKind::Album);
        assert!(
            mock.last_url
                .lock()
                .unwrap()
                .as_deref()
                .is_some_and(|url| url.contains("entity=album"))
        );
    }

    #[test]
    fn apple_album_tracks_uses_lookup_and_skips_collection_row() {
        let body = serde_json::json!({
            "results": [
                {
                    "wrapperType": "collection",
                    "collectionId": 456,
                    "collectionName": "Album",
                },
                {
                    "trackId": 101,
                    "trackName": "First",
                    "artistName": "Artist",
                    "collectionName": "Album",
                    "trackTimeMillis": 1000,
                    "trackViewUrl": "https://music.apple.com/song/101",
                },
                {
                    "trackId": 102,
                    "trackName": "Second",
                    "artistName": "Artist",
                    "collectionName": "Album",
                    "trackTimeMillis": 2000,
                    "artworkUrl100": "https://img.example/102.jpg",
                },
            ],
        })
        .to_string()
        .into_bytes();
        let mock = Arc::new(ItunesMock {
            body,
            last_url: std::sync::Mutex::new(None),
        });
        let tracks = apple_album_tracks(mock.as_ref(), "456", Some("https://img.example/album.jpg"))
            .unwrap();
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].source_id, "101");
        assert_eq!(tracks[0].kind, SearchKind::Track);
        assert_eq!(tracks[0].album, "Album");
        assert_eq!(
            tracks[0].cover_url.as_deref(),
            Some("https://img.example/album.jpg")
        );
        assert_eq!(
            tracks[1].cover_url.as_deref(),
            Some("https://img.example/102.jpg")
        );
        let url = mock.last_url.lock().unwrap().clone().unwrap();
        assert!(url.contains("/lookup?id=456"), "{url}");
        assert!(url.contains("entity=song"), "{url}");
        assert!(!url.contains("country="), "{url}");
    }

    #[test]
    fn qobuz_track_mapping_falls_back_to_album_cover() {
        let mut track = crate::sources::qobuz::TrackHit::default();
        track.id = 32;
        track.title = "Track".into();
        track.artist = "Artist".into();
        track.duration_ms = Some(123000);
        let hit = qobuz_track_hit(&track, "Album", Some("https://img/cover.jpg"));
        assert_eq!(hit.source, Source::Qobuz);
        assert_eq!(hit.source_id, "32");
        assert_eq!(hit.album, "Album");
        assert_eq!(hit.cover_url.as_deref(), Some("https://img/cover.jpg"));
    }

    #[test]
    fn netease_track_mapping_uses_collection_fallbacks() {
        let track = crate::sources::netease::Track {
            id: 77,
            name: "Song".into(),
            artists: vec![crate::sources::netease::models::Artist {
                id: 1,
                name: "A".into(),
            }],
            duration_ms: 5000,
            ..Default::default()
        };
        let hit = netease_track_hit(&track, "Album", Some("https://img/cover.jpg"));
        assert_eq!(hit.source, Source::Netease);
        assert_eq!(hit.source_id, "77");
        assert_eq!(hit.artist, "A");
        assert_eq!(hit.album, "Album");
        assert_eq!(hit.duration_ms, Some(5000));
        assert_eq!(hit.cover_url.as_deref(), Some("https://img/cover.jpg"));
    }

    #[test]
    fn apple_artist_hit_and_artist_albums_lookup() {
        let item = serde_json::json!({
            "artistId": 259,
            "artistName": "Beyond",
            "artistLinkUrl": "https://music.apple.com/artist/259",
        });
        let hit = apple_artist_hit(&item).unwrap();
        assert_eq!(hit.kind, SearchKind::Artist);
        assert_eq!(hit.source_id, "259");
        assert_eq!(hit.title, "Beyond");
        assert!(hit.artist.is_empty());
        assert!(hit.cover_url.is_none());
        assert!(itunes_artist_url("Beyond", 5).contains("entity=musicArtist"));

        let body = serde_json::json!({
            "results": [
                { "wrapperType": "artist", "artistId": 259, "artistName": "Beyond" },
                {
                    "collectionId": 456,
                    "collectionName": "Album",
                    "artistName": "Beyond",
                    "collectionViewUrl": "https://music.apple.com/album/456",
                    "artworkUrl100": "https://img.example/cover.jpg",
                },
            ],
        })
        .to_string()
        .into_bytes();
        let mock = Arc::new(ItunesMock {
            body,
            last_url: std::sync::Mutex::new(None),
        });
        let albums = apple_artist_albums(mock.as_ref(), "259").unwrap();
        assert_eq!(albums.len(), 1);
        assert_eq!(albums[0].kind, SearchKind::Album);
        assert_eq!(albums[0].source_id, "456");
        let url = mock.last_url.lock().unwrap().clone().unwrap();
        assert!(url.contains("lookup?id=259"), "{url}");
        assert!(url.contains("entity=album"), "{url}");
    }

    #[test]
    fn album_hit_mapping_for_artist_albums() {
        let qobuz = crate::sources::qobuz::AlbumHit {
            id: "abc".into(),
            title: "Album".into(),
            artist: "Artist".into(),
            cover_url: Some("https://img/c.jpg".into()),
            ..Default::default()
        };
        let qh = qobuz_album_hit(&qobuz);
        assert_eq!(qh.source, Source::Qobuz);
        assert_eq!(qh.kind, SearchKind::Album);
        assert_eq!(qh.source_id, "abc");
        assert_eq!(qh.title, "Album");
        assert_eq!(qh.cover_url.as_deref(), Some("https://img/c.jpg"));

        let netease = crate::sources::netease::models::AlbumSummary {
            id: 9,
            name: "专辑".into(),
            artist: "歌手".into(),
            cover_url: None,
        };
        let nh = netease_album_hit(&netease);
        assert_eq!(nh.source, Source::Netease);
        assert_eq!(nh.source_id, "9");
        assert_eq!(nh.artist, "歌手");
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
                include_tracks: true,
                include_albums: false,
                include_artists: false,
            },
        );
        assert_eq!(results.len(), 3);
        assert!(results[0].error.is_none(), "apple still searchable");
        assert!(results[1].error.is_some(), "netease missing");
        assert!(results[2].error.is_some(), "qobuz missing");
    }
}