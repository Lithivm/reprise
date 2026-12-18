use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::thread;

use reprise_auth::live::{
    cover_cache, fetch_amp_lyrics, fetch_artwork, fetch_artwork_cached, format_artwork_url,
    lyrics_sidecar_name, parse_ttml, parse_ttml_lyrics, render_lyrics, validate_artwork_format,
    ArtworkOptions, ArtworkSize, CoverCache, ARTWORK_FORMATS, DEFAULT_ARTWORK_FORMAT,
    DEFAULT_ARTWORK_SIZE, LYRICS_FORMATS,
};
use reprise_net::{HttpGet, HttpError, HttpResponse};
use serde_json::json;

const FAKE_JPEG: &[u8] = b"\xff\xd8\xff\xe0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";
const FAKE_PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";

type Handler = Box<dyn Fn(&str, &BTreeMap<String, String>) -> HttpResponse + Send + Sync>;

struct MockHttp {
    handler: Handler,
    seen: Mutex<Vec<(String, BTreeMap<String, String>)>>,
}

impl MockHttp {
    fn new<F>(handler: F) -> Self
    where
        F: Fn(&str, &BTreeMap<String, String>) -> HttpResponse + Send + Sync + 'static,
    {
        Self {
            handler: Box::new(handler),
            seen: Mutex::new(Vec::new()),
        }
    }

    fn seen(&self) -> Vec<(String, BTreeMap<String, String>)> {
        self.seen.lock().unwrap().clone()
    }
}

impl HttpGet for MockHttp {
    fn get(
        &self,
        url: &str,
        headers: &BTreeMap<String, String>,
        _range: Option<(u64, u64)>,
    ) -> Result<HttpResponse, HttpError> {
        self.seen
            .lock()
            .unwrap()
            .push((url.to_owned(), headers.clone()));
        Ok((self.handler)(url, headers))
    }
}

fn response(status: u16, body: Vec<u8>, content_type: &str) -> HttpResponse {
    let mut headers = Vec::new();
    if !content_type.is_empty() {
        headers.push(("Content-Type".to_owned(), content_type.to_owned()));
    }
    HttpResponse {
        status,
        body,
        headers,
    }
}

fn opts(size: ArtworkSize, artwork_format: &str, variant: &str) -> ArtworkOptions {
    ArtworkOptions {
        size,
        artwork_format: artwork_format.to_owned(),
        variant: variant.to_owned(),
        ..ArtworkOptions::default()
    }
}

#[test]
fn artwork_format_validation() {
    assert_eq!(DEFAULT_ARTWORK_FORMAT, "jpg");
    assert_eq!(ARTWORK_FORMATS, ["jpg", "png"]);
    assert_eq!(DEFAULT_ARTWORK_SIZE, 5000);
    for (raw, expected) in [
        ("jpg", "jpg"),
        ("JPG", "jpg"),
        ("jpeg", "jpg"),
        (" JPEG ", "jpg"),
        ("png", "png"),
        (" PNG ", "png"),
    ] {
        assert_eq!(validate_artwork_format(raw).unwrap(), expected);
    }
    for bad in ["webp", "gif", "bmp", "", "   "] {
        assert!(validate_artwork_format(bad).is_err());
    }
}

