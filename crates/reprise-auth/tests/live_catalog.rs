use std::collections::BTreeMap;
use std::sync::Mutex;

use reprise_auth::live::{
    ensure_query_csv_tokens, extract_dispatch_metadata, fetch_amp_artist_albums,
    fetch_amp_artist_collection, fetch_amp_catalog_tracks, fetch_amp_song_metadata,
    fetch_itunes_lookup_song_metadata, fetch_itunes_lookup_tracks, resolve_catalog_tracks,
    resolve_song_metadata, resolve_storefront_language, search_isrc, storefront_country_code,
    storefront_language, CatalogTrack, AMP_API_HOST,
};
use reprise_net::{HttpGet, HttpError, HttpResponse};
use serde_json::{json, Value};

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
        self.seen.lock().unwrap().push((url.to_owned(), headers.clone()));
        Ok((self.handler)(url, headers))
    }
}

fn response(status: u16, body: Vec<u8>) -> HttpResponse {
    HttpResponse {
        status,
        body,
        headers: Vec::new(),
    }
}

fn json_response(value: Value) -> HttpResponse {
    response(200, serde_json::to_vec(&value).unwrap())
}

#[test]
fn storefront_helpers_match_hiro() {
    assert_eq!(storefront_country_code(Some("JP"), "us"), "jp");
    assert_eq!(storefront_country_code(Some("143462-1,31"), "us"), "jp");
    assert_eq!(storefront_country_code(Some("143441-1,29"), "us"), "us");
    assert_eq!(storefront_country_code(Some("999999-1,1"), "gb"), "gb");
    assert_eq!(storefront_country_code(None, "us"), "us");
    assert_eq!(storefront_country_code(Some("  "), "us"), "us");
    assert_eq!(storefront_country_code(Some("143480-2,31"), "us"), "tr");

    assert_eq!(storefront_language(Some("jp"), "en-US"), "ja-JP");
    assert_eq!(storefront_language(Some("143462-1,31"), "en-US"), "ja-JP");
    assert_eq!(storefront_language(Some("us"), "en-US"), "en-US");
    assert_eq!(storefront_language(Some("zz"), "fr-FR"), "fr-FR");

    let (lang, warning) = resolve_storefront_language(Some("999999-1"), "en-US");
    assert_eq!(lang, "en-US");
    assert!(warning.unwrap().contains("unknown storefront"));

    let (lang, warning) = resolve_storefront_language(Some("143480-2,31"), "en-US");
    assert_eq!(lang, "tr-TR");
    assert!(warning.is_none());
    assert!(resolve_storefront_language(Some("us"), "en-US").1.is_none());
}

#[test]
fn query_csv_tokens_merge_and_encode() {
    let merged = ensure_query_csv_tokens(
        "https://example.test/v1?include=tracks&a=b#frag",
        &[
            ("include", &["artists"]),
            ("include[songs]", &["albums", "artists"]),
        ],
    );
    assert_eq!(
        merged,
        "https://example.test/v1?include=tracks,artists&a=b&include%5Bsongs%5D=albums,artists#frag"
    );
    let existing = ensure_query_csv_tokens(
        "https://example.test/v1?offset=2&include=artists",
        &[("include", &["albums", "artists"])],
    );
    assert_eq!(
        existing,
        "https://example.test/v1?offset=2&include=artists,albums"
    );
}

#[test]
fn amp_playlist_collects_artwork_and_sends_headers() {
    let http = MockHttp::new(|url, _headers| {
        assert!(url.starts_with("https://amp-api.music.apple.com/v1/catalog/jp/playlists/pl.p1?"));
        assert!(url.contains("include=tracks"));
        assert!(url.contains("include%5Bsongs%5D=albums,artists"));
        json_response(json!({
            "data": [{
                "id": "pl.p1",
                "type": "playlists",
                "attributes": {
                    "name": "My Playlist",
                    "artwork": {"url": "https://cdn/art.jpg", "width": 1400, "height": 1400}
                },
                "relationships": {"tracks": {"data": [
                    {"id": "3001", "type": "songs", "attributes": {"name": "One"}}
                ]}}
            }]
        }))
    });
    let col = fetch_amp_catalog_tracks(&http, "playlist", "pl.p1", Some("jp"), "dev-jwt", 20).unwrap();
    assert_eq!(col.artwork_url, "https://cdn/art.jpg");
    assert_eq!(col.artwork_width, 1400);
    assert_eq!(col.artwork_height, 1400);
    assert_eq!(col.title, "My Playlist");
    assert_eq!(col.storefront, "jp");
    assert_eq!(col.source, "amp-catalog");
    assert_eq!(col.tracks.len(), 1);
    assert_eq!(col.tracks[0].adam_id, "3001");
    assert_eq!(col.tracks[0].kind, "songs");

    let seen = http.seen();
    assert_eq!(seen.len(), 1);
    let headers = &seen[0].1;
    assert_eq!(headers.get("Authorization").unwrap(), "Bearer dev-jwt");
    assert_eq!(headers.get("Origin").unwrap(), "https://music.apple.com");
    assert_eq!(headers.get("Accept").unwrap(), "application/json");
}

