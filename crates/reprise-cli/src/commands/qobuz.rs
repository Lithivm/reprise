//! `reprise qobuz login/search/album/track`：Qobuz 源 CLI 接线（M3）。
//!
//! 薄壳：参数解析 + 会话解析 + 输出渲染；业务逻辑在
//! `reprise-runtime::sources::qobuz`。
//!
//! 凭据优先级：CLI flag > 环境变量（`QOBUZ_APP_ID`/`QOBUZ_APP_SECRET`/`QOBUZ_EMAIL`/
//! `QOBUZ_PASSWORD`）> `<state>/qobuz.json`（登录时持久化）。不读 TOML（凭据不入库）。
//! 无 TTY 不阻塞：密码可经 `--password-file`/环境变量/stdin 管道提供。

use std::io::Write;
use std::path::Path;
use std::sync::Arc;

use serde_json::{json, Value};

use reprise_net::error::{Error, Result};
use reprise_net::{HttpAll, UreqClient};
use reprise_runtime::sources::naming::NamingTemplates;
use reprise_runtime::sources::qobuz::{
    self, QobuzClient, QobuzSession, TargetKind, resolve_target,
};

use crate::cli::{
    QobuzArgs, QobuzCommand, QobuzCommon, QobuzDownloadArgs, QobuzLoginArgs, QobuzSearchArgs,
};
use crate::config::RepriseConfig;
use crate::output::{emit_action_output, exit_codes};

/// 子命令分发。
pub fn execute(args: &QobuzArgs, _config: &RepriseConfig, json: bool, quiet: bool) -> Result<i32> {
    match &args.command {
        QobuzCommand::Login(a) => login(a, json, quiet),
        QobuzCommand::Search(a) => search(a, json, quiet),
        QobuzCommand::Album(a) => download(a, "album", json, quiet),
        QobuzCommand::Track(a) => download(a, "track", json, quiet),
    }
}

// ---------------------------------------------------------------------------
// 会话解析
// ---------------------------------------------------------------------------

/// 解析应用凭据（flag > 环境变量 > 会话文件），返回可持久化的会话。
fn resolve_credentials(common: &QobuzCommon) -> Result<QobuzSession> {
    let stored = QobuzSession::load(Path::new(&common.state))
        .unwrap_or_else(|| QobuzSession::unauthenticated(String::new(), String::new()));
    let pick = |flag: &Option<String>, env: &str, stored_value: &str| -> String {
        flag.clone()
            .or_else(|| std::env::var(env).ok())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| stored_value.to_owned())
    };
    Ok(QobuzSession {
        app_id: pick(&common.app_id, "QOBUZ_APP_ID", &stored.app_id),
        app_secret: pick(&common.app_secret, "QOBUZ_APP_SECRET", &stored.app_secret),
        user_id: stored.user_id,
        user_auth_token: stored.user_auth_token,
    })
}

fn build_client(common: &QobuzCommon, session: QobuzSession) -> Result<QobuzClient> {
    let http: Arc<dyn HttpAll> = match common.proxy.as_deref() {
        Some(url) => Arc::new(UreqClient::with_proxy_url(url)?),
        None => Arc::new(UreqClient::new()),
    };
    QobuzClient::new(http, session)
}

/// 需登录会话的操作：解析凭据并要求已有 user_auth_token。
fn require_client(common: &QobuzCommon) -> Result<QobuzClient> {
    let session = resolve_credentials(common)?;
    if session.user_auth_token.is_empty() {
        return Err(Error::new(
            "Qobuz 未登录：先运行 `reprise qobuz login --email <EMAIL> --password-file <FILE>`",
        ));
    }
    build_client(common, session)
}

// ---------------------------------------------------------------------------
// login
// ---------------------------------------------------------------------------

fn read_password(args: &QobuzLoginArgs) -> Result<String> {
    if let Some(path) = args.password_file.as_deref() {
        let text = std::fs::read_to_string(path)
            .map_err(|e| Error::new(format!("failed to read password file {path:?}: {e}")))?;
        let password = text.trim().to_owned();
        if password.is_empty() {
            return Err(Error::new(format!("password file {path:?} is empty")));
        }
        return Ok(password);
    }
    if let Ok(password) = std::env::var("QOBUZ_PASSWORD") {
        if !password.is_empty() {
            return Ok(password);
        }
    }
    // stdin 一行（与 Apple login 一致：提示走 stderr，可管道喂入）。
    eprint!("Qobuz password: ");
    std::io::stderr().flush().ok();
    let mut line = String::new();
    let read = std::io::stdin()
        .read_line(&mut line)
        .map_err(|e| {
            Error::new(format!(
                "failed to read password from stdin: {e} (use --password-file or QOBUZ_PASSWORD)"
            ))
        })?;
    if read == 0 {
        return Err(Error::new(
            "password is required (use --password-file, QOBUZ_PASSWORD, or pipe it to stdin)",
        ));
    }
    let password = line.trim().to_owned();
    if password.is_empty() {
        return Err(Error::new("password is empty"));
    }
    Ok(password)
}

