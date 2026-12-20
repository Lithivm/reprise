//! Run context: the mutable state bag threaded through a download run.
//!
//! Ports hiro `runtime.py`'s `_prepare_run_context` (AGPL-3.0-only). hiro
//! carries this as a dict; here it is a [`RunContext`] struct whose fields are
//! mutated through `&mut` by the execution methods. The HTTP layer is the
//! [`TracedHttp`] wrapper (shared with the store client via `Arc`), so auth
//! clock tracking and request counting are wired in at construction.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use reprise_auth::live::catalog::CatalogTrack;
use serde_json::Value;

use reprise_auth::live::token::{is_api_token_fresh, DEFAULT_TOKEN_EXPIRY_SKEW};
use reprise_auth::profile::DeviceProfile;
use reprise_auth::store::{StoreClient, StoreSession};
use reprise_net::classic::parse_dispatch_document;
use reprise_net::dispatch::{
    build_track_dispatch, SbsyncIdentity, LeaseState, LeaseSummary,
    DEFAULT_LEASE_RENEW_BUFFER_SECONDS, DISPATCH_URL, SYNC_TYPE_TRACK,
};
use reprise_net::error::{Error, Result};
use reprise_net::http::HttpAll;

use crate::port;
use crate::runtime::Runtime;
use crate::session::{expanduser, read_session_amp_tokens, session_path_for};
use crate::traced_http::TracedHttp;

/// Lock a shared mutex, recovering from poisoning so one failed track cannot
/// wedge the whole run (mirrors `TracedHttp`'s internal lock).
pub(crate) fn lock_mutex<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Playback source (hiro `_normalize_run_source`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunSource {
    Subplayback,
    EnhancedHls,
}

impl RunSource {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Subplayback => "subplayback",
            Self::EnhancedHls => "enhanced-hls",
        }
    }
}

/// Parse a playback source string (hiro `_normalize_run_source`).
pub fn normalize_run_source(source: &str) -> Result<RunSource> {
    match source {
        "subplayback" => Ok(RunSource::Subplayback),
        "enhanced-hls" => Ok(RunSource::EnhancedHls),
        _ => Err(Error::new(format!("unknown playback source: {source}"))),
    }
}

/// Credentials/flags for automatic relogin on session expiry (hiro's
/// `ctx['relogin_options']`). The provider closure is consumed by the relogin
/// path (ported with the resilience branches).
#[derive(Clone)]
pub struct ReloginOptions {
    pub enabled: bool,
    pub email: Option<String>,
    pub password_file: Option<String>,
    pub password_provider: Option<Arc<dyn Fn() -> Result<String> + Send + Sync>>,
    pub two_factor: Option<String>,
}

/// Inputs to [`Runtime::prepare_run_context`] (hiro `_prepare_run_context`
/// keyword arguments).
pub struct PrepareRunContextOptions<'a> {
    pub store_state: Option<&'a str>,
    pub source: &'a str,
    pub session_path: Option<&'a str>,
    pub cert_path: Option<&'a str>,
    pub relogin: bool,
    pub email: Option<&'a str>,
    pub password_file: Option<&'a str>,
    pub password_provider: Option<Arc<dyn Fn() -> Result<String> + Send + Sync>>,
    pub two_factor: Option<&'a str>,
    pub skip_precheck: bool,
    pub lease: bool,
}

impl Default for PrepareRunContextOptions<'_> {
    fn default() -> Self {
        Self {
            store_state: None,
            source: "subplayback",
            session_path: None,
            cert_path: None,
            relogin: false,
            email: None,
            password_file: None,
            password_provider: None,
            two_factor: None,
            skip_precheck: false,
            lease: false,
        }
    }
}

