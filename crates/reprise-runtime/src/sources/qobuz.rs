//! Qobuz 源适配器（M3）：登录 / 搜索 / 专辑 / 曲目 / FLAC 下载 + lofty 打标。
//!
//! 行为参照 loxoron218/qobuz-api（GPL-3.0，仅作蓝图，不复制其源码）：
//! - Base URL：`https://www.qobuz.com/api.json/0.2`；
//! - 登录：`POST /user/login`（表单 `email` + `password`=MD5(明文) + `app_id`）→ `user_auth_token` + `user.id`；
//! - 签名请求：params 追加 `app_id` + `request_ts`，`request_sig` =
//!   MD5(`METHOD` + endpoint + 按 key 排序的 `k1v1...kNvN` + `app_secret`）；
//! - 搜索/详情：`GET /track/search`、`/album/search`、`/track/get`、`/album/get`；
//! - 歌词（尽力而为）：`GET /track/get?extra=lyrics` → `lyrics.sync`/`lyrics.text` → 同名 `.lrc`；
//! - 直链：`GET /track/getFileUrl`（`request_sig` =
//!   MD5(`trackgetFileUrlformat_id{fid}intentstreamtrack_id{tid}{ts}{secret}`)）；
//! - 下载：CDN 直链 + `X-User-Auth-Token` 头 + Range 续传；
//! - 音质 format_id：5=MP3 320、6=FLAC 16/44、7=FLAC 24/96、27=FLAC 24/192。
//!
//! app_id/app_secret 解析优先级：CLI flag > 环境变量（`QOBUZ_APP_ID`/`QOBUZ_APP_SECRET`）
//! > state 文件（`<state>/qobuz.json`，登录后持久化）。qobuz-api 从 web player JS 提取
//! 应用凭据的做法不在本期范围（用户自备，与参考实现 `.env` 方式等价）。
//!
//! 所有请求经注入的 [`HttpAll`] trait（mock 可测）；无损/hi-res 下载需订阅账号（用户侧验证）。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use reprise_crypto::md5::md5;
use reprise_net::error::{Error, Result};
use reprise_net::http::{HttpAll, HttpError};
use reprise_net::urls::sanitize_filename;

use crate::sources::proxy::{ProxyClient, ProxyPlatform};
use crate::sources::SourceTrack;
use crate::sources::naming::{NamingTemplates, TemplateFields, render_dir, render_stem};

/// Qobuz API v0.2 base URL（与参考实现一致）。
pub const BASE_URL: &str = "https://www.qobuz.com/api.json/0.2";
/// 会话文件名（`<state>/qobuz.json`）。
pub const SESSION_FILE: &str = "qobuz.json";

const USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:109.0) Gecko/20100101 Firefox/110.0";

/// 音质 format_id（与参考实现 quality.rs 一致）。
pub mod format {
    /// MP3 320kbps。
    pub const MP3_320: i64 = 5;
    /// FLAC 16-bit/44.1kHz（CD 音质）。
    pub const FLAC_16_44: i64 = 6;
    /// FLAC 24-bit/96kHz（Hi-Res）。
    pub const FLAC_24_96: i64 = 7;
    /// FLAC 24-bit/192kHz（Hi-Res 顶配）。
    pub const FLAC_24_192: i64 = 27;

    /// 音质回退链（从高到低；M5⑥ 的可配置优先级以它为基础）。
    pub const LADDER: [i64; 4] = [FLAC_24_192, FLAC_24_96, FLAC_16_44, MP3_320];

    /// format_id → 容器扩展名。
    pub fn extension(format_id: i64) -> &'static str {
        if format_id == MP3_320 {
            "mp3"
        } else {
            "flac"
        }
    }

    /// format_id → 用户可读音质名。
    pub fn name(format_id: i64) -> &'static str {
        match format_id {
            MP3_320 => "mp3-320",
            FLAC_16_44 => "flac-16-44",
            FLAC_24_96 => "flac-24-96",
            FLAC_24_192 => "flac-24-192",
            _ => "unknown",
        }
    }
}

// ---------------------------------------------------------------------------
// 会话与客户端
// ---------------------------------------------------------------------------

/// Qobuz 登录会话 + 应用凭据（持久化到 `<state>/qobuz.json`）。
///
/// 注意：文件含 `app_secret` 与 `user_auth_token`，与 Apple 的 `session.json` 同信任级
/// （state/ 已 gitignore，不得入库）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QobuzSession {
    pub app_id: String,
    pub app_secret: String,
    pub user_id: String,
    pub user_auth_token: String,
}

impl QobuzSession {
    /// 仅含应用凭据的未登录会话。
    pub fn unauthenticated(app_id: String, app_secret: String) -> Self {
        Self {
            app_id,
            app_secret,
            user_id: String::new(),
            user_auth_token: String::new(),
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "app_id": self.app_id,
            "app_secret": self.app_secret,
            "user_id": self.user_id,
            "user_auth_token": self.user_auth_token,
        })
    }

    pub fn from_json(value: &Value) -> Result<QobuzSession> {
        let field = |name: &str| {
            value
                .get(name)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        Ok(QobuzSession {
            app_id: field("app_id"),
            app_secret: field("app_secret"),
            user_id: field("user_id"),
            user_auth_token: field("user_auth_token"),
        })
    }

    /// `<state>/qobuz.json` 路径。
    pub fn path_in(state_dir: &Path) -> PathBuf {
        state_dir.join(SESSION_FILE)
    }

    /// 从 state 目录加载会话（不存在/损坏 → `None`）。
    pub fn load(state_dir: &Path) -> Option<QobuzSession> {
        let value: Value =
            serde_json::from_slice(&fs::read(QobuzSession::path_in(state_dir)).ok()?).ok()?;
        QobuzSession::from_json(&value).ok()
    }

    /// 持久化会话到 state 目录（创建目录）。
    pub fn save(&self, state_dir: &Path) -> Result<()> {
        fs::create_dir_all(state_dir)
            .map_err(|e| Error::new(format!("create state dir failed: {e}")))?;
        let text = serde_json::to_string_pretty(&self.to_json())
            .map_err(|e| Error::new(format!("serialize session failed: {e}")))?;
        crate::session::atomic_write_text(&QobuzSession::path_in(state_dir), &text)?;
        Ok(())
    }
}

/// Qobuz API 客户端：所有请求经注入的 [`HttpAll`]（mock 可测）。
pub struct QobuzClient {
    http: Arc<dyn HttpAll>,
    session: QobuzSession,
    /// 未登录时的免登录代理取流客户端（与网易云 GD Studio 旁路同定位）。
    proxy: Option<Arc<ProxyClient>>,
}

impl std::fmt::Debug for QobuzClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("QobuzClient")
            .field("session", &self.session)
            .finish_non_exhaustive()
    }
}

