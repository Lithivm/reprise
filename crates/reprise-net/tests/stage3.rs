use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use reprise_crypto::m3u8::Variant;
use reprise_net::certs::{extra_trust_anchors_pem, is_apple_gsa_host, APPLE_ROOT_CA_G3_PEM, APPLE_ROOT_CA_PEM};
use reprise_net::classic::ClassicAsset;
use reprise_net::http::{HttpGet, HttpError, HttpResponse};
use reprise_net::log::{
    format_bytes, format_error, mask_dsid, redact_text, sanitize_url, REDACTED,
};
use reprise_net::net::{parse_http_date, Clock, HttpClient};
use reprise_net::tokens::{parse_developer_token, parse_js_asset, scrape_developer_token};
use reprise_net::urls::{
    format_content_tag, format_disc_dir_name, format_dir_name, format_track_filename, parse_link,
    parse_track_selection, read_batch_file, sanitize_filename, select_collection_stream_tags,
    select_tracks, stream_template_rank, stream_template_tags, template_uses_deferred_fields,
    template_uses_stream_fields, validate_disc_dir_template, validate_dir_template,
    validate_name_template, validate_quality, validate_quality_priority, validate_template_tag,
    validate_video_quality, dir_render_options, TrackFormatOptions,
    DEFAULT_DIR_TEMPLATE, DEFAULT_NAME_TEMPLATE,
};
use serde_json::json;

#[test]
fn certs_host_matching_and_bundled_anchors() {
    assert!(is_apple_gsa_host("gsa.apple.com"));
    assert!(is_apple_gsa_host("GSA.APPLE.COM."));
    assert!(is_apple_gsa_host("gsas.apple.com"));
    assert!(is_apple_gsa_host("sub.gsa.apple.com"));
    assert!(is_apple_gsa_host("gsd.apple.com"));
    assert!(is_apple_gsa_host("sub.gsd.apple.com"));
    assert!(!is_apple_gsa_host("notgsa.apple.com"));
    assert!(!is_apple_gsa_host("notgsd.apple.com"));
    assert!(!is_apple_gsa_host("gsa.apple.com.evil.com"));
    assert!(!is_apple_gsa_host("gsd.apple.com.evil.com"));
    assert!(!is_apple_gsa_host("init.itunes.apple.com"));
    assert!(APPLE_ROOT_CA_PEM.starts_with("-----BEGIN CERTIFICATE-----\n"));
    assert!(APPLE_ROOT_CA_G3_PEM.contains("END CERTIFICATE"));
    let combined = extra_trust_anchors_pem();
    assert_eq!(combined.matches("BEGIN CERTIFICATE").count(), 2);
}

struct StaticHttp {
    page: HttpResponse,
    asset: HttpResponse,
    requests: Arc<std::sync::Mutex<Vec<String>>>,
}

impl HttpGet for StaticHttp {
    fn get(
        &self,
        url: &str,
        _headers: &BTreeMap<String, String>,
        _range: Option<(u64, u64)>,
    ) -> Result<HttpResponse, HttpError> {
        self.requests.lock().unwrap().push(url.to_owned());
        if url == reprise_net::tokens::AMP_WEB {
            Ok(self.page.clone())
        } else {
            Ok(self.asset.clone())
        }
    }
}

#[test]
fn tokens_parse_and_scrape() {
    let html = r#"<html><script src="/assets/index~abcdef12.js"></script></html>"#;
    assert_eq!(parse_js_asset(html).unwrap(), "/assets/index~abcdef12.js");
    assert!(parse_js_asset("<html></html>").is_err());
    let js = r#"var t="eyJhbGciOiJFUzI1NiJ9.eyJpc3MiOiJhbXAtYXBpIn0.c2lnbmF0dXJlX2hlcmU";"#;
    let token = parse_developer_token(js).unwrap();
    assert!(token.starts_with("eyJ"));
    assert_eq!(token.matches('.').count(), 2);
    assert!(parse_developer_token("var x = 1;").is_err());

    let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let http = StaticHttp {
        page: HttpResponse {
            status: 200,
            body: html.as_bytes().to_vec(),
            headers: Vec::new(),
        },
        asset: HttpResponse {
            status: 200,
            body: js.as_bytes().to_vec(),
            headers: Vec::new(),
        },
        requests: requests.clone(),
    };
    let scraped = scrape_developer_token(&http).unwrap();
    assert_eq!(scraped, token);
    let seen = requests.lock().unwrap().clone();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[1], "https://music.apple.com/assets/index~abcdef12.js");
}

