//! Foundation tests for the [`Runtime`] facade (hiro `runtime.py` `Runtime.create`
//! and the device/session/profile accessors), plus the Classic media-d80 seed
//! readers. Mirrors the construction + error paths of hiro's `Runtime`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};

use reprise_auth::adi_state::PROFILE_STORE;
use reprise_auth::store::DEFAULT_AGENT;
use reprise_runtime::runtime::{
    read_media_d80_env, read_media_d80_file, CreateOptions, Runtime,
};

static SEQ: AtomicUsize = AtomicUsize::new(0);
/// Serializes tests that read/write process env or assert on the seed context,
/// since `Runtime::create` consults `HIRO_MEDIA_D80*` on every construction.
static SEED_LOCK: Mutex<()> = Mutex::new(());

fn temp_dir(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "reprise_runtime_foundation_{}_{}_{}",
        std::process::id(),
        n,
        tag
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A `device.json` body that `DeviceProfile::from_dict` + `StateBody::validate`
/// accept: store profile with correctly sized blocks.
fn valid_device_json(profile: u64) -> serde_json::Value {
    serde_json::json!({
        "android_id": "test-android",
        "guid": "test-guid",
        "state": {
            "profile": profile,
            "profile_data": hex(&vec![0u8; 60]),
            "secondary": hex(&vec![0u8; 272]),
            "encrypted_seed": hex(&vec![0u8; 32]),
            "extra_data": hex(&vec![0u8; 8]),
            "option": null
        },
        "storefront": "143441-1,29",
        "platform_name": "store"
    })
}

fn write_json(path: &Path, value: &serde_json::Value) {
    fs::write(path, serde_json::to_string_pretty(value).unwrap()).unwrap();
}

fn clear_media_env() {
    std::env::remove_var("HIRO_MEDIA_D80");
    std::env::remove_var("HIRO_MEDIA_D80_FILE");
}

fn seed_lock() -> MutexGuard<'static, ()> {
    SEED_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

// ---- Runtime::create ----

#[test]
fn create_makes_state_dir_and_defaults() {
    let dir = temp_dir("create");
    let state = dir.join("nested").join("runtime");
    let rt = Runtime::create(state.to_str().unwrap()).unwrap();
    assert!(state.is_dir(), "state dir should be created");
    assert_eq!(rt.user_agent, DEFAULT_AGENT);
    assert_eq!(rt.backend_name, "port");
    assert!(rt.store_state_dir.is_none());
    assert!(!rt.classic_seed_ctx.lock().unwrap().has_account_material());
    assert!(!rt.classic_seed_ctx.lock().unwrap().has_fallback_seed());
}

#[test]
fn create_honors_options() {
    let dir = temp_dir("create_opts");
    let store = dir.join("store");
    fs::create_dir_all(&store).unwrap();
    let rt = Runtime::create_with(
        dir.join("state").to_str().unwrap(),
        &CreateOptions {
            user_agent: Some("TestAgent/1.0"),
            store_state: Some(store.to_str().unwrap()),
            backend: "port",
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(rt.user_agent, "TestAgent/1.0");
    assert_eq!(rt.store_state_dir, Some(store));
}

// ---- persistence ----

#[test]
fn save_json_roundtrips() {
    let dir = temp_dir("save");
    let rt = Runtime::create(dir.to_str().unwrap()).unwrap();
    let data = serde_json::json!({"a": 1, "b": "x", "c": [true, null]});
    let path = rt.save_json("out.json", &data).unwrap();
    assert_eq!(path, rt.path("out.json"));
    let text = fs::read_to_string(&path).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(parsed, data);
}

#[test]
fn device_none_when_absent() {
    let dir = temp_dir("device_none");
    let rt = Runtime::create(dir.to_str().unwrap()).unwrap();
    assert!(rt.device().unwrap().is_none());
}

#[test]
fn device_some_when_present() {
    let dir = temp_dir("device_some");
    write_json(&dir.join("device.json"), &valid_device_json(PROFILE_STORE));
    let rt = Runtime::create(dir.to_str().unwrap()).unwrap();
    let profile = rt.device().unwrap().expect("device profile");
    assert_eq!(profile.android_id, "test-android");
    assert_eq!(profile.guid, "test-guid");
    assert_eq!(profile.state.profile, PROFILE_STORE);
    assert_eq!(profile.state.profile_data.len(), 60);
}

// ---- store_profile ----

#[test]
fn store_profile_none_without_store_dir() {
    let dir = temp_dir("store_none");
    let rt = Runtime::create(dir.to_str().unwrap()).unwrap();
    assert!(rt.store_profile(None).unwrap().is_none());
}

#[test]
fn store_profile_errors_when_device_missing() {
    let dir = temp_dir("store_missing");
    let store = dir.join("store");
    fs::create_dir_all(&store).unwrap();
    let rt = Runtime::create_with(
        dir.join("state").to_str().unwrap(),
        &CreateOptions {
            store_state: Some(store.to_str().unwrap()),
            ..Default::default()
        },
    )
    .unwrap();
    let err = rt.store_profile(None).unwrap_err().to_string();
    assert!(
        err.contains("device.json"),
        "error should mention device.json, got: {err}"
    );
}

#[test]
fn store_profile_some_when_valid() {
    let dir = temp_dir("store_some");
    let store = dir.join("store");
    fs::create_dir_all(&store).unwrap();
    write_json(&store.join("device.json"), &valid_device_json(PROFILE_STORE));
    let rt = Runtime::create_with(
        dir.join("state").to_str().unwrap(),
        &CreateOptions {
            store_state: Some(store.to_str().unwrap()),
            ..Default::default()
        },
    )
    .unwrap();
    let profile = rt.store_profile(None).unwrap().expect("store profile");
    assert_eq!(profile.state.profile, PROFILE_STORE);
}

// ---- media d80 seed readers ----

#[test]
fn read_media_d80_file_validates_and_truncates() {
    let dir = temp_dir("d80_file");

    // 384 bytes: accepted as-is.
    let p384 = dir.join("seed384.bin");
    let seed384: Vec<u8> = (0..384u32).map(|i| (i % 251) as u8).collect();
    fs::write(&p384, &seed384).unwrap();
    assert_eq!(read_media_d80_file(&p384).unwrap(), seed384);

    // 512 bytes: accepted, truncated to the first 384.
    let p512 = dir.join("seed512.bin");
    let seed512: Vec<u8> = (0..512u32).map(|i| (i % 251) as u8).collect();
    fs::write(&p512, &seed512).unwrap();
    assert_eq!(read_media_d80_file(&p512).unwrap(), seed384);

    // Wrong size: rejected.
    let bad = dir.join("bad.bin");
    fs::write(&bad, vec![0u8; 100]).unwrap();
    assert!(read_media_d80_file(&bad).is_err());
}

#[test]
fn read_media_d80_env_hex_and_file() {
    let _guard = seed_lock();
    clear_media_env();

    // Unset: (None, None).
    assert_eq!(read_media_d80_env().unwrap(), (None, None));

    // Hex override.
    let seed: Vec<u8> = (0..384u32).map(|i| (i % 199) as u8).collect();
    std::env::set_var("HIRO_MEDIA_D80", hex(&seed));
    let (got, src) = read_media_d80_env().unwrap();
    assert_eq!(got.as_deref(), Some(seed.as_slice()));
    assert_eq!(src.as_deref(), Some("env:HIRO_MEDIA_D80"));
    std::env::remove_var("HIRO_MEDIA_D80");

    // File override.
    let dir = temp_dir("d80_env_file");
    let path = dir.join("env_seed.bin");
    fs::write(&path, &seed).unwrap();
    std::env::set_var("HIRO_MEDIA_D80_FILE", path.to_str().unwrap());
    let (got, src) = read_media_d80_env().unwrap();
    assert_eq!(got.as_deref(), Some(seed.as_slice()));
    assert_eq!(src.as_deref(), Some("env:HIRO_MEDIA_D80_FILE"));
    std::env::remove_var("HIRO_MEDIA_D80_FILE");

    clear_media_env();
}

// ---- Runtime::create seed wiring ----

#[test]
fn create_loads_fallback_seed_from_media_d80_bin() {
    let _guard = seed_lock();
    clear_media_env();
    let dir = temp_dir("seed_file");
    let seed: Vec<u8> = (0..384u32).map(|i| (i % 199) as u8).collect();
    fs::write(dir.join("media_d80.bin"), &seed).unwrap();

    let rt = Runtime::create(dir.to_str().unwrap()).unwrap();
    assert!(
        rt.classic_seed_ctx.lock().unwrap().has_fallback_seed(),
        "valid media_d80.bin should bind the fallback seed"
    );
}

#[test]
fn create_ignores_invalid_seed_without_failing() {
    let _guard = seed_lock();
    clear_media_env();
    let dir = temp_dir("seed_invalid");
    // Wrong-size seed: create must warn and continue with no fallback seed.
    fs::write(dir.join("media_d80.bin"), vec![0u8; 100]).unwrap();

    let rt = Runtime::create(dir.to_str().unwrap()).unwrap();
    assert!(!rt.classic_seed_ctx.lock().unwrap().has_fallback_seed());
}

#[test]
fn create_ignores_invalid_account_material_without_failing() {
    let _guard = seed_lock();
    clear_media_env();
    let dir = temp_dir("seed_account_invalid");
    // device.json present but IC-Info.sids missing/invalid: account material
    // must be skipped without failing construction.
    write_json(&dir.join("device.json"), &valid_device_json(PROFILE_STORE));
    fs::write(dir.join("IC-Info.sids"), b"not-valid-sids").unwrap();

    let rt = Runtime::create(dir.to_str().unwrap()).unwrap();
    assert!(!rt.classic_seed_ctx.lock().unwrap().has_account_material());
}