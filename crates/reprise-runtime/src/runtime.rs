//! Runtime facade — the stateful entry point binding a state directory, HTTP
//! client, clock, user agent and optional store-state directory.
//!
//! Ported from hiro's `runtime.py` `Runtime` (AGPL-3.0-only). This module
//! carries the construction (`create`), device/session/profile accessors and
//! the store-client factory wiring. The core download flow
//! (`_prepare_run_context` / `_execute_single_track` / `run`) builds on top of
//! this foundation and lands in follow-up increments.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use reprise_auth::auth_types::SessionProfile;
use reprise_auth::identity::{
    android_id_from_username, identity_from_username,
};
use reprise_auth::live::token::{fetch_fps_certificate, FPS_CERT_URL};
use reprise_auth::profile::{provision_store, DeviceProfile};
use reprise_auth::provisioning_messages::BodyEntropy;
use reprise_auth::store::{StoreClient, StoreSession, StoreSigner, DEFAULT_AGENT};
use reprise_crypto::classic_seed::{validate_account_material, ClassicSeedContext};
use reprise_net::error::{Error, Result};
use reprise_net::http::{HttpAll, HttpGet, UreqClient};
use reprise_net::log::get_logger;
use reprise_net::net::Clock;

use crate::port;
use crate::run_context::{lock_mutex, RunContext};
use crate::session::{expanduser, format_subscription_error, precheck_subscription, PrecheckOptions};
use crate::single_track::TrackError;

/// hiro `net.DEFAULT_RETRIES`.
pub const DEFAULT_RETRIES: u32 = 8;

/// Default storefront hiro's port backend provisions with when no account
/// storefront is available (`backends/port.py` `storefront='143441-1,29'`).
const PROVISION_DEFAULT_STOREFRONT: &str = "143441-1,29";

/// Optional overrides for [`Runtime::create_with`].
pub struct CreateOptions<'a> {
    /// Inject a shared HTTP client (tests use a mock); defaults to [`UreqClient`].
    pub http: Option<Arc<dyn HttpAll>>,
    pub clock: Option<Arc<Clock>>,
    pub user_agent: Option<&'a str>,
    /// A second state directory used by the store leg only.
    pub store_state: Option<&'a str>,
    /// Auth backend name; only `port` is implemented so far.
    pub backend: &'a str,
}

impl Default for CreateOptions<'_> {
    fn default() -> Self {
        Self {
            http: None,
            clock: None,
            user_agent: None,
            store_state: None,
            backend: "port",
        }
    }
}

/// Stateful facade for provisioning devices, signing in, and downloading media.
pub struct Runtime {
    pub state_dir: PathBuf,
    pub http: Arc<dyn HttpAll>,
    pub clock: Arc<Clock>,
    pub user_agent: String,
    pub store_state_dir: Option<PathBuf>,
    pub backend_name: String,
    /// Instance-scoped Classic seed context (account material + fallback seed),
    /// built once at construction so multiple runtimes stay isolated.
    pub classic_seed_ctx: Mutex<ClassicSeedContext>,
}

impl Runtime {
    /// Construct a [`Runtime`] bound to `state_dir` with default HTTP/clock.
    pub fn create(state_dir: &str) -> Result<Self> {
        Self::create_with(state_dir, &CreateOptions::default())
    }