struct FlakyHttp {
    attempts: AtomicUsize,
    error: &'static str,
    successes: usize,
    header: &'static str,
    value: &'static str,
}

impl HttpGet for FlakyHttp {
    fn get(
        &self,
        _url: &str,
        _headers: &BTreeMap<String, String>,
        _range: Option<(u64, u64)>,
    ) -> Result<HttpResponse, HttpError> {
        let attempt = self.attempts.fetch_add(1, Ordering::SeqCst);
        if attempt >= self.successes {
            Ok(HttpResponse {
                status: 200,
                body: b"ok".to_vec(),
                headers: vec![(self.header.to_owned(), self.value.to_owned())],
            })
        } else {
            Err(HttpError::new(self.error))
        }
    }
}

#[test]
fn http_date_and_clock_sync() {
    let expected = 784_111_777.0;
    assert_eq!(parse_http_date("Sun, 06 Nov 1994 08:49:37 GMT"), Some(expected));
    assert_eq!(parse_http_date("Sunday, 06-Nov-94 08:49:37 GMT"), Some(expected));
    assert_eq!(parse_http_date("Sun Nov  6 08:49:37 1994"), Some(expected));
    assert_eq!(parse_http_date("not a date"), None);

    let clock = Clock::default();
    assert_eq!(clock.offset(), 0.0);
    let same = clock.update_from_headers(&[("Date".to_owned(), "Sun, 06 Nov 1994 08:49:37 GMT".to_owned())]);
    let now_unix = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs_f64();
    assert!((same - (expected - now_unix)).abs() < 5.0);
    assert!((clock.now() - expected).abs() < 5.0);
    let before = clock.offset();
    assert_eq!(clock.update_from_headers(&[("X-Test".to_owned(), "1".to_owned())]), before);
}

#[test]
fn http_client_retries_get_with_merged_headers_and_clock() {
    let flaky = FlakyHttp {
        attempts: AtomicUsize::new(0),
        error: "connect timeout",
        successes: 2,
        header: "Date",
        value: "Sun, 06 Nov 1994 08:49:37 GMT",
    };
    let client = HttpClient::with_options(flaky, "TestAgent/1.0", Clock::default(), 3, 0.0);
    let mut headers = BTreeMap::new();
    headers.insert("Accept".to_owned(), "application/json".to_owned());
    let response = client.get("https://example.test/x", &headers, None).unwrap();
    assert_eq!(response.status, 200);
    assert_eq!(client.inner().attempts.load(Ordering::SeqCst), 3);
    assert!((client.clock.now() - 784_111_777.0).abs() < 5.0);

    let ssl = FlakyHttp {
        attempts: AtomicUsize::new(0),
        error: "certificate verify failed",
        successes: usize::MAX,
        header: "Date",
        value: "",
    };
    let client = HttpClient::with_options(ssl, "TestAgent/1.0", Clock::default(), 3, 0.0);
    assert!(client.get("https://example.test/x", &BTreeMap::new(), None).is_err());
    assert_eq!(client.inner().attempts.load(Ordering::SeqCst), 1);
}

