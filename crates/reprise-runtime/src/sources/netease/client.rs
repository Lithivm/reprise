//! 网易云 `eapi` 客户端（移植自 XDflight/NeteaseMusicDownloader `ncm-api` 的
//! client/session/api 层，AGPL-3.0）。
//!
//! 与参考差异：
//! - 同步实现（ureq 阻塞 IO + std 线程），参考为 tokio/reqwest；并发由 [`crate::sources::netease::engine`] 承担；
//! - 不引入 rustls/reqwest：HTTP 经注入的 [`HttpAll`]（mock 可测），TLS/代理/超时由
//!   `reprise_net::UreqClient` 负责（`ClientOptions` 因此只剩节流间隔）；
//! - 错误为模块本地枚举（[`Error`]），NeedLogin/Api{code} 等语义与参考一致；
//! - 风控：保留官方桌面客户端 UA、`header` 对象、cookie 回传、请求间节流（带抖动）与
//!   访客令牌注册（`/register/anonimous`）。

use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};

use reprise_net::http::HttpAll;

use crate::sources::netease::crypto::{anonymous_username, eapi_decrypt, eapi_params, md5_hex};
use crate::sources::netease::link::{ParsedInput, ResourceKind, parse_input};
use crate::sources::netease::models::{
    AlbumSummary, ArtistSummary, Collection, CollectionKind, Level, Lyrics, PlaylistSummary, SongUrl, Track,
    str_of,
};
use crate::sources::netease::session::{Account, Session, SysRng};

/// eapi 主机（与参考一致）。
pub const EAPI_HOST: &str = "https://interface.music.163.com";
/// 官方桌面客户端 3.1.23 UA（API 与 CDN 下载共用——风控仿官方客户端）。
pub const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; WOW64) AppleWebKit/537.36 (KHTML, like Gecko) Safari/537.36 Chrome/91.0.4472.164 NeteaseMusicDesktop/3.1.23.204814";

// ---------------------------------------------------------------------------
// 错误
// ---------------------------------------------------------------------------

/// 网易云客户端错误（语义对照参考 `ncm-api/src/error.rs`）。
#[derive(Debug)]
pub enum Error {
    /// 网络/传输层错误（`reprise_net::http::Error`）。
    Http(String),
    /// 响应解码失败（非 JSON / eapi 密文解不开）。
    Decode(String),
    /// 服务端返回非 200 业务码。
    Api { code: i64, message: String },
    /// 登录态失效（业务码 301）。
    NeedLogin,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Http(e) => write!(f, "network error: {e}"),
            Error::Decode(e) => write!(f, "malformed response: {e}"),
            Error::Api { code, message } => {
                if message.is_empty() {
                    write!(f, "server returned code {code}")
                } else {
                    write!(f, "{message} (code {code})")
                }
            }
            Error::NeedLogin => write!(f, "login required"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    /// 服务端限流/标记客户端的码：调用方应退避。
    pub fn is_throttled(&self) -> bool {
        matches!(
            self,
            Error::Api { code, .. } if matches!(*code, -460 | -462 | 405 | 406 | 429 | 503 | 8821)
        )
    }

    /// 可重试的瞬时错误（网络层 + 5xx）。
    pub fn is_transient(&self) -> bool {
        match self {
            Error::Http(_) => true,
            Error::Api { code, .. } => (500..=504).contains(code),
            _ => false,
        }
    }
}

/// CLI/引擎用：判断错误是否为「登录态失效」。
/// 让 CLI 层能用 `?` 把源错误提升到通用错误。
impl From<Error> for reprise_net::error::Error {
    fn from(e: Error) -> Self {
        reprise_net::error::Error::new(e.to_string())
    }
}

pub fn is_need_login(err: &Error) -> bool {
    matches!(err, Error::NeedLogin)
}

// ---------------------------------------------------------------------------
// 客户端选项与客户端
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct ClientOptions {
    /// 两次 API 调用的最小间隔；让批量操作保持在风控雷达之下。
    pub min_interval: Duration,
}

impl Default for ClientOptions {
    fn default() -> Self {
        Self {
            min_interval: Duration::from_millis(120),
        }
    }
}

/// 可廉价克隆的 API 句柄；克隆共享同一会话。
#[derive(Clone)]
pub struct NeteaseClient {
    inner: Arc<Inner>,
}

struct Inner {
    http: Arc<dyn HttpAll>,
    session: RwLock<Session>,
    gate: Mutex<Instant>,
    min_interval: Duration,
    /// 当前登录态下访客令牌检查是否已跑过。
    guest_checked: AtomicBool,
    rng: Mutex<SysRng>,
}

impl NeteaseClient {
    pub fn new(http: Arc<dyn HttpAll>, session: Session, opts: ClientOptions) -> Self {
        Self {
            inner: Arc::new(Inner {
                http,
                session: RwLock::new(session),
                gate: Mutex::new(Instant::now()),
                min_interval: opts.min_interval,
                guest_checked: AtomicBool::new(false),
                rng: Mutex::new(SysRng::new()),
            }),
        }
    }