#[test]
fn amp_playlist_without_artwork_defaults_empty() {
    let http = MockHttp::new(|_url, _headers| {
        json_response(json!({
            "data": [{
                "id": "pl.p2",
                "type": "playlists",
                "attributes": {"name": "No Art"},
                "relationships": {"tracks": {"data": [
                    {"id": "4001", "type": "songs", "attributes": {"name": "Song"}}
                ]}}
            }]
        }))
    });
    let col = fetch_amp_catalog_tracks(&http, "playlist", "pl.p2", Some("jp"), "dev", 20).unwrap();
    assert_eq!(col.artwork_url, "");
    assert_eq!(col.artwork_width, 0);
    assert_eq!(col.artwork_height, 0);
    assert!(!col.to_dict().contains_key("artwork_url"));
}

#[test]
fn amp_album_pages_and_enriches_disc_totals() {
    let http = MockHttp::new(|url, _headers| {
        if url.starts_with("https://amp-api.music.apple.com/v1/catalog/us/albums/9000?") {
            assert!(url.contains("include=tracks,artists"));
            assert!(url.contains("include%5Bsongs%5D=artists"));
            return json_response(json!({
                "data": [{
                    "id": "9000",
                    "type": "albums",
                    "attributes": {
                        "name": "Demo Album",
                        "artistName": "Band X",
                        "artwork": {"url": "https://art/{w}x{h}.jpg", "width": 3000, "height": 3000},
                        "releaseDate": "2020-01-01",
                        "copyright": "2020 Label",
                        "recordLabel": "Label",
                        "upc": "123456789012",
                        "isCompilation": false,
                        "contentRating": "clean",
                        "isMasteredForItunes": true
                    },
                    "relationships": {
                        "artists": {"data": [{"id": "77", "attributes": {"name": "Band X"}}]},
                        "tracks": {
                            "data": [
                                {
                                    "id": "1001", "type": "songs",
                                    "attributes": {
                                        "name": "Track One",
                                        "trackNumber": 1,
                                        "discNumber": 1,
                                        "durationInMillis": 200000,
                                        "hasLyrics": true,
                                        "isrc": "USUM71703861",
                                        "playParams": {"catalogId": "5551001"},
                                        "genreNames": ["Pop", "Rock"],
                                        "artwork": {"url": "", "width": 10, "height": 10}
                                    }
                                }
                            ],
                            "next": "/v1/catalog/us/albums/9000/tracks?offset=1"
                        }
                    }
                }]
            }));
        }
        if url.starts_with("https://amp-api.music.apple.com/v1/catalog/us/albums/9000/tracks?") {
            assert_eq!(
                url,
                "https://amp-api.music.apple.com/v1/catalog/us/albums/9000/tracks?offset=1&include=artists"
            );
            return json_response(json!({
                "data": [
                    {
                        "id": "1002", "type": "songs",
                        "attributes": {"name": "Track Two", "trackNumber": 2, "discNumber": 2}
                    },
                    {
                        "id": "1003", "type": "songs",
                        "attributes": {"name": "Track Three", "trackNumber": 1, "discNumber": 2}
                    }
                ]
            }));
        }
        response(404, Vec::new())
    });
    let col = fetch_amp_catalog_tracks(&http, "album", "9000", Some("us"), "dev", 20).unwrap();
    assert_eq!(col.title, "Demo Album");
    assert_eq!(col.tracks.len(), 3);
    // playParams.catalogId wins over entry id.
    assert_eq!(col.tracks[0].adam_id, "5551001");
    assert_eq!(col.tracks[0].genre, "Pop");
    assert_eq!(col.tracks[0].duration_ms, Some(200000));
    assert!(col.tracks[0].has_lyrics);
    // Artwork falls back to collection artwork when track artwork has no url.
    assert_eq!(col.tracks[0].artwork_url, "https://art/{w}x{h}.jpg");
    // Collection attributes fill album-level fields.
    assert_eq!(col.tracks[0].album, "Demo Album");
    assert_eq!(col.tracks[0].album_artist, "Band X");
    assert_eq!(col.tracks[0].artist, "Band X");
    assert_eq!(col.tracks[0].copyright, "2020 Label");
    assert_eq!(col.tracks[0].record_label, "Label");
    assert_eq!(col.tracks[0].upc, "123456789012");
    assert_eq!(col.tracks[0].content_rating, "");
    assert_eq!(col.tracks[0].album_content_rating.as_deref(), Some("clean"));
    assert_eq!(col.tracks[0].album_is_apple_digital_master, Some(true));
    assert_eq!(col.tracks[0].album_id, "9000");
    assert_eq!(col.tracks[0].artist_id, "");
    assert_eq!(
        col.tracks[0].album_artists,
        vec!["Band X".to_owned()],
        "album artists inherited from collection"
    );
    assert_eq!(col.tracks[0].track_total, Some(1));
    assert_eq!(col.tracks[0].disc_total, Some(2));
    assert_eq!(col.tracks[1].track_total, Some(2));
    assert_eq!(col.tracks[2].track_total, Some(2));
    assert_eq!(col.tracks[1].disc_total, Some(2));
}