#[test]
fn log_sanitize_url_and_redact_text() {
    let url = "https://alice:s3cr3t@play.example.com/path/track.m3u8?adamId=12345&token=eyJhbGciOiJFUzI1NiJ9.abcdef1234567890.sig1234567890&dsid=98765432109&cookie=mz_at0-abc&a=opaque_secret_val&quality=alac#frag=1";
    let cleaned = sanitize_url(url);
    for secret in [
        "alice",
        "s3cr3t",
        "eyJhbGci",
        "98765432109",
        "mz_at0-abc",
        "opaque_secret_val",
        "frag=1",
    ] {
        assert!(!cleaned.contains(secret), "{secret} leaked in {cleaned}");
    }
    assert!(cleaned.contains("adamId=12345"));
    assert!(cleaned.contains("quality=alac"));
    assert!(cleaned.contains(&format!("token={REDACTED}")));
    assert!(cleaned.contains(&format!("dsid={REDACTED}")));

    let long_opaque = "AbCdEf0123456789GhIjKlMnOpQrStUvWxYz9988";
    let url = format!(
        "https://cdn.example.com/hdnts=exp=1700000~hmac=0123456789abcdef0123456789abcdef/a.m4s?sig_v=1&blob={long_opaque}"
    );
    let cleaned = sanitize_url(&url);
    assert!(!cleaned.contains("0123456789abcdef0123456789abcdef"));
    assert!(!cleaned.contains(long_opaque));
    assert!(cleaned.contains(REDACTED));

    let jwt_val = "eyJhbGciOiJFUzI1NiJ9.payload12345678.signature987654";
    let sample = format!(
        "Authorization: Bearer {jwt_val} | Cookie: mz_at0-123=secretval; X-Dsid=112233445566 passwordToken=\"pt_super_secret\" dsid=112233445566 adsid=001234-abcd-9999 media-user-token=Atza|IwEBIsecret pet=PET-9999999999 sbsync=AAAA1111BBBB"
    );
    let redacted = redact_text(&sample);
    for secret in [
        jwt_val,
        "mz_at0-123=secretval",
        "pt_super_secret",
        "112233445566",
        "001234-abcd-9999",
        "Atza|IwEBIsecret",
        "PET-9999999999",
        "AAAA1111BBBB",
    ] {
        assert!(!redacted.contains(secret), "{secret} leaked in {redacted}");
    }
    assert!(redacted.contains(REDACTED));

    assert_eq!(mask_dsid(Some("123456789012")), "***9012");
    assert_eq!(mask_dsid(Some("123")), REDACTED);
    assert_eq!(mask_dsid(Some("")), "");
    assert!(redact_text("login saved dsid=***9012").contains("dsid=***9012"));
    assert!(!redact_text("login saved dsid=123456789012").contains("123456789012"));

    assert_eq!(format_bytes(512), "512 B");
    assert_eq!(format_bytes(2048), "2.00 KiB");
    assert_eq!(format_bytes(3 * 1024 * 1024), "3.00 MiB");
    assert_eq!(
        format_error("Missing config.", Some("run `hiro login`")),
        "Missing config. Next: run `hiro login`"
    );
}

#[test]
fn urls_parse_store_links() {
    let base = "https://music.apple.com";
    let album = parse_link(&format!("{base}/us/album/whenever-you-need-somebody/1624945511")).unwrap();
    assert_eq!(album.kind, "album");
    assert_eq!(album.resource_id, "1624945511");
    assert_eq!(album.storefront.as_deref(), Some("us"));

    let with_track = parse_link(&format!("{base}/us/album/x/1624945511?i=1624945512")).unwrap();
    assert_eq!(with_track.track_id.as_deref(), Some("1624945512"));

    let song = parse_link(&format!("{base}/jp/song/you-move-me/1624945520")).unwrap();
    assert_eq!(song.kind, "song");
    assert_eq!(song.resource_id, "1624945520");

    let playlist = parse_link(&format!(
        "{base}/us/playlist/essentials/pl.3950454ced8c45a3b0cc693c2a7db97b"
    ))
    .unwrap();
    assert_eq!(playlist.kind, "playlist");
    assert!(playlist.resource_id.starts_with("pl."));

    let video = parse_link(&format!("{base}/us/music-video/something/1234567")).unwrap();
    assert_eq!(video.kind, "music-video");

    let station = parse_link(&format!("{base}/us/station/x/12345")).unwrap();
    assert_eq!(station.kind, "station");
    assert_eq!(station.resource_id, "ra.12345");

    let isrc = parse_link("isrc:USRC17607839").unwrap();
    assert_eq!(isrc.kind, "isrc");
    assert_eq!(isrc.resource_id, "USRC17607839");

    // 百分号编码的标题段（hiro 标题 slug 允许任意非 / 字符，如中文专辑名）。
    let encoded =
        parse_link(&format!("{base}/cn/album/%E5%8D%81%E7%A8%AE%E5%AE%9D%E7%8E%89/1526052358"))
            .unwrap();
    assert_eq!(encoded.kind, "album");
    assert_eq!(encoded.resource_id, "1526052358");
    assert_eq!(encoded.storefront.as_deref(), Some("cn"));

    assert!(parse_link("https://example.com/us/album/x/1").is_err());
    assert!(parse_link("ftp://music.apple.com/us/album/x/1").is_err());
    assert!(parse_link(&format!("{base}/us/album/x/notanid")).is_err());
    assert!(parse_link(&format!("{base}/us/station/xyz")).is_err());
    assert!(parse_link("isrc:bad").is_err());
}

