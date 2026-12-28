//! `reprise netease login/search/playlist/album/song/logout`：网易云源 CLI 接线（M4）。
//!
//! 薄壳：参数解析 + 会话解析 + 输出渲染；业务逻辑在
//! `reprise-runtime::sources::netease`。
//!
//! 会话：设备身份与 cookie 持久化于 `<state>/netease.json`（明文，与 Apple/Qobuz
//! 同信任级；`state/` 已 gitignore，凭据不入库）。无 TTY 不阻塞：密码可经
//! `--password-file`/环境变量/stdin 管道提供；扫码登录把深链打到 stderr 供手机打开。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use reprise_net::error::{Error, Result};
use reprise_net::{HttpAll, UreqClient};
use reprise_runtime::sources::netease::client::LoginSecret;
use reprise_runtime::sources::netease::link::ResourceKind;
use reprise_runtime::sources::netease::session::Session;
use reprise_runtime::orchestrate::{
    self, DownloadJob, NeteaseJob, NeteaseOptions, ProgressEvent, ProgressFn,
};
use reprise_runtime::sources::netease::{ClientOptions, Level, NeteaseClient, QrState, ResolveSource};

use crate::cli::{
    NeteaseArgs, NeteaseCommand, NeteaseCommon, NeteaseDownloadArgs, NeteaseLoginArgs,
    NeteaseSearchArgs,
};
use crate::config::RepriseConfig;
use crate::output::{emit_action_output, emit_action_result, exit_codes};

/// 子命令分发。
pub fn execute(args: &NeteaseArgs, _config: &RepriseConfig, json: bool, quiet: bool) -> Result<i32> {
    match &args.command {
        NeteaseCommand::Login(a) => login(a, json, quiet),
        NeteaseCommand::Search(a) => search(a, json, quiet),
        NeteaseCommand::Playlist(a) => download(a, ResourceKind::Playlist, json, quiet),
        NeteaseCommand::Album(a) => download(a, ResourceKind::Album, json, quiet),
        NeteaseCommand::Song(a) => download(a, ResourceKind::Song, json, quiet),
        NeteaseCommand::Logout(a) => logout(a, json, quiet),
    }
}

// ---------------------------------------------------------------------------
// 客户端构建
// ---------------------------------------------------------------------------

fn build_http(common: &NeteaseCommon) -> Result<Arc<dyn HttpAll>> {
    Ok(match common.proxy.as_deref() {
        Some(url) => Arc::new(UreqClient::with_proxy_url(url)?),
        None => Arc::new(UreqClient::new()),
    })
}

/// 构建客户端：会话从 `<state>/netease.json` 加载（缺省新建匿名设备）。
fn build_client(common: &NeteaseCommon, http: Arc<dyn HttpAll>) -> NeteaseClient {
    let session = Session::load(Path::new(&common.state)).unwrap_or_default();
    NeteaseClient::new(http, session, ClientOptions::default())
}

fn save_session(client: &NeteaseClient, common: &NeteaseCommon) -> Result<()> {
    client
        .session()
        .save(Path::new(&common.state))
        .map_err(|e| Error::new(format!("failed to save session: {e}")))
}

// ---------------------------------------------------------------------------
// login
// ---------------------------------------------------------------------------

fn read_password(args: &NeteaseLoginArgs) -> Result<String> {
    if let Some(path) = args.password_file.as_deref() {
        let text = std::fs::read_to_string(path)
            .map_err(|e| Error::new(format!("failed to read password file {path:?}: {e}")))?;
        let password = text.trim().to_owned();
        if password.is_empty() {
            return Err(Error::new(format!("password file {path:?} is empty")));
        }
        return Ok(password);
    }
    if let Ok(password) = std::env::var("NETEASE_PASSWORD") {
        if !password.is_empty() {
            return Ok(password);
        }
    }
    // stdin 一行（与 qobuz login 一致：提示走 stderr，可管道喂入）。
    eprint!("NetEase Cloud Music password: ");
    std::io::stderr().flush().ok();
    let mut line = String::new();
    let read = std::io::stdin().read_line(&mut line).map_err(|e| {
        Error::new(format!(
            "failed to read password from stdin: {e} (use --password-file or NETEASE_PASSWORD)"
        ))
    })?;
    if read == 0 {
        return Err(Error::new(
            "no password provided (use --password-file, NETEASE_PASSWORD, or stdin)",
        ));
    }
    Ok(line.trim().to_owned())
}