impl QobuzClient {
    /// 构建客户端；app_id/app_secret 必须非空。
    pub fn new(http: Arc<dyn HttpAll>, session: QobuzSession) -> Result<QobuzClient> {
        if session.app_id.is_empty() || session.app_secret.is_empty() {
            return Err(Error::new(
                "qobuz app_id/app_secret must not be empty (--app-id/--app-secret or env QOBUZ_APP_ID/QOBUZ_APP_SECRET)",
            ));
        }
        Ok(QobuzClient {
            http,
            session,
            proxy: None,
        })
    }

    /// 挂载免登录代理：仅在 `user_auth_token` 为空时用于取直链，登录态仍优先自有账号。
    pub fn with_proxy(mut self, proxy: Option<Arc<ProxyClient>>) -> Self {
        self.proxy = proxy;
        self
    }

    pub fn session(&self) -> &QobuzSession {
        &self.session
    }

    pub fn set_session(&mut self, session: QobuzSession) {
        self.session = session;
    }

    // ---- 请求基元 ----

    fn base_headers(&self) -> BTreeMap<String, String> {
        let mut headers = BTreeMap::new();
        headers.insert("User-Agent".into(), USER_AGENT.into());
        headers.insert("x-app-id".into(), self.session.app_id.clone());
        headers
    }

    fn auth_headers(&self) -> BTreeMap<String, String> {
        let mut headers = self.base_headers();
        if !self.session.user_auth_token.is_empty() {
            headers.insert("X-User-Auth-Token".into(), self.session.user_auth_token.clone());
        }
        headers
    }

    fn get_json(&self, endpoint: &str, params: Vec<(String, String)>) -> Result<Value> {
        // 签名请求：app_id + request_ts → request_sig（对含二者、按 key 排序的 params 签名）。
        let mut params = params;
        params.push(("app_id".into(), self.session.app_id.clone()));
        let ts = timestamp();
        params.push(("request_ts".into(), ts));
        let sig = sign_request("GET", endpoint, &params, &self.session.app_secret);
        params.push(("request_sig".into(), sig));

        let url = format!("{BASE_URL}{endpoint}?{}", query_string(&params));
        let response = self
            .http
            .get(&url, &self.auth_headers(), None)
            .map_err(http_error)?;
        if response.status != 200 {
            return Err(bail_status(endpoint, response.status, &response.body));
        }
        serde_json::from_slice(&response.body)
            .map_err(|e| Error::new(format!("{endpoint}: invalid JSON response: {e}")))
    }

    fn post_form(&self, endpoint: &str, params: &[(&str, &str)]) -> Result<Value> {
        // 登录等未签名端点：表单仅追加 app_id（与参考实现一致）。
        let mut form: Vec<(String, String)> = params
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        form.push(("app_id".into(), self.session.app_id.clone()));
        let body = query_string(&form);
        let mut headers = self.base_headers();
        headers.insert("Content-Type".into(), "application/x-www-form-urlencoded".into());
        let response = self
            .http
            .post(
                &format!("{BASE_URL}{endpoint}"),
                &headers,
                body.as_bytes(),
            )
            .map_err(http_error)?;
        if response.status != 200 {
            return Err(bail_status(endpoint, response.status, &response.body));
        }
        serde_json::from_slice(&response.body)
            .map_err(|e| Error::new(format!("{endpoint}: invalid JSON response: {e}")))
    }

    // ---- 认证 ----

    /// 邮箱 + 明文密码登录（密码 MD5 后上送）；成功后会话写入 token/user_id。
    pub fn login(&mut self, email: &str, password: &str) -> Result<QobuzSession> {
        let hashed = md5_hex(password.as_bytes());
        let response = self.post_form(
            "/user/login",
            &[("email", email), ("password", &hashed)],
        )?;
        let token = response
            .get("user_auth_token")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
            .ok_or_else(|| {
                Error::new("qobuz login succeeded but no user_auth_token in response")
            })?
            .to_owned();
        let user_id = response
            .get("user")
            .and_then(|u| u.get("id"))
            .and_then(Value::as_i64)
            .map(|id| id.to_string())
            .unwrap_or_default();
        self.session.user_auth_token = token;
        self.session.user_id = user_id;
        Ok(self.session.clone())
    }

    // ---- 搜索 / 详情 ----