    /// Construct a [`Runtime`] with optional overrides (hiro `Runtime.create`).
    pub fn create_with(state_dir: &str, options: &CreateOptions<'_>) -> Result<Self> {
        let log = get_logger("runtime");
        let path = expanduser(state_dir);
        fs::create_dir_all(&path)
            .map_err(|e| Error::new(format!("create state dir {}: {e}", path.display())))?;
        let clock = options.clock.clone().unwrap_or_else(|| Arc::new(Clock::new(0.0)));
        let http = options
            .http
            .clone()
            .unwrap_or_else(|| Arc::new(UreqClient::new()));
        let store_state_dir = options.store_state.map(expanduser);

        // Instance-scoped Classic seed context: material dirs are the store
        // state dir (if any) plus the state dir, first-hit wins.
        let mut material_dirs: Vec<PathBuf> = Vec::new();
        if let Some(store_path) = &store_state_dir {
            material_dirs.push(store_path.clone());
        }
        if !material_dirs.iter().any(|d| *d == path) {
            material_dirs.push(path.clone());
        }

        let fallback_seed = read_fallback_seed(&log, &material_dirs);
        let account_material = read_account_material(&log, &material_dirs);

        // Bind account material then the fallback seed. Both bindings are
        // infallible after the pre-checks below (the consuming builders only
        // fail on invalid input), so the `unwrap_or_else` reset branch is
        // unreachable in practice; it keeps the assignment total for the borrow
        // checker without losing state on any reachable path.
        let mut classic_seed_ctx = ClassicSeedContext::new();
        if let Some((sids, android_id, mid60)) = account_material {
            if validate_account_material(&sids, &android_id, &mid60).is_ok() {
                classic_seed_ctx = classic_seed_ctx
                    .with_account_material(&sids, &android_id, &mid60)
                    .unwrap_or_else(|_| ClassicSeedContext::new());
            } else {
                log.warning("classic: ignoring account seed inputs: validation failed");
            }
        }
        if let Some(seed) = fallback_seed {
            if seed.len() == MEDIA_SEED_SIZE || seed.len() == MEDIA_D80_SLOT {
                classic_seed_ctx = classic_seed_ctx
                    .with_fallback_seed(&seed)
                    .unwrap_or_else(|error| {
                        log.warning(&format!(
                            "classic: ignoring invalid media_d80 seed: {error}"
                        ));
                        ClassicSeedContext::new()
                    });
            } else {
                log.warning("classic: ignoring invalid media_d80 seed");
            }
        }

        Ok(Self {
            state_dir: path,
            http,
            clock,
            user_agent: options
                .user_agent
                .filter(|ua| !ua.is_empty())
                .unwrap_or(DEFAULT_AGENT)
                .to_owned(),
            store_state_dir,
            backend_name: options.backend.to_owned(),
            classic_seed_ctx: Mutex::new(classic_seed_ctx),
        })
    }

    // ---- persistence ----

    /// Resolve `state_dir / name`.
    pub fn path(&self, name: &str) -> PathBuf {
        self.state_dir.join(name)
    }

    /// Serialize `data` as indented JSON into `state_dir / name`.
    pub fn save_json(&self, name: &str, data: &Value) -> Result<PathBuf> {
        let target = self.path(name);
        let text = serde_json::to_string_pretty(data)
            .map_err(|e| Error::new(format!("serialize {}: {e}", target.display())))?;
        crate::session::atomic_write_text(&target, &text)?;
        Ok(target)
    }

    /// Load `device.json` as a [`DeviceProfile`], or `None` when not provisioned.
    pub fn device(&self) -> Result<Option<DeviceProfile>> {
        let target = self.path("device.json");
        if !target.exists() {
            return Ok(None);
        }
        Ok(Some(port::load_profile(&target.to_string_lossy())?))
    }

    /// Provision a new store device identity in `state_dir` and return the
    /// persisted [`DeviceProfile`] (hiro `Runtime.provision_device` +
    /// `backends/port.py` `PortBackend.provision`).
    ///
    /// Writes `identity.json` (username/android_id/guid/device_id) and
    /// `device.json`. When an existing `identity.json` or `device.json` carries
    /// a wrapper GUID for the same derived `android_id`, its F2 segment is
    /// preserved. The effective storefront is the explicit non-empty value,
    /// else the persisted account session storefront, else `143441-1,29`.
    pub fn provision_device(
        &self,
        username: &str,
        start_url: Option<&str>,
        storefront: Option<&str>,
    ) -> Result<DeviceProfile> {
        self.provision_device_with_material(username, start_url, storefront, None, None)
    }