    /// 当前会话副本（cookie、设备、账号）。
    pub fn session(&self) -> Session {
        self.inner.session.read().expect("session lock").clone()
    }

    pub fn update_session<R>(&self, f: impl FnOnce(&mut Session) -> R) -> R {
        f(&mut self.inner.session.write().expect("session lock"))
    }

    pub fn is_logged_in(&self) -> bool {
        self.inner.session.read().expect("session lock").is_logged_in()
    }

    /// 忘记登录态（保留设备身份）。下次请求会重新注册访客令牌，像桌面客户端登出后那样。
    pub fn sign_out_local(&self) {
        self.update_session(|s| s.sign_out());
        self.inner.guest_checked.store(false, Ordering::Release);
    }

    /// 桌面客户端始终携带登录（MUSIC_U）或匿名访客令牌（MUSIC_A）；两者皆无的会话
    /// 不像它产生的任何请求。首个需要访客令牌的请求前注册一次。
    fn ensure_guest_first(&self, path: &str) {
        if path == "/register/anonimous" || self.inner.guest_checked.swap(true, Ordering::AcqRel)
        {
            return;
        }
        if let Err(e) = self.ensure_guest_token() {
            reprise_net::log::get_logger("netease")
                .debug(&format!("guest token registration failed: {e}"));
        }
    }

    /// 桌面客户端嵌入每个请求的 `header` 对象（亦作 cookie 回传）。
    fn client_header(&self) -> Vec<(String, String)> {
        let s = self.inner.session.read().expect("session lock");
        let d = &s.device;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let request_id = {
            let mut rng = self.inner.rng.lock().expect("rng lock");
            format!("{}_{:04}", now.as_millis(), rng.range(0, 10_000))
        };
        let mut h = vec![
            ("osver".to_owned(), d.osver.clone()),
            ("deviceId".to_owned(), d.device_id.clone()),
            ("os".to_owned(), d.os.clone()),
            ("appver".to_owned(), d.appver.clone()),
            ("versioncode".to_owned(), d.versioncode.clone()),
            ("mobilename".to_owned(), String::new()),
            ("buildver".to_owned(), d.buildver.clone()),
            ("resolution".to_owned(), d.resolution.clone()),
            (
                "__csrf".to_owned(),
                s.cookies.get("__csrf").cloned().unwrap_or_default(),
            ),
            ("channel".to_owned(), d.channel.clone()),
            ("requestId".to_owned(), request_id),
        ];
        for key in ["MUSIC_U", "MUSIC_A"] {
            if let Some(v) = s.cookies.get(key).filter(|v| !v.is_empty()) {
                h.push((key.to_owned(), v.clone()));
            }
        }
        h
    }

    fn throttle(&self) {
        let mut last = self.inner.gate.lock().expect("gate lock");
        // 抖动：节拍器般规律的请求节奏是最不-human 的东西。
        let jitter = {
            let mut rng = self.inner.rng.lock().expect("rng lock");
            0.75 + (rng.next_u64() % 1000) as f64 / 1000.0 * 0.75
        };
        let interval = self.inner.min_interval.mul_f64(jitter);
        let next = *last + interval;
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
            *last = next;
        } else {
            *last = now;
        }
    }