    /// 曲目搜索 → 统一曲目模型（[`SourceTrack`]）。
    pub fn search_tracks(&self, query: &str, limit: u32) -> Result<Vec<SourceTrack>> {
        let value = self.get_json(
            "/track/search",
            vec![
                ("query".into(), query.into()),
                ("limit".into(), limit.to_string()),
            ],
        )?;
        let items = value
            .pointer("/tracks/items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut tracks = Vec::new();
        for item in &items {
            if let Ok(hit) = track_hit_from_json(item) {
                tracks.push(hit.to_source_track());
            }
        }
        Ok(tracks)
    }

    /// 专辑搜索。
    pub fn search_albums(&self, query: &str, limit: u32) -> Result<Vec<AlbumHit>> {
        let value = self.get_json(
            "/album/search",
            vec![
                ("query".into(), query.into()),
                ("limit".into(), limit.to_string()),
            ],
        )?;
        let items = value
            .pointer("/albums/items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut albums = Vec::new();
        for item in &items {
            if let Ok(hit) = album_hit_from_json(item) {
                albums.push(hit);
            }
        }
        Ok(albums)
    }

    /// 歌手搜索。
    pub fn search_artists(&self, query: &str, limit: u32) -> Result<Vec<ArtistHit>> {
        let value = self.get_json(
            "/artist/search",
            vec![
                ("query".into(), query.into()),
                ("limit".into(), limit.to_string()),
            ],
        )?;
        let items = value
            .pointer("/artists/items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok(items.iter().filter_map(artist_hit_from_json).collect())
    }

    /// 歌手的专辑/发行列表。
    pub fn artist_albums(&self, artist_id: &str, limit: u32) -> Result<Vec<AlbumHit>> {
        let value = self.get_json(
            "/artist/getReleasesList",
            vec![
                ("artist_id".into(), artist_id.into()),
                ("limit".into(), limit.to_string()),
                ("offset".into(), "0".into()),
            ],
        )?;
        let items = value
            .get("items")
            .and_then(Value::as_array)
            .or_else(|| value.pointer("/albums/items").and_then(Value::as_array))
            .cloned()
            .unwrap_or_default();
        let mut albums = Vec::new();
        for item in &items {
            if let Ok(hit) = album_hit_from_json(item) {
                albums.push(hit);
            }
        }
        Ok(albums)
    }

    /// 专辑详情（元数据 + 曲目列表）。
    pub fn get_album(&self, album_id: &str) -> Result<AlbumDetail> {
        let value =
            self.get_json("/album/get", vec![("album_id".into(), album_id.into())])?;
        let album = album_hit_from_json(&value)?;
        let items = value
            .pointer("/tracks/items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut tracks = Vec::new();
        for item in &items {
            if let Ok(hit) = track_hit_from_json(item) {
                tracks.push(hit);
            }
        }
        Ok(AlbumDetail { album, tracks })
    }

    /// 单曲详情。
    pub fn get_track(&self, track_id: i64) -> Result<TrackHit> {
        let value =
            self.get_json("/track/get", vec![("track_id".into(), track_id.to_string())])?;
        track_hit_from_json(&value)
    }

    /// 尝试获取 Qobuz 歌词（`track/get` 带 `extra=lyrics`；优先同步歌词 `sync`，退回纯文本 `text`）。
    pub fn fetch_lyrics(&self, track_id: i64) -> Result<Option<String>> {
        let value = self.get_json(
            "/track/get",
            vec![
                ("track_id".into(), track_id.to_string()),
                ("extra".into(), "lyrics".into()),
            ],
        )?;
        Ok(qobuz_lyrics_from_json(&value))
    }

    fn write_track_lyrics(&self, path: &Path, track_id: i64, overwrite: bool) {
        let logger = reprise_net::log::get_logger("qobuz");
        match self.fetch_lyrics(track_id) {
            Ok(Some(text)) => {
                if let Err(e) = Self::save_lyrics_sidecar(path, &text, overwrite) {
                    logger.warning(&format!(
                        "lyrics sidecar write failed for track {track_id}: {e}"
                    ));
                }
            }
            Ok(None) => {}
            Err(e) => {
                logger.warning(&format!("lyrics fetch failed for track {track_id}: {e}"));
            }
        }
    }

    // ---- 下载 ----

    /// 取曲目 CDN 直链：已登录走签名 + 订阅令牌；未登录且挂载了代理时走免登录代理；
    /// 无 URL（音质不可用/无订阅/代理无源）→ 干净报错。
    pub fn get_file_url(&self, track_id: i64, format_id: i64) -> Result<String> {
        if self.session.user_auth_token.is_empty() {
            if let Some(proxy) = &self.proxy {
                return proxy
                    .resolve(
                        ProxyPlatform::Qobuz,
                        &track_id.to_string(),
                        &format_id.to_string(),
                    )
                    .map_err(Error::new)?
                    .ok_or_else(|| {
                        Error::new(format!(
                            "track {track_id} format {} has no proxy download URL",
                            format::name(format_id)
                        ))
                    });
            }
        }
        let ts = timestamp();
        let sig = sign_track_file_url(format_id, track_id, &ts, &self.session.app_secret);
        let params = vec![
            ("track_id".to_owned(), track_id.to_string()),
            ("format_id".to_owned(), format_id.to_string()),
            ("intent".to_owned(), "stream".into()),
            ("request_ts".into(), ts),
            ("request_sig".into(), sig),
            ("app_id".into(), self.session.app_id.clone()),
        ];
        let url = format!("{BASE_URL}/track/getFileUrl?{}", query_string(&params));
        let response = self
            .http
            .get(&url, &self.auth_headers(), None)
            .map_err(http_error)?;
        if response.status != 200 {
            return Err(bail_status("/track/getFileUrl", response.status, &response.body));
        }
        let value: Value = serde_json::from_slice(&response.body)
            .map_err(|e| Error::new(format!("/track/getFileUrl: invalid JSON: {e}")))?;
        value
            .get("url")
            .and_then(Value::as_str)
            .filter(|u| !u.is_empty())
            .map(|u| u.to_owned())
            .ok_or_else(|| {
                Error::new(format!(
                    "track {track_id} format {} has no download URL (quality unavailable or no subscription)",
                    format::name(format_id)
                ))
            })
    }

    /// 单曲下载（单一音质）：已存在文件且非 `overwrite` → 从断点续传；
    /// 服务器不支持 Range 或流中断 → 清理残档后全新重下（参考实现行为）。
    ///
    /// 返回 [`Downloaded`]（`bytes == 0` 且 `resumed` 表示文件本已完整，416）。
    pub fn download_track(
        &self,
        track: &TrackHit,
        format_id: i64,
        out_path: &Path,
        overwrite: bool,
        progress: Option<&(dyn Fn(u64, Option<u64>) + Send + Sync)>,
    ) -> Result<Downloaded> {
        if let Some(parent) = out_path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| Error::new(format!("create output dir failed: {e}")))?;
            }
        }
        let url = self.get_file_url(track.id, format_id)?;
        let headers = self.auth_headers();

        let existing = fs::metadata(out_path).ok().map(|m| m.len()).unwrap_or(0);
        let resume = !overwrite && existing > 0;
        let start = if resume { existing } else { 0 };

        let mut file = fs::OpenOptions::new()
            .create(true)
            .write(true)
            .append(resume)
            .truncate(!resume)
            .open(out_path)
            .map_err(|e| Error::new(format!("open output failed: {e}")))?;

        let mut on_bytes = |done: u64, total: Option<u64>| {
            if let Some(cb) = progress {
                cb(done, total);
            }
        };
        match self
            .http
            .stream_from_with_progress(&url, &headers, start, &mut file, &mut on_bytes)
        {
            Ok(written) => Ok(Downloaded {
                path: out_path.to_path_buf(),
                format_id,
                bytes: written,
                resumed: resume,
            }),
            // 续传失败（服务器忽略 Range / 流中断）：清理残档，全新重下。
            Err(_) if resume => {
                drop(file);
                let _ = fs::remove_file(out_path);
                let mut fresh = fs::OpenOptions::new()
                    .create(true)
                    .write(true)
                    .truncate(true)
                    .open(out_path)
                    .map_err(|e| Error::new(format!("open output failed: {e}")))?;
                let written = self
                    .http
                    .stream_from_with_progress(&url, &headers, 0, &mut fresh, &mut on_bytes)
                    .map_err(http_error)?;
                Ok(Downloaded {
                    path: out_path.to_path_buf(),
                    format_id,
                    bytes: written,
                    resumed: false,
                })
            }
            Err(e) => {
                let _ = fs::remove_file(out_path);
                Err(http_error(e))
            }
        }
    }

    /// 音质回退链下载：`quality` 首选 + 向下回退（best=27→7→6→5；hires=7→6→5；cd=6→5；mp3=5）。
    ///
    /// 输出路径按成功音质的扩展名落盘（`stem` 不含扩展名）。
    pub fn download_track_with_fallback(
        &self,
        track: &TrackHit,
        quality: &str,
        stem: &Path,
        overwrite: bool,
        progress: Option<&(dyn Fn(u64, Option<u64>) + Send + Sync)>,
    ) -> Result<Downloaded> {
        let chain = quality_chain(quality)?;
        let mut last_error = None;
        for format_id in chain {
            let path = stem.with_extension(format::extension(format_id));
            match self.download_track(track, format_id, &path, overwrite, progress) {
                Ok(downloaded) => return Ok(downloaded),
                Err(e) => last_error = Some(e),
            }
        }
        Err(last_error.unwrap_or_else(|| Error::new("no available quality for track")))
    }

    /// 专辑下载：取详情 → 逐曲回退链下载 → 打标（封面每专辑取一次，尽力而为）。
    pub fn download_album(
        &self,
        album_id: &str,
        out_dir: &Path,
        quality: &str,
        overwrite: bool,
        cover: bool,
        write_lyrics: bool,
        naming: &NamingTemplates,
        concurrency: u32,
        track_progress: Option<std::sync::Arc<dyn Fn(crate::run::TrackProgress) + Send + Sync>>,
    ) -> Result<AlbumDownloadReport> {
        quality_chain(quality)?; // 先校验音质名，避免白跑 API
        let detail = self.get_album(album_id)?;
        let dir = match naming.dir_template.as_deref() {
            Some(tmpl) => {
                let rel = render_dir(&album_template_fields(&detail.album), tmpl)?;
                if rel.is_empty() {
                    out_dir.join(sanitize_dir_name(&detail.album.title))
                } else {
                    out_dir.join(rel)
                }
            }
            None => out_dir.join(sanitize_dir_name(&detail.album.title)),
        };
        fs::create_dir_all(&dir)
            .map_err(|e| Error::new(format!("create album dir failed: {e}")))?;

        // 封面：每专辑取一次，全部曲目复用；失败仅告警不阻断下载。
        let (cover_bytes, cover_mime) = if cover {
            match detail
                .album
                .cover_url
                .as_deref()
                .and_then(|url| self.fetch_image(url).ok())
            {
                Some(bytes) => (Some(bytes), guess_image_mime(detail.album.cover_url.as_deref())),
                None => (None, "image/jpeg"),
            }
        } else {
            (None, "image/jpeg")
        };

        let logger = reprise_net::log::get_logger("qobuz");
        // 先渲染全部文件名（模板错误在下载前暴露）。
        let mut stems = Vec::with_capacity(detail.tracks.len());
        for track in &detail.tracks {
            let stem = match naming.name_template.as_deref() {
                Some(tmpl) => PathBuf::from(render_stem(&track_template_fields(track), tmpl)?),
                None => track_output_stem(track),
            };
            stems.push(dir.join(stem));
        }
        let track_total = detail.tracks.len();
        if let Some(cb) = track_progress.as_ref() {
            cb(crate::run::TrackProgress::List {
                labels: detail.tracks.iter().map(|t| t.title.clone()).collect(),
            });
        }
        let run_track = |index: usize,
                         track: &TrackHit,
                         stem: &Path|
         -> std::result::Result<Downloaded, String> {
            if let Some(cb) = track_progress.as_ref() {
                cb(crate::run::TrackProgress::Started {
                    index,
                    total: track_total,
                    label: track.title.clone(),
                });
            }
            let bytes_cb = |done: u64, total: Option<u64>| {
                if let Some(cb) = track_progress.as_ref() {
                    cb(crate::run::TrackProgress::Bytes {
                        index,
                        done,
                        total: total.unwrap_or(0),
                    });
                }
            };
            let result = self
                .download_track_with_fallback(track, quality, stem, overwrite, Some(&bytes_cb))
                .map_err(|e| e.to_string());
            if let Some(cb) = track_progress.as_ref() {
                cb(crate::run::TrackProgress::Finished {
                    index,
                    ok: result.is_ok(),
                });
            }
            let downloaded_track = result?;
            // 标签失败不阻断（音频已落盘），告警继续。
            let tags = track.to_tags();
            if let Err(e) = tag_audio_file(
                &downloaded_track.path,
                &tags,
                cover_bytes.as_deref(),
                cover_mime,
            ) {
                logger.warning(&format!("tagging failed for track {}: {e}", track.id));
            }
            if write_lyrics {
                self.write_track_lyrics(&downloaded_track.path, track.id, overwrite);
            }
            Ok(downloaded_track)
        };
        let concurrency = concurrency.max(1) as usize;
        let results: Vec<std::result::Result<Downloaded, String>> = if concurrency == 1 || detail.tracks.len() <= 1 {
            detail
                .tracks
                .iter()
                .zip(stems.iter())
                .enumerate()
                .map(|(index, (track, stem))| run_track(index, track, stem))
                .collect()
        } else {
            let slots: std::sync::Mutex<Vec<Option<std::result::Result<Downloaded, String>>>> =
                std::sync::Mutex::new((0..detail.tracks.len()).map(|_| None).collect());
            let next = std::sync::atomic::AtomicUsize::new(0);
            let workers = concurrency.min(detail.tracks.len());
            std::thread::scope(|scope| {
                for _ in 0..workers {
                    scope.spawn(|| loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if i >= detail.tracks.len() {
                            break;
                        }
                        let out = run_track(i, &detail.tracks[i], &stems[i]);
                        slots.lock().unwrap()[i] = Some(out);
                    });
                }
            });
            slots
                .into_inner()
                .unwrap()
                .into_iter()
                .map(|o| o.expect("every track result is filled"))
                .collect()
        };
        let mut downloaded = Vec::new();
        let mut failed = Vec::new();
        for (track, result) in detail.tracks.iter().zip(results) {
            match result {
                Ok(downloaded_track) => downloaded.push(downloaded_track),
                Err(e) => failed.push((track.id, e)),
            }
        }
        Ok(AlbumDownloadReport {
            album: detail.album,
            dir,
            downloaded,
            failed,
        })
    }