    fn provision_device_with_material(
        &self,
        username: &str,
        start_url: Option<&str>,
        storefront: Option<&str>,
        hardware: Option<[u8; 20]>,
        entropy: Option<BodyEntropy>,
    ) -> Result<DeviceProfile> {
        let log = get_logger("runtime");
        log.info(&format!(
            "device: provisioning new profile (state={}, backend={})",
            self.state_dir.display(),
            self.backend_name
        ));
        fs::create_dir_all(&self.state_dir)
            .map_err(|e| Error::new(format!("create {}: {e}", self.state_dir.display())))?;

        let stored = read_json_object_optional(&self.path("identity.json"))?;
        let stored_device = read_json_object_optional(&self.path("device.json"))?;
        let stored_username = stored
            .as_ref()
            .and_then(|data| data.get("username"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let effective_username = if username.is_empty() {
            stored_username
        } else {
            username
        };
        if effective_username.is_empty() {
            return Err(Error::new(
                "provision needs a username when identity.json is absent",
            ));
        }

        // Preserve a legacy wrapper GUID's F2 for the same derived android_id.
        let expected_android_id = android_id_from_username(effective_username)?;
        let mut f2: Option<String> = None;
        for candidate in [stored.as_ref(), stored_device.as_ref()].into_iter().flatten() {
            let candidate_android_id = candidate
                .get("android_id")
                .and_then(Value::as_str)
                .unwrap_or("");
            if candidate_android_id != expected_android_id {
                continue;
            }
            if let Some(segment) = candidate
                .get("guid")
                .and_then(Value::as_str)
                .and_then(wrapper_guid_f2)
            {
                f2 = Some(segment.to_owned());
                break;
            }
        }
        let identity = identity_from_username(effective_username, f2.as_deref())?;

        let storefront = match storefront.filter(|value| !value.is_empty()) {
            Some(value) => value.to_owned(),
            None => self
                .account_storefront_hint()
                .unwrap_or_else(|| PROVISION_DEFAULT_STOREFRONT.to_owned()),
        };
        let profile = provision_store(
            &self.http,
            &identity,
            self.clock.now(),
            hardware,
            entropy,
            &storefront,
            start_url,
            None,
        )?;

        let saved_username = if username.is_empty() {
            stored_username
        } else {
            username
        };
        self.save_json(
            "identity.json",
            &json!({
                "username": saved_username,
                "android_id": identity.android_id,
                "guid": identity.guid,
                "device_id": identity.device_id,
            }),
        )?;
        self.save_json("device.json", &profile.to_dict())?;
        self.device()?
            .ok_or_else(|| Error::new("provisioning produced no device.json"))
    }

    /// Persisted account session storefront hint (hiro `_account_storefront_hint`),
    /// ignoring a missing or unreadable session.
    fn account_storefront_hint(&self) -> Option<String> {
        let session = self.store_session().ok()?;
        if session.storefront.is_empty() {
            None
        } else {
            Some(session.storefront)
        }
    }

    /// Load the optional store-leg [`DeviceProfile`] from `store_state` or
    /// `store_state_dir`. Errors when the store dir exists but lacks
    /// `device.json` (hiro raises `ConfigError` in that case).
    pub fn store_profile(&self, store_state: Option<&str>) -> Result<Option<DeviceProfile>> {
        let store_dir = match store_state {
            Some(value) => Some(expanduser(value)),
            None => self.store_state_dir.clone(),
        };
        let Some(store_dir) = store_dir else {
            return Ok(None);
        };
        let target = store_dir.join("device.json");
        if !target.exists() {
            return Err(Error::new(format!(
                "Store state directory is missing device.json: {}. Next: provision a store profile with `reprise device new` or pass --store-state <dir>.",
                target.display()
            )));
        }
        Ok(Some(port::require_store_profile(&target.to_string_lossy())?))
    }

    /// Load the persisted store session from `state_dir / store.json`.
    pub fn store_session(&self) -> Result<StoreSession> {
        port::load_store_session(&self.path("store.json").to_string_lossy())
    }

    /// Build a [`SessionProfile`] from the persisted session (hiro
    /// `_session_profile`): errors when neither a guid nor a machine id is set.
    pub fn session_profile(&self) -> Result<SessionProfile> {
        let session = self.store_session()?;
        if session.guid.is_empty() && session.machine_id.is_empty() {
            return Err(Error::new(
                "Store session is missing. Next: run `reprise login` to sign in first.",
            ));
        }
        Ok(SessionProfile {
            guid: session.guid,
            machine_id: session.machine_id,
            storefront: session.storefront,
            user_agent: if session.user_agent.is_empty() {
                self.user_agent.clone()
            } else {
                session.user_agent
            },
        })
    }

    // ---- store client ----

    /// Build a [`StoreClient`] for `profile` (hiro `store_client`).
    pub fn store_client(
        &self,
        profile: &DeviceProfile,
        sap: Option<Box<dyn StoreSigner>>,
    ) -> Result<StoreClient<Arc<dyn HttpAll>>> {
        port::make_store_client(
            Arc::clone(&self.http),
            profile,
            sap,
            Some(Arc::clone(&self.clock)),
            &self.user_agent,
        )
    }

    // ---- FPS certificate ----

    /// Ensure the run context carries an FPS certificate, resolving it from
    /// `cert_path`, the on-disk cache, or the network (hiro
    /// `_ensure_run_certificate`). Populates `ctx.certificate` / `ctx.cert_info`
    /// on first use; later calls are no-ops.
    pub fn ensure_run_certificate(&self, ctx: &RunContext) -> Result<()> {
        // Double-checked under `token_gate` so concurrent workers resolve the
        // certificate only once (the per-track call stays idempotent).
        if lock_mutex(&ctx.session_core).certificate.is_none() {
            let _gate = lock_mutex(&ctx.token_gate);
            if lock_mutex(&ctx.session_core).certificate.is_none() {
                let (certificate, cert_info) = resolve_fps_certificate(
                    &self.state_dir,
                    &self.user_agent,
                    &self.clock,
                    ctx.cert_path.as_deref(),
                    &ctx.traced_http,
                )?;
                if let Some(source) = cert_info.get("source").and_then(Value::as_str) {
                    get_logger("runtime").info(&format!("fps: certificate source={source}"));
                }
                let mut core = lock_mutex(&ctx.session_core);
                core.certificate = Some(certificate);
                core.cert_info = Some(cert_info);
            }
        }
        Ok(())
    }

    /// 运行订阅预检（hiro `runtime.py` `_run_subscription_precheck`）。
    ///
    /// 缓存的 `ctx.precheck` 直接返回；`skip_precheck` 时写入
    /// `state=skipped` 摘要；否则跑 `precheck_subscription`：会话过期 →
    /// `handle_session_expired` 重试；`authorization_refused`/`service_error`
    /// → 逐曲继续（不缓存、不 relogin）；其余失败 → `format_subscription_error`
    /// 消息报错（hiro 抛 ConfigError，reprise 的 Error 只有字符串，结构化
    /// 字段见消息文本）；成功 → 摘要缓存进 `ctx.precheck`。
    pub fn run_subscription_precheck(
        &self,
        ctx: &mut RunContext,
    ) -> std::result::Result<Value, TrackError> {
        let log = get_logger("runtime");
        if let Some(cached) = ctx.precheck.clone() {
            return Ok(cached);
        }
        if ctx.skip_precheck {
            let summary = json!({
                "skipped": true,
                "ok": true,
                "state": "skipped",
                "source": "none",
                "requests": 0,
            });
            ctx.precheck = Some(summary.clone());
            log.info("precheck: skipped (--skip-precheck)");
            return Ok(summary);
        }
        loop {
            let options = PrecheckOptions {
                now: Some(self.clock.now()),
                allow_online: true,
                max_requests: 2,
            };
            let result = {
                let client = &ctx.client;
                let mut core = lock_mutex(&ctx.session_core);
                // Precheck runs during serial setup before workers clone the
                // session, so it normally has exclusive access; fall back to a
                // throwaway clone if it is somehow already shared.
                match Arc::get_mut(&mut core.session) {
                    Some(session) => precheck_subscription(client, session, &options),
                    None => {
                        let mut owned = core.session.as_ref().clone();
                        precheck_subscription(client, &mut owned, &options)
                    }
                }
            };
            if result
                .get("session_expired")
                .and_then(Value::as_bool)
                == Some(true)
            {
                let failure_info = result
                    .get("failure_info")
                    .filter(|value| !value.is_null())
                    .cloned()
                    .unwrap_or_else(|| {
                        json!({
                            "expired": true,
                            "reason": result
                                .get("reason")
                                .and_then(Value::as_str)
                                .filter(|text| !text.is_empty())
                                .unwrap_or("session expired"),
                        })
                    });
                if self.handle_session_expired(ctx, &failure_info, None, None)? {
                    continue;
                }
            }
            let ok = result.get("ok").and_then(Value::as_bool).unwrap_or(true);
            if !ok {
                let state = result
                    .get("state")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                if state == "authorization_refused" || state == "service_error" {
                    // 播放/地区授权是内容相关的：保持批次存活，让每首曲
                    // 子自己报清晰错误；不缓存失败、不触发 relogin。
                    log.warning(&format!(
                        "precheck: {state} (source={}, status={}); continuing per-track",
                        result
                            .get("source")
                            .and_then(Value::as_str)
                            .unwrap_or(""),
                        result
                            .get("raw_status")
                            .and_then(Value::as_str)
                            .unwrap_or(""),
                    ));
                    return Ok(json!({
                        "skipped": false,
                        "ok": false,
                        "state": state,
                        "source": result.get("source").cloned().unwrap_or(Value::Null),
                        "raw_status": result.get("raw_status").cloned().unwrap_or(Value::Null),
                        "expires_at": result.get("expires_at").cloned().unwrap_or(Value::Null),
                        "requests": result.get("requests").and_then(Value::as_u64).unwrap_or(0),
                    }));
                }
                let message = format_subscription_error(&result);
                log.error(&message);
                return Err(TrackError::Net(Error::new(message)));
            }
            let summary = json!({
                "skipped": false,
                "ok": true,
                "state": result.get("state").cloned().unwrap_or(Value::Null),
                "source": result.get("source").cloned().unwrap_or(Value::Null),
                "raw_status": result.get("raw_status").cloned().unwrap_or(Value::Null),
                "expires_at": result.get("expires_at").cloned().unwrap_or(Value::Null),
                "requests": result.get("requests").and_then(Value::as_u64).unwrap_or(0),
            });
            ctx.precheck = Some(summary.clone());
            let state = summary
                .get("state")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            if state == "active" || state == "account_ok" {
                log.info(&format!(
                    "precheck: ok (state={state}, source={})",
                    summary
                        .get("source")
                        .and_then(Value::as_str)
                        .unwrap_or(""),
                ));
            } else {
                log.debug(&format!(
                    "precheck: {state} (source={})",
                    summary
                        .get("source")
                        .and_then(Value::as_str)
                        .unwrap_or(""),
                ));
            }
            return Ok(summary);
        }
    }
}

/// Resolve the FPS certificate: an explicit `cert_path`, the cached
/// `state_dir/fps_cert.der`, or a network fetch (hiro
/// `_resolve_fps_certificate`). The fetch restores the auth clock offset
/// afterwards because static CDN responses may carry a stale `Date` header.
pub fn resolve_fps_certificate<H: HttpGet>(
    state_dir: &Path,
    user_agent: &str,
    clock: &Clock,
    cert_path: Option<&str>,
    http: &H,
) -> Result<(Vec<u8>, Value)> {
        if let Some(path_str) = cert_path {
            let path = expanduser(path_str);
            if !path.is_file() {
                return Err(Error::new(format!(
                    "FPS certificate file not found at {}. Pass a valid DER file via --cert <path>, or omit --cert to auto-fetch and cache it.",
                    path.display()
                )));
            }
            let bytes =
                fs::read(&path).map_err(|e| Error::new(format!("read {}: {e}", path.display())))?;
            return Ok((
                bytes,
                json!({ "source": "explicit", "path": path.to_string_lossy() }),
            ));
        }

        let cache_path = state_dir.join("fps_cert.der");
        if cache_path.is_file() {
            let cached = fs::read(&cache_path)
                .map_err(|e| Error::new(format!("read {}: {e}", cache_path.display())))?;
            if !cached.is_empty() {
                return Ok((
                    cached,
                    json!({ "source": "cache", "path": cache_path.to_string_lossy() }),
                ));
            }
        }

        let mut headers = BTreeMap::new();
        if !user_agent.is_empty() {
            headers.insert("User-Agent".to_owned(), user_agent.to_owned());
        }
        let headers = if headers.is_empty() { None } else { Some(headers) };

        // Preserve the auth clock offset across the fetch (hiro's finally).
        let saved_offset = clock.offset();
        let fetched = fetch_fps_certificate(http, headers.as_ref());
        clock.set_offset(saved_offset);
        let fetched = fetched.map_err(|error| {
            Error::new(format!(
                "failed to auto-fetch FPS certificate from {FPS_CERT_URL}: {error}. Place a valid DER certificate manually at {} or pass --cert <path>.",
                cache_path.display()
            ))
        })?;
        validate_der_certificate(&fetched).map_err(|error| {
            Error::new(format!(
                "auto-fetched FPS certificate from {FPS_CERT_URL} is invalid ({error}). Place a valid DER certificate manually at {} or pass --cert <path>.",
                cache_path.display()
            ))
        })?;
        atomic_write_bytes(&cache_path, &fetched)?;
        Ok((
            fetched,
            json!({ "source": "fetched", "path": cache_path.to_string_lossy() }),
        ))
    }

/// Validate that `data` parses as a sequence of ASN.1 DER structures (hiro
/// `_validate_der_certificate`). Rejects empty payloads, non-SEQUENCE tags,
/// indefinite-length BER, truncated length headers, and length mismatches.
pub fn validate_der_certificate(data: &[u8]) -> Result<()> {
    if data.is_empty() {
        return Err(Error::new("certificate payload is empty"));
    }
    let total = data.len();
    let mut offset = 0usize;
    let mut count = 0usize;
    while offset < total {
        if offset + 2 > total || data[offset] != 0x30 {
            return Err(Error::new(format!(
                "missing ASN.1 DER SEQUENCE tag (0x30) at offset {offset}"
            )));
        }
        let length_byte = data[offset + 1];
        let header_len: usize;
        let content_len: usize;
        if length_byte < 0x80 {
            header_len = 2;
            content_len = length_byte as usize;
        } else if length_byte == 0x80 {
            return Err(Error::new(format!(
                "indefinite-length BER encoding is not valid DER at offset {offset}"
            )));
        } else {
            let num_len_bytes = (length_byte & 0x7F) as usize;
            if num_len_bytes > 4 || offset + 2 + num_len_bytes > total {
                return Err(Error::new(format!(
                    "truncated DER length header at offset {offset}"
                )));
            }
            let mut len = 0u64;
            for &b in &data[offset + 2..offset + 2 + num_len_bytes] {
                len = (len << 8) | b as u64;
            }
            content_len = len as usize;
            header_len = 2 + num_len_bytes;
        }
        if content_len == 0 || offset + header_len + content_len > total {
            return Err(Error::new(format!(
                "DER length mismatch at offset {offset} (needs {} bytes, got {total})",
                offset + header_len + content_len
            )));
        }
        offset += header_len + content_len;
        count += 1;
    }
    if count == 0 {
        return Err(Error::new("certificate payload contained no DER structures"));
    }
    Ok(())
}

/// Write `data` to `target` atomically (temp file + rename), mirroring hiro
/// `_write_bytes_atomic`.
fn atomic_write_bytes(target: &Path, data: &[u8]) -> Result<()> {
    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| Error::new(format!("create {}: {e}", parent.display())))?;
        }
    }
    let file_name = target
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "cert".to_string());
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = target
        .parent()
        .unwrap_or(Path::new("."))
        .join(format!(".{file_name}-{}-{nanos}.tmp", std::process::id()));
    let mut handle =
        fs::File::create(&tmp).map_err(|e| Error::new(format!("create {}: {e}", tmp.display())))?;
    handle
        .write_all(data)
        .map_err(|e| Error::new(format!("write {}: {e}", tmp.display())))?;
    handle
        .flush()
        .map_err(|e| Error::new(format!("flush {}: {e}", tmp.display())))?;
    drop(handle);
    match fs::rename(&tmp, target) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            Err(Error::new(format!("rename {}: {e}", tmp.display())))
        }
    }
}