#[test]
fn format_artwork_url_rewrites_formats_and_preserves_parent_path() {
    let cases: Vec<(&str, &str, ArtworkOptions, &str)> = vec![
        (
            "placeholder_png",
            "https://is1-ssl.mzstatic.com/image/thumb/x/cover.rgb.jpg/{w}x{h}bb.{f}",
            opts(ArtworkSize::Pixels(600), "png", ""),
            "https://is1-ssl.mzstatic.com/image/thumb/x/cover.rgb.jpg/600x600bb.png",
        ),
        (
            "literal_jpg_template_to_png",
            "https://is1-ssl.mzstatic.com/image/thumb/Music115/006025.rgb.jpg/{w}x{h}bb.jpg",
            opts(ArtworkSize::Pixels(600), "png", ""),
            "https://is1-ssl.mzstatic.com/image/thumb/Music115/006025.rgb.jpg/600x600bb.png",
        ),
        (
            "literal_jpg_with_query_to_png",
            "https://is1-ssl.mzstatic.com/image/thumb/x/{w}x{h}cc.jpg?foo=1#bar",
            opts(ArtworkSize::Pixels(1000), "png", ""),
            "https://is1-ssl.mzstatic.com/image/thumb/x/1000x1000cc.png?foo=1#bar",
        ),
        (
            "lookup_concrete_jpg_to_png",
            "https://is1-ssl.mzstatic.com/image/thumb/x/006025.rgb.jpg/100x100bb.jpg",
            opts(ArtworkSize::Pixels(600), "png", ""),
            "https://is1-ssl.mzstatic.com/image/thumb/x/006025.rgb.jpg/600x600bb.png",
        ),
        (
            "lookup_concrete_png_to_jpg_via_jpeg_alias",
            "https://is1-ssl.mzstatic.com/image/thumb/x/100x100bb.png",
            opts(ArtworkSize::Pixels(600), "jpeg", ""),
            "https://is1-ssl.mzstatic.com/image/thumb/x/600x600bb.jpg",
        ),
        (
            "max_variant_template_png",
            "https://is1-ssl.mzstatic.com/image/thumb/x/{w}x{h}bb.{f}",
            opts(ArtworkSize::Max, "png", ""),
            "https://is1-ssl.mzstatic.com/image/thumb/x/10000x0w-999.png",
        ),
        (
            "max_variant_lookup_png",
            "https://is1-ssl.mzstatic.com/image/thumb/x/100x100bb.jpg",
            opts(ArtworkSize::Pixels(5000), "png", "max"),
            "https://is1-ssl.mzstatic.com/image/thumb/x/10000x0w-999.png",
        ),
        (
            "original_variant_unchanged",
            "https://is1-ssl.mzstatic.com/image/thumb/x/600x600bb.jpg",
            opts(ArtworkSize::Pixels(5000), "png", "original"),
            "https://a5.mzstatic.com/us/r1000/0/x",
        ),
        (
            "static_non_template_url_unchanged",
            "https://cdn.example/cover.jpg",
            opts(ArtworkSize::Pixels(600), "png", ""),
            "https://cdn.example/cover.jpg",
        ),
    ];
    for (label, template, options, expected) in cases {
        assert_eq!(
            format_artwork_url(template, &options).unwrap(),
            expected,
            "{label}"
        );
    }
    assert!(format_artwork_url("", &opts(ArtworkSize::Pixels(5000), "webp", "")).is_err());
    assert_eq!(
        format_artwork_url("", &opts(ArtworkSize::Max, "jpg", "")).unwrap(),
        ""
    );
}

#[test]
fn format_artwork_url_max_width_and_height_cap() {
    let options = ArtworkOptions {
        size: ArtworkSize::Pixels(1200),
        max_width: 500,
        max_height: 800,
        ..ArtworkOptions::default()
    };
    assert_eq!(
        format_artwork_url("https://img/{w}x{h}.jpg", &options).unwrap(),
        "https://img/500x800.jpg"
    );
}

#[test]
fn fetch_artwork_detects_jpeg_and_png_and_sends_accept_header() {
    let jpeg_http = MockHttp::new(|_url, _headers| {
        response(200, FAKE_JPEG.to_vec(), "image/jpeg")
    });
    let got = fetch_artwork(
        &jpeg_http,
        "https://img/{w}x{h}.jpg",
        &ArtworkOptions::default(),
    )
    .unwrap();
    assert_eq!(got, Some((FAKE_JPEG.to_vec(), "image/jpeg".to_owned())));
    let headers = &jpeg_http.seen()[0].1;
    assert_eq!(headers.get("Accept").unwrap(), "image/*");

    let png_http = MockHttp::new(|_url, _headers| response(200, FAKE_PNG.to_vec(), ""));
    let got_png = fetch_artwork(
        &png_http,
        "https://img/{w}x{h}.png",
        &opts(ArtworkSize::Pixels(5000), "png", ""),
    )
    .unwrap();
    assert_eq!(got_png, Some((FAKE_PNG.to_vec(), "image/png".to_owned())));

    let missing = MockHttp::new(|_url, _headers| response(404, b"no".to_vec(), ""));
    assert_eq!(
        fetch_artwork(&missing, "https://img/{w}x{h}.jpg", &ArtworkOptions::default()).unwrap(),
        None
    );
}

