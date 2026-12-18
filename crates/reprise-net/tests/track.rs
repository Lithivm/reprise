use std::collections::BTreeMap;
use std::sync::Mutex;

use reprise_net::classic::{
    describe_classic_asset, download_and_decrypt_classic, extract_classic_assets,
    normalize_video_quality, order_classic_assets, parse_dispatch_document, select_classic_asset,
    verify_classic_chunks, ClassicAsset, ClassicChunks, ClassicDownloadOptions, ClassicKey,
};
use reprise_net::http::{HttpGet, HttpError, HttpResponse};
use reprise_net::pipeline::{part_path_for, DownloadOptions, SegmentKey};
use reprise_net::track::{
    collect_key_uris, download_hls_track, quality_candidates, select_variant,
};
use reprise_crypto::m3u8::{parse_master, parse_media};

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

    fn hit_count(&self, url: &str) -> usize {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|call| *call == url)
            .count()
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

fn fixture_dir() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(fixture_dir().join(name)).unwrap_or_else(|e| panic!("read {name}: {e}"))
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "reprise-net-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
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

#[test]
fn classic_asset_selection_and_ordering_match_hiro_rules() {
    let mut hq = ClassicAsset {
        flavor: "HQ".into(),
        url: "https://cdn.example/hq.m4p".into(),
        file_size: Some(100),
        file_extension: "m4p".into(),
        kind: "song".into(),
        ..ClassicAsset::default()
    };
    let lq = ClassicAsset {
        flavor: "LQ".into(),
        url: "https://cdn.example/lq.m4p".into(),
        file_size: Some(50),
        ..ClassicAsset::default()
    };
    let plus = ClassicAsset {
        flavor: "plus".into(),
        url: "https://cdn.example/plus.m4p".into(),
        file_size: Some(200),
        ..ClassicAsset::default()
    };
    let sd = ClassicAsset {
        flavor: "SDMV".into(),
        url: "https://cdn.example/sdmv.m4v".into(),
        file_size: Some(300),
        file_extension: "m4v".into(),
        kind: "music-video".into(),
        ..ClassicAsset::default()
    };
    let hd = ClassicAsset {
        flavor: "HDMV".into(),
        url: "https://cdn.example/hdmv.m4v".into(),
        file_size: Some(400),
        file_extension: "m4v".into(),
        kind: "music-video".into(),
        ..ClassicAsset::default()
    };
    let assets = vec![hq.clone(), lq, plus.clone(), sd.clone(), hd.clone()];

    assert_eq!(select_classic_asset(&assets, None, false).unwrap(), &hq);
    assert_eq!(
        select_classic_asset(&assets, None, true).unwrap().flavor,
        "HDMV"
    );
    assert_eq!(
        select_classic_asset(&assets, Some("sd"), true).unwrap().flavor,
        "SDMV"
    );
    assert_eq!(select_classic_asset(&[sd.clone()], Some("1080p"), true).unwrap().flavor, "SDMV");
    let ordered = order_classic_assets(&assets, None, false).unwrap();
    let urls: Vec<&str> = ordered.iter().map(|a| a.url.as_str()).collect();
    assert_eq!(
        urls,
        vec![
            "https://cdn.example/hq.m4p",
            "https://cdn.example/hdmv.m4v",
            "https://cdn.example/sdmv.m4v",
            "https://cdn.example/plus.m4p",
            "https://cdn.example/lq.m4p",
        ]
    );

    let described = describe_classic_asset(&hd);
    assert_eq!(described.quality_tier, "720p");
    assert_eq!(describe_classic_asset(&hq).quality_tier, "HQ");
    assert_eq!(described.resolution, "1280x720");
    assert_eq!(described.flavor, "HDMV");
    assert_eq!(normalize_video_quality(None).unwrap(), "best");
    assert_eq!(normalize_video_quality(Some("HD")).unwrap(), "720p");
    assert!(normalize_video_quality(Some("8k")).is_err());
    assert!(select_classic_asset(&[], None, false).is_err());

    hq.file_size = None;
    assert_eq!(select_classic_asset(&[hq], None, false).unwrap().flavor, "HQ");
}

