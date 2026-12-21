//! resilience：relogin 就绪检查、直接登录与会话过期处理。
//!
//! 对照 hiro：`session.py` 的 `inspect_relogin_readiness` /
//! `_resolve_optional_store_profile`，`runtime.py` 的 `login` /
//! `_reconcile_device_storefront` / `_handle_session_expired`。
//!
//! 与 hiro 的差异：
//! - 首启自举登录已实现（hiro `_firstboot_login_allowed` + `_attach_login_provisioner`）：
//!   `device.json` 缺失时从 email/identity.json 派生身份、挂 provisioner，服务器回
//!   SP challenge 时现场供应 ADI 并写 `device.json`；`device.json` 存在但非法仍快速失败。
//! - hiro 的 `two_factor` 是任意 callable；`ReloginOptions.two_factor` 目前是
//!   静态码字符串，relogin 路径以固定码闭包传入（动态 TOTP 由 CLI 直连 login）。

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{json, Value};

use reprise_auth::identity::{
    android_user_agent, build_identity, f2_from_android_id, identity_from_username,
    normalize_android_user_agent, DeviceIdentity,
};
use reprise_auth::profile::{provision_store_from_challenge, DeviceProfile};
use reprise_auth::store::{StoreClient, StoreProvisioner, StoreSession, StoreSigner};
use reprise_net::error::{Error, Result};
use reprise_net::HttpResponse;

use crate::port;
use crate::run_context::{lock_mutex, RunContext};
use crate::runtime::Runtime;
use crate::session::{
    build_relogin_command, expanduser, format_session_expired_guidance, resolve_session_target,
    session_path_for, RunSessionOverrides,
};
use crate::traced_http::TracedHttp;

// ---------------------------------------------------------------------------
// inspect_relogin_readiness
// ---------------------------------------------------------------------------

/// Keyword bundle for [`inspect_relogin_readiness`] (hiro 的同名关键字参数)。
pub struct ReadinessOptions<'a> {
    /// 主状态目录（hiro `state`）。
    pub state: &'a str,
    /// 专用 store 状态目录（hiro `store_state`）。
    pub store_state: Option<&'a str>,
    /// 运行会话文件路径（hiro `session_path`）。
    pub session_path: Option<&'a str>,
    /// relogin 邮箱（hiro `email`）。
    pub email: Option<&'a str>,
    /// 密码文件路径（hiro `password_file`）。
    pub password_file: Option<&'a str>,
    /// 是否提供了密码提供器闭包（hiro `has_password_provider`）。
    pub has_password_provider: bool,
}

