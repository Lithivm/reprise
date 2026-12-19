//! Tests for the backend-port façade helpers (hiro `backends/port.py` module functions).

use std::fs;
use std::path::PathBuf;

use reprise_runtime::port::{
    import_state_directory, load_profile, load_store_session, require_store_profile,
};

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("reprise_port_test_{}_{}", tag, std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn load_profile_missing_file_errors() {
    let dir = temp_dir("missing");
    let missing = dir.join("device.json");
    let err = load_profile(missing.to_str().unwrap()).unwrap_err();
    assert!(err.to_string().contains("missing device state"), "got: {err}");
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn load_profile_invalid_json_errors() {
    let dir = temp_dir("invalid");
    let path = dir.join("device.json");
    fs::write(&path, "{ not json").unwrap();
    assert!(load_profile(path.to_str().unwrap()).is_err());
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn load_profile_lacks_state_errors() {
    let dir = temp_dir("nostate");
    let path = dir.join("device.json");
    fs::write(&path, "{}").unwrap();
    let err = load_profile(path.to_str().unwrap()).unwrap_err();
    assert!(err.to_string().contains("device profile lacks state"), "got: {err}");
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn require_store_profile_missing_errors() {
    let dir = temp_dir("reqmissing");
    let missing = dir.join("device.json");
    assert!(require_store_profile(missing.to_str().unwrap()).is_err());
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn load_store_session_missing_errors() {
    let dir = temp_dir("sessmissing");
    let missing = dir.join("session.json");
    let err = load_store_session(missing.to_str().unwrap()).unwrap_err();
    assert!(err.to_string().contains("missing store state"), "got: {err}");
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn load_store_session_valid_flat_session() {
    let dir = temp_dir("sessvalid");
    let path = dir.join("session.json");
    fs::write(
        &path,
        r#"{"dsid": "D1", "passwordToken": "T1", "guid": "G1", "storefront": "143441"}"#,
    )
    .unwrap();
    let session = load_store_session(path.to_str().unwrap()).unwrap();
    assert_eq!(session.guid, "G1");
    assert_eq!(session.dsid(), "D1");
    assert_eq!(session.password_token(), "T1");
    assert_eq!(session.storefront, "143441");
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn import_state_directory_missing_errors() {
    let dir = temp_dir("statedir");
    let missing = dir.join("nope");
    assert!(import_state_directory(missing.to_str().unwrap(), "adi.pb", "143441-1,29").is_err());
    fs::remove_dir_all(&dir).ok();
}