fn login(args: &QobuzLoginArgs, json: bool, quiet: bool) -> Result<i32> {
    let session = resolve_credentials(&args.common)?;
    if session.app_id.is_empty() || session.app_secret.is_empty() {
        return Err(Error::new(
            "Qobuz app_id/app_secret 缺失：--app-id/--app-secret 或环境变量 QOBUZ_APP_ID/QOBUZ_APP_SECRET",
        ));
    }
    let email = args
        .email
        .clone()
        .or_else(|| std::env::var("QOBUZ_EMAIL").ok())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Error::new("Qobuz 邮箱缺失：--email 或环境变量 QOBUZ_EMAIL"))?;
    let password = read_password(args)?;

    let mut client = build_client(&args.common, session)?;
    let session = client.login(&email, &password)?;
    session.save(Path::new(&args.common.state))?;

    let payload = json!({
        "status": "ok",
        "user_id": session.user_id,
        "session_file": QobuzSession::path_in(Path::new(&args.common.state)),
    });
    emit_action_output(
        json,
        quiet,
        &payload,
        &format!("Qobuz 登录成功（user {}），会话已保存", session.user_id),
    );
    Ok(exit_codes::OK)
}

// ---------------------------------------------------------------------------
// search
// ---------------------------------------------------------------------------

fn search(args: &QobuzSearchArgs, json: bool, quiet: bool) -> Result<i32> {
    let client = require_client(&args.common)?;
    if args.albums {
        let albums = client.search_albums(&args.query, args.limit)?;
        let items: Vec<Value> = albums
            .iter()
            .map(|album| {
                json!({
                    "id": album.id,
                    "title": album.title,
                    "artist": album.artist,
                    "upc": album.upc,
                    "url": album.url,
                    "cover_url": album.cover_url,
                    "date": album.date,
                })
            })
            .collect();
        let payload = json!({ "kind": "albums", "count": items.len(), "results": items });
        emit_action_output(
            json,
            quiet,
            &payload,
            &format!("找到 {} 张专辑", items.len()),
        );
    } else {
        let tracks = client.search_tracks(&args.query, args.limit)?;
        let items: Vec<Value> = tracks
            .iter()
            .map(|track| {
                json!({
                    "source": "qobuz",
                    "id": track.source_id,
                    "title": track.title,
                    "artist": track.artist,
                    "album": track.album,
                    "duration_ms": track.duration_ms,
                    "isrc": track.isrc,
                    "track_number": track.track_number,
                    "disc_number": track.disc_number,
                })
            })
            .collect();
        let payload = json!({ "kind": "tracks", "count": items.len(), "results": items });
        emit_action_output(
            json,
            quiet,
            &payload,
            &format!("找到 {} 首曲目", items.len()),
        );
    }
    Ok(exit_codes::OK)
}

// ---------------------------------------------------------------------------
// album / track 下载
// ---------------------------------------------------------------------------

fn download(args: &QobuzDownloadArgs, default_kind: &str, json: bool, quiet: bool) -> Result<i32> {
    let client = require_client(&args.common)?;
    let hint = args.kind.as_deref().unwrap_or(default_kind);
    let target = resolve_target(&args.target, Some(hint))?;
    let out_dir = Path::new(&args.out);
    let cover = !args.no_cover;
    let naming = NamingTemplates {
        name_template: args.name_template.clone(),
        dir_template: args.dir_template.clone(),
    };

    match target.kind {
        TargetKind::Album => {
            let report = client.download_album(
                &target.id,
                out_dir,
                &args.quality,
                args.overwrite,
                cover,
                &naming,
            )?;
            let downloaded: Vec<Value> = report
                .downloaded
                .iter()
                .map(|item| {
                    json!({
                        "path": item.path,
                        "format_id": item.format_id,
                        "quality": qobuz::format::name(item.format_id),
                        "bytes": item.bytes,
                        "resumed": item.resumed,
                    })
                })
                .collect();
            let failed: Vec<Value> = report
                .failed
                .iter()
                .map(|(id, error)| json!({ "track_id": id, "error": error }))
                .collect();
            let payload = json!({
                "album": {
                    "id": report.album.id,
                    "title": report.album.title,
                    "artist": report.album.artist,
                },
                "dir": report.dir,
                "downloaded": downloaded,
                "failed": failed,
            });
            emit_action_output(
                json,
                quiet,
                &payload,
                &format!(
                    "专辑 «{}»：{} 首 → {}",
                    report.album.title,
                    downloaded.len(),
                    report.dir.display()
                ),
            );
            if failed.is_empty() {
                Ok(exit_codes::OK)
            } else {
                // 部分曲目失败：报告已输出，退出码标记动作失败。
                Ok(exit_codes::ACTION_FAILED)
            }
        }
        TargetKind::Track => {
            let track_id: i64 = target.id.parse().map_err(|_| {
                Error::new(format!("Qobuz 单曲 id 必须为数字：{}", target.id))
            })?;
            let downloaded = client.download_single(
                track_id,
                out_dir,
                &args.quality,
                args.overwrite,
                cover,
                &naming,
            )?;
            let payload = json!({
                "path": downloaded.path,
                "format_id": downloaded.format_id,
                "quality": qobuz::format::name(downloaded.format_id),
                "bytes": downloaded.bytes,
                "resumed": downloaded.resumed,
            });
            emit_action_output(
                json,
                quiet,
                &payload,
                &format!(
                    "已下载 → {}（{}）",
                    downloaded.path.display(),
                    qobuz::format::name(downloaded.format_id)
                ),
            );
            Ok(exit_codes::OK)
        }
    }
}