#[test]
fn fetch_artwork_falls_back_and_preserves_png_format() {
    let http = MockHttp::new(|url, _headers| {
        if url.contains("10000x0w-999") || url.contains("a5.mzstatic.com") {
            response(404, Vec::new(), "")
        } else {
            response(200, FAKE_PNG.to_vec(), "image/png")
        }
    });
    let template = "https://is1-ssl.mzstatic.com/image/thumb/x/{w}x{h}bb.jpg";
    assert_eq!(
        fetch_artwork(&http, template, &opts(ArtworkSize::Max, "png", "")).unwrap(),
        Some((FAKE_PNG.to_vec(), "image/png".to_owned()))
    );
    assert_eq!(
        http.seen().into_iter().map(|(url, _)| url).collect::<Vec<_>>(),
        vec![
            "https://is1-ssl.mzstatic.com/image/thumb/x/10000x0w-999.png".to_owned(),
            "https://is1-ssl.mzstatic.com/image/thumb/x/5000x5000bb.png".to_owned(),
        ]
    );

    let http = MockHttp::new(|url, _headers| {
        if url.contains("10000x0w-999") || url.contains("a5.mzstatic.com") {
            response(404, Vec::new(), "")
        } else {
            response(200, FAKE_JPEG.to_vec(), "image/jpeg")
        }
    });
    assert_eq!(
        fetch_artwork(&http, template, &opts(ArtworkSize::Pixels(5000), "jpg", "original")).unwrap(),
        Some((FAKE_JPEG.to_vec(), "image/jpeg".to_owned()))
    );
    assert_eq!(
        http.seen().into_iter().map(|(url, _)| url).collect::<Vec<_>>(),
        vec![
            "https://a5.mzstatic.com/us/r1000/0/x".to_owned(),
            "https://is1-ssl.mzstatic.com/image/thumb/x/5000x5000bb.jpg".to_owned(),
        ]
    );
}

#[test]
fn cover_cache_sequential_lookup_fetches_once() {
    let http = MockHttp::new(|_url, _headers| response(200, FAKE_JPEG.to_vec(), "image/jpeg"));
    let cache = CoverCache::new(64);
    let options = opts(ArtworkSize::Pixels(600), "jpg", "");
    let first = cache
        .get(&http, "https://img.example/{w}x{h}.jpg", &options)
        .unwrap();
    let second = cache
        .get(&http, "https://img.example/{w}x{h}.jpg", &options)
        .unwrap();
    assert_eq!(first, Some((FAKE_JPEG.to_vec(), "image/jpeg".to_owned())));
    assert_eq!(second, first);
    assert_eq!(http.seen().len(), 1);
    assert_eq!(
        http.seen()[0].0,
        "https://img.example/600x600.jpg"
    );
    let stats = cache.stats();
    assert_eq!((stats.hits, stats.misses, stats.entries), (1, 0, 1));
}

#[test]
fn cover_cache_separates_png_and_deduplicates_jpeg_alias() {
    let fetch_count = Arc::new(AtomicUsize::new(0));
    let counter = fetch_count.clone();
    let http = MockHttp::new(move |url, _headers| {
        counter.fetch_add(1, Ordering::SeqCst);
        if url.ends_with(".png") {
            response(200, FAKE_PNG.to_vec(), "image/png")
        } else {
            response(200, FAKE_JPEG.to_vec(), "image/jpeg")
        }
    });
    let cache = CoverCache::new(64);
    let template = "https://img.example/{w}x{h}bb.jpg";
    assert_eq!(
        cache
            .get(&http, template, &opts(ArtworkSize::Pixels(600), "jpg", ""))
            .unwrap(),
        Some((FAKE_JPEG.to_vec(), "image/jpeg".to_owned()))
    );
    assert_eq!(
        cache
            .get(&http, template, &opts(ArtworkSize::Pixels(600), "jpeg", ""))
            .unwrap(),
        Some((FAKE_JPEG.to_vec(), "image/jpeg".to_owned()))
    );
    assert_eq!(
        cache
            .get(&http, template, &opts(ArtworkSize::Pixels(600), "png", ""))
            .unwrap(),
        Some((FAKE_PNG.to_vec(), "image/png".to_owned()))
    );
    assert_eq!(
        http.seen().into_iter().map(|(url, _)| url).collect::<Vec<_>>(),
        vec![
            "https://img.example/600x600bb.jpg".to_owned(),
            "https://img.example/600x600bb.png".to_owned(),
        ]
    );
    assert_eq!(cache.len(), 2);
    assert_eq!(cache.stats().misses, 0);
    cache.clear();
    assert_eq!(cache.len(), 0);
}