fn login(args: &NeteaseLoginArgs, json: bool, quiet: bool) -> Result<i32> {
    let http = build_http(&args.common)?;

    // cookie 导入：整串 cookie 文本进会话，校验后持久化。
    if let Some(path) = args.cookie_file.as_deref() {
        let text = std::fs::read_to_string(path)
            .map_err(|e| Error::new(format!("failed to read cookie file {path:?}: {e}")))?;
        let client = build_client(&args.common, http);
        let imported = client.update_session(|s| s.import_cookie_text(&text));
        if !imported {
            return Err(Error::new(
                "no recognizable cookie in the text (need MUSIC_A / MUSIC_U etc.)",
            ));
        }
        let account = match client.refresh_account() {
            Ok(account) => account,
            Err(e) => {
                return Err(Error::new(format!(
                    "cookie validation failed ({e}); please copy a fresh cookie from your browser"
                )));
            }
        };
        save_session(&client, &args.common)?;
        let payload = json!({
            "account": {
                "user_id": account.user_id,
                "nickname": account.nickname,
                "vip_type": account.vip_type,
            },
        });
        emit_action_output(
            json,
            quiet,
            &payload,
            &format!("logged in: {} (cookie import)", account.nickname),
        );
        return Ok(exit_codes::OK);
    }

    // 手机登录：--send-captcha 只发验证码；--captcha 或密码登录。
    if let Some(phone) = args.cellphone.as_deref() {
        let client = build_client(&args.common, http);
        if args.send_captcha {
            client.send_sms_captcha(phone, &args.country_code)?;
            emit_action_output(
                json,
                quiet,
                &json!({ "phone": phone }),
                &format!("verification code sent to {phone}; then run `reprise netease login --cellphone {phone} --captcha <code>`"),
            );
            return Ok(exit_codes::OK);
        }
        let secret = match args.captcha.as_deref() {
            Some(code) => LoginSecret::Captcha(code),
            None => LoginSecret::Password(&read_password(args)?),
        };
        let account = client.login_cellphone(phone, &args.country_code, secret)?;
        save_session(&client, &args.common)?;
        let payload = json!({
            "account": {
                "user_id": account.user_id,
                "nickname": account.nickname,
                "vip_type": account.vip_type,
            },
        });
        emit_action_output(
            json,
            quiet,
            &payload,
            &format!("logged in: {} (phone)", account.nickname),
        );
        return Ok(exit_codes::OK);
    }

    // 扫码登录（缺省）：深链打到 stderr，轮询至确认/超时。
    let client = build_client(&args.common, http);
    let key = client.qr_login_key()?;
    let url = NeteaseClient::qr_login_url(&key);
    eprintln!("scan with the NetEase Cloud Music mobile app (or open {url})");
    let deadline = Instant::now() + Duration::from_secs(args.timeout.max(1));
    let mut last_state = String::new();
    loop {
        match client.qr_login_check(&key) {
            Ok(QrState::Waiting) => {}
            Ok(QrState::Scanned { nickname, .. }) => {
                let state = format!("scanned ({nickname}); waiting for confirmation on the phone…");
                if state != last_state {
                    eprintln!("{state}");
                    last_state = state;
                }
            }
            Ok(QrState::Confirmed) => {
                let account = client.refresh_account().ok();
                save_session(&client, &args.common)?;
                let payload = json!({
                    "account": account.as_ref().map(|a| json!({
                        "user_id": a.user_id,
                        "nickname": a.nickname,
                        "vip_type": a.vip_type,
                    })),
                    "qr_url": url,
                });
                let summary = match &account {
                    Some(a) => format!("logged in: {}", a.nickname),
                    None => "logged in (QR scan)".to_owned(),
                };
                emit_action_output(json, quiet, &payload, &summary);
                return Ok(exit_codes::OK);
            }
            Ok(QrState::Expired) => {
                return Err(Error::new("QR code expired; please run login again"));
            }
            Ok(QrState::Other { code, message }) => {
                return Err(Error::new(format!("QR login failed ({code}): {message}")));
            }
            Err(e) => return Err(Error::new(format!("QR login failed: {e}"))),
        }
        if Instant::now() >= deadline {
            return Err(Error::new(format!(
                "login timed out after {} s; retry or import via --cookie-file",
                args.timeout
            )));
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

// ---------------------------------------------------------------------------
// search
// ---------------------------------------------------------------------------

fn search(args: &NeteaseSearchArgs, json: bool, quiet: bool) -> Result<i32> {
    let http = build_http(&args.common)?;
    let client = build_client(&args.common, http);
    let tracks = client.search_songs(&args.query, args.limit)?;
    let items: Vec<Value> = tracks
        .iter()
        .map(|t| {
            json!({
                "id": t.id,
                "name": t.name,
                "artist": t.artist_names("、"),
                "album": t.album.name,
                "duration_ms": t.duration_ms,
            })
        })
        .collect();
    let payload = json!({
        "query": args.query,
        "count": items.len(),
        "items": items,
    });
    emit_action_output(
        json,
        quiet,
        &payload,
        &format!("\"{}\": {} tracks", args.query, items.len()),
    );
    Ok(exit_codes::OK)
}

// ---------------------------------------------------------------------------
// 下载
// ---------------------------------------------------------------------------

fn download(
    args: &NeteaseDownloadArgs,
    kind: ResourceKind,
    json: bool,
    quiet: bool,
) -> Result<i32> {
    // 预校验（保留原报错文案）；编排层构建 EngineOptions 时会再解析一次。
    if let Some(spec) = args.tracks.as_deref() {
        if !spec.trim().eq_ignore_ascii_case("all") {
            reprise_net::urls::parse_track_selection(spec)?;
        }
    }
    Level::parse(&args.level).ok_or_else(|| {
        Error::new(format!(
            "unknown sound quality {:?}; available: standard|higher|exhigh|lossless|hires|jyeffect|sky|jymaster",
            args.level
        ))
    })?;
    // ⑥ 音质回退优先级（降序逗号分隔）；缺省空 → 引擎只试 level。
    if let Some(spec) = args.quality_priority.as_deref() {
        for part in spec.split(',') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            if Level::parse(part).is_none() {
                return Err(Error::new(format!(
                    "unknown sound quality {:?} (--quality-priority); available: standard|higher|exhigh|lossless|hires|jyeffect|sky|jymaster",
                    part
                )));
            }
        }
    }
    let http = build_http(&args.common)?;
    let client = build_client(&args.common, http.clone());
    // 取流源：auto（未登录默认 GD Studio，已登录默认官方）；也可显式 official/gd。
    let resolve_source = if args.source.trim().is_empty()
        || args.source.eq_ignore_ascii_case("auto")
    {
        ResolveSource::auto(client.is_logged_in())
    } else {
        ResolveSource::parse(&args.source).ok_or_else(|| {
            Error::new(format!(
                "unknown source {:?}; available: auto|official|gd",
                args.source
            ))
        })?
    };

    // 进度：百分比变化 ≥1% 才打一行 stderr（FileBytes 回调太密）。
    let last_pct = Arc::new(AtomicU64::new(0));
    let progress: ProgressFn = {
        let last_pct = last_pct.clone();
        Arc::new(move |event| {
            let (done, total) = match event {
                ProgressEvent::FileBytes { done, total } => (done, total),
                _ => return,
            };
            if total == 0 {
                return;
            }
            let pct = done * 100 / total;
            let prev = last_pct.swap(pct, Ordering::Relaxed);
            if pct >= 100 || prev + 1 < pct {
                eprintln!("  progress {done}/{total} bytes ({pct}%)");
            }
        })
    };

    let outcome = orchestrate::download(
        DownloadJob::Netease(NeteaseJob {
            client,
            http,
            target: args.target.clone(),
            bare_id_kind: kind,
            options: NeteaseOptions {
                out_dir: PathBuf::from(&args.out),
                level: args.level.clone(),
                quality_priority: args.quality_priority.clone(),
                overwrite: args.overwrite,
                embed_cover: !args.no_cover,
                write_lyrics: !args.no_lyrics,
                allow_lower_quality: args.allow_lower_quality,
                name_template: args.name_template.clone(),
                dir_template: args.dir_template.clone(),
                concurrency: 1,
                resolve_source,
                track_selection: args.tracks.clone(),
            },
        }),
        Some(progress),
    )
    .map_err(|e| Error::new(e.to_string()))?;

    // native 已对齐既有 JSON 契约；skipped 历史上并入 failed（带
    // 「skipped (exists): …」文案），保持契约不另立键。
    let mut payload = outcome.native;
    if let Some(skipped) = payload
        .get("skipped")
        .and_then(Value::as_array)
        .cloned()
    {
        let failed = payload
            .get_mut("failed")
            .and_then(Value::as_array_mut)
            .expect("native 必含 failed");
        for path in skipped {
            failed.push(json!({
                "error": format!("skipped (exists): {}", path.as_str().unwrap_or(""))
            }));
        }
        payload
            .as_object_mut()
            .expect("native 为对象")
            .remove("skipped");
    }
    let done_count = payload
        .get("downloaded")
        .and_then(Value::as_array)
        .map(|a| a.len())
        .unwrap_or(0);
    let failed_count = payload
        .get("failed")
        .and_then(Value::as_array)
        .map(|a| a.len())
        .unwrap_or(0);
    let summary = format!(
        "\"{}\": {} tracks, {} ok, {} failed → {}",
        payload
            .get("collection")
            .and_then(|c| c.get("name"))
            .and_then(Value::as_str)
            .unwrap_or(""),
        payload
            .get("collection")
            .and_then(|c| c.get("total"))
            .and_then(Value::as_i64)
            .unwrap_or(0),
        done_count,
        failed_count,
        args.out
    );
    emit_action_result(json, quiet, &payload, &summary, failed_count == 0);
    if failed_count == 0 {
        Ok(exit_codes::OK)
    } else if done_count == 0 {
        Ok(exit_codes::ACTION_FAILED)
    } else {
        // 部分成功：仍返回成功，失败项在 payload/summary 里可见。
        Ok(exit_codes::OK)
    }
}

// ---------------------------------------------------------------------------
// logout
// ---------------------------------------------------------------------------

fn logout(args: &NeteaseCommon, json: bool, quiet: bool) -> Result<i32> {
    let http = build_http(args)?;
    let client = build_client(args, http);
    // 远端登出尽力而为（未登录时失败无妨）；本地会话一定清除。
    let _ = client.logout();
    save_session(&client, args)?;
    emit_action_output(json, quiet, &json!({ "logged_out": true }), "logged out");
    Ok(exit_codes::OK)
}