#[test]
fn amp_album_compilation_clears_album_artists() {
    let http = MockHttp::new(|_url, _headers| {
        json_response(json!({
            "data": [{
                "id": "9001",
                "attributes": {"name": "Hits", "isCompilation": true},
                "relationships": {
                    "artists": {"data": [{"id": "1", "attributes": {"name": "Various"}}]},
                    "tracks": {"data": [{
                        "id": "1", "type": "songs",
                        "attributes": {"name": "Song", "artistName": "Singer"},
                        "relationships": {
                            "artists": {"data": [{"id": "2", "attributes": {"name": "Singer"}}]}
                        }
                    }]}
                }
            }]
        }))
    });
    let col = fetch_amp_catalog_tracks(&http, "album", "9001", Some("us"), "dev", 20).unwrap();
    assert!(col.tracks[0].is_compilation);
    assert!(col.tracks[0].album_artists.is_empty());
    assert_eq!(col.tracks[0].artists, vec!["Singer".to_owned()]);
    assert_eq!(col.tracks[0].artist, "Singer");
}

#[test]
fn amp_errors_and_unsupported_kind() {
    let http = MockHttp::new(|_url, _headers| response(500, Vec::new()));
    assert_eq!(
        fetch_amp_catalog_tracks(&http, "album", "1", Some("us"), "dev", 20)
            .unwrap_err()
            .to_string(),
        "amp catalog HTTP 500"
    );
    assert_eq!(
        fetch_amp_catalog_tracks(&http, "song", "1", Some("us"), "dev", 20)
            .unwrap_err()
            .to_string(),
        "unsupported catalog collection kind"
    );
    let invalid = MockHttp::new(|_url, _headers| response(200, b"not-json".to_vec()));
    assert_eq!(
        fetch_amp_catalog_tracks(&invalid, "album", "1", Some("us"), "dev", 20)
            .unwrap_err()
            .to_string(),
        "amp catalog returned invalid JSON"
    );
    let empty = MockHttp::new(|_url, _headers| json_response(json!({"data": []})));
    assert_eq!(
        fetch_amp_catalog_tracks(&empty, "album", "1", Some("us"), "dev", 20)
            .unwrap_err()
            .to_string(),
        "amp catalog returned no collection data"
    );
    let no_tracks = MockHttp::new(|_url, _headers| {
        json_response(json!({
            "data": [{"id": "1", "attributes": {"name": "Empty"}}]
        }))
    });
    assert_eq!(
        fetch_amp_catalog_tracks(&no_tracks, "album", "1", Some("us"), "dev", 20)
            .unwrap_err()
            .to_string(),
        "catalog collection contains no playable tracks"
    );
}