#[test]
fn cover_cache_caches_misses_and_distinct_sizes_and_evicts() {
    let http = MockHttp::new(|_url, _headers| response(404, Vec::new(), ""));
    let cache = CoverCache::new(8);
    let options = ArtworkOptions::default();
    assert_eq!(
        cache
            .get(&http, "https://img.example/{w}x{h}.jpg", &options)
            .unwrap(),
        None
    );
    assert_eq!(
        cache
            .get(&http, "https://img.example/{w}x{h}.jpg", &options)
            .unwrap(),
        None
    );
    assert_eq!(http.seen().len(), 1);
    assert_eq!(cache.stats().misses, 1);

    let http = MockHttp::new(|_url, _headers| response(200, FAKE_JPEG.to_vec(), "image/jpeg"));
    let cache = CoverCache::new(2);
    for size in [300, 900, 1200] {
        cache
            .get(
                &http,
                "https://img.example/{w}x{h}.jpg",
                &opts(ArtworkSize::Pixels(size), "jpg", ""),
            )
            .unwrap();
    }
    assert_eq!(http.seen().len(), 3);
    assert_eq!(cache.len(), 2);
    // The oldest entry (300) was evicted, so requesting it fetches again.
    cache
        .get(
            &http,
            "https://img.example/{w}x{h}.jpg",
            &opts(ArtworkSize::Pixels(300), "jpg", ""),
        )
        .unwrap();
    assert_eq!(http.seen().len(), 4);
}

#[test]
fn cover_cache_original_variant_key_includes_format() {
    let http = MockHttp::new(|_url, _headers| response(200, FAKE_JPEG.to_vec(), "image/jpeg"));
    let cache = CoverCache::new(8);
    let template = "https://is1-ssl.mzstatic.com/image/thumb/x/{w}x{h}bb.jpg";
    cache
        .get(
            &http,
            template,
            &opts(ArtworkSize::Pixels(5000), "jpg", "original"),
        )
        .unwrap();
    cache
        .get(
            &http,
            template,
            &opts(ArtworkSize::Pixels(5000), "png", "original"),
        )
        .unwrap();
    assert_eq!(http.seen().len(), 2);
    assert_eq!(cache.len(), 2);
    assert!(http.seen().iter().all(|(url, _)| url == "https://a5.mzstatic.com/us/r1000/0/x"));
}

#[test]
fn cover_cache_concurrent_lookups_fetch_once() {
    let calls = Arc::new(Mutex::new(Vec::<String>::new()));
    let calls_ref = calls.clone();
    let http = Http { calls: calls_ref };
    let cache = Arc::new(CoverCache::new(64));
    let start = Arc::new(Barrier::new(6));
    let mut handles = Vec::new();
    for _ in 0..6 {
        let http = http.clone();
        let cache = cache.clone();
        let start = start.clone();
        handles.push(thread::spawn(move || {
            start.wait();
            cache
                .get(
                    &http,
                    "https://img.example/{w}x{h}.jpg",
                    &opts(ArtworkSize::Pixels(300), "jpg", ""),
                )
                .unwrap()
        }));
    }
    for handle in handles {
        assert_eq!(
            handle.join().unwrap(),
            Some((FAKE_JPEG.to_vec(), "image/jpeg".to_owned()))
        );
    }
    assert_eq!(calls.lock().unwrap().len(), 1);
}

#[derive(Clone)]
struct Http {
    calls: Arc<Mutex<Vec<String>>>,
}