    /// 调 eapi 端点并返回解码后的 body，不判定其 `code`。
    ///
    /// `path` 为不带 `/eapi` 前缀的端点，如 `/song/enhance/player/url/v1`。
    pub fn eapi_raw(&self, path: &str, params: Value) -> Result<Value> {
        self.ensure_guest_first(path);
        self.eapi_send(path, params)
    }

    /// [`eapi_raw`](Self::eapi_raw)，不带访客令牌钩子（钩子自身要发请求）。
    fn eapi_send(&self, path: &str, params: Value) -> Result<Value> {
        let mut attempt = 0u32;
        loop {
            attempt += 1;
            match self.eapi_once(path, &params) {
                Err(e) if e.is_transient() && attempt < 3 => {
                    reprise_net::log::get_logger("netease")
                        .debug(&format!("eapi {path} transient failure ({e}); retry {attempt}"));
                    std::thread::sleep(Duration::from_millis(400 * u64::from(attempt)));
                }
                other => return other,
            }
        }
    }

    /// [`eapi_raw`](Self::eapi_raw)，但把任何 `code != 200` 转为错误。
    pub fn eapi(&self, path: &str, params: Value) -> Result<Value> {
        let body = self.eapi_raw(path, params)?;
        check_code(&body)?;
        Ok(body)
    }

    fn eapi_once(&self, path: &str, params: &Value) -> Result<Value> {
        self.throttle();

        let header = self.client_header();
        let header_obj: Map<String, Value> = header
            .iter()
            .map(|(k, v)| (k.clone(), Value::String(v.clone())))
            .collect();
        let mut body = match params {
            Value::Object(m) => m.clone(),
            Value::Null => Map::new(),
            other => {
                return Err(Error::Decode(format!(
                    "eapi params must be an object, got {other}"
                )));
            }
        };
        body.insert("header".into(), Value::Object(header_obj));
        let json_text = serde_json::to_string(&Value::Object(body))
            .map_err(|e| Error::Decode(format!("serialize params: {e}")))?;
        let form = format!("params={}", eapi_params(&format!("/api{path}"), &json_text));

        let cookie = header
            .iter()
            .map(|(k, v)| format!("{k}={}", cookie_escape(v)))
            .collect::<Vec<_>>()
            .join("; ");

        let mut headers: BTreeMap<String, String> = BTreeMap::new();
        headers.insert("User-Agent".into(), USER_AGENT.into());
        headers.insert("Content-Type".into(), "application/x-www-form-urlencoded".into());
        headers.insert("Cookie".into(), cookie);

        let response = self
            .inner
            .http
            .post(&format!("{EAPI_HOST}/eapi{path}"), &headers, form.as_bytes())
            .map_err(|e| Error::Http(e.to_string()))?;

        let set_cookies: Vec<String> = response
            .headers
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case("set-cookie"))
            .map(|(_, v)| v.clone())
            .collect();
        if !set_cookies.is_empty() {
            self.update_session(|s| {
                s.absorb_set_cookie(set_cookies.iter().map(String::as_str))
            });
        }

        if response.status != 200 && response.body.is_empty() {
            return Err(Error::Api {
                code: i64::from(response.status),
                message: format!("HTTP {}", response.status),
            });
        }
        decode_body(&response.body)
    }
}

/// 服务要么回明文 JSON，要么（`e_r` 开启时）回 eapi 加密 JSON。
fn decode_body(bytes: &[u8]) -> Result<Value> {
    let first = bytes.iter().find(|b| !b.is_ascii_whitespace()).copied();
    if matches!(first, Some(b'{') | Some(b'[')) {
        return serde_json::from_slice(bytes).map_err(|e| Error::Decode(e.to_string()));
    }
    match eapi_decrypt(bytes)
        .map_err(|e| Error::Decode(e.to_string()))
        .and_then(|plain| {
            serde_json::from_slice(&plain).map_err(|e| Error::Decode(e.to_string()))
        })
    {
        Ok(v) => Ok(v),
        Err(_) => {
            let snippet: String =
                String::from_utf8_lossy(&bytes[..bytes.len().min(160)]).into_owned();
            Err(Error::Decode(format!(
                "unrecognised response body: {snippet:?}"
            )))
        }
    }
}