fn artist_handler(url: &str) -> HttpResponse {
    if url.contains("/artists/77/albums") {
        return json_response(json!({
            "data": [
                {"id": "9002", "type": "albums", "attributes": {"name": "Second", "releaseDate": "2021-01-01"}},
                {"id": "9001", "type": "albums", "attributes": {"name": "First", "releaseDate": "2019-05-01"}},
                {"id": "notnum", "type": "albums", "attributes": {"name": "Skip"}}
            ]
        }));
    }
    if url.contains("/artists/77/songs") {
        return json_response(json!({
            "data": [
                {"id": "31", "type": "songs", "attributes": {"name": "S1"}},
                {"id": "32", "type": "songs", "attributes": {"name": "S2"}}
            ]
        }));
    }
    if url.contains("/artists/77?") || url.ends_with("/artists/77") {
        return json_response(json!({
            "data": [{"id": "77", "type": "artists", "attributes": {"name": "Demo Artist"}}]
        }));
    }
    if url.contains("/albums/9001?") {
        return json_response(json!({
            "data": [{
                "id": "9001",
                "attributes": {"name": "First"},
                "relationships": {"tracks": {"data": [
                    {"id": "11", "type": "songs", "attributes": {"name": "A1"}}
                ]}}
            }]
        }));
    }
    if url.contains("/albums/9002?") {
        return json_response(json!({
            "data": [{
                "id": "9002",
                "attributes": {"name": "Second"},
                "relationships": {"tracks": {"data": [
                    {"id": "21", "type": "songs", "attributes": {"name": "B1"}},
                    {"id": "11", "type": "songs", "attributes": {"name": "A1 dup"}}
                ]}}
            }]
        }));
    }
    response(404, Vec::new())
}

#[test]
fn artist_albums_sort_and_filter() {
    let http = MockHttp::new(|url, _headers| artist_handler(url));
    let albums = fetch_amp_artist_albums(&http, "77", Some("us"), "dev", 20).unwrap();
    assert_eq!(
        albums,
        vec![
            ("9001".to_owned(), "First".to_owned(), "2019-05-01".to_owned()),
            ("9002".to_owned(), "Second".to_owned(), "2021-01-01".to_owned()),
        ]
    );
}

#[test]
fn artist_collection_expands_albums_and_dedups() {
    let http = MockHttp::new(|url, _headers| artist_handler(url));
    let col =
        fetch_amp_artist_collection(&http, "77", Some("us"), "dev", false, 100, 20).unwrap();
    assert_eq!(col.kind, "artist");
    assert_eq!(col.title, "Demo Artist");
    assert_eq!(col.source, "amp-artist");
    assert_eq!(
        col.tracks.iter().map(|t| t.adam_id.as_str()).collect::<Vec<_>>(),
        vec!["11", "21"]
    );
}

#[test]
fn artist_collection_songs_mode() {
    let http = MockHttp::new(|url, _headers| artist_handler(url));
    let col = fetch_amp_artist_collection(&http, "77", Some("us"), "dev", true, 100, 20).unwrap();
    assert_eq!(col.source, "amp-artist-songs");
    assert_eq!(
        col.tracks.iter().map(|t| t.adam_id.as_str()).collect::<Vec<_>>(),
        vec!["31", "32"]
    );
    assert!(http
        .seen()
        .iter()
        .any(|(url, _)| url == "https://amp-api.music.apple.com/v1/catalog/us/artists/77/songs?include=albums,artists"));
}

#[test]
fn artist_collection_skips_broken_albums() {
    let http = MockHttp::new(|url, _headers| {
        if url.contains("/artists/77/albums") {
            return json_response(json!({
                "data": [
                    {"id": "9001", "attributes": {"name": "Broken", "releaseDate": "2020-01-01"}}
                ]
            }));
        }
        if url.contains("/artists/77?") || url.ends_with("/artists/77") {
            return json_response(json!({
                "data": [{"id": "77", "attributes": {"name": ""}}]
            }));
        }
        response(404, Vec::new())
    });
    let error =
        fetch_amp_artist_collection(&http, "77", Some("us"), "dev", false, 100, 20).unwrap_err();
    assert_eq!(
        error.to_string(),
        "artist catalog contains no playable tracks (1 album(s) skipped)"
    );
}

#[test]
fn search_isrc_strips_prefix_and_dedups() {
    let http = MockHttp::new(|url, _headers| {
        assert!(url.contains("filter[isrc]=USUM71703861"));
        assert!(url.contains("limit=50&include=albums,artists"));
        json_response(json!({
            "data": [
                {"id": "44", "type": "songs", "attributes": {"name": "Hit"}},
                {"id": "44", "type": "songs", "attributes": {"name": "Dup"}}
            ]
        }))
    });
    let col = search_isrc(&http, "isrc:usum71703861", Some("us"), "dev", 5).unwrap();
    assert_eq!(col.kind, "isrc");
    assert_eq!(col.resource_id, "USUM71703861");
    assert_eq!(col.title, "ISRC USUM71703861");
    assert_eq!(col.tracks.len(), 1);
    assert_eq!(col.tracks[0].adam_id, "44");

    let empty = MockHttp::new(|_url, _headers| json_response(json!({"data": []})));
    assert_eq!(
        search_isrc(&empty, "ABC", Some("us"), "dev", 5)
            .unwrap_err()
            .to_string(),
        "no catalog result for ISRC ABC"
    );
}