/// Session-derived state shared by concurrent per-track workers (part of hiro's
/// `ctx` dict). Guarded by [`RunContext::session_core`].
///
/// Hiro held these on a dict under the GIL; here they live behind one `Mutex` so
/// workers can share `&RunContext`. `session` is an `Arc` so a relogin can swap
/// it while workers hold a snapshot (cookie updates flow through its internal
/// `Mutex<CookieJar>`); `generation` bumps on every relogin so
/// `handle_session_expired` can tell "already refreshed elsewhere."
pub struct SessionCore {
    pub session: Arc<StoreSession>,
    pub session_file_path: Option<PathBuf>,
    pub certificate: Option<Vec<u8>>,
    pub cert_info: Option<Value>,
    pub developer_token: Option<String>,
    pub api_token: Option<String>,
    pub media_user_token: Option<String>,
    pub media_user_token_source: Option<String>,
    pub amp_token_attempted: bool,
    pub amp_token_error: Option<String>,
    pub relogin_attempted: bool,
    pub relogged_in: bool,
    pub generation: u64,
}

/// The mutable state bag for a download run (hiro's `ctx` dict).
pub struct RunContext {
    pub normalized_source: RunSource,
    pub store_profile: DeviceProfile,
    pub store_state: Option<String>,
    pub session_path: Option<String>,

    /// Traced HTTP wrapper (clock tracking + request counting), shared with
    /// `client`. Hiro kept `control_requests`/`stats` on the context; here they
    /// live inside [`TracedHttp`].
    pub traced_http: TracedHttp,
    pub client: StoreClient<TracedHttp>,

    /// Session-derived state shared by concurrent per-track workers.
    pub session_core: Mutex<SessionCore>,
    /// Serializes relogin attempts (hiro `relogin_lock`).
    pub relogin_gate: Mutex<()>,
    /// Serializes slow-path AMP token / SAP acquisition; the cached-token fast
    /// path does not take it.
    pub token_gate: Mutex<()>,

    pub cert_path: Option<String>,

    /// Artwork/meta caches. Hiro guarded these with per-context locks for
    /// concurrent prefetch; the caches shared by concurrent runs now sit behind
    /// `Mutex` (see [`lock_mutex`]). `artwork_cache` is vestigial — the live
    /// artwork cache is the process-global `cover_cache()`.
    pub artwork_cache: HashMap<String, Vec<u8>>,
    /// Resolved song metadata per `(storefront, adam_id)` (hiro `meta_cache`,
    /// keyed by the same tuple). Behind `Mutex` for concurrent runs.
    pub meta_cache: Mutex<HashMap<String, Option<CatalogTrack>>>,

    /// Lyrics sidecar/embed format (hiro `ctx['lyrics_format']`).
    pub lyrics_format: String,
    /// Scan/repair damaged ALAC escape frames after write (hiro `ctx['alac_repair']`).
    pub alac_repair: bool,
    /// Decode-verify the output with ffmpeg after write (hiro `ctx['ffmpeg_verify']`).
    pub ffmpeg_verify: bool,
    /// Legacy switch feeding [`crate::media_outputs::media_outputs_from_flags`].
    pub save_sidecars: bool,
    /// Input-order position per track output path (hiro `cover_positions`),
    /// used by the cover sidecar overwrite rules in batch runs. Behind `Mutex`.
    pub cover_positions: Mutex<HashMap<PathBuf, i64>>,
    /// Last written cover position per sidecar path (hiro `written_cover_positions`).
    /// Behind `Mutex`.
    pub written_cover_positions: Mutex<HashMap<PathBuf, i64>>,

    pub quality_priority: Vec<String>,
    pub save_playlist: bool,
    pub muxer: String,
    pub progressive: bool,
    pub resume: bool,
    pub fsync: bool,
    pub segment_progress: Option<reprise_net::pipeline::StepProgressFn>,

    pub relogin_options: ReloginOptions,

    pub skip_precheck: bool,
    pub precheck: Option<Value>,

    pub lease_enabled: bool,
    pub lease_state: Option<LeaseState>,
    pub lease_summary: Option<LeaseSummary>,
    pub lease_renew_buffer: f64,
}