    /// 下载单曲（单曲，回退链同上）。
    pub fn download_single(
        &self,
        track_id: i64,
        out_dir: &Path,
        quality: &str,
        overwrite: bool,
        cover: bool,
        write_lyrics: bool,
        naming: &NamingTemplates,
    ) -> Result<Downloaded> {
        quality_chain(quality)?;
        let track = self.get_track(track_id)?;
        // 单曲默认平铺在输出目录；显式 dir_template 时才建子目录。
        let dir = match naming.dir_template.as_deref() {
            Some(tmpl) => out_dir.join(render_dir(&track_template_fields(&track), tmpl)?),
            None => out_dir.to_path_buf(),
        };
        fs::create_dir_all(&dir)
            .map_err(|e| Error::new(format!("create output dir failed: {e}")))?;
        let stem = match naming.name_template.as_deref() {
            Some(tmpl) => PathBuf::from(render_stem(&track_template_fields(&track), tmpl)?),
            None => track_output_stem(&track),
        };
        let stem = dir.join(stem);
        let downloaded = self
            .download_track_with_fallback(&track, quality, &stem, overwrite, None)?;

        if cover {
            let cover_bytes = track
                .cover_url
                .as_deref()
                .and_then(|url| self.fetch_image(url).ok());
            if let Some(bytes) = cover_bytes.as_deref() {
                let tags = track.to_tags();
                if let Err(e) = tag_audio_file(
                    &downloaded.path,
                    &tags,
                    Some(bytes),
                    &guess_image_mime(track.cover_url.as_deref()),
                ) {
                    reprise_net::log::get_logger("qobuz")
                        .warning(&format!("tagging failed for track {}: {e}", track.id));
                }
            }
        } else {
            let tags = track.to_tags();
            if let Err(e) = tag_audio_file(&downloaded.path, &tags, None, "image/jpeg") {
                reprise_net::log::get_logger("qobuz")
                    .warning(&format!("tagging failed for track {}: {e}", track.id));
            }
        }
        if write_lyrics {
            self.write_track_lyrics(&downloaded.path, track.id, overwrite);
        }
        Ok(downloaded)
    }