#[test]
fn itunes_lookup_tracks_merges_collection_and_sorts() {
    let http = MockHttp::new(|url, headers| {
        assert_eq!(
            url,
            "https://itunes.apple.com/lookup?id=88&entity=song&country=jp"
        );
        assert_eq!(headers.get("Accept").unwrap(), "application/json");
        json_response(json!({
            "results": [
                {
                    "wrapperType": "collection",
                    "collectionName": "Lookup Album",
                    "artistName": "Collection Artist",
                    "artworkUrl100": "https://art/100.jpg",
                    "releaseDate": "2018-06-01T07:00:00Z",
                    "copyright": "(C) 2018 Label",
                    "collectionExplicitness": "explicit",
                    "collectionId": 88,
                    "trackCount": 2
                },
                {
                    "wrapperType": "track",
                    "trackId": 202,
                    "trackName": "Second",
                    "discNumber": 1,
                    "trackNumber": 2,
                    "trackCount": 2,
                    "discCount": 1,
                    "collectionId": 88,
                    "artistId": 55,
                    "kind": "song",
                    "artistName": "Track Artist",
                    "collectionName": "Lookup Album",
                    "releaseDate": "2018-06-01T07:00:00Z",
                    "primaryGenreName": "Pop",
                    "trackTimeMillis": 123000,
                    "trackExplicitness": "notExplicit"
                },
                {
                    "wrapperType": "track",
                    "trackId": 201,
                    "trackName": "First",
                    "discNumber": 1,
                    "trackNumber": 1,
                    "kind": "music-video",
                    "artistName": "Track Artist",
                    "collectionArtistName": "Album Artist",
                    "trackExplicitness": "explicit"
                },
                {"wrapperType": "track", "trackId": "bad", "trackName": "Ignored"}
            ]
        }))
    });
    let col = fetch_itunes_lookup_tracks(&http, "88", Some("jp")).unwrap();
    assert_eq!(col.kind, "album");
    assert_eq!(col.storefront, "jp");
    assert_eq!(col.title, "Lookup Album");
    assert_eq!(col.source, "itunes-lookup");
    assert_eq!(col.tracks.len(), 2);
    assert_eq!(col.tracks[0].adam_id, "201");
    assert_eq!(col.tracks[0].title, "First");
    assert_eq!(col.tracks[0].kind, "music-videos");
    assert_eq!(col.tracks[0].album_artist, "Album Artist");
    assert_eq!(col.tracks[0].content_rating, "explicit");
    assert_eq!(col.tracks[0].album_content_rating.as_deref(), Some("explicit"));
    assert_eq!(col.tracks[0].album_is_apple_digital_master, Some(false));
    assert_eq!(col.tracks[0].artist_id, "");
    assert_eq!(col.tracks[0].album_id, "88");
    assert_eq!(col.tracks[0].artwork_url, "https://art/100.jpg");
    assert_eq!(col.tracks[0].copyright, "(C) 2018 Label");
    assert_eq!(col.tracks[0].album, "Lookup Album");
    assert_eq!(col.tracks[1].adam_id, "202");
    assert_eq!(col.tracks[1].track_number, Some(2));
    assert_eq!(col.tracks[1].track_total, Some(2));
    assert_eq!(col.tracks[1].duration_ms, Some(123000));
    assert_eq!(col.tracks[1].content_rating, "");
    assert_eq!(col.tracks[1].artist_id, "55");
}

#[test]
fn itunes_lookup_tracks_error_paths() {
    let not_found = MockHttp::new(|_url, _headers| response(404, Vec::new()));
    assert_eq!(
        fetch_itunes_lookup_tracks(&not_found, "1", None)
            .unwrap_err()
            .to_string(),
        "lookup API HTTP 404"
    );
    let invalid = MockHttp::new(|_url, _headers| response(200, b"x".to_vec()));
    assert_eq!(
        fetch_itunes_lookup_tracks(&invalid, "1", None)
            .unwrap_err()
            .to_string(),
        "lookup API returned invalid JSON"
    );
    let empty = MockHttp::new(|_url, _headers| json_response(json!({"results": []})));
    assert_eq!(
        fetch_itunes_lookup_tracks(&empty, "1", None)
            .unwrap_err()
            .to_string(),
        "lookup API returned no results"
    );
    let no_tracks = MockHttp::new(|_url, _headers| {
        json_response(json!({"results": [{"wrapperType": "collection", "collectionName": "X"}]}))
    });
    assert_eq!(
        fetch_itunes_lookup_tracks(&no_tracks, "1", None)
            .unwrap_err()
            .to_string(),
        "lookup API returned no tracks for album"
    );
}