/// 解析可选的 store profile（hiro `session.py` `_resolve_optional_store_profile`）。
///
/// `store_state` 给定时必须能在其中找到合法 device.json，否则报错；未给定时
/// 依次尝试 `<session 目录>/device.json` 与 `<state>/device.json`（去重），
/// 都不可用则返回 `None`。
pub(crate) fn resolve_optional_store_profile(
    session_path: &Path,
    store_state: Option<&str>,
    state: &str,
) -> Result<Option<DeviceProfile>> {
    if let Some(store_state) = store_state {
        let dev_file = expanduser(store_state).join("device.json");
        if !dev_file.is_file() {
            return Err(Error::new(format!(
                "Store state directory is missing device.json: {}. Next: provision a store profile with `reprise device new` or pass --store-state <dir>.",
                dev_file.display()
            )));
        }
        let profile = port::require_store_profile(&dev_file.to_string_lossy())?;
        return Ok(Some(profile));
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(parent) = session_path.parent() {
        candidates.push(parent.join("device.json"));
    }
    candidates.push(expanduser(state).join("device.json"));
    let mut seen: Vec<PathBuf> = Vec::new();
    for candidate in candidates {
        let resolved = if candidate.exists() {
            candidate.canonicalize().unwrap_or_else(|_| candidate.clone())
        } else {
            candidate.clone()
        };
        if seen.contains(&resolved) || !candidate.is_file() {
            continue;
        }
        seen.push(resolved);
        match port::require_store_profile(&candidate.to_string_lossy()) {
            Ok(profile) => return Ok(Some(profile)),
            Err(_) => continue,
        }
    }
    Ok(None)
}

/// 检查本地状态与调用方输入能否完成自动 relogin（零凭据泄露；hiro
/// `session.py` `inspect_relogin_readiness`）。返回 hiro 同款 dict：
/// `has_store_profile` / `store_profile_error` / `has_email` /
/// `has_password_source` / `password_file_error` / `can_auto_relogin` /
/// `missing` / `command`。
pub fn inspect_relogin_readiness(options: &ReadinessOptions) -> Result<Value> {
    let resolved_session = resolve_session_target(None, options.session_path, options.state)?;
    let (has_store_profile, store_profile_error) =
        match resolve_optional_store_profile(&resolved_session, options.store_state, options.state)
        {
            Ok(Some(_)) => (true, None),
            Ok(None) => (
                false,
                Some("No valid store device profile (device.json) found".to_string()),
            ),
            Err(err) => (false, Some(err.to_string())),
        };

    let has_email = options
        .email
        .map(|value| !value.trim().is_empty())
        .unwrap_or(false);
    let mut password_file_ok = false;
    let mut password_file_error = None;
    if let Some(password_file) = options.password_file {
        let pf = expanduser(password_file);
        if pf.is_file() {
            password_file_ok = true;
        } else {
            password_file_error = Some(format!(
                "Password file does not exist or is unreadable: {}",
                pf.display()
            ));
        }
    }
    let has_password_source = password_file_ok || options.has_password_provider;

    let mut missing: Vec<String> = Vec::new();
    if !has_store_profile {
        missing.push("store_profile".to_string());
    }
    if !has_email {
        missing.push("email".to_string());
    }
    if !has_password_source {
        missing.push("password".to_string());
    }

    let command = build_relogin_command(options.state, options.store_state, options.session_path);
    Ok(json!({
        "has_store_profile": has_store_profile,
        "store_profile_error": store_profile_error,
        "has_email": has_email,
        "has_password_source": has_password_source,
        "password_file_error": password_file_error,
        "can_auto_relogin": has_store_profile && has_email && has_password_source,
        "missing": missing,
        "command": command,
    }))
}

// ---------------------------------------------------------------------------
// login
// ---------------------------------------------------------------------------

/// [`Runtime::login`] 的关键字参数包（hiro `login(email, password, two_factor,
/// *, store_state, session_out)`）。按值传入以便移动 `two_factor` 闭包。
pub struct LoginOptions<'a> {
    pub email: &'a str,
    pub password: &'a str,
    /// 两步验证码提供器（hiro `two_factor` callable）。
    pub two_factor: Option<&'a mut dyn FnMut() -> String>,
    /// 专用 store 状态目录（hiro `store_state`）。
    pub store_state: Option<&'a str>,
    /// 显式运行会话输出路径（hiro `session_out`）。
    pub session_out: Option<&'a Path>,
}

/// [`Runtime::login`] 的返回摘要（hiro 返回 dict 的 `dsid`/`storefront`/
/// `session`；`adsid` 恒为空，保留在 dict 形态里由 CLI 呈现）。
#[derive(Debug, Clone)]
pub struct LoginSummary {
    pub dsid: String,
    pub storefront: String,
    pub session: PathBuf,
}

/// 首启自举供应的默认 storefront（hiro `_storefront_from_response` 回退到
/// `self.storefront`）；优先用登录响应头广播的 storefront。
const BOOTSTRAP_STOREFRONT: &str = "143441-1,29";

/// 从原生登录响应头提取 storefront（hiro `backends/port.py`
/// `_storefront_from_response`）：先找 `X-Set-*-Store-Front`，再找 `X-*-Store-Front`。
fn storefront_from_response(response: &HttpResponse) -> Option<String> {
    for (key, value) in &response.headers {
        let lower = key.to_ascii_lowercase();
        if !value.is_empty() && lower.starts_with("x-set-") && lower.ends_with("store-front") {
            return Some(value.clone());
        }
    }
    for (key, value) in &response.headers {
        let lower = key.to_ascii_lowercase();
        if !value.is_empty() && lower.starts_with("x-") && lower.ends_with("store-front") {
            return Some(value.clone());
        }
    }
    None
}