    /// 写同名 `.lrc` 歌词 sidecar（纯函数供测试与源内复用）。
    pub fn save_lyrics_sidecar(path: &Path, text: &str, overwrite: bool) -> Result<PathBuf> {
        let sidecar = path.with_extension("lrc");
        if !overwrite && sidecar.exists() {
            return Ok(sidecar);
        }
        fs::write(&sidecar, text)
            .map_err(|e| Error::new(format!("write lyrics failed ({}): {e}", sidecar.display())))?;
        Ok(sidecar)
    }

    /// 拉取图片（封面等）字节；非 200 → 报错。
    pub fn fetch_image(&self, url: &str) -> Result<Vec<u8>> {
        let response = self
            .http
            .get(url, &self.base_headers(), None)
            .map_err(http_error)?;
        if response.status != 200 {
            return Err(Error::new(format!("fetch image HTTP {}: {url}", response.status)));
        }
        Ok(response.body)
    }
}

// ---------------------------------------------------------------------------
// 数据模型
// ---------------------------------------------------------------------------

/// 曲目（Qobuz 响应映射，字段宽松解析）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TrackHit {
    pub id: i64,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_id: String,
    /// 时长（毫秒；Qobuz 以秒给出）。
    pub duration_ms: Option<i64>,
    pub isrc: String,
    pub track_number: Option<i64>,
    pub disc_number: Option<i64>,
    pub cover_url: Option<String>,
    pub url: Option<String>,
    pub performer: Option<String>,
    pub composer: Option<String>,
    pub label: Option<String>,
    pub upc: Option<String>,
    /// 专辑发行日期（ISO 或年）。
    pub date: Option<String>,
}

impl TrackHit {
    /// 映射到源无关统一曲目模型。
    pub fn to_source_track(&self) -> SourceTrack {
        SourceTrack {
            source_id: self.id.to_string(),
            title: self.title.clone(),
            artist: self.artist.clone(),
            album: self.album.clone(),
            duration_ms: self.duration_ms,
            isrc: self.isrc.clone(),
            track_number: self.track_number,
            disc_number: self.disc_number,
            artwork_url: self.cover_url.clone().unwrap_or_default(),
        }
    }

    /// 映射到打标载荷（M5⑤ 富标签在此基础上扩展模板字段）。
    pub fn to_tags(&self) -> QobuzTags {
        QobuzTags {
            title: self.title.clone(),
            artist: self.artist.clone(),
            album: self.album.clone(),
            track_number: self.track_number,
            disc_number: self.disc_number,
            year: self.date.as_deref().map(|d| d.chars().take(4).collect()),
            isrc: self.isrc.clone(),
            performer: self.performer.clone(),
            composer: self.composer.clone(),
            label: self.label.clone(),
            upc: self.upc.clone(),
        }
    }
}

/// 打标载荷（lofty 写入）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct QobuzTags {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub track_number: Option<i64>,
    pub disc_number: Option<i64>,
    /// 年份（DATE 标签；取发行日期前 4 位）。
    pub year: Option<String>,
    pub isrc: String,
    pub performer: Option<String>,
    pub composer: Option<String>,
    pub label: Option<String>,
    pub upc: Option<String>,
}

/// 歌手（搜索结果映射）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ArtistHit {
    pub id: String,
    pub name: String,
}

/// 专辑（搜索/详情响应映射）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AlbumHit {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub upc: String,
    pub cover_url: Option<String>,
    pub url: Option<String>,
    pub date: Option<String>,
    pub label: Option<String>,
}

/// 专辑详情：元数据 + 曲目列表。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AlbumDetail {
    pub album: AlbumHit,
    pub tracks: Vec<TrackHit>,
}

/// 单曲下载结果。
#[derive(Debug, Clone, PartialEq)]
pub struct Downloaded {
    pub path: PathBuf,
    /// 实际落盘音质（回退链可能低于请求值）。
    pub format_id: i64,
    /// 本次写入字节数（0 且 resumed → 文件本已完整）。
    pub bytes: u64,
    /// 是否从断点续传（false 且 bytes>0 → 全新下载）。
    pub resumed: bool,
}

/// 专辑下载报告。
#[derive(Debug, Clone, PartialEq)]
pub struct AlbumDownloadReport {
    pub album: AlbumHit,
    pub dir: PathBuf,
    pub downloaded: Vec<Downloaded>,
    /// `(track_id, 错误信息)`。
    pub failed: Vec<(i64, String)>,
}

// ---------------------------------------------------------------------------
// JSON 宽松解析
// ---------------------------------------------------------------------------

/// Qobuz 字段常为「字符串」或「{url/name/display} 对象」两种形态，宽松取字符串。
fn flex_str(value: &Value) -> Option<String> {
    match value {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Object(map) => map
            .get("url")
            .and_then(Value::as_str)
            .or_else(|| map.get("name").and_then(Value::as_str))
            .or_else(|| map.get("display").and_then(Value::as_str))
            .filter(|s| !s.is_empty())
            .map(String::from),
        _ => None,
    }
}