#[test]
fn resolve_catalog_tracks_album_falls_back_to_lookup() {
    let http = MockHttp::new(|url, _headers| {
        if url.starts_with(AMP_API_HOST) {
            return response(500, Vec::new());
        }
        if url.starts_with("https://itunes.apple.com/lookup?") {
            return json_response(json!({
                "results": [
                    {"wrapperType": "collection", "collectionName": "Fallback", "collectionId": 9},
                    {"wrapperType": "track", "trackId": 99, "trackName": "Song", "trackNumber": 1}
                ]
            }));
        }
        response(404, Vec::new())
    });
    let (col, token) = resolve_catalog_tracks(
        &http,
        "album",
        "9",
        Some("us"),
        Some("dev"),
        None,
    )
    .unwrap();
    assert_eq!(col.source, "itunes-lookup");
    assert_eq!(token.as_deref(), Some("dev"));
    assert_eq!(col.tracks.len(), 1);
    assert_eq!(col.tracks[0].adam_id, "99");
}

#[test]
fn resolve_catalog_tracks_reports_combined_album_failure() {
    let http = MockHttp::new(|_url, _headers| response(500, Vec::new()));
    let error =
        resolve_catalog_tracks(&http, "album", "9", Some("us"), Some("dev"), None).unwrap_err();
    let text = error.to_string();
    assert!(text.starts_with("failed to resolve album catalog (AMP API: amp catalog HTTP 500; lookup fallback: lookup API HTTP 500)"));
    // Non-album kinds surface the AMP error directly.
    let playlist_error =
        resolve_catalog_tracks(&http, "playlist", "pl.1", Some("us"), Some("dev"), None)
            .unwrap_err();
    assert_eq!(playlist_error.to_string(), "amp catalog HTTP 500");
}

#[test]
fn resolve_catalog_tracks_token_requirement() {
    let http = MockHttp::new(|_url, _headers| response(500, Vec::new()));
    let artist_error =
        resolve_catalog_tracks(&http, "artist", "77", Some("us"), None, None).unwrap_err();
    assert!(artist_error.to_string().contains("artist catalog requires a developer token"));
    let isrc_error =
        resolve_catalog_tracks(&http, "isrc", "ABC", Some("us"), None, None).unwrap_err();
    assert!(isrc_error.to_string().contains("ISRC lookup requires a developer token"));

    let provider = || Some("callback-token".to_owned());
    let http = MockHttp::new(|url, headers| {
        if url.contains("/artists/77/albums") {
            assert_eq!(headers.get("Authorization").unwrap(), "Bearer callback-token");
            return json_response(json!({"data": []}));
        }
        if url.contains("/artists/77?") || url.ends_with("/artists/77") {
            return json_response(json!({
                "data": [{"id": "77", "attributes": {"name": "Artist"}}]
            }));
        }
        response(404, Vec::new())
    });
    let error = resolve_catalog_tracks(&http, "artist", "77", Some("us"), None, Some(&provider))
        .unwrap_err();
    assert_eq!(error.to_string(), "artist catalog contains no playable tracks");
}