/// 解析首启设备身份（hiro `backends/port.py` `_login_identity`）：优先
/// `identity.json`（android_id / username），否则从账号 email 派生。
fn resolve_firstboot_identity(store_dir: &Path, email: &str) -> Result<DeviceIdentity> {
    let identity_path = store_dir.join("identity.json");
    if let Ok(text) = fs::read_to_string(&identity_path) {
        if let Ok(data) = serde_json::from_str::<Value>(&text) {
            if let Some(map) = data.as_object() {
                if let Some(android_id) = map.get("android_id").and_then(Value::as_str) {
                    if !android_id.trim().is_empty() {
                        let f2 = map
                            .get("guid")
                            .and_then(Value::as_str)
                            .and_then(|guid| guid.split('.').nth(1))
                            .map(str::to_owned)
                            .unwrap_or_else(|| f2_from_android_id(android_id).unwrap_or_default());
                        if let Ok(identity) = build_identity(android_id, &f2, "identity.json") {
                            return Ok(identity);
                        }
                    }
                }
                if let Some(username) = map.get("username").and_then(Value::as_str) {
                    if !username.trim().is_empty() {
                        if let Ok(identity) = identity_from_username(username, None) {
                            return Ok(identity);
                        }
                    }
                }
            }
        }
    }
    if !email.trim().is_empty() {
        return identity_from_username(email, None).map_err(Error::from);
    }
    Err(Error::new(
        "first-boot login needs an identity.json or an account email",
    ))
}

impl Runtime {
    /// 直接登录商店并持久化运行会话（hiro `runtime.py` `login` +
    /// `backends/port.py` `store_login`）。要求已有合法 store profile；
    /// 全新设备自举登录不在本层（见模块注释）。
    pub fn login(&self, options: LoginOptions<'_>) -> Result<LoginSummary> {
        // hiro 首启守卫：空 store 目录（无 device.json）→ 登录时自举供应；
        // device.json 存在则落入下方既有路径（加载并校验，非法快速失败）。
        let bootstrap_dir = match options.store_state {
            Some(value) => Some(expanduser(value)),
            None => self.store_state_dir.clone(),
        };
        if let Some(store_dir) = bootstrap_dir {
            let device_json = store_dir.join("device.json");
            if !device_json.exists() {
                return self.login_firstboot(options, store_dir, device_json);
            }
        }
        let profile = match self.store_profile(options.store_state)? {
            Some(profile) => profile,
            None => {
                return Err(Error::new(
                    "Missing dedicated store profile: reusing the primary device profile is not \
                     allowed. Next: provision a store profile with `reprise device new` or pass \
                     --store-state <dir>.",
                ))
            }
        };
        let store_out = self.path("store.json");
        // open_sap_via_port 需要 StoreClient<TracedHttp>；登录本身不记账，
        // 但复用同一 HTTP 层与 clock。
        let traced = TracedHttp::new(
            Arc::clone(&self.http),
            Arc::clone(&self.clock),
            false,
        );
        let mut client = port::make_store_client(
            traced,
            &profile,
            None,
            Some(Arc::clone(&self.clock)),
            &self.user_agent,
        )?;
        let sap = port::open_sap_via_port(&self.http, &mut client, "android")?;
        client.set_sap(Box::new(sap) as Box<dyn StoreSigner>);
        let login_guid = if profile.guid.is_empty() {
            profile.store_guid.as_str()
        } else {
            profile.guid.as_str()
        };
        let mut session = client.login(
            options.email,
            options.password,
            options.two_factor,
            Some(login_guid),
            Some("android"),
        )?;

        // 持久化 store.json 与运行会话文件（hiro backend store_login 的写出）。
        let dict = session.to_dict();
        self.save_json("store.json", &dict)?;
        let session_file = match options.session_out {
            Some(path) => expanduser(&path.to_string_lossy()),
            None => session_path_for(&store_out.to_string_lossy()),
        };
        // hiro `store_login` 每次登录都会重写运行会话文件（使后续 `run` 复用最新会话）；
        // 仅在缺少 dsid/passwordToken 时不写。
        let write_session = options.session_out.is_some()
            || (!session.dsid().is_empty() && !session.password_token().is_empty());
        if write_session {
            let overrides = RunSessionOverrides {
                guid: &session.guid,
                machine_id: &session.machine_id,
                user_agent: &session.user_agent,
                storefront: &session.storefront,
            };
            crate::session::write_run_session(&session_file.to_string_lossy(), &dict, &overrides)?;
        }

        // device.json storefront / legacy UA 对齐（hiro `_reconcile_device_storefront`）。
        let store_dir = match options.store_state {
            Some(value) => expanduser(value),
            None => self
                .store_state_dir
                .clone()
                .unwrap_or_else(|| self.state_dir.clone()),
        };
        self.reconcile_device_storefront(&store_dir, &session.storefront);

        // session.guid 回填：hiro 的 StoreSessionInfo 不携带 guid 时由调用方补。
        if session.guid.is_empty() && !profile.guid.is_empty() {
            session.guid = profile.guid.clone();
        }
        Ok(LoginSummary {
            dsid: session.dsid(),
            storefront: session.storefront,
            session: session_file,
        })
    }