/// 从 `track/get?extra=lyrics` 响应提取歌词：优先同步歌词 `sync`，再退回纯文本 `text`。
fn qobuz_lyrics_from_json(value: &Value) -> Option<String> {
    let lyrics = value.get("lyrics")?;
    if let Some(text) = lyrics.as_str().map(str::trim).filter(|text| !text.is_empty()) {
        return Some(text.to_owned());
    }
    let field = |key: &str| {
        lyrics
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    field("sync").or_else(|| field("text"))
}

fn track_hit_from_json(value: &Value) -> Result<TrackHit> {
    let id = value
        .get("id")
        .and_then(Value::as_i64)
        .ok_or_else(|| Error::new("qobuz track missing id"))?;
    let album = value.get("album").cloned().unwrap_or(Value::Null);
    Ok(TrackHit {
        id,
        title: value.get("title").and_then(Value::as_str).unwrap_or("").to_owned(),
        artist: flex_str(value.get("performer").unwrap_or(&Value::Null))
            .or_else(|| flex_str(album.get("artist").unwrap_or(&Value::Null)))
            .unwrap_or_default(),
        album: flex_str(album.get("title").unwrap_or(&Value::Null)).unwrap_or_default(),
        album_id: flex_str(album.get("id").unwrap_or(&Value::Null)).unwrap_or_default(),
        duration_ms: value.get("duration").and_then(Value::as_i64).map(|s| s * 1000),
        isrc: value.get("isrc").and_then(Value::as_str).unwrap_or("").to_owned(),
        track_number: value.get("track_number").and_then(Value::as_i64),
        disc_number: value.get("media_number").and_then(Value::as_i64),
        cover_url: flex_str(album.get("cover").unwrap_or(&Value::Null))
            .or_else(|| flex_str(value.get("cover").unwrap_or(&Value::Null))),
        url: flex_str(value.get("url").unwrap_or(&Value::Null)),
        performer: flex_str(value.get("performer").unwrap_or(&Value::Null)),
        composer: flex_str(value.get("composer").unwrap_or(&Value::Null))
            .or_else(|| flex_str(album.get("composer").unwrap_or(&Value::Null))),
        label: flex_str(album.get("label").unwrap_or(&Value::Null)),
        upc: flex_str(album.get("upc").unwrap_or(&Value::Null)),
        date: flex_str(album.get("released_at").unwrap_or(&Value::Null))
            .or_else(|| flex_str(album.get("date").unwrap_or(&Value::Null))),
    })
}

fn flex_id(value: &Value) -> Option<String> {
    match value {
        Value::Number(n) => Some(n.to_string()),
        other => flex_str(other),
    }
}

fn flex_image(value: &Value) -> Option<String> {
    match value {
        Value::Object(map) => ["large", "extralarge", "medium", "small", "thumbnail", "mega"]
            .iter()
            .find_map(|key| {
                map.get(*key)
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            }),
        other => flex_str(other),
    }
}

fn artist_hit_from_json(value: &Value) -> Option<ArtistHit> {
    Some(ArtistHit {
        id: flex_id(value.get("id")?)?,
        name: flex_str(value.get("name").unwrap_or(&Value::Null))?,
    })
}

fn album_hit_from_json(value: &Value) -> Result<AlbumHit> {
    let id = flex_id(value.get("id").unwrap_or(&Value::Null))
        .ok_or_else(|| Error::new("qobuz album missing id"))?;
    Ok(AlbumHit {
        id,
        title: flex_str(value.get("title").unwrap_or(&Value::Null)).unwrap_or_default(),
        artist: flex_str(value.get("artist").unwrap_or(&Value::Null)).unwrap_or_default(),
        upc: flex_str(value.get("upc").unwrap_or(&Value::Null)).unwrap_or_default(),
        cover_url: flex_str(value.get("cover").unwrap_or(&Value::Null))
            .or_else(|| value.get("image").and_then(flex_image)),
        url: flex_str(value.get("url").unwrap_or(&Value::Null)),
        date: flex_str(value.get("released_at").unwrap_or(&Value::Null))
            .or_else(|| flex_str(value.get("date").unwrap_or(&Value::Null))),
        label: flex_str(value.get("label").unwrap_or(&Value::Null)),
    })
}

// ---------------------------------------------------------------------------
// 签名 / URL（与参考实现一致）
// ---------------------------------------------------------------------------

fn md5_hex(data: &[u8]) -> String {
    let digest = md5(data);
    let mut out = String::with_capacity(32);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// 通用请求签名：`METHOD + endpoint + 按 key 排序的 k1v1...kNvN + app_secret` 的 MD5。
fn sign_request(method: &str, endpoint: &str, params: &[(String, String)], app_secret: &str) -> String {
    let mut sorted: Vec<&(String, String)> = params.iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    let mut input = String::from(method);
    input.push_str(endpoint);
    for (key, value) in sorted {
        input.push_str(key);
        input.push_str(value);
    }
    input.push_str(app_secret);
    md5_hex(input.as_bytes())
}

/// 直链签名：`trackgetFileUrlformat_id{fid}intentstreamtrack_id{tid}{ts}{secret}` 的 MD5。
fn sign_track_file_url(format_id: i64, track_id: i64, ts: &str, app_secret: &str) -> String {
    let input = format!(
        "trackgetFileUrlformat_id{format_id}intentstreamtrack_id{track_id}{ts}{app_secret}"
    );
    md5_hex(input.as_bytes())
}

fn timestamp() -> String {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs().to_string())
        .unwrap_or_else(|_| "0".to_owned())
}

/// URL 查询串（保持传入顺序；百分号编码非保留字符）。
fn query_string(pairs: &[(String, String)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", urlencode(k), urlencode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

fn urlencode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn http_error(error: HttpError) -> Error {
    Error::new(error.to_string())
}

fn bail_status(endpoint: &str, status: u16, body: &[u8]) -> Error {
    let snippet: String = String::from_utf8_lossy(body).chars().take(160).collect();
    Error::new(format!("{endpoint}: HTTP {status}: {snippet}"))
}

// ---------------------------------------------------------------------------
// 命名 / 音质链 / URL 解析
// ---------------------------------------------------------------------------

/// 音质名 → 回退链（首选 + 向下回退）；非法音质名 → 报错。
pub fn quality_chain(quality: &str) -> Result<Vec<i64>> {
    let preferred = match quality {
        "best" | "max" => return Ok(format::LADDER.to_vec()),
        "hires" | "24bit" => format::FLAC_24_96,
        "cd" | "16bit" => format::FLAC_16_44,
        "mp3" => format::MP3_320,
        other => {
            return Err(Error::new(format!(
                "unknown qobuz quality {other:?} (best|hires|cd|mp3)"
            )));
        }
    };
    let mut chain = vec![preferred];
    chain.extend(
        format::LADDER
            .iter()
            .copied()
            .filter(|f| *f < preferred),
    );
    Ok(chain)
}

/// 输出文件名 stem：`<曲目号:02> - <标题>`（净化后，不含扩展名）。
fn track_output_stem(track: &TrackHit) -> PathBuf {
    let number = track.track_number.unwrap_or(0);
    let title = sanitize_filename(&track.title, 150);
    PathBuf::from(format!("{number:02} - {title}"))
}

/// 曲目 → 命名模板字段（M5⑤）。
fn track_template_fields(track: &TrackHit) -> TemplateFields {
    TemplateFields {
        title: track.title.clone(),
        artist: track.artist.clone(),
        album: track.album.clone(),
        album_artist: Some(track.artist.clone()),
        track_number: track.track_number,
        track_total: None,
        disc_number: track.disc_number,
        disc_total: None,
        year: year_from_date(track.date.as_deref()),
        genre: None,
        id: Some(track.id.to_string()),
    }
}

/// 专辑 → 命名模板字段（目录模板用）。
fn album_template_fields(album: &AlbumHit) -> TemplateFields {
    TemplateFields {
        title: album.title.clone(),
        artist: album.artist.clone(),
        album: album.title.clone(),
        album_artist: Some(album.artist.clone()),
        year: year_from_date(album.date.as_deref()),
        ..TemplateFields::default()
    }
}

/// ISO 日期/年份 → 4 位年份。
fn year_from_date(date: Option<&str>) -> Option<String> {
    date.and_then(|d| {
        d.get(..4)
            .filter(|y| y.len() == 4 && y.chars().all(|c| c.is_ascii_digit()))
            .map(str::to_owned)
    })
}

/// 目录名净化（专辑名 → 安全目录段）。
fn sanitize_dir_name(name: &str) -> String {
    let cleaned = sanitize_filename(name, 150);
    if cleaned.is_empty() {
        "album".to_owned()
    } else {
        cleaned
    }
}

/// 图片 MIME 猜测（按 URL 扩展名；默认 jpeg）。
fn guess_image_mime(url: Option<&str>) -> &'static str {
    match url.map(|u| u.rsplit('.').next().unwrap_or("").to_ascii_lowercase()).as_deref() {
        Some("png") => "image/png",
        Some("webp") => "image/webp",
        _ => "image/jpeg",
    }
}

/// 下载目标：专辑或单曲。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetKind {
    Album,
    Track,
}

/// 解析结果（kind + id）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedTarget {
    pub kind: TargetKind,
    pub id: String,
}