/// Build the sbsync identity from a store profile + session (hiro
/// `_call_dispatch` / `build_sbsync`). The session dsid must be present and
/// numeric.
pub fn sbsync_identity<'a>(
    profile: &'a DeviceProfile,
    session: &'a StoreSession,
) -> Result<SbsyncIdentity<'a>> {
    let dsid = session.dsid().trim().to_owned();
    if dsid.is_empty() {
        return Err(Error::new("dsid is required for sbsync generation"));
    }
    let session_dsid = dsid.parse::<u64>().map_err(|_| {
        Error::new(format!("session dsid is not numeric: {dsid}"))
    })?;
    Ok(SbsyncIdentity {
        profile_guid: &profile.guid,
        profile_data: &profile.state.profile_data,
        session_dsid,
        session_guid: &session.guid,
    })
}

impl RunContext {
    /// Call `subPlaybackDispatch` and return `(document, sbsync_packet)`
    /// (hiro `_call_dispatch`). Builds the sbsync identity from the context's
    /// store profile + session, then POSTs through the store client's
    /// authenticated `request` (hiro `store_client.request(session, ...)`),
    /// which adds X-Dsid/X-Token/X-Apple-Store-Front/Cookie headers (plus the
    /// SAP signature when a signer is present). The raw `traced_http` path
    /// cannot carry session auth, and Apple rejects unauthenticated dispatch
    /// with `MZFinance.NoAccount` / `m-allowed=false`.
    pub fn call_dispatch(
        &self,
        adam_id: &str,
        bootstrap: bool,
    ) -> Result<(plist::Value, Vec<u8>)> {
        let session = lock_mutex(&self.session_core).session.clone();
        let (body, packet) = {
            let identity = sbsync_identity(&self.store_profile, &session)?;
            build_track_dispatch(
                &identity,
                adam_id,
                &[],
                SYNC_TYPE_TRACK,
                None,
                bootstrap,
            )?
        };
        let mut headers = BTreeMap::new();
        headers.insert("Content-Type".to_owned(), "application/x-apple-plist".to_owned());
        headers.insert("Accept".to_owned(), "*/*".to_owned());
        let response = self.client.request(
            &session,
            DISPATCH_URL,
            &body,
            "POST",
            Some(&headers),
            None,
            true,
        )?;
        if response.status != 200 {
            return Err(Error::new(format!(
                "subPlaybackDispatch HTTP {}",
                response.status
            )));
        }
        let document = parse_dispatch_document(&response.body)
            .map_err(|_| Error::new("subPlaybackDispatch returned an unreadable body"))?;
        Ok((document, packet))
    }
}

impl Runtime {
    /// Require a dedicated store profile (hiro `_require_store_profile`). The
    /// `port` backend always requires one; the native-backend shortcut
    /// (`_session_profile`) is deferred with the native backend.
    pub fn require_store_profile(&self, store_state: Option<&str>) -> Result<DeviceProfile> {
        self.store_profile(store_state)?.ok_or_else(|| {
            Error::new(
                "Missing dedicated store profile: reusing the primary device profile is not allowed. Next: provision a store profile with `reprise device new` or pass --store-state <dir>.",
            )
        })
    }

