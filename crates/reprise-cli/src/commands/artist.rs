//! `reprise artist`：艺人专辑列表与批量下载（复用 `search::artist_albums` 与
//! 各源既有下载命令，不另写下载流程）。支持多个艺人 ID 与 `--ids-from -`。

use std::path::Path;
use std::sync::Arc;

use serde_json::{json, Value};

use reprise_net::error::{Error, Result};
use reprise_net::http::HttpAll;
use reprise_net::urls::select_tracks;
use reprise_net::UreqClient;
use reprise_runtime::sources::netease::session::Session;
use reprise_runtime::sources::netease::{ClientOptions, NeteaseClient};
use reprise_runtime::sources::qobuz::{QobuzClient, QobuzSession};
use reprise_runtime::sources::search::{self, SearchHit, SearchKind};
use reprise_runtime::sources::Source;

use crate::cli::{
    ArtistArgs, NeteaseCommon, NeteaseDownloadArgs, NeteaseCommand, NeteaseArgs, QobuzCommon,
    QobuzDownloadArgs, QobuzCommand, QobuzArgs, RunArgs,
};
use crate::commands::{library, netease, qobuz, run};
use crate::config::RepriseConfig;
use crate::output::{emit_action_result, exit_codes};

pub fn execute(args: &ArtistArgs, config: &RepriseConfig, json: bool, quiet: bool) -> Result<i32> {
    let source = parse_source(&args.source)?;
    for spec in [args.albums.as_deref(), args.tracks.as_deref()]
        .into_iter()
        .flatten()
    {
        if !spec.trim().eq_ignore_ascii_case("all") {
            reprise_net::urls::parse_track_selection(spec)?;
        }
    }
    let mut ids = args.ids.clone();
    if let Some(file) = args.ids_from.as_deref() {
        ids.extend(library::read_lines(file)?);
    }
    if ids.is_empty() {
        return Err(Error::new("no artist ids specified (use ARTIST_ID or --ids-from)"));
    }

    let http: Arc<dyn HttpAll> = match args.proxy.as_deref() {
        Some(url) => Arc::new(UreqClient::with_proxy_url(url)?),
        None => Arc::new(UreqClient::new()),
    };
    let qobuz_session = resolve_qobuz_session(&args.state);
    let qobuz = if qobuz_session.app_id.is_empty() || qobuz_session.app_secret.is_empty() {
        None
    } else {
        QobuzClient::new(http.clone(), qobuz_session).ok()
    };
    let netease_session = Session::load(Path::new(&args.state)).unwrap_or_default();
    let netease = NeteaseClient::new(http.clone(), netease_session, ClientOptions::default());

    let mut results = Vec::new();
    let mut total_failed = Vec::new();
    let mut downloaded = 0usize;
    for id in &ids {
        let hit = SearchHit {
            source,
            kind: SearchKind::Artist,
            source_id: id.clone(),
            title: args.name.clone().unwrap_or_default(),
            artist: args.name.clone().unwrap_or_default(),
            album: String::new(),
            duration_ms: None,
            url: None,
            cover_url: None,
        };
        let albums = search::artist_albums(http.as_ref(), &hit, qobuz.as_ref(), Some(&netease))
            .map_err(Error::new)?;
        let selected = select_tracks(&albums, args.albums.as_deref())?;
        let items: Vec<Value> = selected
            .iter()
            .map(|album| {
                json!({
                    "index": albums.iter().position(|a| a == album).map(|i| i + 1),
                    "source": album.source.to_string(),
                    "source_id": album.source_id,
                    "title": album.title,
                    "artist": album.artist,
                    "url": album.url,
                })
            })
            .collect();

        // 批量下载时子命令只输出 stderr 进度，避免 --json 出现多份 JSON 文档。
        let mut failed = Vec::new();
        if args.yes {
            for album in &selected {
                let outcome = match source {
                    Source::Apple => run::execute(
                        &RunArgs {
                            urls: vec![album.url.clone().unwrap_or_else(|| {
                                format!("https://music.apple.com/us/album/{}", album.source_id)
                            })],
                            tracks: args.tracks.clone(),
                            quality: args.quality.clone(),
                            out: Some(args.out.clone()),
                            state: Some(args.state.clone()),
                            proxy: args.proxy.clone(),
                            concurrency: Some(args.concurrency),
                            ..Default::default()
                        },
                        config,
                        false,
                        true,
                    ),
                    Source::Qobuz => qobuz::execute(
                        &QobuzArgs {
                            command: QobuzCommand::Album(QobuzDownloadArgs {
                                target: album.source_id.clone(),
                                kind: Some("album".into()),
                                out: args.out.clone(),
                                quality: args.quality.clone().unwrap_or_else(|| "best".into()),
                                no_cover: false,
                                no_lyrics: false,
                                overwrite: false,
                                name_template: None,
                                dir_template: None,
                                tracks: args.tracks.clone(),
                                common: QobuzCommon {
                                    app_id: None,
                                    app_secret: None,
                                    state: args.state.clone(),
                                    proxy: args.proxy.clone(),
                                },
                            }),
                        },
                        config,
                        false,
                        true,
                    ),
                    Source::Netease => netease::execute(
                        &NeteaseArgs {
                            command: NeteaseCommand::Album(NeteaseDownloadArgs {
                                target: album.source_id.clone(),
                                out: args.out.clone(),
                                level: args.quality.clone().unwrap_or_else(|| "lossless".into()),
                                no_cover: false,
                                no_lyrics: false,
                                overwrite: false,
                                allow_lower_quality: false,
                                quality_priority: None,
                                name_template: None,
                                dir_template: None,
                                tracks: args.tracks.clone(),
                                source: "auto".into(),
                                common: NeteaseCommon {
                                    state: args.state.clone(),
                                    proxy: args.proxy.clone(),
                                },
                            }),
                        },
                        config,
                        false,
                        true,
                    ),
                };
                match outcome {
                    Ok(0) => {}
                    Ok(code) => failed.push(json!({ "album": album.source_id, "code": code })),
                    Err(error) => {
                        failed.push(json!({ "album": album.source_id, "error": error.to_string() }))
                    }
                }
            }
        }
        let artist_done = selected.len().saturating_sub(failed.len());
        downloaded += artist_done;
        total_failed.extend(failed.iter().cloned());
        results.push(json!({
            "id": id,
            "artist": args.name.as_deref().unwrap_or(id),
            "source": source.to_string(),
            "albums": items,
            "selected_count": selected.len(),
            "downloaded": artist_done,
            "failed": failed,
        }));
    }

    let mut payload = json!({
        "dry_run": !args.yes,
        "results": results,
        "downloaded": downloaded,
        "failed": total_failed,
    });
    if results.len() == 1 {
        payload["artist"] = results[0]["artist"].clone();
        payload["source"] = results[0]["source"].clone();
        payload["albums"] = results[0]["albums"].clone();
        payload["selected_count"] = results[0]["selected_count"].clone();
    }
    let summary = if args.yes {
        format!("artist: downloaded {}/{} selected albums", downloaded, payload["results"].as_array().unwrap().iter().map(|r| r["selected_count"].as_u64().unwrap_or(0)).sum::<u64>())
    } else {
        format!(
            "artist: {} ids, {} albums selected (dry run; pass --yes to download)",
            ids.len(),
            payload["results"].as_array().unwrap().iter().map(|r| r["selected_count"].as_u64().unwrap_or(0)).sum::<u64>()
        )
    };
    emit_action_result(json, quiet, &payload, &summary, total_failed.is_empty());
    Ok(if total_failed.is_empty() {
        exit_codes::OK
    } else {
        exit_codes::ACTION_FAILED
    })
}

fn parse_source(raw: &str) -> Result<Source> {
    match raw.to_ascii_lowercase().as_str() {
        "apple" | "itunes" => Ok(Source::Apple),
        "netease" | "wy" => Ok(Source::Netease),
        "qobuz" => Ok(Source::Qobuz),
        other => Err(Error::new(format!(
            "unknown source {other:?}; available: apple|netease|qobuz"
        ))),
    }
}

fn resolve_qobuz_session(state: &str) -> QobuzSession {
    let stored = QobuzSession::load(Path::new(state))
        .unwrap_or_else(|| QobuzSession::unauthenticated(String::new(), String::new()));
    let pick = |env: &str, stored_value: &str| -> String {
        std::env::var(env)
            .ok()
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| stored_value.to_owned())
    };
    QobuzSession {
        app_id: pick("QOBUZ_APP_ID", &stored.app_id),
        app_secret: pick("QOBUZ_APP_SECRET", &stored.app_secret),
        user_id: stored.user_id,
        user_auth_token: stored.user_auth_token,
    }
}