#[test]
fn song_metadata_from_amp_and_lookup_fallback() {
    let http = MockHttp::new(|url, _headers| {
        if url.contains("/v1/catalog/us/songs/111?") {
            assert!(url.contains("include=albums,artists"));
            return json_response(json!({
                "data": [{
                    "id": "111", "type": "songs",
                    "attributes": {
                        "name": "Song", "artistName": "A", "albumName": "Alb",
                        "durationInMillis": 1000, "hasTimeSyncedLyrics": true,
                        "playParams": {"catalogId": "111"}
                    },
                    "relationships": {
                        "albums": {"data": [{
                            "id": "500",
                            "attributes": {"name": "Alb", "releaseDate": "2022-02-02"},
                            "relationships": {"artists": {"data": [{"id": "7", "attributes": {"name": "Album Artist"}}]}}
                        }]}
                    }
                }]
            }));
        }
        if url.starts_with("https://itunes.apple.com/lookup?") {
            return json_response(json!({
                "results": [
                    {"wrapperType": "collection", "copyright": "2021 Copy"},
                    {"wrapperType": "track", "trackId": 999, "trackName": "Lookup Song",
                     "artistName": "B", "collectionName": "Album B", "collectionId": 77,
                     "artistId": 88, "trackNumber": 3, "discNumber": 1, "trackCount": 4,
                     "discCount": 1, "primaryGenreName": "Rock", "releaseDate": "2021-01-01",
                     "artworkUrl100": "https://img/100.jpg", "trackTimeMillis": 321000,
                     "collectionExplicitness": "explicit", "trackExplicitness": "clean"}
                ]
            }));
        }
        response(404, Vec::new())
    });
    let track = fetch_amp_song_metadata(&http, "111", Some("us"), "dev").unwrap();
    assert_eq!(track.adam_id, "111");
    assert_eq!(track.title, "Song");
    assert_eq!(track.album, "Alb");
    assert_eq!(track.album_release_date, "2022-02-02");
    assert_eq!(track.artist_id, "");
    assert_eq!(track.album_artists, vec!["Album Artist".to_owned()]);
    assert_eq!(track.album_id, "500");
    assert!(track.has_lyrics);
    assert_eq!(track.duration_ms, Some(1000));

    let lookup = fetch_itunes_lookup_song_metadata(&http, "999", Some("us")).unwrap();
    assert_eq!(lookup.adam_id, "999");
    assert_eq!(lookup.title, "Lookup Song");
    assert_eq!(lookup.album, "Album B");
    assert_eq!(lookup.album_artist, "B");
    assert_eq!(lookup.track_number, Some(3));
    assert_eq!(lookup.track_total, Some(4));
    assert_eq!(lookup.disc_total, Some(1));
    assert_eq!(lookup.album_id, "77");
    assert_eq!(lookup.artist_id, "88");
    assert_eq!(lookup.album_content_rating.as_deref(), Some("explicit"));
    assert_eq!(lookup.content_rating, "clean");
    assert_eq!(lookup.copyright, "2021 Copy");
    assert_eq!(lookup.duration_ms, Some(321000));

    let (resolved, token) =
        resolve_song_metadata(&http, "999", Some("us"), Some("dev"), None);
    assert_eq!(token.as_deref(), Some("dev"));
    assert_eq!(resolved.unwrap().title, "Lookup Song");

    let (resolved, token) =
        resolve_song_metadata(&http, "111", Some("us"), Some("dev"), None);
    assert_eq!(token.as_deref(), Some("dev"));
    assert_eq!(resolved.unwrap().title, "Song");
}

#[test]
fn resolve_song_metadata_returns_none_when_all_fail() {
    let http = MockHttp::new(|_url, _headers| response(404, Vec::new()));
    let (resolved, token) = resolve_song_metadata(&http, "111", Some("us"), Some("dev"), None);
    assert!(resolved.is_none());
    assert_eq!(token.as_deref(), Some("dev"));
}