fn check_code(body: &Value) -> Result<()> {
    let code = body.get("code").and_then(Value::as_i64).unwrap_or(200);
    if code == 200 {
        return Ok(());
    }
    if code == 301 {
        return Err(Error::NeedLogin);
    }
    let message = ["message", "msg"]
        .iter()
        .find_map(|k| body.get(*k).and_then(Value::as_str))
        .unwrap_or_default();
    Err(Error::Api {
        code,
        message: message.to_owned(),
    })
}

/// 百分号转义会破坏 `Cookie` 头值的少数字符。
fn cookie_escape(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    for c in v.chars() {
        match c {
            ';' | ',' | ' ' | '"' | '\\' | '%' => out.push_str(&format!("%{:02X}", c as u32)),
            c if c.is_ascii_control() || !c.is_ascii() => {
                let mut buf = [0u8; 4];
                for b in c.encode_utf8(&mut buf).bytes() {
                    out.push_str(&format!("%{b:02X}"));
                }
            }
            c => out.push(c),
        }
    }
    out
}

fn ids_json(ids: &[u64]) -> String {
    json!(ids).to_string()
}

// ---------------------------------------------------------------------------
// 登录（QR / 手机 / 账号 / 访客）
// ---------------------------------------------------------------------------

/// QR 登录轮询状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QrState {
    /// 801 —— 尚无人扫码。
    Waiting,
    /// 802 —— 已扫码；等待用户在手机上确认。
    Scanned {
        nickname: String,
        avatar_url: Option<String>,
    },
    /// 803 —— 已确认；会话现在持有登录 cookie。
    Confirmed,
    /// 800 —— 码已超时；请请求新码。
    Expired,
    Other { code: i64, message: String },
}