/// 解析 Qobuz URL 或裸 id 为下载目标。
///
/// - URL：取 `/album/<id>` 或 `/track/<id>` 段（open.qobuz.com / www.qobuz.com 均可）；
/// - 裸 id：`--kind` 优先；缺省启发式——纯数字视为单曲，其余视为专辑。
pub fn resolve_target(input: &str, kind_hint: Option<&str>) -> Result<ResolvedTarget> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(Error::new("empty qobuz target"));
    }
    if trimmed.contains("://") {
        let after_scheme = trimmed.split_once("://").map(|(_, r)| r).unwrap_or("");
        let path = after_scheme.split(['?', '#']).next().unwrap_or("");
        for (marker, kind) in [("/album/", TargetKind::Album), ("/track/", TargetKind::Track)] {
            if let Some((_, rest)) = path.split_once(marker) {
                let id = rest
                    .split(['/', '?', '#'])
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_owned();
                if id.is_empty() {
                    return Err(Error::new(format!("cannot parse id from {marker} URL: {input}")));
                }
                return Ok(ResolvedTarget { kind, id });
            }
        }
        return Err(Error::new(format!(
            "cannot parse album/track id from qobuz URL: {input}"
        )));
    }
    let kind = match kind_hint.map(|k| k.to_ascii_lowercase()).as_deref() {
        None | Some("") | Some("auto") => {
            if !trimmed.is_empty() && trimmed.chars().all(|c| c.is_ascii_digit()) {
                TargetKind::Track
            } else {
                TargetKind::Album
            }
        }
        Some("album") => TargetKind::Album,
        Some("track") => TargetKind::Track,
        Some(other) => {
            return Err(Error::new(format!(
                "unknown --kind {other:?} (album|track)"
            )));
        }
    };
    if kind == TargetKind::Track && (!trimmed.chars().all(|c| c.is_ascii_digit()) || trimmed.is_empty())
    {
        return Err(Error::new(format!(
            "qobuz track id must be numeric (got {trimmed:?})"
        )));
    }
    Ok(ResolvedTarget {
        kind,
        id: trimmed.to_owned(),
    })
}

// ---------------------------------------------------------------------------
// 打标（lofty）
// ---------------------------------------------------------------------------

/// 写音频标签（FLAC → Vorbis Comments；MP3 → ID3v2）+ 可选嵌入封面。
///
/// 失败干净报错（不 panic）；调用方（download_album）将打标失败降级为告警。
pub fn tag_audio_file(path: &Path, tags: &QobuzTags, cover: Option<&[u8]>, cover_mime: &str) -> Result<()> {
    use lofty::file::{AudioFile, TaggedFileExt};
    use lofty::picture::{MimeType, Picture, PictureType};
    use lofty::tag::{ItemKey, Tag, TagType};

    let mut tagged = lofty::read_from_path(path)
        .map_err(|e| Error::new(format!("lofty read failed ({}): {e}", path.display())))?;
    if tagged.primary_tag().is_none() {
        let tag_type = match path.extension().and_then(|e| e.to_str()) {
            Some(ext) if ext.eq_ignore_ascii_case("mp3") => TagType::Id3v2,
            _ => TagType::VorbisComments,
        };
        tagged.insert_tag(Tag::new(tag_type));
    }
    let tag = tagged
        .primary_tag_mut()
        .ok_or_else(|| Error::new("no writable primary tag"))?;

    // 标准 Vorbis 键经 VORBIS_MAP 映射到 ItemKey 变体（写入时按标签类型反查键名）；
    // 不支持的键跳过（UPC 无 Vorbis 标准键，M5 富标签再处理）。
    fn set(tag: &mut lofty::tag::Tag, key: &str, value: String) {
        if let Some(item_key) = ItemKey::from_key(TagType::VorbisComments, key) {
            tag.insert_text(item_key, value);
        }
    }
    set(tag, "TITLE", tags.title.clone());
    set(tag, "ARTIST", tags.artist.clone());
    set(tag, "ALBUM", tags.album.clone());
    if let Some(number) = tags.track_number {
        set(tag, "TRACKNUMBER", number.to_string());
    }
    if let Some(disc) = tags.disc_number {
        set(tag, "DISCNUMBER", disc.to_string());
    }
    if let Some(year) = &tags.year {
        set(tag, "DATE", year.clone());
    }
    if !tags.isrc.is_empty() {
        set(tag, "ISRC", tags.isrc.clone());
    }
    if let Some(performer) = &tags.performer {
        set(tag, "PERFORMER", performer.clone());
    }
    if let Some(composer) = &tags.composer {
        set(tag, "COMPOSER", composer.clone());
    }
    if let Some(label) = &tags.label {
        set(tag, "LABEL", label.clone());
    }

    if let Some(cover) = cover {
        if !cover.is_empty() {
            let mime = MimeType::from_str(cover_mime);
            let picture = Picture::unchecked(cover.to_vec())
                .pic_type(PictureType::CoverFront)
                .mime_type(mime)
                .build();
            tag.push_picture(picture);
        }
    }

    tagged
        .save_to_path(path, Default::default())
        .map_err(|e| Error::new(format!("lofty save failed ({}): {e}", path.display())))?;
    Ok(())
}