const MEDIA_SEED_SIZE: usize = 384;
const MEDIA_D80_SLOT: usize = 512;

/// Read and validate a 384-byte Classic media VM seed from `path` (hiro
/// `classic.read_media_d80_file`). File IO lives here rather than in the pure
/// `reprise-crypto` layer.
pub fn read_media_d80_file(path: &Path) -> Result<Vec<u8>> {
    let raw =
        fs::read(path).map_err(|e| Error::new(format!("read {}: {e}", path.display())))?;
    if raw.len() != MEDIA_SEED_SIZE && raw.len() != MEDIA_D80_SLOT {
        return Err(Error::new(format!(
            "media d80 seed must be {MEDIA_SEED_SIZE} bytes, got {}",
            raw.len()
        )));
    }
    Ok(raw[..MEDIA_SEED_SIZE].to_vec())
}

/// Read a 384-byte fallback seed from `HIRO_MEDIA_D80` (hex) or
/// `HIRO_MEDIA_D80_FILE` (hiro `classic.read_media_d80_env`). Returns the seed
/// and its source label, or `(None, None)` when unset.
pub fn read_media_d80_env() -> Result<(Option<Vec<u8>>, Option<String>)> {
    let hexed = std::env::var("HIRO_MEDIA_D80").unwrap_or_default();
    let hexed = hexed.trim();
    if !hexed.is_empty() {
        let raw = decode_hex(hexed).ok_or_else(|| {
            Error::new("HIRO_MEDIA_D80 must be valid hex".to_owned())
        })?;
        if raw.len() != MEDIA_SEED_SIZE && raw.len() != MEDIA_D80_SLOT {
            return Err(Error::new(format!(
                "HIRO_MEDIA_D80 must decode to {MEDIA_SEED_SIZE} bytes, got {}",
                raw.len()
            )));
        }
        return Ok((Some(raw[..MEDIA_SEED_SIZE].to_vec()), Some("env:HIRO_MEDIA_D80".to_owned())));
    }
    let path = std::env::var("HIRO_MEDIA_D80_FILE").unwrap_or_default();
    let path = path.trim();
    if !path.is_empty() {
        let seed = read_media_d80_file(Path::new(path))?;
        return Ok((Some(seed), Some("env:HIRO_MEDIA_D80_FILE".to_owned())));
    }
    Ok((None, None))
}