#[test]
fn urls_track_selection_and_validators() {
    let selection = parse_track_selection("1,3,5-7").unwrap();
    assert!(selection.contains(&1));
    assert!(selection.contains(&3));
    assert!(selection.contains(&7));
    assert_eq!(selection.len(), 5);
    assert!(parse_track_selection("").is_err());
    assert!(parse_track_selection("0").is_err());
    assert!(parse_track_selection("4-2").is_err());
    assert!(parse_track_selection("a").is_err());
    let items = vec!["a", "b", "c", "d"];
    assert_eq!(select_tracks(&items, Some("2,4")).unwrap(), vec!["b", "d"]);
    assert_eq!(select_tracks(&items, None).unwrap(), items);
    assert!(select_tracks(&items, Some("9")).is_err());

    assert_eq!(validate_quality("ALAC").unwrap(), "alac");
    assert_eq!(validate_quality("audio-alac-stereo-192000-24").unwrap(), "audio-alac-stereo-192000-24");
    assert!(validate_quality("wav").is_err());
    assert_eq!(validate_video_quality("hdmv").unwrap(), "720p");
    assert_eq!(validate_video_quality("FHD").unwrap(), "1080p");
    assert!(validate_video_quality("240p").is_err());
    assert_eq!(
        validate_quality_priority("alac,aac alac").unwrap(),
        vec!["alac".to_owned(), "aac".to_owned()]
    );

    assert!(validate_name_template(DEFAULT_NAME_TEMPLATE).is_ok());
    assert!(validate_name_template("").is_err());
    assert!(validate_name_template("../x").is_err());
    assert!(validate_name_template("{unknown}").is_err());
    assert!(validate_name_template("{title").is_err());
    assert!(validate_dir_template(DEFAULT_DIR_TEMPLATE).is_ok());
    assert!(validate_dir_template("/abs").is_err());
    assert!(validate_dir_template("a/../b").is_err());
    assert!(validate_dir_template("a\\b").is_err());
    assert_eq!(validate_disc_dir_template("CD{disc}").unwrap(), "CD{disc}");
    assert_eq!(validate_disc_dir_template("  ").unwrap(), "");
    assert!(validate_disc_dir_template("CD".to_owned().as_str()).is_err());
    assert!(validate_disc_dir_template("{other}").is_err());

    assert_eq!(sanitize_filename(" a:b*c?d ", 180), "a_b_c_d");
    assert_eq!(sanitize_filename("CON", 180), "CON_");
    assert_eq!(sanitize_filename("a   b", 180), "a b");
    assert_eq!(sanitize_filename("abcdef", 4), "abcd");
    assert_eq!(validate_template_tag(" [E] ", "tag").unwrap(), "[E]");
    assert!(validate_template_tag("..", "tag").is_err());
    assert!(validate_template_tag("a/b", "tag").is_err());
    assert_eq!(
        format_content_tag("explicit", true, "[E]", "[C]", "[M]").unwrap(),
        "[M] [E]"
    );
    assert_eq!(
        format_content_tag("clean", false, "[E]", "[C]", "[M]").unwrap(),
        "[C]"
    );
    assert!(template_uses_stream_fields(Some("{codec}/{title}")));
    assert!(!template_uses_stream_fields(Some("{title}")));
    assert!(template_uses_deferred_fields(Some("{tag}")));
}