pub enum LoginSecret<'a> {
    Password(&'a str),
    Captcha(&'a str),
}

impl NeteaseClient {
    // -- QR 码登录 ----------------------------------------------------------------

    /// 向服务端请求新的 QR 登录 key。
    pub fn qr_login_key(&self) -> Result<String> {
        let body = self.eapi("/login/qrcode/unikey", json!({ "type": 1 }))?;
        body.get("unikey")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| Error::Decode("server did not return a QR key".into()))
    }

    /// 编入 QR 图像的文本；手机 App 理解此深链。
    pub fn qr_login_url(key: &str) -> String {
        format!("https://music.163.com/login?codekey={key}")
    }

    /// 轮询 QR 登录状态。[`QrState::Confirmed`] 时会话已存登录 cookie。
    pub fn qr_login_check(&self, key: &str) -> Result<QrState> {
        let body =
            self.eapi_raw("/login/qrcode/client/login", json!({ "key": key, "type": 1 }))?;
        let code = body.get("code").and_then(Value::as_i64).unwrap_or(-1);
        Ok(match code {
            800 => QrState::Expired,
            801 => QrState::Waiting,
            802 => QrState::Scanned {
                nickname: str_of(&body, "nickname"),
                avatar_url: body
                    .get("avatarUrl")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            },
            803 => {
                // cookie 通常经 Set-Cookie 到达；body 以 `cookie` 字段兜底重复一份。
                if let Some(cookie) = body.get("cookie").and_then(Value::as_str) {
                    self.update_session(|s| {
                        s.import_cookie_text(cookie);
                    });
                }
                QrState::Confirmed
            }
            other => QrState::Other {
                code: other,
                message: str_of(&body, "message"),
            },
        })
    }

    // -- 手机登录 ---------------------------------------------------------------

    /// 请求短信验证码。
    pub fn send_sms_captcha(&self, phone: &str, country_code: &str) -> Result<()> {
        self.eapi(
            "/sms/captcha/sent",
            json!({ "cellphone": phone, "ctcode": country_code }),
        )?;
        Ok(())
    }

    pub fn login_cellphone(
        &self,
        phone: &str,
        country_code: &str,
        secret: LoginSecret<'_>,
    ) -> Result<Account> {
        let mut params = json!({
            "phone": phone,
            "countrycode": country_code,
            "rememberLogin": "true",
        });
        match secret {
            LoginSecret::Password(pw) => params["password"] = Value::String(md5_hex(pw)),
            LoginSecret::Captcha(code) => params["captcha"] = Value::String(code.to_owned()),
        }
        let body = self.eapi_raw("/w/login/cellphone", params)?;
        let code = body.get("code").and_then(Value::as_i64).unwrap_or(-1);
        if code != 200 {
            return Err(match code {
                8821 => Error::Api {
                    code,
                    message: "behavioral captcha required; use QR-code login instead".into(),
                },
                502 => Error::Api {
                    code,
                    message: "wrong account or password".into(),
                },
                _ => {
                    let msg = body
                        .get("message")
                        .or_else(|| body.get("msg"))
                        .and_then(Value::as_str)
                        .unwrap_or("login failed");
                    Error::Api {
                        code,
                        message: msg.to_owned(),
                    }
                }
            });
        }
        self.refresh_account()
    }

    // -- 账号 -------------------------------------------------------------------

    /// 询问服务端我们是谁。cookie 无效时报 [`Error::NeedLogin`]。
    pub fn refresh_account(&self) -> Result<Account> {
        let body = self.eapi("/w/nuser/account/get", json!({}))?;
        let account =
            parse_account(&body).ok_or_else(|| Error::Decode("account missing profile".into()))?;
        self.update_session(|s| s.account = Some(account.clone()));
        Ok(account)
    }

    pub fn logout(&self) -> Result<()> {
        // 尽力而为：即使服务端调用失败，本地会话也丢弃。
        let remote = self.eapi_raw("/logout", json!({}));
        self.sign_out_local();
        remote.and_then(|b| check_code(&b))
    }

    /// 注册匿名访客身份（MUSIC_A），像桌面客户端首次启动且会话既无登录
    /// 也无访客令牌时那样。返回是否取到令牌。
    pub fn ensure_guest_token(&self) -> Result<bool> {
        let (missing, device_id) = self.update_session(|s| {
            let has_guest = s.cookies.get("MUSIC_A").is_some_and(|v| !v.is_empty());
            (s.music_u().is_none() && !has_guest, s.device.device_id.clone())
        });
        if !missing {
            return Ok(false);
        }
        let body = self.eapi_send(
            "/register/anonimous",
            json!({ "username": anonymous_username(&device_id) }),
        )?;
        check_code(&body)?;
        Ok(true)
    }
}

fn parse_account(body: &Value) -> Option<Account> {
    let profile = body.get("profile").filter(|p| !p.is_null())?;
    let account = body.get("account");
    Some(Account {
        user_id: profile.get("userId").and_then(Value::as_u64)?,
        nickname: str_of(profile, "nickname"),
        avatar_url: profile
            .get("avatarUrl")
            .and_then(Value::as_str)
            .map(str::to_owned),
        vip_type: account
            .and_then(|a| a.get("vipType"))
            .or_else(|| profile.get("vipType"))
            .and_then(Value::as_i64)
            .unwrap_or(0),
    })
}

// ---------------------------------------------------------------------------
// 目录（歌单 / 专辑 / 单曲 / 搜索输入解析）
// ---------------------------------------------------------------------------

/// 单次 `song/detail` 请求的曲目 id 数；服务端接受大批量，此值留足余量。
const DETAIL_BATCH: usize = 300;