#[test]
fn dispatch_metadata_extracts_from_song_list_and_assets() {
    let doc = json!({
        "songList": [{
            "songId": 42,
            "artworkURL": "https://item/art.jpg",
            "metadata": {
                "itemName": "  Dispatch Song  ",
                "artistName": "Artist",
                "collectionName": "Album",
                "albumArtistName": "Album Artist",
                "genre": "Pop",
                "composerName": "Composer",
                "releaseDate": "2019-03-04",
                "trackNumber": 2,
                "trackCount": 10,
                "discNumber": 1,
                "discCount": 2,
                "duration": 240000,
                "sampleRate": 44100,
                "bitRate": 256000,
                "recordLabel": "Label",
                "copyright": "Copy",
                "upc": "123",
                "isrc": "USUM",
                "explicit": false,
                "contentRating": "explicit",
                "playlistId": "777",
                "artistId": "88",
                "composerId": "99",
                "genreId": "14",
                "s": "143441",
                "compilation": true
            }
        }]
    });
    let track = extract_dispatch_metadata(Some(&doc), "").unwrap();
    assert_eq!(track.adam_id, "42");
    assert_eq!(track.title, "Dispatch Song");
    assert_eq!(track.artist, "Artist");
    assert_eq!(track.album, "Album");
    assert_eq!(track.album_artist, "Album Artist");
    assert_eq!(track.release_date, "2019-03-04");
    assert_eq!(track.track_number, Some(2));
    assert_eq!(track.track_total, Some(10));
    assert_eq!(track.disc_number, Some(1));
    assert_eq!(track.disc_total, Some(2));
    assert_eq!(track.duration_ms, Some(240000));
    assert_eq!(track.sample_rate, Some(44100));
    assert_eq!(track.bit_rate, Some(256000));
    assert_eq!(track.artwork_url, "https://item/art.jpg");
    assert_eq!(track.copyright, "Copy");
    assert_eq!(track.record_label, "Label");
    assert_eq!(track.upc, "123");
    assert_eq!(track.isrc, "USUM");
    // `explicit` is present (false) so it wins over contentRating in normalize_content_rating.
    assert_eq!(track.content_rating, "");
    assert_eq!(track.album_id, "777");
    assert_eq!(track.artist_id, "88");
    assert_eq!(track.composer_id, "99");
    assert_eq!(track.genre_id, "14");
    assert_eq!(track.storefront_id, "143441");
    assert!(track.is_compilation);

    let assets_doc = json!({
        "metadata": {},
        "assets": [{
            "artworkURL": "https://asset/art.jpg",
            "metadata": {"songName": "Asset Song", "artistName": "Asset Artist"}
        }],
        "songId": "555"
    });
    let asset_track = extract_dispatch_metadata(Some(&assets_doc), "").unwrap();
    assert_eq!(asset_track.adam_id, "555");
    assert_eq!(asset_track.title, "Asset Song");
    assert_eq!(asset_track.artwork_url, "https://asset/art.jpg");

    let explicit_doc = json!({
        "metadata": {"name": "N", "explicit": 1}
    });
    assert_eq!(
        extract_dispatch_metadata(Some(&explicit_doc), "9")
            .unwrap()
            .content_rating,
        "explicit"
    );
    assert_eq!(
        extract_dispatch_metadata(Some(&explicit_doc), "9")
            .unwrap()
            .adam_id,
        "9"
    );

    assert!(extract_dispatch_metadata(None, "1").is_none());
    assert!(extract_dispatch_metadata(Some(&json!({"metadata": {}})), "1").is_none());
    let empty_fields = json!({"metadata": {}});
    assert!(extract_dispatch_metadata(Some(&empty_fields), "1").is_none());
}

#[test]
fn catalog_track_metadata_and_dict() {
    let mut track = CatalogTrack::new("555");
    track.title = "Song".to_owned();
    track.artist = "Band".to_owned();
    track.album = "Album".to_owned();
    track.album_artist = "".to_owned();
    track.release_date = "2020-01-02".to_owned();
    track.album_release_date = "".to_owned();
    track.track_number = Some(3);
    track.disc_number = Some(1);
    track.album_id = "900".to_owned();
    track.content_rating = "explicit".to_owned();
    track.artists = vec!["Band".to_owned()];
    track.is_compilation = true;
    assert_eq!(track.year(), "2020");

    let meta = track.to_track_metadata(Some(b"IMG".to_vec()), "image/jpeg", "Lyrics");
    assert_eq!(meta.title, "Song");
    assert_eq!(meta.album_artist, "Band");
    assert_eq!(meta.sort_album_artist, "Band");
    assert_eq!(meta.album_artist, "Band");
    assert_eq!(meta.year, "2020");
    assert_eq!(meta.release_date, "2020-01-02");
    assert_eq!(meta.release_time, "2020-01-02");
    assert_eq!(meta.rating, 1);
    assert_eq!(meta.catalog_id, 555);
    assert_eq!(meta.playlist_id, 900);
    assert_eq!(meta.publisher, "");
    assert_eq!(meta.performer, "Band");
    assert_eq!(meta.lyrics, "Lyrics");
    assert_eq!(meta.artwork, Some(b"IMG".to_vec()));
    assert_eq!(meta.artwork_mime, "image/jpeg");
    assert!(meta.compilation);
    assert_eq!(meta.track_number, Some(3));

    let dict = track.to_dict();
    assert_eq!(dict.get("adam_id"), Some(&Value::String("555".to_owned())));
    assert_eq!(dict.get("is_compilation"), Some(&Value::Bool(true)));
    assert!(!dict.contains_key("playlist_index"));
    assert!(!dict.contains_key("upc"));
    assert!(!dict.contains_key("disc_total"));
    assert_eq!(dict.get("content_rating"), Some(&Value::String("explicit".to_owned())));
}
