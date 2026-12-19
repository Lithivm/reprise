//! Port of hiro/tests/test_impl_h.py ResumeTests: resumable Classic downloads
//! restart at the last complete box boundary and fall back to a fresh download
//! when the streaming client cannot honour the Range request.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

use reprise_net::classic::{
    download_and_decrypt_classic, ClassicAsset, ClassicDownloadOptions, ClassicKey,
};
use reprise_net::http::{HttpGet, HttpError, HttpResponse, HttpStream};
use reprise_net::pipeline::part_path_for;

struct MockHttp {
    routes: BTreeMap<String, Vec<u8>>,
    calls: Mutex<Vec<String>>,
}

impl MockHttp {
    fn new() -> Self {
        Self {
            routes: BTreeMap::new(),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn route(mut self, url: &str, body: impl Into<Vec<u8>>) -> Self {
        self.routes.insert(url.to_owned(), body.into());
        self
    }
}

impl HttpGet for MockHttp {
    fn get(
        &self,
        url: &str,
        _headers: &BTreeMap<String, String>,
        _range: Option<(u64, u64)>,
    ) -> Result<HttpResponse, HttpError> {
        self.calls.lock().unwrap().push(url.to_owned());
        match self.routes.get(url) {
            Some(body) => Ok(HttpResponse {
                status: 200,
                body: body.clone(),
                headers: Vec::new(),
            }),
            None => Ok(HttpResponse {
                status: 404,
                body: Vec::new(),
                headers: Vec::new(),
            }),
        }
    }
}

/// Minimal stand-in for the streaming client exposing only `stream_from`.
struct FakeStreamer {
    data: Vec<u8>,
    fail_on_range: bool,
    calls: Mutex<Vec<u64>>,
}

impl HttpStream for FakeStreamer {
    fn stream_from(
        &self,
        _url: &str,
        _headers: &BTreeMap<String, String>,
        start: u64,
        writer: &mut dyn Write,
    ) -> Result<u64, HttpError> {
        self.calls.lock().unwrap().push(start);
        if self.fail_on_range && start > 0 {
            return Err(HttpError::new(
                "server ignored Range request: HTTP 200 for ranged resume",
            ));
        }
        let payload = &self.data[start as usize..];
        writer.write_all(payload).map_err(|e| HttpError::new(e.to_string()))?;
        Ok(payload.len() as u64)
    }
}

fn fixture(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name);
    fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "reprise-resume-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn classic_keys() -> BTreeMap<String, ClassicKey> {
    let mut keys = BTreeMap::new();
    keys.insert(
        "audio".to_owned(),
        ClassicKey {
            key: (0u8..16).collect(),
            iv: (0..16).map(|i| 0xA0u8.wrapping_add(i)).collect(),
        },
    );
    keys.insert(
        "video".to_owned(),
        ClassicKey {
            key: (16u8..32).collect(),
            iv: (0..16).map(|i| 0xB0u8.wrapping_add(i)).collect(),
        },
    );
    keys.insert(
        "subtitle".to_owned(),
        ClassicKey {
            key: (32u8..48).collect(),
            iv: (0..16).map(|i| 0xC0u8.wrapping_add(i)).collect(),
        },
    );
    keys
}

fn asset(url: &str) -> ClassicAsset {
    let enc = fixture("classic_enc.bin");
    ClassicAsset {
        flavor: "HQ".into(),
        url: url.to_owned(),
        file_size: Some(enc.len() as u64),
        file_extension: "m4p".into(),
        kind: "song".into(),
        md5: "d3d14376b0886cafb366e49504077505".into(),
        ..ClassicAsset::default()
    }
}

fn control_download(dir: &PathBuf, name: &str, url: &str) -> Vec<u8> {
    let http = MockHttp::new().route(url, fixture("classic_enc.bin"));
    let out = dir.join(name);
    let result = download_and_decrypt_classic(
        &http,
        &asset(url),
        &classic_keys(),
        &out,
        &ClassicDownloadOptions {
            faststart: false,
            verify_chunks: false,
            ..ClassicDownloadOptions::default()
        },
    )
    .unwrap_or_else(|e| panic!("control download failed: {e}"));
    fs::read(&out).unwrap_or_else(|e| panic!("read control {}: {e}", result.path.display()))
}

#[test]
fn resume_from_truncated_part_matches_full_download() {
    let dir = temp_dir("resume-ok");
    let url = "https://cdn.example/resume.m4p";
    let enc = fixture("classic_enc.bin");
    let expected = control_download(&dir, "control.m4p", url);

    let out = dir.join("resumed.m4p");
    let part = part_path_for(&out);
    // Leave a .part whose final box is truncated (cuts near the end of mdat).
    fs::write(&part, &enc[..enc.len() - 20]).unwrap();
    let streamer = FakeStreamer {
        data: enc.clone(),
        fail_on_range: false,
        calls: Mutex::new(Vec::new()),
    };
    let http = MockHttp::new().route(url, enc);
    let result = download_and_decrypt_classic(
        &http,
        &asset(url),
        &classic_keys(),
        &out,
        &ClassicDownloadOptions {
            faststart: false,
            verify_chunks: false,
            resume: true,
            streamer: Some(&streamer),
            ..ClassicDownloadOptions::default()
        },
    )
    .unwrap_or_else(|e| panic!("resumed download failed: {e}"));

    assert_eq!(fs::read(&out).unwrap(), expected);
    assert_eq!(result.path, out);
    assert!(!part.exists());
    let calls = streamer.calls.lock().unwrap().clone();
    assert!(!calls.is_empty());
    assert!(calls[0] > 0, "resume must start past the truncated tail: {calls:?}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn resume_falls_back_to_full_download_on_range_error() {
    let dir = temp_dir("resume-fallback");
    let url = "https://cdn.example/fallback.m4p";
    let enc = fixture("classic_enc.bin");
    let expected = control_download(&dir, "control.m4p", url);

    let out = dir.join("fallback.m4p");
    let part = part_path_for(&out);
    fs::write(&part, &enc[..enc.len() - 20]).unwrap();
    let streamer = FakeStreamer {
        data: enc.clone(),
        fail_on_range: true,
        calls: Mutex::new(Vec::new()),
    };
    let http = MockHttp::new().route(url, enc);
    let result = download_and_decrypt_classic(
        &http,
        &asset(url),
        &classic_keys(),
        &out,
        &ClassicDownloadOptions {
            faststart: false,
            verify_chunks: false,
            resume: true,
            streamer: Some(&streamer),
            ..ClassicDownloadOptions::default()
        },
    )
    .unwrap_or_else(|e| panic!("fallback download failed: {e}"));

    assert_eq!(result.path, out);
    assert_eq!(fs::read(&out).unwrap(), expected);
    assert!(!part.exists());
    let calls = streamer.calls.lock().unwrap().clone();
    assert!(!calls.is_empty() && calls[0] > 0);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn resume_without_streamer_falls_back_to_plain_download() {
    let dir = temp_dir("resume-no-streamer");
    let url = "https://cdn.example/no-streamer.m4p";
    let enc = fixture("classic_enc.bin");
    let expected = control_download(&dir, "control.m4p", url);

    let out = dir.join("plain.m4p");
    let http = MockHttp::new().route(url, enc);
    download_and_decrypt_classic(
        &http,
        &asset(url),
        &classic_keys(),
        &out,
        &ClassicDownloadOptions {
            faststart: false,
            verify_chunks: false,
            resume: true,
            streamer: None,
            ..ClassicDownloadOptions::default()
        },
    )
    .unwrap();
    assert!(!part_path_for(&out).exists());
    assert_eq!(fs::read(&out).unwrap(), expected);
    let _ = fs::remove_dir_all(&dir);
}