impl HttpGet for Http {
    fn get(
        &self,
        url: &str,
        _headers: &BTreeMap<String, String>,
        _range: Option<(u64, u64)>,
    ) -> Result<HttpResponse, HttpError> {
        self.calls.lock().unwrap().push(url.to_owned());
        thread::sleep(std::time::Duration::from_millis(20));
        Ok(response(200, FAKE_JPEG.to_vec(), "image/jpeg"))
    }
}

#[test]
fn fetch_artwork_cached_helper_and_global_cache() {
    let http = MockHttp::new(|_url, _headers| response(200, FAKE_JPEG.to_vec(), "image/jpeg"));
    let cache = CoverCache::default();
    let template = "https://img.example/{w}x{h}.jpg";
    let first = fetch_artwork_cached(&cache, &http, template, &ArtworkOptions::default()).unwrap();
    let second = fetch_artwork_cached(&cache, &http, template, &ArtworkOptions::default()).unwrap();
    assert_eq!(first, second);
    assert_eq!(http.seen().len(), 1);
    // The process-wide cache is shared and lazily initialized.
    assert!(cover_cache().len() <= 64);
}

const TTML_SYLLABLE: &str = concat!(
    r#"<tt xmlns="http://www.w3.org/ns/ttml" xmlns:ttm="http://www.w3.org/ns/ttml#metadata">"#,
    r#"<head><metadata><iTunesMetadata>"#,
    r#"<translations type="subtitle"><translation xml:lang="ja"><text for="L1">hello-jp</text></translation></translations>"#,
    r#"<transliterations><transliteration xml:lang="ja-Latn"><text for="L1">konnichiwa</text></transliteration></transliterations>"#,
    r#"</iTunesMetadata></metadata></head>"#,
    r#"<body><div>"#,
    r#"<p begin="0:01.000" end="0:04.000" ttm:key="L1">hello "#,
    r#"<span begin="0:01.500" end="0:02.000">world</span>"#,
    r#"<span ttm:role="x-bg"><span begin="0:02.500" end="0:03.000">(ooh)</span></span>!</p>"#,
    r#"</div></body></tt>"#
);

#[test]
fn ttml_plain_lyrics_keep_stanza_breaks() {
    let ttml = concat!(
        r#"<tt xmlns="http://www.w3.org/ns/ttml"><body>"#,
        r#"<div><p begin="00:01.000" end="00:03.000">Line 1<br/>Line 1b</p>"#,
        r#"<p begin="00:04.000" end="00:06.000"><span>Line 2</span></p></div>"#,
        r#"<div><p begin="00:07.000" end="00:09.000">Chorus</p></div>"#,
        r#"</body></tt>"#
    );
    assert_eq!(parse_ttml_lyrics(ttml), "Line 1\nLine 1b\nLine 2\n\nChorus");
    assert_eq!(
        render_lyrics(ttml, "plain", true, false).unwrap(),
        "Line 1\nLine 1b\nLine 2\n\nChorus"
    );
}

#[test]
fn ttml_synced_lrc_and_karaoke() {
    assert_eq!(
        render_lyrics(TTML_SYLLABLE, "lrc", false, false).unwrap(),
        "[00:01.00]hello world(ooh)!"
    );
    assert_eq!(
        render_lyrics(TTML_SYLLABLE, "karaoke", false, false).unwrap(),
        "[00:01.00]hello <00:01.50>world<00:02.50>(ooh)!"
    );
}

#[test]
fn ttml_background_vocal_is_not_duplicated() {
    let plain = parse_ttml_lyrics(TTML_SYLLABLE);
    assert_eq!(plain, "hello world(ooh)!");
    assert_eq!(plain.matches("ooh").count(), 1);
    let document = parse_ttml(TTML_SYLLABLE);
    assert_eq!(document.language, "");
    let lines = document.lines();
    assert_eq!(lines.len(), 1);
    let segments = &lines[0].segments;
    assert_eq!(
        segments.iter().map(|s| s.text.as_str()).collect::<Vec<_>>(),
        vec!["hello ", "world", "(ooh)!"]
    );
    assert_eq!(
        segments.iter().map(|s| s.begin_ms).collect::<Vec<_>>(),
        vec![None, Some(1500), Some(2500)]
    );
    assert_eq!(lines[0].begin_ms, Some(1000));
    assert_eq!(lines[0].end_ms, Some(4000));
    assert_eq!(lines[0].key, "L1");
    assert_eq!(lines[0].translation, "hello-jp");
    assert_eq!(lines[0].transliteration, "konnichiwa");
    assert_eq!(document.translation_type, "subtitle");
}