// ---------------------------------------------------------------------------
// 单元测试（纯函数）
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_request_matches_reference_algorithm() {
        // 与 qobuz-api signing.rs 测试同构：GET/test + a1 + b2 + secret。
        let params = vec![
            ("b".to_owned(), "2".to_owned()),
            ("a".to_owned(), "1".to_owned()),
        ];
        let sig = sign_request("GET", "/test", &params, "secret");
        assert_eq!(sig, md5_hex(b"GET/testa1b2secret"));
        // 参数顺序不影响签名（内部排序）。
        let reversed = vec![
            ("a".to_owned(), "1".to_owned()),
            ("b".to_owned(), "2".to_owned()),
        ];
        assert_eq!(sig, sign_request("GET", "/test", &reversed, "secret"));
    }

    #[test]
    fn sign_track_file_url_matches_reference_algorithm() {
        let sig = sign_track_file_url(6, 12345, "1234567890", "mysecret");
        assert_eq!(
            sig,
            md5_hex(b"trackgetFileUrlformat_id6intentstreamtrack_id123451234567890mysecret")
        );
    }

    #[test]
    fn quality_chains() {
        assert_eq!(quality_chain("best").unwrap(), vec![27, 7, 6, 5]);
        assert_eq!(quality_chain("hires").unwrap(), vec![7, 6, 5]);
        assert_eq!(quality_chain("cd").unwrap(), vec![6, 5]);
        assert_eq!(quality_chain("mp3").unwrap(), vec![5]);
        assert!(quality_chain("nosuch").is_err());
    }

    #[test]
    fn flex_str_handles_string_and_object() {
        assert_eq!(flex_str(&json!("abc")).as_deref(), Some("abc"));
        assert_eq!(flex_str(&json!({"url": "u"})).as_deref(), Some("u"));
        assert_eq!(flex_str(&json!({"name": "n"})).as_deref(), Some("n"));
        assert_eq!(flex_str(&json!({"display": "d"})).as_deref(), Some("d"));
        assert_eq!(flex_str(&json!("")), None);
        assert_eq!(flex_str(&json!(null)), None);
        assert_eq!(flex_str(&json!(42)), None);
    }

    #[test]
    fn artist_and_album_mapping_handles_numeric_ids_and_image_object() {
        let artist = artist_hit_from_json(&json!({
            "id": 123,
            "name": {"display": "Daft Punk"},
        }))
        .unwrap();
        assert_eq!(artist.id, "123");
        assert_eq!(artist.name, "Daft Punk");
        assert!(artist_hit_from_json(&json!({"name": "No Id"})).is_none());

        let album = album_hit_from_json(&json!({
            "id": 456,
            "title": "Discovery",
            "artist": {"name": "Daft Punk"},
            "image": {"large": "https://img/large.jpg", "thumbnail": "https://img/t.jpg"},
        }))
        .unwrap();
        assert_eq!(album.id, "456");
        assert_eq!(album.cover_url.as_deref(), Some("https://img/large.jpg"));
        assert_eq!(flex_image(&json!({"small": "https://img/s.jpg"})).as_deref(), Some("https://img/s.jpg"));
        assert_eq!(flex_id(&json!("xr123")).as_deref(), Some("xr123"));
        assert_eq!(flex_id(&json!(789)).as_deref(), Some("789"));
    }

    #[test]
    fn track_hit_maps_duration_and_artist_fallback() {
        let value = json!({
            "id": 9527,
            "title": "Get Lucky",
            "duration": 253,
            "isrc": "USSM11301520",
            "track_number": 1,
            "media_number": 1,
            "album": {"id": "xr123", "title": "Random Access Memories", "artist": {"name": "Daft Punk"}, "cover": {"url": "https://img/c.jpg"}, "upc": "886443835723", "released_at": "2013-05-17T00:00:00.000Z"}
        });
        let hit = track_hit_from_json(&value).unwrap();
        assert_eq!(hit.id, 9527);
        assert_eq!(hit.duration_ms, Some(253_000));
        assert_eq!(hit.artist, "Daft Punk");
        assert_eq!(hit.album, "Random Access Memories");
        assert_eq!(hit.album_id, "xr123");
        assert_eq!(hit.cover_url.as_deref(), Some("https://img/c.jpg"));
        assert_eq!(hit.date.as_deref(), Some("2013-05-17T00:00:00.000Z"));
        let st = hit.to_source_track();
        assert_eq!(st.source_id, "9527");
        assert_eq!(st.isrc, "USSM11301520");
        let tags = hit.to_tags();
        assert_eq!(tags.year.as_deref(), Some("2013"));
    }

    #[test]
    fn resolve_target_urls_and_bare_ids() {
        let album = resolve_target("https://www.qobuz.com/album/daft-punk-discovery-xr2257122", None).unwrap();
        assert_eq!(album.kind, TargetKind::Album);
        assert_eq!(album.id, "daft-punk-discovery-xr2257122");

        let track = resolve_target("https://open.qobuz.com/track/12345678", None).unwrap();
        assert_eq!(track.kind, TargetKind::Track);
        assert_eq!(track.id, "12345678");

        // 裸 id 启发式：数字 → 单曲，其余 → 专辑。
        assert_eq!(resolve_target("12345678", None).unwrap().kind, TargetKind::Track);
        assert_eq!(resolve_target("xr2257122", None).unwrap().kind, TargetKind::Album);
        // --kind 覆盖启发式。
        assert_eq!(resolve_target("12345678", Some("album")).unwrap().kind, TargetKind::Album);
        // 单曲 id 必须为数字。
        assert!(resolve_target("xr2257122", Some("track")).is_err());
        // 无法解析的 URL。
        assert!(resolve_target("https://qobuz.com/artist/5", None).is_err());
        assert!(resolve_target("", None).is_err());
    }

    #[test]
    fn session_json_round_trip() {
        let session = QobuzSession {
            app_id: "id".into(),
            app_secret: "secret".into(),
            user_id: "42".into(),
            user_auth_token: "tok".into(),
        };
        let restored = QobuzSession::from_json(&session.to_json()).unwrap();
        assert_eq!(restored, session);
    }

    #[test]
    fn urlencode_encodes_reserved() {
        assert_eq!(urlencode("a@b.c"), "a%40b.c");
        assert_eq!(urlencode("x y/z"), "x%20y%2Fz");
        assert_eq!(urlencode("plain-._~"), "plain-._~");
    }

    #[test]
    fn sanitize_dir_name_falls_back() {
        assert_eq!(sanitize_dir_name(""), "album");
        assert!(!sanitize_dir_name("a/b:c").contains('/'));
    }

    #[test]
    fn qobuz_lyrics_prefers_sync_then_text_and_ignores_blank() {
        assert_eq!(
            qobuz_lyrics_from_json(&json!({
                "lyrics": {"sync": "[00:01.00]hello", "text": "hello\nworld"}
            }))
            .as_deref(),
            Some("[00:01.00]hello")
        );
        assert_eq!(
            qobuz_lyrics_from_json(&json!({
                "lyrics": {"sync": "  ", "text": "plain lyrics"}
            }))
            .as_deref(),
            Some("plain lyrics")
        );
        assert_eq!(
            qobuz_lyrics_from_json(&json!({"lyrics": " raw text "})).as_deref(),
            Some("raw text")
        );
        assert_eq!(qobuz_lyrics_from_json(&json!({"lyrics": {"text": " "}})), None);
        assert_eq!(qobuz_lyrics_from_json(&json!({})), None);
    }

    #[test]
    fn save_lyrics_sidecar_writes_lrc_and_respects_overwrite() {
        let dir = std::env::temp_dir().join(format!(
            "reprise-qobuz-lyrics-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let audio = dir.join("track.flac");
        let sidecar = QobuzClient::save_lyrics_sidecar(&audio, "[00:01.00]one", true).unwrap();
        assert_eq!(sidecar, dir.join("track.lrc"));
        assert_eq!(fs::read_to_string(&sidecar).unwrap(), "[00:01.00]one");

        QobuzClient::save_lyrics_sidecar(&audio, "[00:02.00]two", false).unwrap();
        assert_eq!(fs::read_to_string(&sidecar).unwrap(), "[00:01.00]one");

        QobuzClient::save_lyrics_sidecar(&audio, "[00:02.00]two", true).unwrap();
        assert_eq!(fs::read_to_string(&sidecar).unwrap(), "[00:02.00]two");
        let _ = fs::remove_dir_all(&dir);
    }
}