impl NeteaseClient {
    /// `user_id` 创建或收藏的歌单（登录用户自己的私密歌单也包含）。
    pub fn user_playlists(&self, user_id: u64) -> Result<Vec<PlaylistSummary>> {
        let mut all = Vec::new();
        let mut offset = 0usize;
        loop {
            let body = self.eapi(
                "/user/playlist",
                json!({ "uid": user_id, "limit": 100, "offset": offset, "includeVideo": true }),
            )?;
            let page: Vec<PlaylistSummary> = body
                .get("playlist")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(PlaylistSummary::from_json).collect())
                .unwrap_or_default();
            let n = page.len();
            all.extend(page);
            let more = body.get("more").and_then(Value::as_bool).unwrap_or(false);
            if !more || n == 0 {
                return Ok(all);
            }
            offset += n;
        }
    }

    /// 歌单完整内容（公开，或会话所属的私密歌单）。
    pub fn playlist(&self, id: u64) -> Result<Collection> {
        let body = self.eapi("/v6/playlist/detail", json!({ "id": id, "n": 100000, "s": 8 }))?;
        let pl = body
            .get("playlist")
            .filter(|p| !p.is_null())
            .ok_or_else(|| Error::Api {
                code: 404,
                message: "playlist does not exist or is not accessible".into(),
            })?;
        let summary = PlaylistSummary::from_json(pl)
            .ok_or_else(|| Error::Decode("malformed playlist".into()))?;

        let ids: Vec<u64> = pl
            .get("trackIds")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|t| t.get("id").and_then(Value::as_u64))
                    .collect()
            })
            .unwrap_or_default();
        let tracks = self.tracks(&ids)?;
        Ok(Collection {
            kind: CollectionKind::Playlist,
            id,
            name: summary.name,
            cover_url: summary.cover_url,
            creator: summary.creator_name,
            tracks,
        })
    }

    pub fn album(&self, id: u64) -> Result<Collection> {
        let body = self.eapi(&format!("/v1/album/{id}"), json!({}))?;
        let album = body
            .get("album")
            .filter(|a| !a.is_null())
            .ok_or_else(|| Error::Api {
                code: 404,
                message: "album does not exist".into(),
            })?;
        let privileges: std::collections::HashMap<u64, &Value> = body
            .get("songs")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|s| Some((s.get("id")?.as_u64()?, s.get("privilege")?)))
            .collect();
        let tracks: Vec<Track> = body
            .get("songs")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|s| {
                        let id = s.get("id")?.as_u64()?;
                        Track::from_json(s, privileges.get(&id).copied())
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(Collection {
            kind: CollectionKind::Album,
            id,
            name: str_of(album, "name"),
            cover_url: album
                .get("picUrl")
                .and_then(Value::as_str)
                .map(str::to_owned),
            creator: album
                .get("artist")
                .map(|a| str_of(a, "name"))
                .filter(|s| !s.is_empty())
                .unwrap_or_default(),
            tracks,
        })
    }

    pub fn song(&self, id: u64) -> Result<Collection> {
        let tracks = self.tracks(&[id])?;
        let track = tracks
            .into_iter()
            .next()
            .ok_or_else(|| Error::Api {
                code: 404,
                message: "track does not exist".into(),
            })?;
        Ok(Collection {
            kind: CollectionKind::Song,
            id,
            name: track.name.clone(),
            cover_url: track.album.pic_url.clone(),
            creator: track.artist_names("/"),
            tracks: vec![track],
        })
    }

    /// 搜索曲目（eapi `/cloudsearch/pc`，type=1 单曲；参数为字符串，仿 pyncm）。
    pub fn search_songs(&self, keyword: &str, limit: u32) -> Result<Vec<Track>> {
        let body = self.eapi(
            "/cloudsearch/pc",
            json!({
                "s": keyword,
                "type": "1",
                "limit": limit.to_string(),
                "offset": "0",
            }),
        )?;
        let songs = body
            .get("result")
            .and_then(|r| r.get("songs"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok(songs
            .iter()
            .filter_map(|s| Track::from_json(s, None))
            .collect())
    }

    /// 搜索专辑（eapi `/cloudsearch/pc`，type=10）。
    pub fn search_albums(&self, keyword: &str, limit: u32) -> Result<Vec<AlbumSummary>> {
        let body = self.eapi(
            "/cloudsearch/pc",
            json!({
                "s": keyword,
                "type": "10",
                "limit": limit.to_string(),
                "offset": "0",
            }),
        )?;
        let albums = body
            .get("result")
            .and_then(|r| r.get("albums"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok(albums
            .iter()
            .filter_map(AlbumSummary::from_json)
            .collect())
    }

    /// 搜索歌手（eapi `/cloudsearch/pc`，type=100）。
    pub fn search_artists(&self, keyword: &str, limit: u32) -> Result<Vec<ArtistSummary>> {
        let body = self.eapi(
            "/cloudsearch/pc",
            json!({
                "s": keyword,
                "type": "100",
                "limit": limit.to_string(),
                "offset": "0",
            }),
        )?;
        let artists = body
            .get("result")
            .and_then(|r| r.get("artists"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok(artists
            .iter()
            .filter_map(ArtistSummary::from_json)
            .collect())
    }

    /// 歌手专辑列表（eapi `/artist/albums/{id}`，分页拉全）。
    pub fn artist_albums(&self, id: u64, limit: u32) -> Result<Vec<AlbumSummary>> {
        let mut all = Vec::new();
        let mut offset = 0u32;
        let page_size = limit.max(1);
        loop {
            let body = self.eapi(
                &format!("/artist/albums/{id}"),
                json!({
                    "limit": page_size.to_string(),
                    "offset": offset.to_string(),
                    "total": true,
                }),
            )?;
            let page: Vec<AlbumSummary> = body
                .get("hotAlbums")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(AlbumSummary::from_json).collect())
                .unwrap_or_default();
            let n = page.len();
            all.extend(page);
            let more = body.get("more").and_then(Value::as_bool).unwrap_or(false);
            if !more || n == 0 || all.len() >= 500 {
                return Ok(all);
            }
            offset += n as u32;
        }
    }

    /// `ids` 的曲目元数据，按给定顺序。服务端已不认识的 id 被丢弃。
    pub fn tracks(&self, ids: &[u64]) -> Result<Vec<Track>> {
        let mut by_id: std::collections::HashMap<u64, Track> =
            std::collections::HashMap::with_capacity(ids.len());
        for batch in ids.chunks(DETAIL_BATCH) {
            let c = Value::Array(batch.iter().map(|id| json!({ "id": id })).collect()).to_string();
            let body = self.eapi("/v3/song/detail", json!({ "c": c }))?;
            let privileges: std::collections::HashMap<u64, &Value> = body
                .get("privileges")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|p| Some((p.get("id")?.as_u64()?, p)))
                .collect();
            for song in body.get("songs").and_then(Value::as_array).into_iter().flatten() {
                let Some(id) = song.get("id").and_then(Value::as_u64) else {
                    continue;
                };
                if let Some(track) = Track::from_json(song, privileges.get(&id).copied()) {
                    by_id.insert(id, track);
                }
            }
        }
        Ok(ids.iter().filter_map(|id| by_id.remove(id)).collect())
    }

    /// 把用户提供的任意文本（链接、分享文案、裸 id）解析为曲目合集。
    /// `bare_id_kind` 决定裸数字的含义。
    ///
    /// 短链（`163cn.tv`）暂不支持：reprised 的 `HttpAll` 不暴露重定向后的最终 URL。
    pub fn resolve_input(&self, text: &str, bare_id_kind: ResourceKind) -> Result<Collection> {
        let resource = match parse_input(text) {
            ParsedInput::Resource(r) => r,
            ParsedInput::BareId(id) => crate::sources::netease::link::Resource {
                kind: bare_id_kind,
                id,
            },
            ParsedInput::ShortLink(url) => {
                return Err(Error::Decode(format!(
                    "short links not supported: {url} (use the full URL or a bare id)"
                )));
            }
            ParsedInput::Unrecognized => {
                return Err(Error::Decode("unrecognized link or ID".into()));
            }
        };
        match resource.kind {
            ResourceKind::Playlist => self.playlist(resource.id),
            ResourceKind::Album => self.album(resource.id),
            ResourceKind::Song => self.song(resource.id),
        }
    }
}

// ---------------------------------------------------------------------------
// 音频（直链 / 歌词）
// ---------------------------------------------------------------------------

impl NeteaseClient {
    /// `ids` 在 `level` 下的播放直链。服务端按账号可用最高档供给至 `level`；
    /// 信任结果前检查 [`SongUrl::level`] / [`SongUrl::is_trial`]。
    pub fn song_urls(&self, ids: &[u64], level: Level) -> Result<Vec<SongUrl>> {
        let mut params = json!({
            "ids": ids_json(ids),
            "level": level.as_str(),
            "encodeType": "flac",
        });
        if level == Level::Sky {
            params["immerseType"] = Value::String("c51".into());
        }
        let body = self.eapi("/song/enhance/player/url/v1", params)?;
        Ok(body
            .get("data")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(SongUrl::from_json).collect())
            .unwrap_or_default())
    }

    /// 官方客户端「下载」按钮用的 URL；流式端点只给试听时它有时能成功。
    pub fn download_url(&self, id: u64, level: Level) -> Result<Option<SongUrl>> {
        let mut params = json!({ "id": id, "level": level.as_str(), "encodeType": "flac" });
        if level == Level::Sky {
            params["immerseType"] = Value::String("c51".into());
        }
        let body = self.eapi("/song/enhance/download/url/v1", params)?;
        Ok(body.get("data").and_then(|d| {
            let mut d = d.clone();
            if d.get("id").is_none() {
                d["id"] = json!(id);
            }
            SongUrl::from_json(&d)
        }))
    }

    pub fn lyrics(&self, id: u64) -> Result<Lyrics> {
        let body = self.eapi(
            "/song/lyric/v1",
            json!({ "id": id, "cp": false, "tv": -1, "lv": -1, "rv": -1, "kv": -1, "yv": -1, "ytv": -1, "yrv": -1 }),
        )?;
        Ok(Lyrics::from_json(&body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_escape_rules() {
        assert_eq!(cookie_escape("plain"), "plain");
        assert_eq!(cookie_escape("a b;c,d\"e\\f%g"), "a%20b%3Bc%2Cd%22e%5Cf%25g");
        // 非 ASCII → UTF-8 字节百分号编码。
        assert_eq!(cookie_escape("é"), "%C3%A9");
    }

    #[test]
    fn check_code_semantics() {
        assert!(check_code(&json!({"code": 200})).is_ok());
        assert!(check_code(&json!({})).is_ok()); // 缺省 200
        assert!(matches!(check_code(&json!({"code": 301})), Err(Error::NeedLogin)));
        let err = check_code(&json!({"code": 510, "message": "VIP 仅可试听"})).unwrap_err();
        match err {
            Error::Api { code, message } => {
                assert_eq!(code, 510);
                assert_eq!(message, "VIP 仅可试听");
            }
            _ => panic!("expected Api error"),
        }
    }

    #[test]
    fn error_classification() {
        assert!(Error::Http("x".into()).is_transient());
        assert!(Error::Api { code: 503, message: String::new() }.is_transient());
        assert!(Error::Api { code: -460, message: String::new() }.is_throttled());
        assert!(Error::Api { code: 8821, message: String::new() }.is_throttled());
        assert!(!Error::Api { code: 510, message: String::new() }.is_throttled());
        assert!(!Error::Decode("x".into()).is_transient());
    }

    #[test]
    fn decode_body_plain_and_encrypted() {
        // 明文 JSON。
        assert_eq!(decode_body(b"{\"code\":200}").unwrap()["code"], 200);
        // eapi 密文（eapi key 加密的 JSON）→ 解密后 JSON。
        let cipher = reprise_crypto::aescrypto::aes128_ecb_encrypt_pkcs7(
            b"e82ckenh8dichen8",
            br#"{"code":200}"#,
        )
        .unwrap();
        assert_eq!(decode_body(&cipher).unwrap()["code"], 200);
        // 垃圾 → Decode。
        assert!(decode_body(b"not json at all").is_err());
    }

    #[test]
    fn ids_json_format() {
        assert_eq!(ids_json(&[347230]), "[347230]");
        assert_eq!(ids_json(&[1, 2, 3]), "[1,2,3]");
    }
}