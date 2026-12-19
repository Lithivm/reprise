//! Runtime facade — the stateful entry point binding a state directory, HTTP
//! client, clock, user agent and optional store-state directory.
//!
//! Ported from hiro's `runtime.py` `Runtime` (AGPL-3.0-only). This module
//! carries the construction (`create`), device/session/profile accessors and
//! the store-client factory wiring. The core download flow
//! (`_prepare_run_context` / `_execute_single_track` / `run`) builds on top of
//! this foundation and lands in follow-up increments.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::Value;

use reprise_auth::auth_types::SessionProfile;
use reprise_auth::profile::DeviceProfile;
use reprise_auth::store::{StoreClient, StoreSession, StoreSigner, DEFAULT_AGENT};
use reprise_crypto::classic_seed::{validate_account_material, ClassicSeedContext};
use reprise_net::error::{Error, Result};
use reprise_net::http::UreqClient;
use reprise_net::log::get_logger;
use reprise_net::net::Clock;

use crate::port;
use crate::session::expanduser;

/// hiro `net.DEFAULT_RETRIES`.
pub const DEFAULT_RETRIES: u32 = 8;

/// Optional overrides for [`Runtime::create_with`].
pub struct CreateOptions<'a> {
    /// Inject a shared HTTP client (tests use a mock); defaults to [`UreqClient`].
    pub http: Option<Arc<UreqClient>>,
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
    pub http: Arc<UreqClient>,
    pub clock: Arc<Clock>,
    pub user_agent: String,
    pub store_state_dir: Option<PathBuf>,
    pub backend_name: String,
    /// Instance-scoped Classic seed context (account material + fallback seed),
    /// built once at construction so multiple runtimes stay isolated.
    pub classic_seed_ctx: ClassicSeedContext,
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
            classic_seed_ctx,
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
        fs::write(&target, text)
            .map_err(|e| Error::new(format!("write {}: {e}", target.display())))?;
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
                "Store state directory is missing device.json: {}. Next: provision a store profile with `hiro device new` or pass --store-state <dir>.",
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
                "Store session is missing. Next: run `hiro login` to sign in first.",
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
    ) -> Result<StoreClient<Arc<UreqClient>>> {
        port::make_store_client(
            Arc::clone(&self.http),
            profile,
            sap,
            Some(Arc::clone(&self.clock)),
            &self.user_agent,
        )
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