#[test]
fn ttml_translation_and_transliteration_extra_lines() {
    let with_extra = render_lyrics(TTML_SYLLABLE, "lrc", true, true).unwrap();
    assert_eq!(
        with_extra,
        "[00:01.00]hello world(ooh)!\n[00:01.00]hello-jp\n[00:01.00]konnichiwa"
    );
    let translation_only = render_lyrics(TTML_SYLLABLE, "lrc", true, false).unwrap();
    assert_eq!(
        translation_only,
        "[00:01.00]hello world(ooh)!\n[00:01.00]hello-jp"
    );
}

#[test]
fn ttml_replacement_translation_replaces_line() {
    let ttml = concat!(
        r#"<tt xmlns="http://www.w3.org/ns/ttml" xmlns:ttm="http://www.w3.org/ns/ttml#metadata">"#,
        r#"<head><metadata><iTunesMetadata><translations type="replacement">"#,
        r#"<translation for="L1">translated line</translation>"#,
        r#"</translations></iTunesMetadata></metadata></head>"#,
        r#"<body><div><p begin="0:02.000" end="0:05.000" ttm:key="L1">original line</p></div></body></tt>"#
    );
    assert_eq!(
        render_lyrics(ttml, "lrc", true, false).unwrap(),
        "[00:02.00]translated line"
    );
}

#[test]
fn ttml_untimed_invalid_and_empty_documents() {
    let ttml = r#"<tt xmlns="http://www.w3.org/ns/ttml"><body><div><p>no timing</p></div></body></tt>"#;
    assert_eq!(render_lyrics(ttml, "lrc", true, false).unwrap(), "no timing");
    assert_eq!(
        render_lyrics(ttml, "karaoke", true, false).unwrap(),
        "no timing"
    );
    assert_eq!(
        render_lyrics(TTML_SYLLABLE, "ttml", true, false).unwrap(),
        TTML_SYLLABLE
    );
    assert_eq!(render_lyrics("", "ttml", true, false).unwrap(), "");
    assert_eq!(parse_ttml_lyrics(""), "");
    assert_eq!(parse_ttml_lyrics("   "), "");
    assert_eq!(parse_ttml_lyrics("<tt><body>"), "");
    assert!(parse_ttml("not xml").is_empty());
    assert_eq!(render_lyrics("", "lrc", true, false).unwrap(), "");
    assert!(render_lyrics(TTML_SYLLABLE, "srt", true, false).is_err());
    assert!(lyrics_sidecar_name("Track.m4a", "srt").is_err());
}

#[test]
fn ttml_millisecond_and_second_clocks_and_equivalence() {
    let ttml = concat!(
        r#"<tt xmlns="http://www.w3.org/ns/ttml"><body><div>"#,
        r#"<p begin="1.5s" end="2.5s">a</p>"#,
        r#"<p begin="250ms" end="500ms">b</p>"#,
        r#"<p begin="01:02.75" end="01:04.00">c</p>"#,
        r#"</div></body></tt>"#
    );
    assert_eq!(
        render_lyrics(ttml, "lrc", true, false).unwrap(),
        "[00:01.50]a\n[00:00.25]b\n[01:02.75]c"
    );
}

#[test]
fn lyrics_sidecar_names_and_format_list() {
    assert_eq!(lyrics_sidecar_name("dir/Track.m4a", "lrc").unwrap(), "Track.lrc");
    assert_eq!(
        lyrics_sidecar_name("dir/Track.m4a", "karaoke").unwrap(),
        "Track.lrc"
    );
    assert_eq!(
        lyrics_sidecar_name("dir/Track.m4a", "ttml").unwrap(),
        "Track.ttml"
    );
    assert_eq!(lyrics_sidecar_name("dir/Track.m4a", "").unwrap(), "Track.txt");
    assert_eq!(lyrics_sidecar_name("", "lrc").unwrap(), "lyrics.lrc");
    assert!(LYRICS_FORMATS.contains(&"karaoke"));
}