#[test]
fn urls_template_rendering() {
    let track = json!({
        "title": "Some: Title",
        "artist": "Artist",
        "album": "Album",
        "album_artist": "Album Artist",
        "track_number": 3,
        "disc_number": 2,
        "disc_total": 2,
        "track_total": 10,
        "kind": "songs",
        "content_rating": "explicit",
        "is_apple_digital_master": true,
        "album_content_rating": "clean",
        "album_is_apple_digital_master": true,
        "playlist": "My Playlist",
        "playlistCuratorName": "Curator"
    });
    let file = format_track_filename(&track, &TrackFormatOptions::default()).unwrap();
    assert_eq!(file, "2-03 Some_ Title.m4a");

    let mut options = TrackFormatOptions {
        template: "{playlist_index:02d}. {artist} - {title} {tag}",
        playlist_index: Some(4),
        ..TrackFormatOptions::default()
    };
    let file = format_track_filename(&track, &options).unwrap();
    assert_eq!(file, "04. Artist - Some_ Title [M] [E].m4a");
    options.template = "{artist} - {title}";
    options.ext = Some("mp4");
    assert_eq!(format_track_filename(&track, &options).unwrap(), "Artist - Some_ Title.mp4");

    let dir = format_dir_name(&track, DEFAULT_DIR_TEMPLATE, &dir_render_options()).unwrap();
    assert_eq!(dir, "Album Artist/Album");
    let playlist_dir = format_dir_name(
        &track,
        "playlists/{playlist}",
        &dir_render_options(),
    )
    .unwrap();
    assert_eq!(playlist_dir, "playlists/My Playlist");
    assert_eq!(format_disc_dir_name(&track, "CD{disc}").unwrap(), "CD2");

    let mut variant = Variant::default();
    variant.codecs = "alac".to_owned();
    variant.audio = "audio-alac-stereo-192000-24".to_owned();
    variant.bandwidth = 1_200_000;
    let (codec, quality) = stream_template_tags(Some(&variant), None);
    assert_eq!(codec, "ALAC");
    assert_eq!(quality, "24-bit 192kHz");

    let mut video = Variant::default();
    video.codecs = "hvc1.1.6.L93.B0".to_owned();
    video.resolution = "1920x1080".to_owned();
    let (codec, quality) = stream_template_tags(Some(&video), None);
    assert_eq!(codec, "HEVC");
    assert_eq!(quality, "1080p");
    assert!(stream_template_rank(Some(&video), None, 0) > stream_template_rank(None, None, 0));

    let classic = ClassicAsset {
        flavor: "1080p".to_owned(),
        kind: "video".to_owned(),
        file_extension: "m4v".to_owned(),
        file_size: Some(1000),
        ..ClassicAsset::default()
    };
    let (codec, quality) = stream_template_tags(None, Some(&classic));
    assert_eq!(codec, "AVC");
    assert_eq!(quality, "1080p");

    let tags = select_collection_stream_tags(vec![
        (vec![1, 0], "AAC".to_owned(), "256kbps".to_owned()),
        (vec![2, 0], "ALAC".to_owned(), "24-bit 96kHz".to_owned()),
        (vec![3, 0], String::new(), String::new()),
    ]);
    assert_eq!(tags, ("ALAC".to_owned(), "24-bit 96kHz".to_owned()));
}

#[test]
fn urls_read_batch_file() {
    let dir = std::env::temp_dir().join(format!("reprise-batch-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("list.txt");
    std::fs::write(&path, "# comment\n\nhttps://music.apple.com/us/album/a/1\nhttps://music.apple.com/us/song/b/2\n").unwrap();
    let urls = read_batch_file(&path).unwrap();
    assert_eq!(urls.len(), 2);
    let empty = dir.join("empty.txt");
    std::fs::write(&empty, "# only comment\n").unwrap();
    assert!(read_batch_file(&empty).is_err());
    assert!(read_batch_file(dir.join("missing.txt")).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}