    /// Assemble a [`RunContext`] (hiro `_prepare_run_context`): normalize the
    /// source, require the store profile, build the traced client, load the
    /// session and seed cached AMP tokens.
    pub fn prepare_run_context(
        &self,
        options: &PrepareRunContextOptions<'_>,
    ) -> Result<RunContext> {
        let normalized_source = normalize_run_source(options.source)?;
        let store_profile = self.require_store_profile(options.store_state)?;

        // Traced HTTP over the shared client; the store client reuses the same
        // wrapper so clock tracking/counting covers both (hiro `client.http =
        // traced_http`).
        let inner: Arc<dyn HttpAll> = self.http.clone();
        let traced_http = TracedHttp::new(inner, Arc::clone(&self.clock), true);
        let mut client = port::make_store_client(
            traced_http.clone(),
            &store_profile,
            None,
            Some(Arc::clone(&self.clock)),
            &self.user_agent,
        )?;

        if normalized_source == RunSource::EnhancedHls {
            // hiro opens a SAP session here (`client.sap = self.open_sap(client)`).
            let sap = port::open_sap_via_port(&self.http, &mut client, "android")?;
            client.set_sap(Box::new(sap));
        }

        // Session load. Hiro falls back to `_handle_session_expired` (relogin)
        // on a ConfigError when relogin is enabled; that path lands with the
        // resilience branches, so errors propagate for now.
        let mut session = match options.session_path {
            Some(path) => port::load_store_session(&expanduser(path).to_string_lossy())?,
            None => self.store_session()?,
        };
        // Session guid falls back to the store profile's guid (hiro). Done
        // before the session is shared via `Arc` inside `SessionCore`.
        if session.guid.is_empty() && !store_profile.guid.is_empty() {
            session.guid = store_profile.guid.clone();
        }

        let ctx = RunContext {
            normalized_source,
            store_profile: store_profile.clone(),
            store_state: options.store_state.map(|s| s.to_owned()),
            session_path: options.session_path.map(|s| s.to_owned()),
            traced_http: traced_http.clone(),
            client,
            session_core: Mutex::new(SessionCore {
                session: Arc::new(session),
                session_file_path: None,
                certificate: None,
                cert_info: None,
                developer_token: None,
                api_token: None,
                media_user_token: None,
                media_user_token_source: None,
                amp_token_attempted: false,
                amp_token_error: None,
                relogin_attempted: false,
                relogged_in: false,
                generation: 0,
            }),
            relogin_gate: Mutex::new(()),
            token_gate: Mutex::new(()),
            cert_path: options.cert_path.map(|s| s.to_owned()),
            artwork_cache: HashMap::new(),
            meta_cache: Mutex::new(HashMap::new()),
            lyrics_format: "plain".to_owned(),
            alac_repair: true,
            ffmpeg_verify: false,
            save_sidecars: false,
            cover_positions: Mutex::new(HashMap::new()),
            written_cover_positions: Mutex::new(HashMap::new()),
            quality_priority: Vec::new(),
            save_playlist: false,
            muxer: "none".to_owned(),
            progressive: true,
            resume: true,
            fsync: true,
            segment_progress: None,
            relogin_options: ReloginOptions {
                enabled: options.relogin,
                email: options.email.map(|s| s.to_owned()),
                password_file: options.password_file.map(|s| s.to_owned()),
                password_provider: options.password_provider.clone(),
                two_factor: options.two_factor.map(|s| s.to_owned()),
            },
            skip_precheck: options.skip_precheck,
            precheck: None,
            lease_enabled: options.lease,
            lease_state: None,
            lease_summary: None,
            lease_renew_buffer: DEFAULT_LEASE_RENEW_BUFFER_SECONDS,
        };

        // Seed cached AMP tokens from the candidate session file (hiro).
        let candidate_session_file = match options.session_path {
            Some(path) => expanduser(path),
            None => session_path_for(&self.path("store.json").to_string_lossy()),
        };
        if candidate_session_file.is_file() {
            let cached_amp =
                read_session_amp_tokens(&candidate_session_file.to_string_lossy())?;
            let mut core = lock_mutex(&ctx.session_core);
            core.session_file_path = Some(candidate_session_file.clone());
            let media_user_token = cached_amp
                .get("media_user_token")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty());
            if let Some(token) = media_user_token {
                core.media_user_token = Some(token.to_owned());
                core.media_user_token_source = Some("cache".to_owned());
                let api_token = cached_amp
                    .get("api_token")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_owned());
                let expires_at = cached_amp.get("api_token_expires_at").and_then(Value::as_f64);
                if is_api_token_fresh(
                    api_token.as_deref(),
                    expires_at,
                    Some(self.clock.now()),
                    DEFAULT_TOKEN_EXPIRY_SKEW,
                ) {
                    core.api_token = api_token.clone();
                    core.developer_token = api_token;
                }
            }
        }

        Ok(ctx)
    }
}