fn decode_hex(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(text.len() / 2);
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let hi = (bytes[i] as char).to_digit(16)?;
        let lo = (bytes[i + 1] as char).to_digit(16)?;
        out.push((hi * 16 + lo) as u8);
        i += 2;
    }
    Some(out)
}

/// First directory in `material_dirs` containing `name`.
fn first_file(material_dirs: &[PathBuf], name: &str) -> Option<PathBuf> {
    for dir in material_dirs {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// hiro `backends/port.py` `_guid_f2`: only a 111-char, six-segment wrapper GUID
/// carries a usable F2 segment.
fn wrapper_guid_f2(guid: &str) -> Option<&str> {
    if guid.len() == 111 && guid.matches('.').count() == 5 {
        guid.split('.').nth(1)
    } else {
        None
    }
}

/// Read an optional JSON-object state file (hiro `backends/port.py` `_read_json`,
/// rejecting non-object roots so callers can address fields safely).
fn read_json_object_optional(path: &Path) -> Result<Option<Value>> {
    if !path.exists() {
        return Ok(None);
    }
    let text = fs::read_to_string(path)
        .map_err(|e| Error::new(format!("read {}: {e}", path.display())))?;
    let data: Value = serde_json::from_str(&text)
        .map_err(|e| Error::new(format!("invalid JSON in {}: {e}", path.display())))?;
    if !data.is_object() {
        return Err(Error::new(format!(
            "{} must contain a JSON object",
            path.display()
        )));
    }
    Ok(Some(data))
}

#[cfg(test)]
#[path = "runtime_device_new_tests.rs"]
mod device_new_tests;

/// Resolve the fallback Classic seed from `media_d80.bin` then the environment
/// (hiro `Runtime.create`), warning rather than failing on invalid input.
fn read_fallback_seed(log: &reprise_net::log::Logger, material_dirs: &[PathBuf]) -> Option<Vec<u8>> {
    if let Some(seed_path) = first_file(material_dirs, "media_d80.bin") {
        match read_media_d80_file(&seed_path) {
            Ok(seed) => return Some(seed),
            Err(error) => log.warning(&format!(
                "classic: ignoring invalid media_d80.bin: {error}"
            )),
        }
    }
    match read_media_d80_env() {
        Ok((seed, _)) => seed,
        Err(error) => {
            log.warning(&format!(
                "classic: ignoring invalid HIRO_MEDIA_D80 env override: {error}"
            ));
            None
        }
    }
}

/// Resolve `(sids, android_id, mid60)` account material from the first material
/// dir holding both `IC-Info.sids` and `device.json` (hiro `Runtime.create`).
fn read_account_material(
    log: &reprise_net::log::Logger,
    material_dirs: &[PathBuf],
) -> Option<(Vec<u8>, String, Vec<u8>)> {
    for dir in material_dirs {
        let sids_path = dir.join("IC-Info.sids");
        let device_path = dir.join("device.json");
        if !(sids_path.is_file() && device_path.is_file()) {
            continue;
        }
        let result = (|| -> Result<(Vec<u8>, String, Vec<u8>)> {
            let sids = fs::read(&sids_path)
                .map_err(|e| Error::new(format!("read {}: {e}", sids_path.display())))?;
            let profile = port::load_profile(&device_path.to_string_lossy())?;
            let material = validate_account_material(
                &sids,
                &profile.android_id,
                &profile.state.profile_data,
            )?;
            Ok(material)
        })();
        match result {
            Ok(material) => return Some(material),
            Err(error) => log
                .warning(&format!("classic: ignoring account seed inputs: {error}")),
        }
        break;
    }
    None
}