//! Tests for the track metadata helpers (hiro `runtime.py`
//! `_extract_track_title` / `_merge_catalog_tracks` / `_enrich_track_metadata`
//! and `resolve_storefront`): field coalescing rules, AMDL enrichment, and
//! storefront resolution.

use reprise_auth::live::catalog::CatalogTrack;
use reprise_crypto::mp4::TrackMetadata;
use reprise_net::urls::StoreLink;
use reprise_runtime::run_context::RunContext;
use reprise_runtime::song_meta::{
    enrich_track_metadata, extract_track_title, merge_catalog_tracks, resolve_storefront,
};
use serde_json::json;

// ---- extract_track_title ----

#[test]
fn extract_track_title_searches_metadata_item_and_document() {
    // metadata.itemName wins.
    let doc = json!({
        "songList": [{"metadata": {"itemName": "  Song A  "}, "itemName": "Item B"}],
        "itemName": "Doc C",
    });
    assert_eq!(extract_track_title(Some(&doc)), "Song A");

    // Falls back to the item, then the document.
    let doc = json!({"songList": [{"itemName": "Item B"}], "title": "Doc C"});
    assert_eq!(extract_track_title(Some(&doc)), "Item B");
    let doc = json!({"title": "  Doc C  "});
    assert_eq!(extract_track_title(Some(&doc)), "Doc C");

    // songName/name/title keys in priority order.
    let doc = json!({"songList": [{"metadata": {"name": "Name", "title": "Title"}}]});
    assert_eq!(extract_track_title(Some(&doc)), "Name");

    // Blank values are skipped; non-dict songList falls back to the document.
    let doc = json!({"songList": [{"metadata": {"itemName": "   "}, "itemName": "Item"}]});
    assert_eq!(extract_track_title(Some(&doc)), "Item");
    let doc = json!({"songList": "not-a-list", "itemName": "Doc"});
    assert_eq!(extract_track_title(Some(&doc)), "Doc");

    // No title anywhere / missing doc.
    assert_eq!(extract_track_title(Some(&json!({"metadata": {}}))), "");
    assert_eq!(extract_track_title(None), "");
}

// ---- merge_catalog_tracks ----

fn track(adam_id: &str) -> CatalogTrack {
    CatalogTrack::new(adam_id)
}

#[test]
fn merge_catalog_tracks_handles_missing_sides() {
    let primary = track("111");
    assert_eq!(merge_catalog_tracks(None, None), None);
    assert_eq!(merge_catalog_tracks(None, Some(&primary)), Some(primary.clone()));
    assert_eq!(merge_catalog_tracks(Some(&primary), None), Some(primary));
}

#[test]
fn merge_catalog_tracks_coalesces_fields() {
    let mut primary = track("111");
    primary.title = "Primary".to_owned();
    primary.track_number = Some(3);
    primary.artists = vec!["P Artist".to_owned()];
    primary.album_artists = vec!["P Album Artist".to_owned()];

    let mut fallback = track("999");
    fallback.title = "Fallback".to_owned();
    fallback.track_number = Some(7);
    fallback.artist = "F Artist".to_owned();
    fallback.album_artists = vec!["F Album Artist".to_owned()];
    fallback.isrc = "ISRC-F".to_owned();

    let merged = merge_catalog_tracks(Some(&primary), Some(&fallback)).unwrap();
    // Primary wins for strings/options it carries; fallback fills the gaps.
    assert_eq!(merged.adam_id, "111");
    assert_eq!(merged.title, "Primary");
    assert_eq!(merged.track_number, Some(3));
    assert_eq!(merged.artists, vec!["P Artist".to_owned()]);
    assert_eq!(merged.artist, "F Artist");
    assert_eq!(merged.album_artists, vec!["P Album Artist".to_owned()]);
    assert_eq!(merged.isrc, "ISRC-F");

    // Empty primary strings defer to the fallback.
    let empty_primary = track("111");
    let merged = merge_catalog_tracks(Some(&empty_primary), Some(&fallback)).unwrap();
    assert_eq!(merged.title, "Fallback");
    assert_eq!(merged.album_artists, vec!["F Album Artist".to_owned()]);
}