#[test]
fn classic_dispatch_plist_extraction_matches_hiro() {
    for name in ["dispatch_sample.plist", "dispatch_sample_binary.plist"] {
        let document = parse_dispatch_document(&fixture(name)).unwrap();
        let assets = extract_classic_assets(&document);
        assert_eq!(assets.len(), 3, "{name}");

        let flavors: Vec<&str> = assets.iter().map(|a| a.flavor.as_str()).collect();
        assert_eq!(flavors, vec!["SDMV", "1080p", "hdmv"]);

        let sdmv = &assets[0];
        assert_eq!(sdmv.url, "https://cdn.example.invalid/sdmv.m4v");
        assert_eq!(sdmv.file_size, Some(1000));
        assert_eq!(sdmv.file_extension, "m4v");
        assert_eq!(sdmv.kind, "music-video");
        assert_eq!(sdmv.md5, "");
        assert_eq!(sdmv.chunks, None);
        assert_eq!(sdmv.artwork_url, "");
        assert_eq!(sdmv.metadata.get("itemName").map(String::as_str), Some("Demo MV"));
        assert_eq!(
            sdmv.sinfs.iter().map(|(id, raw)| (*id, raw.len())).collect::<Vec<_>>(),
            vec![(1, 514), (2, 514)]
        );
        assert!(sdmv.is_video());

        let full = &assets[1];
        assert_eq!(full.md5, "820a4b825350f6a3ef2cd8d5c58319a5");
        assert_eq!(
            full.chunks,
            Some(ClassicChunks {
                chunk_size: 100,
                hashes: vec![
                    "b40e0a384f2d961dabfe48ef03687301".into(),
                    "b40e0a384f2d961dabfe48ef03687301".into(),
                ],
            })
        );

        assert_eq!(select_classic_asset(&assets, Some("best"), true).unwrap().flavor, "1080p");
        assert_eq!(select_classic_asset(&assets, Some("720p"), true).unwrap().flavor, "hdmv");
        assert_eq!(select_classic_asset(&assets, Some("sd"), true).unwrap().flavor, "SDMV");
        assert_eq!(select_classic_asset(&assets, Some("480p"), true).unwrap().flavor, "SDMV");

        let described = describe_classic_asset(&full);
        assert_eq!(described.quality_tier, "1080p");
        assert_eq!(described.resolution, "1920x1080");
        assert_eq!(described.tracks, vec!["video", "audio"]);
        assert!(described.has_chunks);
        assert!(!describe_classic_asset(sdmv).has_chunks);
    }
    assert!(parse_dispatch_document(b"not a plist").is_err());
}

#[test]
fn classic_chunk_verification_reports_md5_and_missing_chunks() {
    let ok = verify_classic_chunks(
        b"abc",
        Some(&ClassicChunks {
            chunk_size: 2,
            hashes: vec![
                "187ef4436122d1cc2f40dc2b92f0eba0".into(),
                "4a8a08f09d37b73795649038408b5f33".into(),
            ],
        }),
        "900150983cd24fb0d6963f7d28e17f72",
        Some(3),
    );
    assert!(ok.ok, "{:?}", ok.errors);
    assert!(ok.md5_checked);
    assert_eq!(ok.chunks_checked, 2);
    assert!(ok.warnings.is_empty());

    let missing = verify_classic_chunks(
        b"abc",
        Some(&ClassicChunks {
            chunk_size: 2,
            hashes: vec![
                "187ef4436122d1cc2f40dc2b92f0eba0".into(),
                "4a8a08f09d37b73795649038408b5f33".into(),
                "00000000000000000000000000000000".into(),
            ],
        }),
        "",
        None,
    );
    assert!(!missing.ok);
    assert!(missing.errors[0].contains("missing chunk 2 at offset 4"), "{:?}", missing.errors);

    let mismatch = verify_classic_chunks(
        b"abc",
        Some(&ClassicChunks {
            chunk_size: 2,
            hashes: vec!["ffffffffffffffffffffffffffffffff".into()],
        }),
        "",
        Some(4),
    );
    assert!(!mismatch.ok);
    assert!(mismatch.errors.iter().any(|e| e.contains("file size mismatch")));
    assert!(mismatch.errors.iter().any(|e| e.contains("chunk 0 MD5 mismatch")));

    let incomplete = verify_classic_chunks(b"abc", Some(&ClassicChunks { chunk_size: 0, hashes: vec![] }), "", None);
    assert!(incomplete.ok);
    assert_eq!(incomplete.warnings.len(), 1);
}