    /// 首启自举登录（hiro `backends/port.py` `store_login` 的空目录分支 +
    /// `_attach_login_provisioner`）：从 email/identity.json 派生身份、挂
    /// provisioner，服务器回 SP challenge 时现场供应 ADI 并写 `device.json`。
    fn login_firstboot(
        &self,
        options: LoginOptions<'_>,
        store_dir: PathBuf,
        device_json: PathBuf,
    ) -> Result<LoginSummary> {
        let identity = resolve_firstboot_identity(&store_dir, options.email)?;
        let agent = android_user_agent(&identity.android_id);
        let backfill_guid = identity.guid.clone();
        let http = Arc::clone(&self.http);
        let clock = Arc::clone(&self.clock);
        let provisioner_identity = identity.clone();
        let provisioner_agent = agent.clone();
        let provisioner: StoreProvisioner = Box::new(
            move |spim: &[u8], _result: &Value, response: &HttpResponse| {
                let storefront = storefront_from_response(response)
                    .unwrap_or_else(|| BOOTSTRAP_STOREFRONT.to_owned());
                let new_profile = provision_store_from_challenge(
                    &http,
                    &provisioner_identity,
                    spim,
                    clock.now(),
                    None,
                    None,
                    &storefront,
                    None,
                    Some(&provisioner_agent),
                    None,
                )?;
                // hiro：覆盖前先备份既有 device.json（防御性；自举通常意味着不存在）。
                if device_json.exists() {
                    let stamp = clock.now() as i64;
                    let mut backup =
                        device_json.with_file_name(format!("device.json.bak-{stamp}"));
                    let mut suffix = 1u32;
                    while backup.exists() {
                        backup = device_json
                            .with_file_name(format!("device.json.bak-{stamp}-{suffix}"));
                        suffix += 1;
                    }
                    let _ = fs::copy(&device_json, &backup);
                }
                let text = serde_json::to_string_pretty(&new_profile.to_dict())
                    .map_err(|e| reprise_crypto::Error::new(e.to_string()))?;
                fs::write(&device_json, text).map_err(|e| {
                    reprise_crypto::Error::new(format!("write device.json: {e}"))
                })?;
                Ok(new_profile)
            },
        );
        let client_clock = Arc::clone(&self.clock);
        let mut client = StoreClient::new(TracedHttp::new(
            Arc::clone(&self.http),
            Arc::clone(&self.clock),
            false,
        ))
        .with_guid(identity.guid.clone())
        .with_user_agent(agent)
        .with_clock(move || client_clock.now())
        .with_provisioner(provisioner);
        let sap = port::open_sap_via_port(&self.http, &mut client, "android")?;
        client.set_sap(Box::new(sap) as Box<dyn StoreSigner>);
        let mut session = client.login(
            options.email,
            options.password,
            options.two_factor,
            Some(identity.guid.as_str()),
            Some("android"),
        )?;

        let store_out = self.path("store.json");
        let dict = session.to_dict();
        self.save_json("store.json", &dict)?;
        let session_file = match options.session_out {
            Some(path) => expanduser(&path.to_string_lossy()),
            None => session_path_for(&store_out.to_string_lossy()),
        };
        // hiro `store_login` 每次登录都会重写运行会话文件（使后续 `run` 复用最新会话）；
        // 仅在缺少 dsid/passwordToken 时不写。
        let write_session = options.session_out.is_some()
            || (!session.dsid().is_empty() && !session.password_token().is_empty());
        if write_session {
            let overrides = RunSessionOverrides {
                guid: &session.guid,
                machine_id: &session.machine_id,
                user_agent: &session.user_agent,
                storefront: &session.storefront,
            };
            crate::session::write_run_session(&session_file.to_string_lossy(), &dict, &overrides)?;
        }
        self.reconcile_device_storefront(&store_dir, &session.storefront);
        if session.guid.is_empty() && !backfill_guid.is_empty() {
            session.guid = backfill_guid;
        }
        Ok(LoginSummary {
            dsid: session.dsid(),
            storefront: session.storefront,
            session: session_file,
        })
    }