#[test]
fn merge_catalog_tracks_compilation_drops_album_artists() {
    let mut primary = track("111");
    primary.is_compilation = true;
    primary.album_artists = vec!["P".to_owned()];
    let mut fallback = track("222");
    fallback.album_artists = vec!["F".to_owned()];

    let merged = merge_catalog_tracks(Some(&primary), Some(&fallback)).unwrap();
    assert!(merged.is_compilation);
    assert!(merged.album_artists.is_empty());

    // Compilation on either side clears album artists.
    let mut fallback_only = track("222");
    fallback_only.is_compilation = true;
    let merged = merge_catalog_tracks(Some(&track("111")), Some(&fallback_only)).unwrap();
    assert!(merged.is_compilation);
    assert!(merged.album_artists.is_empty());
}

// ---- enrich_track_metadata ----

#[test]
fn enrich_track_metadata_fills_catalog_fields() {
    let mut track = track("12345");
    track.isrc = "USR1234".to_owned();
    track.copyright = "© 2020".to_owned();
    track.record_label = "Label".to_owned();
    track.upc = "1999".to_owned();
    track.artists = vec!["Artist".to_owned()];
    track.album_artists = vec!["Album Artist".to_owned()];
    track.is_compilation = true;
    track.content_rating = "explicit".to_owned();
    track.album_id = "9000".to_owned();
    track.artist_id = "8000".to_owned();
    track.composer_id = "7000".to_owned();
    track.genre_id = "6000".to_owned();
    track.storefront_id = "143462".to_owned();
    track.release_date = "2020-01-02".to_owned();

    let meta = enrich_track_metadata(Some(&TrackMetadata::default()), Some(&track), "12345")
        .unwrap();
    assert_eq!(meta.isrc, "USR1234");
    assert_eq!(meta.copyright, "© 2020");
    assert_eq!(meta.publisher, "Label");
    assert_eq!(meta.upc, "1999");
    assert_eq!(meta.artists, vec!["Artist".to_owned()]);
    assert_eq!(meta.album_artists, vec!["Album Artist".to_owned()]);
    assert!(meta.compilation);
    assert_eq!(meta.rating, 1);
    assert_eq!(meta.playlist_id, 9000);
    assert_eq!(meta.artist_id, 8000);
    assert_eq!(meta.composer_id, 7000);
    assert_eq!(meta.genre_id, 6000);
    assert_eq!(meta.storefront_id, 143462);
    assert_eq!(meta.release_time, "2020-01-02");
    assert_eq!(meta.catalog_id, 12345);
}

#[test]
fn enrich_track_metadata_rating_and_existing_values() {
    // "clean" maps to 2; unknown ratings leave meta.rating at 0.
    let mut t = track("1");
    t.content_rating = "clean".to_owned();
    let meta = enrich_track_metadata(Some(&TrackMetadata::default()), Some(&t), "1").unwrap();
    assert_eq!(meta.rating, 2);
    t.content_rating = "weird".to_owned();
    let meta = enrich_track_metadata(Some(&TrackMetadata::default()), Some(&t), "1").unwrap();
    assert_eq!(meta.rating, 0);

    // Existing meta values are never overwritten.
    let mut meta = TrackMetadata::default();
    meta.isrc = "EXISTING".to_owned();
    meta.rating = 2;
    meta.catalog_id = 77;
    let mut t = track("1");
    t.isrc = "NEW".to_owned();
    t.content_rating = "explicit".to_owned();
    let meta = enrich_track_metadata(Some(&meta), Some(&t), "1").unwrap();
    assert_eq!(meta.isrc, "EXISTING");
    assert_eq!(meta.rating, 2);
    assert_eq!(meta.catalog_id, 77);

    // Non-numeric ids are ignored.
    let mut t = track("1");
    t.album_id = "abc".to_owned();
    t.artist_id = "-5".to_owned();
    let meta = enrich_track_metadata(Some(&TrackMetadata::default()), Some(&t), "x").unwrap();
    assert_eq!(meta.playlist_id, 0);
    assert_eq!(meta.artist_id, 0);
    assert_eq!(meta.catalog_id, 0);
}