#[test]
fn classic_download_decrypts_matches_fixture_and_cleans_part() {
    let enc = fixture("classic_enc.bin");
    let asset = ClassicAsset {
        flavor: "HQ".into(),
        url: "https://cdn.example/track.m4p".into(),
        file_size: Some(enc.len() as u64),
        file_extension: "m4p".into(),
        kind: "song".into(),
        md5: "d3d14376b0886cafb366e49504077505".into(),
        ..ClassicAsset::default()
    };
    let http = MockHttp::new().route(&asset.url, enc.clone());
    let dir = temp_dir("classic-ok");
    let out = dir.join("track.m4p");
    let result = download_and_decrypt_classic(
        &http,
        &asset,
        &classic_keys(),
        &out,
        &ClassicDownloadOptions {
            faststart: false,
            ..ClassicDownloadOptions::default()
        },
    );
    match result {
        Ok(result) => {
            assert_eq!(std::fs::read(&out).unwrap(), fixture("classic_dec.bin"));
            assert_eq!(result.path, out);
            assert_eq!(result.stats.total_bytes, 1485);
            assert_eq!(result.stats.tracks_decrypted.get("audio"), Some(&3));
            assert_eq!(result.stats.tracks_decrypted.get("video"), Some(&2));
            assert_eq!(result.stats.tracks_decrypted.get("subtitle"), Some(&2));
            assert_eq!(result.chunk_verification.unwrap().actual_size, enc.len());
            assert!(!part_path_for(&out).exists());
            assert!(!result.faststart);
        }
        Err(error) => {
            let _ = std::fs::remove_dir_all(&dir);
            panic!("classic download failed: {error}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn classic_checks_overwrite_integrity_and_removes_part() {
    let enc = fixture("classic_enc.bin");
    let asset = ClassicAsset {
        flavor: "HQ".into(),
        url: "https://cdn.example/track.m4p".into(),
        file_size: Some(enc.len() as u64),
        md5: "d3d14376b0886cafb366e49504077505".into(),
        ..ClassicAsset::default()
    };
    let dir = temp_dir("classic-errors");
    let out = dir.join("exists.m4p");
    std::fs::write(&out, b"keep").unwrap();
    let http = MockHttp::new().route(&asset.url, enc.clone());
    let err = download_and_decrypt_classic(
        &http,
        &asset,
        &classic_keys(),
        &out,
        &ClassicDownloadOptions {
            faststart: false,
            ..ClassicDownloadOptions::default()
        },
    )
    .unwrap_err();
    assert!(err.to_string().contains("already exists"), "{err}");
    assert_eq!(http.hit_count(&asset.url), 0);
    assert_eq!(std::fs::read(&out).unwrap(), b"keep");
    assert!(!part_path_for(&out).exists());

    let fresh = dir.join("corrupt.m4p");
    let mut bad_asset = asset.clone();
    bad_asset.md5 = "deadbeefdeadbeefdeadbeefdeadbeef".into();
    let err = download_and_decrypt_classic(
        &http,
        &bad_asset,
        &classic_keys(),
        &fresh,
        &ClassicDownloadOptions {
            faststart: false,
            ..ClassicDownloadOptions::default()
        },
    )
    .unwrap_err();
    assert!(err.to_string().contains("integrity check failed"), "{err}");
    assert!(!fresh.exists());
    assert!(!part_path_for(&fresh).exists());
    let _ = std::fs::remove_dir_all(&dir);
}

fn master_playlist_text() -> &'static str {
    "#EXTM3U\n\
     #EXT-X-VERSION:7\n\
     #EXT-X-STREAM-INF:BANDWIDTH=256000,CODECS=\"mp4a.40.2\",AUDIO=\"aac\"\n\
     aac/prog.m3u8\n\
     #EXT-X-STREAM-INF:BANDWIDTH=921600,CODECS=\"alac\",AUDIO=\"alac\"\n\
     alac/prog.m3u8\n"
}

fn media_text(key_uri: &str) -> String {
    format!(
        "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:10\n\
         #EXT-X-MAP:URI=\"init.mp4\"\n\
         #EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"{key_uri}\"\n\
         #EXTINF:10,\nseg.mp4\n#EXT-X-ENDLIST\n"
    )
}

#[test]
fn track_orchestration_selects_aac_and_alac_variants() {
    let master_url = "https://cdn.example/music/master.m3u8";
    let http = MockHttp::new()
        .route(master_url, master_playlist_text());
    let master = parse_master(master_playlist_text()).unwrap();
    let candidates = quality_candidates("alac", &["aac", "alac"]);
    assert_eq!(candidates, vec!["alac", "aac"]);
    let (quality, variant) = select_variant(&master, &candidates).unwrap();
    assert_eq!(quality, "alac");
    assert_eq!(variant.uri, "alac/prog.m3u8");
    let missing = quality_candidates("atmos", &["aac"]);
    let (quality, variant) = select_variant(&master, &missing).unwrap();
    assert_eq!(quality, "aac");
    assert!(variant.is_aac());
    assert!(select_variant(&master, &["bogus".to_owned()]).is_err());
    assert_eq!(http.hit_count(master_url), 0);
}

#[test]
fn track_orchestration_downloads_hls_and_resolves_keys_in_order() {
    let master_url = "https://cdn.example/music/master.m3u8";
    let variant_url = "https://cdn.example/music/alac/prog.m3u8";
    let init_url = "https://cdn.example/music/alac/init.mp4";
    let segment_url = "https://cdn.example/music/alac/seg.mp4";
    let key1 = "https://cdn.example/music/alac/key1";
    let key2 = "https://cdn.example/music/alac/key2";
    let media = format!(
        "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:10\n\
         #EXT-X-MAP:URI=\"init.mp4\"\n\
         #EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"{key1}\"\n\
         #EXTINF:10,\nseg.mp4\n\
         #EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"{key2}\"\n\
         #EXTINF:10,\nseg.mp4\n#EXT-X-ENDLIST\n"
    );
    let http = MockHttp::new()
        .route(master_url, master_playlist_text())
        .route(variant_url, media.clone())
        .route(init_url, fixture("init.bin"))
        .route(segment_url, fixture("segment.bin"));
    let parsed_media = parse_media(&media).unwrap();
    assert_eq!(collect_key_uris(&parsed_media), vec![key1, key2]);
    assert!(collect_key_uris(&parse_media(&media_text("")).unwrap()).is_empty());

    let dir = temp_dir("track-ok");
    let out = dir.join("song.m4a");
    let mut seen_keys = Vec::new();
    let result = download_hls_track(
        &http,
        master_url,
        &out,
        &BTreeMap::new(),
        "alac",
        &["aac", "alac"],
        |uri| {
            seen_keys.push(uri.to_owned());
            Ok(SegmentKey {
                key: (0u8..16).collect(),
                iv: None,
            })
        },
        &DownloadOptions {
            faststart: false,
            ..DownloadOptions::default()
        },
    )
    .unwrap_or_else(|error| {
        let _ = std::fs::remove_dir_all(&dir);
        panic!("track download failed: {error}");
    });
    assert_eq!(seen_keys, vec![key1, key2]);
    assert_eq!(result.quality, "alac");
    assert_eq!(result.variant_uri, "alac/prog.m3u8");
    assert_eq!(result.variant_url, variant_url);
    assert_eq!(result.key_uris, vec![key1, key2]);
    assert_eq!(result.variant.codecs, "alac");
    assert_eq!(result.path, out);
    assert_eq!(http.hit_count(master_url), 1);
    assert_eq!(http.hit_count(variant_url), 1);
    assert_eq!(http.hit_count(init_url), 1);
    assert_eq!(http.hit_count(segment_url), 2);
    assert!(out.exists());
    assert!(!part_path_for(&out).exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn track_orchestration_errors_without_key_uri() {
    let master_url = "https://cdn.example/music/master.m3u8";
    let variant_url = "https://cdn.example/music/aac/prog.m3u8";
    let http = MockHttp::new()
        .route(master_url, master_playlist_text())
        .route(
            variant_url,
            "#EXTM3U\n#EXT-X-TARGETDURATION:10\n#EXTINF:10,\nseg.mp4\n#EXT-X-ENDLIST\n",
        );
    let dir = temp_dir("track-nokey");
    let out = dir.join("song.m4a");
    let err = download_hls_track(
        &http,
        master_url,
        &out,
        &BTreeMap::new(),
        "aac",
        &[],
        |uri| panic!("should not resolve key {uri}"),
        &DownloadOptions {
            faststart: false,
            ..DownloadOptions::default()
        },
    )
    .unwrap_err();
    assert!(err.to_string().contains("no key URI"), "{err}");
    assert!(!out.exists());
    let _ = std::fs::remove_dir_all(&dir);
}
