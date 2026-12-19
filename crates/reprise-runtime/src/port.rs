//! Backend port façade — ported from hiro's `backends/port.py` (AGPL-3.0-only).
//!
//! The profile / session / state-import helpers that the runtime and CLI need are
//! implemented here. The `StoreClient` factory (`make_store_client`), `open_sap`, and the
//! `PortBackend` class are **deferred**: hiro drives a mutable-attribute `StoreClient`
//! (`client.sap = …`, `client.provisioner = …`) and branches on an optional
//! `profile.state`, whereas reprise's `StoreClient` is an immutable builder over a
//! concrete-`StateBody` `DeviceProfile`; `PortBackend.store_login` additionally needs
//! `provision_store_from_challenge`, which is not yet ported into `reprise-auth`.
//! Those land once that adaptation is settled (see TODO).

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use serde_json::Value;

use reprise_auth::profile::DeviceProfile;
use reprise_auth::sap::SapSession;
use reprise_auth::sap_driver::open_sap_session;
use reprise_auth::state_import::{load_state_directory, profile_from, StoreIdentity};
use reprise_auth::store::{
    validate_store_profile, StoreClient, StoreSession, StoreSigner, DEFAULT_AGENT,
    DEFAULT_STOREFRONT,
};
use reprise_net::error::{Error, Result};
use reprise_net::http::{HttpAll, HttpGet, HttpPost};
use reprise_net::net::Clock;

use crate::session::expanduser;
use crate::traced_http::TracedHttp;

/// Load a `DeviceProfile` from a JSON state file, erroring if it is missing.
pub fn load_profile(path: &str) -> Result<DeviceProfile> {
    let target = Path::new(path);
    if !target.exists() {
        return Err(Error::new(format!("missing device state: {}", path)));
    }
    let text = fs::read_to_string(target).map_err(|e| Error::new(e.to_string()))?;
    let data: Value = serde_json::from_str(&text)
        .map_err(|e| Error::new(format!("invalid device state {}: {}", path, e)))?;
    Ok(DeviceProfile::from_dict(&data)?)
}

/// Load and validate that `path` holds a store-capable `DeviceProfile`.
pub fn require_store_profile(path: &str) -> Result<DeviceProfile> {
    let profile = load_profile(path)?;
    validate_store_profile(&profile)?;
    Ok(profile)
}

/// Load a persisted `StoreSession` from `path` with default agent/storefront fallbacks.
pub fn load_store_session(path: &str) -> Result<StoreSession> {
    let data = crate::session::read_run_session_dict(path, DEFAULT_AGENT, DEFAULT_STOREFRONT)?;
    Ok(StoreSession::from_dict(&data)?)
}

/// Read a state directory written by the native client (`identity.json` + bound state file).
pub fn import_state_directory(
    directory: &str,
    name: &str,
    storefront: &str,
) -> Result<(DeviceProfile, StoreIdentity)> {
    let dir = expanduser(directory);
    let (identity, state) = load_state_directory(&dir, name, false)?;
    let profile = profile_from(&identity, state, storefront);
    Ok((profile, identity))
}

/// Build a [`StoreClient`] from a [`DeviceProfile`] (hiro's `make_store_client`).
///
/// Rust `DeviceProfile` always carries a validated [`StateBody`], so the
/// store-profile branch of hiro's factory is the only one needed here; the
/// reference-session branch (device proofs in the session file) has no
/// equivalent profile shape yet and is deferred.
pub fn make_store_client<H>(
    http: H,
    profile: &DeviceProfile,
    sap: Option<Box<dyn StoreSigner>>,
    clock: Option<Arc<Clock>>,
    user_agent: &str,
) -> Result<StoreClient<H>>
where
    H: HttpGet + HttpPost,
{
    let clock_box = clock.map(|clock| {
        Box::new(move || clock.now()) as Box<dyn Fn() -> f64 + Send + Sync>
    });
    let mut client = StoreClient::from_profile(http, profile.clone(), sap, clock_box)?;
    if !user_agent.is_empty() {
        client.user_agent = user_agent.to_owned();
    }
    Ok(client)
}

/// Open an authenticated SAP signing session (hiro `backends/port.py`
/// `open_sap`): the store bag plus the client's base headers (minus the AMD
/// proofs and storefront), requested over the raw HTTP layer.
pub fn open_sap_via_port(
    http: &dyn HttpAll,
    client: &mut StoreClient<TracedHttp>,
    platform: &str,
) -> Result<SapSession> {
    let bag = client.load_bag(None)?;
    let mut headers = client.base_headers()?;
    headers.retain(|key, _| {
        ![
            "X-Apple-AMD",
            "X-Apple-AMD-M",
            "X-Apple-Store-Front",
        ]
        .iter()
        .any(|name| key.eq_ignore_ascii_case(name))
    });
    let mut bag_map: BTreeMap<String, String> = BTreeMap::new();
    if let Some(map) = bag.as_object() {
        for (key, value) in map {
            if let Some(text) = value.as_str() {
                bag_map.insert(key.clone(), text.to_owned());
            }
        }
    }
    open_sap_session(
        |method, url, body, hdrs| {
            let response = if method.eq_ignore_ascii_case("GET") {
                http.get(url, hdrs, None)
            } else {
                http.post(url, hdrs, body)
            };
            response
                .map(|resp| (resp.status, resp.body))
                .map_err(|e| reprise_crypto::Error::new(e.to_string()))
        },
        &bag_map,
        &headers,
        66,
        None,
        platform,
    )
    .map_err(Error::from)
}