#[test]
fn enrich_track_metadata_sort_fields_and_none_meta() {
    assert_eq!(enrich_track_metadata(None, None, "1"), None);

    // Sort fields derive from the base tags when empty.
    let mut meta = TrackMetadata::default();
    meta.title = "Title".to_owned();
    meta.artist = "Artist".to_owned();
    meta.album = "Album".to_owned();
    meta.composer = "Composer".to_owned();
    meta.release_date = "2021-05-05".to_owned();
    let meta = enrich_track_metadata(Some(&meta), None, "42").unwrap();
    assert_eq!(meta.sort_title, "Title");
    assert_eq!(meta.sort_artist, "Artist");
    assert_eq!(meta.sort_album, "Album");
    assert_eq!(meta.sort_album_artist, "Artist");
    assert_eq!(meta.sort_composer, "Composer");
    assert_eq!(meta.performer, "Artist");
    assert_eq!(meta.release_time, "2021-05-05");
    assert_eq!(meta.catalog_id, 42);
}

// ---- resolve_storefront ----

fn ctx_with_storefront(storefront: &str) -> RunContext {
    use reprise_auth::adi_state::{StateBody, PROFILE_STORE};
    use reprise_auth::profile::DeviceProfile;
    use reprise_auth::store::{StoreClient, StoreSession};
    use reprise_net::http::UreqClient;
    use reprise_net::net::Clock;
    use reprise_runtime::run_context::{RunSource, ReloginOptions, SessionCore};
    use reprise_runtime::traced_http::TracedHttp;
    use std::sync::{Arc, Mutex};

    let clock = Arc::new(Clock::new(0.0));
    let traced = TracedHttp::new(Arc::new(UreqClient::new()), Arc::clone(&clock), false);
    let profile = DeviceProfile::new(
        "android",
        "profile-guid",
        StateBody {
            profile: PROFILE_STORE,
            profile_data: vec![7u8; 60],
            secondary: vec![0u8; 272],
            encrypted_seed: vec![0u8; 32],
            extra_data: vec![0u8; 8],
            option: None,
        },
    );
    let client = StoreClient::from_profile(
        traced.clone(),
        profile.clone(),
        None,
        Some(Box::new(move || clock.now()) as Box<dyn Fn() -> f64 + Send + Sync>),
    )
    .unwrap();
    RunContext {
        normalized_source: RunSource::Subplayback,
        store_profile: profile,
        store_state: None,
        session_path: None,
        traced_http: traced,
        client,
        session_core: Mutex::new(SessionCore {
            session: Arc::new(StoreSession {
                guid: "session-guid".to_owned(),
                user_agent: String::new(),
                machine_id: String::new(),
                storefront: storefront.to_owned(),
                cookies: Default::default(),
                account: serde_json::json!({"dsPersonId": "123"}),
            }),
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
        cert_path: None,
        artwork_cache: std::collections::HashMap::new(),
        meta_cache: Default::default(),
        lyrics_format: "plain".to_owned(),
        alac_repair: true,
        ffmpeg_verify: false,
        save_sidecars: false,
        cover_positions: Default::default(),
        written_cover_positions: Default::default(),
        quality_priority: Vec::new(),
        save_playlist: false,
        muxer: "none".to_owned(),
        progressive: true,
        resume: true,
        fsync: true,
        segment_progress: None,
        relogin_options: ReloginOptions {
            enabled: false,
            email: None,
            password_file: None,
            password_provider: None,
            two_factor: None,
        },
        skip_precheck: false,
        precheck: None,
        lease_enabled: false,
        lease_state: None,
        lease_summary: None,
        lease_renew_buffer: 0.0,
    }
}

#[test]
fn resolve_storefront_prefers_link_then_session() {
    let ctx = ctx_with_storefront("143441-1,29");
    let link = StoreLink {
        kind: "songs".to_owned(),
        resource_id: "123".to_owned(),
        storefront: Some("143462-1,31".to_owned()),
        url: String::new(),
        track_id: None,
    };
    assert_eq!(resolve_storefront(&ctx, &link), "143462-1,31");

    // No link storefront -> derived from the session storefront.
    let link = StoreLink {
        storefront: None,
        ..link
    };
    let resolved = resolve_storefront(&ctx, &link);
    assert!(!resolved.is_empty());
    assert!(resolved.starts_with("143441") || resolved.len() == 2);
}