    /// device.json 与账号 storefront 不一致时重写（并规范化 legacy dt!=66
    /// Android UA）；返回是否发生改动（hiro `runtime.py`
    /// `_reconcile_device_storefront`）。读不到/非法 JSON 一律视为无改动。
    pub fn reconcile_device_storefront(&self, store_dir: &Path, storefront: &str) -> bool {
        let target = store_dir.join("device.json");
        let Ok(text) = fs::read_to_string(&target) else {
            return false;
        };
        let Ok(mut data) = serde_json::from_str::<Value>(&text) else {
            return false;
        };
        let Some(map) = data.as_object_mut() else {
            return false;
        };
        let mut changed = false;
        if !storefront.is_empty() && map.get("storefront").and_then(Value::as_str) != Some(storefront)
        {
            map.insert("storefront".into(), json!(storefront));
            changed = true;
        }
        let raw_ua = map.get("user_agent").and_then(Value::as_str).unwrap_or("");
        // hiro: platform_name = data.get('platform_name', 'store')；键存在但
        // 非字符串时不匹配 ('', 'store', 'android')，用哨兵值表达。
        let platform_name = match map.get("platform_name") {
            None => "store",
            Some(value) => value.as_str().unwrap_or("\u{0}"),
        };
        if !raw_ua.is_empty() && matches!(platform_name, "" | "store" | "android") {
            let fixed_ua = normalize_android_user_agent(raw_ua);
            if fixed_ua != raw_ua {
                map.insert("user_agent".into(), json!(fixed_ua));
                changed = true;
            }
        }
        if !changed {
            return false;
        }
        match serde_json::to_string_pretty(&data) {
            Ok(text) => fs::write(&target, text).is_ok(),
            Err(_) => false,
        }
    }
}

// ---------------------------------------------------------------------------
// handle_session_expired
// ---------------------------------------------------------------------------

/// 会话过期且无法（或不再）自动 relogin 时的结构化错误（hiro 抛
/// `PlaylistError`/`ConfigError` 并携带 `session_expired` /
/// `relogin_exhausted` / `missing` 关键字）。
#[derive(Debug)]
pub struct SessionExpired {
    pub message: String,
    /// 始终为 true（保留字段以对齐 hiro 的异常关键字语义）。
    pub session_expired: bool,
    /// 自动 relogin 之后仍被拒绝。
    pub relogin_exhausted: bool,
    /// relogin 配置缺失项（`can_auto_relogin == false` 时非空）。
    pub missing: Vec<String>,
    /// 触发过期的源错误（hiro `raise ... from source_error`）。
    pub source: Option<Error>,
}