#[test]
fn amp_lyrics_fetch_and_errors() {
    let ttml = concat!(
        r#"<?xml version="1.0" encoding="UTF-8"?>"#,
        r#"<tt xmlns="http://www.w3.org/ns/ttml"><body>"#,
        r#"<div><p begin="00:01.000" end="00:03.000">Line 1<br/>Line 1b</p>"#,
        r#"<p begin="00:04.000" end="00:06.000"><span>Line 2</span></p></div>"#,
        r#"<div><p begin="00:07.000" end="00:09.000">Chorus</p></div>"#,
        r#"</body></tt>"#
    );
    let payload = json!({
        "data": [{"id": "1", "type": "lyrics", "attributes": {"ttml": ttml, "playParams": {"id": "1"}}}]
    });
    let http = MockHttp::new(move |url, _headers| {
        assert_eq!(
            url,
            "https://amp-api.music.apple.com/v1/catalog/jp/songs/6833400794/lyrics"
        );
        response(200, serde_json::to_vec(&payload).unwrap(), "application/json")
    });
    let res = fetch_amp_lyrics(&http, "6833400794", Some("jp"), "dev-jwt", "mut-token")
        .unwrap()
        .unwrap();
    assert_eq!(res.plain, "Line 1\nLine 1b\nLine 2\n\nChorus");
    assert_eq!(res.ttml, ttml);
    assert_eq!(
        res.play_params.get("id").and_then(|v| v.as_str()),
        Some("1")
    );
    let seen_headers = &http.seen()[0].1;
    assert_eq!(seen_headers.get("Media-User-Token").unwrap(), "mut-token");
    assert_eq!(seen_headers.get("Authorization").unwrap(), "Bearer dev-jwt");
    assert_eq!(seen_headers.get("Origin").unwrap(), "https://music.apple.com");

    let unauthorized = MockHttp::new(|_url, _headers| response(401, b"denied".to_vec(), ""));
    let error = fetch_amp_lyrics(&unauthorized, "1", Some("jp"), "dev", "mut").unwrap_err();
    assert_eq!(error.to_string(), "amp lyrics HTTP 401 (token rejected)");

    let forbidden = MockHttp::new(|_url, _headers| response(403, Vec::new(), ""));
    assert_eq!(
        fetch_amp_lyrics(&forbidden, "1", Some("jp"), "dev", "mut")
            .unwrap_err()
            .to_string(),
        "amp lyrics HTTP 403 (token rejected)"
    );

    let missing = MockHttp::new(|_url, _headers| response(404, b"{}".to_vec(), ""));
    assert_eq!(
        fetch_amp_lyrics(&missing, "1", Some("jp"), "dev", "mut").unwrap(),
        None
    );

    let server_error = MockHttp::new(|_url, _headers| response(500, Vec::new(), ""));
    assert_eq!(
        fetch_amp_lyrics(&server_error, "1", Some("jp"), "dev", "mut")
            .unwrap_err()
            .to_string(),
        "amp lyrics HTTP 500"
    );

    let invalid = MockHttp::new(|_url, _headers| response(200, b"not-json".to_vec(), ""));
    assert_eq!(
        fetch_amp_lyrics(&invalid, "1", Some("jp"), "dev", "mut")
            .unwrap_err()
            .to_string(),
        "amp lyrics returned invalid JSON"
    );

    let no_ttml = MockHttp::new(|_url, _headers| {
        response(
            200,
            serde_json::to_vec(&json!({"data": [{"attributes": {"ttml": "   "}}]})).unwrap(),
            "",
        )
    });
    assert_eq!(
        fetch_amp_lyrics(&no_ttml, "1", Some("jp"), "dev", "mut").unwrap(),
        None
    );

    // Missing either token short-circuits without issuing a request.
    let untouched = MockHttp::new(|_url, _headers| response(500, Vec::new(), ""));
    assert_eq!(
        fetch_amp_lyrics(&untouched, "1", Some("jp"), "", "mut").unwrap(),
        None
    );
    assert_eq!(
        fetch_amp_lyrics(&untouched, "1", Some("jp"), "dev", "").unwrap(),
        None
    );
    assert!(untouched.seen().is_empty());
}
