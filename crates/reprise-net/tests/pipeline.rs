use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use reprise_crypto::m3u8::{KeyInfo, MediaPart, MediaPlaylist};
use reprise_crypto::mp4::TrackMetadata;
use reprise_net::http::{HttpGet, HttpError, HttpResponse, UreqClient};
use reprise_net::pipeline::{
    download_and_decrypt_segments, fetch_range_with_retry, join_media_url, part_path_for,
    write_plaintext_stream, DownloadOptions, RetryPolicy, SegmentKey, WriteOptions,
};

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
}

fn fixture(name: &str) -> Vec<u8> {
    fs::read(fixtures_dir().join(name)).unwrap_or_else(|e| panic!("read {name}: {e}"))
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("reprise-net-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn key() -> Vec<u8> {
    (0u8..16).collect()
}

fn meta() -> TrackMetadata {
    let mut md = TrackMetadata::default();
    md.title = "Song".into();
    md.artist = "Artist".into();
    md.album = "Album".into();
    md
}

fn segments(input: &[u8], count: usize) -> Vec<Result<Vec<u8>, reprise_net::Error>> {
    (0..count).map(|_| Ok(input.to_vec())).collect()
}

fn write_segments(
    target: &Path,
    init: &[u8],
    bodies: Vec<Result<Vec<u8>, reprise_net::Error>>,
    options: &WriteOptions<'_>,
) -> Result<PathBuf, reprise_net::Error> {
    write_plaintext_stream(target, init, bodies.into_iter(), &key(), options)
}

#[test]
fn stream_writer_matches_hiro_fixtures() {
    let init = fixture("init.bin");
    let segment = fixture("segment.bin");
    let dir = temp_dir("stream");
    let md = meta();

    let cases: [(&str, Vec<Result<Vec<u8>, reprise_net::Error>>, WriteOptions<'_>); 3] = [
        (
            "stream_single_expected.bin",
            segments(&segment, 1),
            WriteOptions::default(),
        ),
        (
            "stream_two_expected.bin",
            segments(&segment, 2),
            WriteOptions::default(),
        ),
        (
            "stream_meta_faststart_expected.bin",
            segments(&segment, 1),
            WriteOptions {
                metadata: Some(&md),
                faststart: true,
                fsync: false,
                ..WriteOptions::default()
            },
        ),
    ];
    for (index, (expected_name, bodies, options)) in cases.into_iter().enumerate() {
        let target = dir.join(format!("out-{index}.m4a"));
        let written = write_segments(&target, &init, bodies, &options).unwrap();
        assert_eq!(written, target);
        assert_eq!(
            fs::read(&target).unwrap(),
            fixture(expected_name),
            "case {expected_name}"
        );
        assert!(!part_path_for(&target).exists());
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn refuses_overwrite_before_consuming_segments() {
    let init = fixture("init.bin");
    let segment = fixture("segment.bin");
    let dir = temp_dir("overwrite");
    let target = dir.join("existing.m4a");
    fs::write(&target, b"original-audio").unwrap();
    let consumed = Arc::new(AtomicUsize::new(0));
    let consumed_clone = Arc::clone(&consumed);
    let segment_for_iter = segment.clone();
    let iter = std::iter::from_fn(move || {
        consumed_clone.fetch_add(1, Ordering::SeqCst);
        Some(Ok(segment_for_iter.clone()))
    });
    let err = write_plaintext_stream(&target, &init, iter, &key(), &WriteOptions::default())
        .unwrap_err();
    assert!(err.to_string().contains("already exists"), "{err}");
    assert!(err.to_string().contains("refusing to overwrite"), "{err}");
    assert_eq!(consumed.load(Ordering::SeqCst), 0);
    assert_eq!(fs::read(&target).unwrap(), b"original-audio");
    assert!(!part_path_for(&target).exists());

    let expected = fixture("stream_single_expected.bin");
    write_plaintext_stream(
        &target,
        &init,
        segments(&segment, 1).into_iter(),
        &key(),
        &WriteOptions {
            overwrite: true,
            ..WriteOptions::default()
        },
    )
    .unwrap();
    assert_eq!(fs::read(&target).unwrap(), expected);
    assert!(!part_path_for(&target).exists());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn error_cleans_part_or_keeps_it_for_recovery() {
    let init = fixture("init.bin");
    let segment = fixture("segment.bin");
    let dir = temp_dir("errors");
    let target = dir.join("abort.m4a");
    let part = part_path_for(&target);
    let failing: Vec<Result<Vec<u8>, reprise_net::Error>> = vec![
        Ok(segment.clone()),
        Err(reprise_net::Error::new("network dropped")),
    ];
    let err = write_segments(&target, &init, failing, &WriteOptions::default()).unwrap_err();
    assert!(err.to_string().contains("network dropped"));
    assert!(!target.exists());
    assert!(!part.exists());

    let failing_keep: Vec<Result<Vec<u8>, reprise_net::Error>> = vec![
        Ok(segment.clone()),
        Err(reprise_net::Error::new("interrupted")),
    ];
    let err = write_segments(
        &target,
        &init,
        failing_keep,
        &WriteOptions {
            keep_part_on_error: true,
            ..WriteOptions::default()
        },
    )
    .unwrap_err();
    assert!(err.to_string().contains("interrupted"));
    assert!(!target.exists());
    assert!(part.exists());
    assert!(part.metadata().unwrap().len() > 0);

    write_segments(
        &target,
        &init,
        segments(&segment, 2),
        &WriteOptions {
            overwrite: true,
            ..WriteOptions::default()
        },
    )
    .unwrap();
    assert_eq!(fs::read(&target).unwrap(), fixture("stream_two_expected.bin"));
    assert!(!part.exists());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn concurrent_target_creation_mid_stream_is_refused() {
    let init = fixture("init.bin");
    let segment = fixture("segment.bin");
    let dir = temp_dir("race");
    let target = dir.join("race.m4a");
    let part = part_path_for(&target);
    let target_clone = target.clone();
    let mut yielded = 0;
    let iter = std::iter::from_fn(move || {
        yielded += 1;
        if yielded > 2 {
            return None;
        }
        if yielded == 2 {
            fs::write(&target_clone, b"external-winner").unwrap();
        }
        Some(Ok(segment.clone()))
    });
    let err = write_plaintext_stream(&target, &init, iter, &key(), &WriteOptions::default())
        .unwrap_err();
    assert!(err.to_string().contains("already exists"), "{err}");
    assert_eq!(fs::read(&target).unwrap(), b"external-winner");
    assert!(!part.exists());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn rejects_directory_targets() {
    let init = fixture("init.bin");
    let segment = fixture("segment.bin");
    let dir = temp_dir("dirtarget");
    let target = dir.join("subdir");
    fs::create_dir(&target).unwrap();
    for overwrite in [false, true] {
        let err = write_segments(
            &target,
            &init,
            segments(&segment, 1),
            &WriteOptions {
                overwrite,
                ..WriteOptions::default()
            },
        )
        .unwrap_err();
        assert!(err.to_string().contains("is a directory"), "{err}");
        assert!(!part_path_for(&target).exists());
    }
    let _ = fs::remove_dir_all(&dir);
}

struct MockHttp {
    responses: Mutex<VecDeque<Result<HttpResponse, HttpError>>>,
    calls: Mutex<Vec<(String, Option<(u64, u64)>)>>,
}

impl MockHttp {
    fn new(responses: Vec<Result<HttpResponse, HttpError>>) -> Self {
        Self {
            responses: Mutex::new(responses.into()),
            calls: Mutex::new(Vec::new()),
        }
    }
}

impl HttpGet for MockHttp {
    fn get(
        &self,
        url: &str,
        _headers: &BTreeMap<String, String>,
        range: Option<(u64, u64)>,
    ) -> Result<HttpResponse, HttpError> {
        self.calls
            .lock()
            .unwrap()
            .push((url.to_string(), range));
        self.responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| Err(HttpError::new("unexpected request")))
    }
}

#[test]
fn fetch_range_retries_transient_failures_only() {
    let headers = BTreeMap::new();
    let policy = RetryPolicy {
        retries: 2,
        backoff_base: Duration::ZERO,
    };
    let mock = MockHttp::new(vec![
        Err(HttpError::new("connection reset")),
        Ok(HttpResponse {
            status: 503,
            body: Vec::new(),
            headers: Vec::new(),
}),
        Ok(HttpResponse {
            status: 206,
            body: b"ok".to_vec(),
            headers: Vec::new(),
}),
    ]);
    let body =
        fetch_range_with_retry(&mock, "https://cdn/x", &headers, Some((10, 4)), "segment 0", &policy)
            .unwrap();
    assert_eq!(body, b"ok");
    let calls = mock.calls.lock().unwrap();
    assert_eq!(calls.len(), 3);
    assert!(calls.iter().all(|(url, range)| url == "https://cdn/x" && *range == Some((10, 4))));

    let tls = MockHttp::new(vec![Err(HttpError::new(
        "certificate verify failed: self-signed certificate",
    ))]);
    let err =
        fetch_range_with_retry(&tls, "https://cdn/x", &headers, None, "segment 0", &policy)
            .unwrap_err();
    assert!(err.to_string().contains("certificate verify failed"), "{err}");
    assert_eq!(tls.calls.lock().unwrap().len(), 1);

    let not_found = MockHttp::new(vec![Ok(HttpResponse {
        status: 404,
        body: Vec::new(),
        headers: Vec::new(),
})]);
    let err =
        fetch_range_with_retry(&not_found, "https://cdn/x", &headers, None, "segment 0", &policy)
            .unwrap_err();
    assert!(err.to_string().contains("segment 0 HTTP 404"), "{err}");
    assert_eq!(not_found.calls.lock().unwrap().len(), 1);
}

#[test]
fn join_url_resolves_relative_and_absolute_forms() {
    let base = "https://cdn.example.com/a/b/playlist.m3u8?token=1";
    assert_eq!(
        join_media_url(base, "seg.m4a"),
        "https://cdn.example.com/a/b/seg.m4a"
    );
    assert_eq!(
        join_media_url(base, "/root/seg.m4a"),
        "https://cdn.example.com/root/seg.m4a"
    );
    assert_eq!(
        join_media_url(base, "https://other/seg.m4a"),
        "https://other/seg.m4a"
    );
    assert_eq!(
        join_media_url(base, "//other/seg.m4a"),
        "https://other/seg.m4a"
    );
    assert_eq!(
        join_media_url(base, "../up/./seg.m4a?x=1"),
        "https://cdn.example.com/a/up/seg.m4a?x=1"
    );
    assert_eq!(
        join_media_url("https://cdn.example.com", "seg.m4a"),
        "https://cdn.example.com/seg.m4a"
    );
    assert_eq!(
        join_media_url(base, "/root/../x/seg.m4a#frag"),
        "https://cdn.example.com/x/seg.m4a#frag"
    );
}

#[test]
fn download_segments_decrypts_in_order_with_requests() {
    let init = fixture("init.bin");
    let segment = fixture("segment.bin");
    let dir = temp_dir("download");
    let target = dir.join("out.m4a");

    let media = MediaPlaylist {
        segments: Vec::new(),
        key: None,
        map_uri: "init.mp4".into(),
        map_range: String::new(),
        parts: vec![
            MediaPart {
                uri: "seg0.m4a".into(),
                key: Some(KeyInfo {
                    uri: "key.bin".into(),
                    ..KeyInfo::default()
                }),
                offset: 0,
                length: 0,
            },
            MediaPart {
                uri: "seg1.m4a".into(),
                key: None,
                offset: 100,
                length: 212,
            },
        ],
    };
    let headers = BTreeMap::from([("Authorization".to_string(), "Bearer x".to_string())]);
    let mut keys_by_uri = BTreeMap::new();
    keys_by_uri.insert(
        "key.bin".to_string(),
        SegmentKey {
            key: key(),
            iv: None,
        },
    );
    let mock = MockHttp::new(vec![
        Ok(HttpResponse {
            status: 200,
            body: init.clone(),
            headers: Vec::new(),
}),
        Ok(HttpResponse {
            status: 200,
            body: segment.clone(),
            headers: Vec::new(),
}),
        Ok(HttpResponse {
            status: 206,
            body: segment.clone(),
            headers: Vec::new(),
}),
    ]);
    let options = DownloadOptions {
        concurrency: 2,
        retry: RetryPolicy {
            retries: 0,
            backoff_base: Duration::ZERO,
        },
        fsync: false,
        ..DownloadOptions::default()
    };
    let written = download_and_decrypt_segments(
        &mock,
        &media,
        &key(),
        None,
        "https://cdn.example.com/media/playlist.m3u8?token=1",
        &target,
        &headers,
        Some(&keys_by_uri),
        &options,
    )
    .unwrap();
    assert_eq!(written, target);
    assert_eq!(fs::read(&target).unwrap(), fixture("stream_two_expected.bin"));
    let calls = mock.calls.lock().unwrap();
    assert_eq!(calls.len(), 3);
    assert_eq!(
        calls[0],
        (
            "https://cdn.example.com/media/init.mp4".to_string(),
            None
        )
    );
    assert!(calls.contains(&(
        "https://cdn.example.com/media/seg0.m4a".to_string(),
        None
    )));
    assert!(calls.contains(&(
        "https://cdn.example.com/media/seg1.m4a".to_string(),
        Some((100, 212))
    )));
    let _ = fs::remove_dir_all(&dir);
}

struct SlowOrderedHttp {
    init: Vec<u8>,
    bodies: Vec<Vec<u8>>,
    current: AtomicUsize,
    max_active: AtomicUsize,
}

impl HttpGet for SlowOrderedHttp {
    fn get(
        &self,
        url: &str,
        _headers: &BTreeMap<String, String>,
        _range: Option<(u64, u64)>,
    ) -> Result<HttpResponse, HttpError> {
        if url.ends_with("init.mp4") {
            return Ok(HttpResponse {
                status: 200,
                body: self.init.clone(),
                headers: Vec::new(),
});
        }
        let index: usize = url
            .rsplit('/')
            .next()
            .unwrap()
            .trim_end_matches(".m4a")
            .trim_start_matches("seg")
            .parse()
            .unwrap();
        let active = self.current.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_active.fetch_max(active, Ordering::SeqCst);
        if index == 0 {
            std::thread::sleep(Duration::from_millis(80));
        } else {
            std::thread::sleep(Duration::from_millis(10));
        }
        self.current.fetch_sub(1, Ordering::SeqCst);
        Ok(HttpResponse {
            status: 200,
            body: self.bodies[index].clone(),
            headers: Vec::new(),
})
    }
}

#[test]
fn download_concurrent_preserves_order_and_bounds_workers() {
    let init = fixture("init.bin");
    let seg_a = fixture("segment.bin");
    let mut seg_b = seg_a.clone();
    let last = seg_b.len() - 1;
    seg_b[last] ^= 0x01;
    let mut seg_c = seg_a.clone();
    seg_c[last] ^= 0x02;
    let dir = temp_dir("concurrent");
    let expected_target = dir.join("expected.m4a");
    write_plaintext_stream(
        &expected_target,
        &init,
        [seg_a.clone(), seg_b.clone(), seg_c.clone()]
            .into_iter()
            .map(Ok),
        &key(),
        &WriteOptions {
            fsync: false,
            ..WriteOptions::default()
        },
    )
    .unwrap();
    let expected = fs::read(&expected_target).unwrap();

    let media = MediaPlaylist {
        segments: vec!["seg0.m4a".into(), "seg1.m4a".into(), "seg2.m4a".into()],
        key: None,
        map_uri: "init.mp4".into(),
        map_range: String::new(),
        parts: Vec::new(),
    };
    let mock = SlowOrderedHttp {
        init: init.clone(),
        bodies: vec![seg_a, seg_b, seg_c],
        current: AtomicUsize::new(0),
        max_active: AtomicUsize::new(0),
    };
    let target = dir.join("out.m4a");
    let options = DownloadOptions {
        concurrency: 2,
        retry: RetryPolicy {
            retries: 0,
            backoff_base: Duration::ZERO,
        },
        fsync: false,
        ..DownloadOptions::default()
    };
    download_and_decrypt_segments(
        &mock,
        &media,
        &key(),
        None,
        "https://cdn.example.com/x/playlist.m3u8",
        &target,
        &BTreeMap::new(),
        None,
        &options,
    )
    .unwrap();
    assert_eq!(fs::read(&target).unwrap(), expected);
    assert_eq!(mock.max_active.load(Ordering::SeqCst), 2);
    assert!(!part_path_for(&target).exists());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn concurrency_bounds_are_validated() {
    let media = MediaPlaylist {
        segments: Vec::new(),
        key: None,
        map_uri: String::new(),
        map_range: String::new(),
        parts: Vec::new(),
    };
    let dir = temp_dir("bounds");
    for concurrency in [0, 9] {
        let options = DownloadOptions {
            concurrency,
            ..DownloadOptions::default()
        };
        let err = download_and_decrypt_segments(
            &MockHttp::new(Vec::new()),
            &media,
            &key(),
            None,
            "https://cdn.example.com/",
            &dir.join("out.m4a"),
            &BTreeMap::new(),
            None,
            &options,
        )
        .unwrap_err();
        assert!(err.to_string().contains("concurrency must be between 1 and 8"), "{err}");
    }
    let _ = fs::remove_dir_all(&dir);
}

fn local_http_server(response: &'static str) -> (String, std::thread::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut request = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            let n = stream.read(&mut chunk).unwrap();
            if n == 0 {
                break;
            }
            request.extend_from_slice(&chunk[..n]);
            if request.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        stream.write_all(response.as_bytes()).unwrap();
        stream.flush().unwrap();
        String::from_utf8_lossy(&request).into_owned()
    });
    (format!("http://{addr}/asset"), handle)
}

#[test]
fn ureq_client_http_get_sends_headers_and_parses_response() {
    let (url, handle) = local_http_server(
        "HTTP/1.1 206 Partial Content\r\nContent-Length: 4\r\nConnection: close\r\n\r\nDATA",
    );
    let client = UreqClient::direct();
    let headers = BTreeMap::from([
        ("X-Test".to_string(), "hello".to_string()),
        ("Authorization".to_string(), "Bearer token".to_string()),
    ]);
    let response = client.get(&url, &headers, Some((10, 4))).unwrap();
    assert_eq!(response.status, 206);
    assert_eq!(response.body, b"DATA");
    let request = handle.join().unwrap();
    let lower = request.to_lowercase();
    assert!(lower.starts_with("get /asset http/1.1"), "{request}");
    assert!(lower.contains("range: bytes=10-13"), "{request}");
    assert!(lower.contains("x-test: hello"), "{request}");
    assert!(lower.contains("authorization: bearer token"), "{request}");
}