impl SessionExpired {
    fn new(
        message: String,
        relogin_exhausted: bool,
        missing: Vec<String>,
        source: Option<Error>,
    ) -> Self {
        Self {
            message,
            session_expired: true,
            relogin_exhausted,
            missing,
            source,
        }
    }
}

impl fmt::Display for SessionExpired {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SessionExpired {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source.as_ref().map(|err| err as &(dyn std::error::Error + 'static))
    }
}

impl Runtime {
    /// 会话过期处理（hiro `runtime.py` `_handle_session_expired`）。
    ///
    /// - 失败会话与 ctx 当前会话不同（别处已刷新）→ `Ok(true)` 直接重试。
    /// - relogin 未启用 → `Err(SessionExpired)`（guidance 文案）。
    /// - 已尝试过 relogin 仍被拒 → `Err(SessionExpired { relogin_exhausted })`。
    /// - 就绪检查不通过 → `Err(SessionExpired { missing })`。
    /// - 就绪 → 取密码、`login`、重载会话、重置 token 缓存，`Ok(true)` 重试。
    pub fn handle_session_expired(
        &self,
        ctx: &RunContext,
        failure_info: &Value,
        source_error: Option<Error>,
        failed_session: Option<&StoreSession>,
    ) -> std::result::Result<bool, SessionExpired> {
        // hiro 用对象同一性判断「别处已刷新」；顺序执行下按 (guid, dsid) 比较。
        // （步骤 4 将换成会话代际检查：relogin 不改变 guid/dsid。）
        if let Some(failed) = failed_session {
            let core = lock_mutex(&ctx.session_core);
            if failed.guid != core.session.guid || failed.dsid() != core.session.dsid() {
                return Ok(true);
            }
        }

        let readiness = inspect_relogin_readiness(&ReadinessOptions {
            state: &self.state_dir.to_string_lossy(),
            store_state: ctx.store_state.as_deref(),
            session_path: ctx.session_path.as_deref(),
            email: ctx.relogin_options.email.as_deref(),
            password_file: ctx.relogin_options.password_file.as_deref(),
            has_password_provider: ctx.relogin_options.password_provider.is_some(),
        })
        .map_err(|err| SessionExpired::new(err.to_string(), false, Vec::new(), Some(err)))?;

        let opts = ctx.relogin_options.clone();
        if !opts.enabled {
            let guidance = format_session_expired_guidance(failure_info, &readiness, false);
            return Err(SessionExpired::new(
                guidance,
                false,
                Vec::new(),
                source_error,
            ));
        }

        if lock_mutex(&ctx.session_core).relogin_attempted {
            let reason = failure_info
                .get("reason")
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
                .unwrap_or("session expired");
            let command = readiness
                .get("command")
                .and_then(Value::as_str)
                .unwrap_or("");
            let message = format!(
                "Session was still rejected by the server after automatic relogin ({reason}). \
                 Next: verify your account/device state and run `{command}` manually."
            );
            return Err(SessionExpired::new(
                message,
                true,
                Vec::new(),
                source_error,
            ));
        }

        let can_auto_relogin = readiness
            .get("can_auto_relogin")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !can_auto_relogin {
            let guidance = format_session_expired_guidance(failure_info, &readiness, true);
            let missing = readiness
                .get("missing")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| item.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            return Err(SessionExpired::new(
                guidance,
                false,
                missing,
                source_error,
            ));
        }

        let password = match (&opts.password_provider, opts.password_file.as_deref()) {
            (Some(provider), _) => (provider)().unwrap_or_default(),
            (None, Some(path)) => fs::read_to_string(expanduser(path))
                .map(|text| text.trim().to_owned())
                .unwrap_or_default(),
            (None, None) => String::new(),
        };
        let password = password.trim().to_owned();
        if password.is_empty() {
            return Err(SessionExpired::new(
                "Password for automatic relogin is empty. Next: check --password-file or enter \
                 the password interactively."
                    .to_string(),
                false,
                Vec::new(),
                source_error,
            ));
        }

        let target_session = match ctx.session_path.as_deref() {
            Some(path) => expanduser(path),
            None => session_path_for(&self.path("store.json").to_string_lossy()),
        };
        lock_mutex(&ctx.session_core).relogin_attempted = true;
        // ReloginOptions.two_factor 是静态码（见模块注释）；hiro 传 callable。
        let code = opts.two_factor.clone();
        let mut two_factor_provider = || code.clone().unwrap_or_default();
        let two_factor = opts
            .two_factor
            .as_ref()
            .map(|_| &mut two_factor_provider as &mut dyn FnMut() -> String);
        let email = opts.email.as_deref().unwrap_or("").trim().to_owned();
        self.login(LoginOptions {
            email: &email,
            password: &password,
            two_factor,
            store_state: ctx.store_state.as_deref(),
            session_out: Some(&target_session),
        })
        .map_err(|err| SessionExpired::new(err.to_string(), false, Vec::new(), Some(err)))?;

        let mut new_session = match ctx.session_path.as_deref() {
            Some(path) => port::load_store_session(&expanduser(path).to_string_lossy()),
            None => self.store_session(),
        }
        .map_err(|err| SessionExpired::new(err.to_string(), false, Vec::new(), Some(err)))?;
        if new_session.guid.is_empty() && !ctx.store_profile.guid.is_empty() {
            new_session.guid = ctx.store_profile.guid.clone();
        }
        {
            let mut core = lock_mutex(&ctx.session_core);
            core.session = Arc::new(new_session);
            core.developer_token = None;
            core.api_token = None;
            core.media_user_token = None;
            core.media_user_token_source = None;
            core.amp_token_attempted = false;
            core.amp_token_error = None;
            if target_session.is_file() {
                core.session_file_path = Some(target_session);
            }
            core.relogged_in = true;
            // Bump the generation so concurrent workers can detect that the
            // session was refreshed elsewhere (step 4 wires the check).
            core.generation += 1;
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use reprise_net::HttpResponse;

    use super::{resolve_firstboot_identity, storefront_from_response};

    #[test]
    fn storefront_from_response_reads_set_header() {
        let response = HttpResponse {
            status: 200,
            body: Vec::new(),
            headers: vec![
                ("Content-Type".to_owned(), "text/plain".to_owned()),
                ("X-Set-Store-Front".to_owned(), "143466-1,29".to_owned()),
            ],
        };
        assert_eq!(
            storefront_from_response(&response).as_deref(),
            Some("143466-1,29")
        );
    }

    #[test]
    fn storefront_from_response_falls_back_to_plain_header() {
        let response = HttpResponse {
            status: 200,
            body: Vec::new(),
            headers: vec![("X-Store-Front".to_owned(), "143441-1,29".to_owned())],
        };
        assert_eq!(
            storefront_from_response(&response).as_deref(),
            Some("143441-1,29")
        );
    }

    #[test]
    fn storefront_from_response_missing_returns_none() {
        let response = HttpResponse {
            status: 200,
            body: Vec::new(),
            headers: vec![("Content-Type".to_owned(), "text/plain".to_owned())],
        };
        assert_eq!(storefront_from_response(&response), None);
    }

    #[test]
    fn firstboot_identity_from_email_without_identity_file() {
        // 不存在的目录 → 无 identity.json → 从 email 派生身份（hiro `_login_identity` email 分支）。
        let identity = resolve_firstboot_identity(
            Path::new("does-not-exist-reprise-test"),
            "user@example.com",
        )
        .expect("email fallback should derive identity");
        assert_eq!(identity.android_id.len(), 16);
        assert_eq!(identity.guid.len(), 111);
        assert!(!identity.device_id.is_empty());
        assert_eq!(identity.origin, "username");
    }

    #[test]
    fn firstboot_identity_requires_email_or_identity_file() {
        let err = resolve_firstboot_identity(Path::new("does-not-exist-reprise-test"), "")
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("first-boot login needs an identity.json"),
            "{err}"
        );
    }
}