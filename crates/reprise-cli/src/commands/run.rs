//! `reprise run`：hiro `cli.py` `_run` + run kwargs 映射。
//!
//! 优先级：CLI flag > TOML `[run]` 配置 > 内置默认。
//! 单 URL → `Runtime::run`；多 URL 或 `--batch-file` → `Runtime::run_batch`。
//! 批量模式 `failed_count > 0` → 退出码 1（hiro cli.py:1293-1295）。
//!
//! 与 hiro 的差异（记录于 TODO.md）：
//! - `--cacert`/`--insecure`/`timeout`/`retries`：UreqClient 暂不支持，警告后忽略；
//! - `--subtitles`/`--duration`/`--limit`：radio 未实现，警告后忽略；
//! - `--song-concurrency`>1：B3b 前恒为串行，警告；
//! - `--dry-run`/`--list-variants`：WP6-2 实现，当前报错。

use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::Value;

use reprise_net::error::{Error, Result};
use reprise_net::log::{format_bytes, get_logger, redact_text};
use reprise_net::urls::{
    read_batch_file, validate_dir_template, validate_disc_dir_template, validate_name_template,
    validate_quality, validate_quality_priority, validate_template_tag, validate_video_quality,
};
use reprise_net::UreqClient;
use reprise_runtime::media_outputs::MediaOutputs;
use reprise_runtime::orchestrate::{self, DownloadJob, AppleJob};
use reprise_runtime::run::RunOptions;
use reprise_runtime::runtime::{CreateOptions, Runtime};

use crate::cli::RunArgs;
use crate::config::RepriseConfig;
use crate::output::{emit_action_result, exit_codes};

fn cfg_str(cfg: &BTreeMap<String, Value>, key: &str) -> Option<String> {
    cfg.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn cfg_bool(cfg: &BTreeMap<String, Value>, key: &str) -> Option<bool> {
    cfg.get(key).and_then(Value::as_bool)
}

fn cfg_i64(cfg: &BTreeMap<String, Value>, key: &str) -> Option<i64> {
    cfg.get(key).and_then(Value::as_i64)
}

/// 正向开关（默认开）：CLI `--no-X` 或配置 dest=false → 关。
fn switch_positive(cli_negative: bool, cfg: &BTreeMap<String, Value>, dest: &str) -> bool {
    if cli_negative {
        return false;
    }
    cfg_bool(cfg, dest).unwrap_or(true)
}

/// 负向开关（默认关）：CLI `--no-X` 或配置 dest=true → 开。
fn switch_negative(cli_negative: bool, cfg: &BTreeMap<String, Value>, dest: &str) -> bool {
    cli_negative || cfg_bool(cfg, dest).unwrap_or(false)
}

/// 值选项：CLI > 配置 > None（由调用方补默认）。
fn opt_or_cfg(cli: Option<&String>, cfg: &BTreeMap<String, Value>, key: &str) -> Option<String> {
    cli.cloned().or_else(|| cfg_str(cfg, key))
}

/// 解析后的 run 计划（纯数据，便于测试）。
pub struct ResolvedRun {
    pub options: RunOptions,
    pub urls: Vec<String>,
    pub batch_mode: bool,
    pub state: String,
    pub store_state: Option<String>,
    pub proxy: Option<String>,
}

/// 解析 + 校验（CLI > 配置 > 默认）。无 IO（除 --batch-file 读取）。
pub fn resolve(args: &RunArgs, config: &RepriseConfig) -> Result<ResolvedRun> {
    let cfg = config.values_for(&["run"]);

    let state =
        opt_or_cfg(args.state.as_ref(), &cfg, "state").unwrap_or_else(|| "state".to_owned());
    // --store-state 默认同 --state（帮助文本如此承诺，login 亦然）；
    // 否则 store_profile 拿到 None 会报「Missing dedicated store profile」。
    let store_state = Some(
        opt_or_cfg(args.store_state.as_ref(), &cfg, "store_state")
            .unwrap_or_else(|| state.clone()),
    );
    let quality = validate_quality(
        &opt_or_cfg(args.quality.as_ref(), &cfg, "quality")
            .unwrap_or_else(|| "alac".to_owned()),
    )
    .map_err(|e| Error::new(format!("invalid --quality: {e}")))?;
    let quality_priority = opt_or_cfg(args.quality_priority.as_ref(), &cfg, "quality_priority");
    if let Some(spec) = quality_priority.as_deref() {
        validate_quality_priority(spec)
            .map_err(|e| Error::new(format!("invalid --quality-priority: {e}")))?;
    }
    let video_quality = validate_video_quality(
        &opt_or_cfg(args.video_quality.as_ref(), &cfg, "video_quality")
            .unwrap_or_else(|| "best".to_owned()),
    )
    .map_err(|e| Error::new(format!("invalid --video-quality: {e}")))?;
    let source = opt_or_cfg(args.source.as_ref(), &cfg, "source")
        .unwrap_or_else(|| "subplayback".to_owned());
    if source != "subplayback" && source != "enhanced-hls" {
        return Err(Error::new(format!(
            "invalid --source: expected subplayback or enhanced-hls (got {source:?})"
        )));
    }
    let muxer = opt_or_cfg(args.muxer.as_ref(), &cfg, "muxer").unwrap_or_else(|| "none".to_owned());
    if muxer != "none" && muxer != "auto" {
        return Err(Error::new(format!(
            "invalid --muxer: expected none or auto (got {muxer:?})"
        )));
    }
    let lyrics_format =
        opt_or_cfg(args.lyrics_format.as_ref(), &cfg, "lyrics_format").unwrap_or_else(|| "lrc".to_owned());
    if !matches!(lyrics_format.as_str(), "plain" | "lrc" | "karaoke" | "ttml") {
        return Err(Error::new(format!(
            "invalid --lyrics-format: expected plain/lrc/karaoke/ttml (got {lyrics_format:?})"
        )));
    }
    let artwork_format = validate_artwork_format_str(opt_or_cfg(
        args.artwork_format.as_ref(),
        &cfg,
        "artwork_format",
    ))?;
    let concurrency = args
        .concurrency
        .or_else(|| cfg_i64(&cfg, "concurrency").map(|v| v as u32))
        .unwrap_or(4);
    if concurrency < 1 || concurrency > 8 {
        return Err(Error::new(format!(
            "invalid --concurrency: expected 1-8 (got {concurrency})"
        )));
    }
    let song_concurrency = args
        .song_concurrency
        .or_else(|| cfg_i64(&cfg, "song_concurrency").map(|v| v as u32))
        .unwrap_or(4);
    if song_concurrency < 1 || song_concurrency > 8 {
        return Err(Error::new(format!(
            "invalid --song-concurrency: expected 1-8 (got {song_concurrency})"
        )));
    }

    // 模板校验（友好报错；run 内部也会校验）
    let name_template = opt_or_cfg(args.name_template.as_ref(), &cfg, "name_template");
    if let Some(t) = name_template.as_deref() {
        validate_name_template(t)
            .map_err(|e| Error::new(format!("invalid --name-template: {e}")))?;
    }
    let playlist_name_template =
        opt_or_cfg(args.playlist_name_template.as_ref(), &cfg, "playlist_name_template");
    if let Some(t) = playlist_name_template.as_deref() {
        validate_name_template(t)
            .map_err(|e| Error::new(format!("invalid --playlist-name-template: {e}")))?;
    }
    let dir_template = opt_or_cfg(args.dir_template.as_ref(), &cfg, "dir_template");
    if let Some(t) = dir_template.as_deref() {
        validate_dir_template(t).map_err(|e| Error::new(format!("invalid --dir-template: {e}")))?;
    }
    let playlist_dir_template =
        opt_or_cfg(args.playlist_dir_template.as_ref(), &cfg, "playlist_dir_template");
    if let Some(t) = playlist_dir_template.as_deref() {
        validate_dir_template(t)
            .map_err(|e| Error::new(format!("invalid --playlist-dir-template: {e}")))?;
    }
    let disc_dir_template = opt_or_cfg(args.disc_dir_template.as_ref(), &cfg, "disc_dir_template");
    if let Some(t) = disc_dir_template.as_deref() {
        validate_disc_dir_template(t)
            .map_err(|e| Error::new(format!("invalid --disc-dir-template: {e}")))?;
    }

    let mut options = RunOptions {
        url: String::new(),
        quality,
        out: opt_or_cfg(args.out.as_ref(), &cfg, "out"),
        store_state: store_state.clone(),
        source,
        session_path: opt_or_cfg(args.session.as_ref(), &cfg, "session"),
        cert_path: opt_or_cfg(args.cert.as_ref(), &cfg, "cert"),
        tracks: opt_or_cfg(args.tracks.as_ref(), &cfg, "tracks"),
        overwrite: args.overwrite || cfg_bool(&cfg, "overwrite").unwrap_or(false),
        name_template,
        playlist_name_template,
        dir_template,
        playlist_dir_template,
        disc_dir_template,
        embed_metadata: !switch_negative(args.no_metadata, &cfg, "no_metadata"),
        embed_artwork: !switch_negative(args.no_artwork, &cfg, "no_artwork"),
        artwork_size: args
            .artwork_size
            .or_else(|| cfg_i64(&cfg, "artwork_size"))
            .unwrap_or(5000),
        artwork_format,
        fetch_lyrics: switch_positive(args.no_lyrics, &cfg, "fetch_lyrics"),
        save_sidecars: switch_positive(args.no_sidecars, &cfg, "save_sidecars"),
        media_outputs: MediaOutputs {
            embed_lyrics: switch_positive(args.no_embed_lyrics, &cfg, "embed_lyrics"),
            lyrics_sidecar: switch_positive(args.no_lyrics_sidecar, &cfg, "lyrics_sidecar"),
            embed_artwork: switch_positive(args.no_embed_artwork, &cfg, "embed_artwork"),
            artwork_sidecar: switch_positive(args.no_artwork_sidecar, &cfg, "artwork_sidecar"),
        },
        alac_repair: !switch_negative(args.no_alac_repair, &cfg, "no_alac_repair"),
        ffmpeg_verify: args.ffmpeg_verify || cfg_bool(&cfg, "ffmpeg_verify").unwrap_or(false),
        faststart: !switch_negative(args.no_faststart, &cfg, "no_faststart"),
        concurrency,
        song_concurrency,
        relogin: args.relogin || cfg_bool(&cfg, "relogin").unwrap_or(false),
        email: opt_or_cfg(args.email.as_ref(), &cfg, "email"),
        password_file: opt_or_cfg(args.password_file.as_ref(), &cfg, "password_file"),
        two_factor: opt_or_cfg(args.two_factor.as_ref(), &cfg, "two_factor"),
        skip_precheck: args.skip_precheck || cfg_bool(&cfg, "skip_precheck").unwrap_or(false),
        lease: args.lease || cfg_bool(&cfg, "lease").unwrap_or(false),
        video_quality,
        quality_priority,
        save_playlist: args.save_playlist || cfg_bool(&cfg, "save_playlist").unwrap_or(false),
        muxer,
        progressive: !switch_negative(args.no_progressive, &cfg, "progressive"),
        resume: !switch_negative(args.no_resume, &cfg, "resume"),
        fsync: !switch_negative(args.no_fsync, &cfg, "no_fsync"),
        ..Default::default()
    };

    // 徽标标签：缺省保留 RunOptions 默认（CLI > 配置）
    for (key, cli) in [
        ("explicit_tag", args.explicit_tag.as_ref()),
        ("clean_tag", args.clean_tag.as_ref()),
        ("apple_master_tag", args.apple_master_tag.as_ref()),
    ] {
        let raw = cli.cloned().or_else(|| cfg_str(&cfg, key));
        if let Some(raw) = raw {
            let validated = validate_template_tag(&raw, key)
                .map_err(|e| Error::new(format!("invalid --{key}: {e}")))?;
            match key {
                "explicit_tag" => options.explicit_tag = validated,
                "clean_tag" => options.clean_tag = validated,
                _ => options.apple_master_tag = validated,
            }
        }
    }

    // ---- URL 收集（位置参数 + --batch-file） ----
    let mut urls: Vec<String> = args.urls.clone();
    let batch_file = opt_or_cfg(args.batch_file.as_ref(), &cfg, "batch_file");
    if let Some(path) = batch_file.as_deref() {
        urls.extend(read_batch_file(path)?);
    }
    if urls.is_empty() {
        return Err(Error::new("at least one URL required (positional or --batch-file)"));
    }
    let batch_mode = batch_file.is_some() || urls.len() > 1;

    Ok(ResolvedRun {
        options,
        urls,
        batch_mode,
        state,
        store_state,
        proxy: opt_or_cfg(args.proxy.as_ref(), &cfg, "proxy"),
    })
}

/// `reprise run` 主流程。返回语义化退出码。
pub fn execute(args: &RunArgs, config: &RepriseConfig, json: bool, quiet: bool) -> Result<i32> {
    let log = get_logger("cli.run");
    let cfg = config.values_for(&["run"]);

    // ---- 未实现参数：警告后忽略（radio / TLS / 并发） ----
    if args.subtitles.as_deref().is_some_and(|v| v != "sidecar")
        || args.duration.is_some()
        || args.limit.is_some()
    {
        eprintln!("warning: radio options (--subtitles/--duration/--limit) are not implemented; ignored");
    }
    if args.cacert.is_some() || args.insecure || cfg_bool(&cfg, "insecure") == Some(true) {
        eprintln!("warning: --cacert/--insecure are not supported yet; ignored");
    }
    if cfg.get("timeout").is_some() || cfg.get("retries").is_some() {
        eprintln!("warning: config keys timeout/retries are not supported yet; ignored");
    }
    if args.list_variants {
        return Err(Error::new(
            "--list-variants is not implemented (dry-run covers planned outputs; use --dry-run)",
        ));
    }

    let ResolvedRun {
        options,
        urls,
        batch_mode,
        state,
        store_state,
        proxy,
    } = resolve(args, config)?;

    // ---- Runtime 构造（--proxy → 显式代理客户端） ----
    let http = match proxy.as_deref() {
        Some(url) => {
            let client = UreqClient::with_proxy_url(url)?;
            Some(Arc::new(client) as Arc<dyn reprise_net::HttpAll>)
        }
        None => None,
    };
    let runtime = Runtime::create_with(
        &state,
        &CreateOptions {
            http,
            store_state: store_state.as_deref(),
            backend: "port",
            ..Default::default()
        },
    )?;

    // ---- 分发走统一编排层（单 URL → run；批量 → run_batch） ----
    let payload = if args.dry_run {
        runtime
            .dry_run(&urls, &options, batch_mode)
            .map_err(|e| Error::new(e.to_string()))?
    } else {
        orchestrate::download(
            DownloadJob::Apple(AppleJob {
                runtime,
                urls,
                options,
            }),
            None,
        )
        .map_err(|e| Error::new(e.to_string()))
        .map(|outcome| outcome.native)?
    };

    // ---- FPS 证书日志（hiro cli.py:1279-1288） ----
    if let Some(fps) = payload.get("fps_cert").and_then(Value::as_object) {
        let path = fps.get("path").and_then(Value::as_str).unwrap_or("");
        match fps.get("source").and_then(Value::as_str) {
            Some("fetched") => log.info(&format!("FPS certificate fetched and cached at {path}")),
            Some("cache") => log.info(&format!("FPS certificate loaded from cache: {path}")),
            Some("explicit") => log.info(&format!("FPS certificate loaded from --cert: {path}")),
            _ => {}
        }
    }

    let summary = format_run_summary(&payload);
    let ok = payload.get("failed_count").and_then(Value::as_i64).unwrap_or(0) == 0;
    emit_action_result(json, quiet, &payload, &summary, ok);

    // 批量模式有失败 → 退出码 1（hiro cli.py:1293-1295）
    if (batch_mode || args.dry_run)
        && payload.get("failed_count").and_then(Value::as_i64).unwrap_or(0) > 0
    {
        return Ok(exit_codes::ACTION_FAILED);
    }
    Ok(exit_codes::OK)
}

fn validate_artwork_format_str(raw: Option<String>) -> Result<String> {
    let value = raw.unwrap_or_else(|| "jpg".to_owned());
    reprise_auth::live::artwork::validate_artwork_format(&value)
        .map_err(|e| Error::new(format!("invalid --artwork-format: {e}")))
}

/// hiro `_format_run_summary`：人类可读摘要（batch / 单曲；radio 延后）。
pub fn format_run_summary(payload: &Value) -> String {
    if payload.get("mode").and_then(Value::as_str) == Some("batch") {
        return format_batch_summary(payload);
    }
    if payload.get("mode").and_then(Value::as_str) == Some("dry-run") {
        return format_dry_run_summary(payload);
    }
    format_single_summary(payload)
}

fn format_dry_run_summary(payload: &Value) -> String {
    let planned = payload
        .get("planned_count")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let total = payload.get("total").and_then(Value::as_i64).unwrap_or(0);
    let fail = payload
        .get("failed_count")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let mut parts = vec![format!("{planned}/{total} planned, {fail} failed")];
    if let Some(quality) = payload.get("quality").and_then(Value::as_str) {
        if !quality.is_empty() {
            parts.push(format!("quality={quality}"));
        }
    }
    if let Some(dir) = payload.get("output_dir").and_then(Value::as_str) {
        if !dir.is_empty() {
            parts.push(format!("dir={dir}"));
        }
    }
    let mut lines = vec![format!("dry-run: {}", parts.join(" | "))];
    if let Some(tracks) = payload.get("tracks").and_then(Value::as_array) {
        for track in tracks {
            let output = track
                .get("output")
                .and_then(Value::as_str)
                .unwrap_or("");
            lines.push(format!("  {}", output));
        }
    }
    lines.join("\n")
}

fn format_batch_summary(payload: &Value) -> String {
    let total = payload.get("total").and_then(Value::as_i64).unwrap_or(0);
    let succ = payload
        .get("succeeded_count")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let fail = payload.get("failed_count").and_then(Value::as_i64).unwrap_or(0);
    let mut parts = vec![format!("{succ}/{total} succeeded, {fail} failed")];
    if let Some(dir) = payload.get("output_dir").and_then(Value::as_str) {
        if !dir.is_empty() {
            parts.push(format!("dir={dir}"));
        }
    }
    if let Some(quality) = payload.get("quality").and_then(Value::as_str) {
        if !quality.is_empty() {
            parts.push(format!("quality={quality}"));
        }
    }
    let succeeded = payload
        .get("succeeded")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let total_bytes: u64 = succeeded
        .iter()
        .filter_map(|item| item.get("bytes").and_then(Value::as_u64))
        .sum();
    if total_bytes > 0 {
        parts.push(format!("size={}", format_bytes(total_bytes)));
    }
    if !succeeded.is_empty() {
        let art_ok = succeeded
            .iter()
            .filter(|item| {
                item.get("artwork_embedded").and_then(Value::as_bool).unwrap_or(false)
                    || item.get("artwork_sidecar").is_some()
            })
            .count();
        let lyr_ok = succeeded
            .iter()
            .filter(|item| {
                matches!(
                    item.get("lyrics_status").and_then(Value::as_str),
                    Some("embedded") | Some("sidecar")
                )
            })
            .count();
        parts.push(format!("artwork={art_ok}/{}", succeeded.len()));
        parts.push(format!("lyrics={lyr_ok}/{}", succeeded.len()));
    }
    // playlist_covers：集合封面 sidecar 去重计数（hiro cli.py:178-181）
    let collections: &[Value] = payload
        .get("collections")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let mut covers: Vec<&Value> = Vec::new();
    for collection in collections {
        if let Some(cover) = collection.get("artwork_sidecar").filter(|v| !v.is_null()) {
            if !covers.contains(&cover) {
                covers.push(cover);
            }
        }
    }
    if !covers.is_empty() {
        parts.push(format!("playlist_covers={}", covers.len()));
    }

    let mut lines = vec![format!("run: {}", parts.join(" | "))];
    let failed = payload
        .get("failed")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    for item in failed.iter().take(5) {
        let ident = item
            .get("title")
            .or_else(|| item.get("adam_id"))
            .or_else(|| item.get("url"))
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let err = item
            .get("error")
            .or_else(|| item.get("error_type"))
            .and_then(Value::as_str)
            .unwrap_or("failed");
        lines.push(format!("  failed: {ident}: {}", redact_text(err)));
    }
    if failed.len() > 5 {
        lines.push(format!("  ... and {} more failed", failed.len() - 5));
    }
    lines.join("\n")
}

fn format_single_summary(payload: &Value) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(output) = payload.get("output").and_then(Value::as_str) {
        parts.push(output.to_owned());
    }
    if let Some(bytes) = payload.get("bytes").and_then(Value::as_u64) {
        parts.push(format_bytes(bytes));
    }
    let quality = payload.get("quality").and_then(Value::as_str).unwrap_or("");
    let protocol = payload.get("protocol").and_then(Value::as_str).unwrap_or("");
    let classic = payload.get("classic").filter(|v| v.is_object());
    if protocol == "classic" || classic.is_some() {
        let variant = payload.get("variant").and_then(Value::as_str).unwrap_or("");
        let label = if variant.is_empty() {
            "classic".to_owned()
        } else {
            format!("classic({variant})")
        };
        parts.push(if quality.is_empty() {
            label
        } else {
            format!("{quality} {label}")
        });
    } else if !quality.is_empty() {
        let sample_rate = payload
            .get("verification")
            .and_then(|v| v.get("actual"))
            .and_then(|v| v.get("sample_rate"));
        parts.push(match sample_rate {
            Some(rate) => format!("{quality} {rate}Hz"),
            None => quality.to_owned(),
        });
    }
    if let Some(duration_ms) = payload
        .get("verification")
        .and_then(|v| v.get("actual"))
        .and_then(|v| v.get("duration_ms"))
        .and_then(Value::as_f64)
    {
        parts.push(format!("duration={:.2}s", duration_ms / 1000.0));    }
    if payload.get("artwork_embedded").is_some() {
        let embedded = payload
            .get("artwork_embedded")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let sidecar = payload.get("artwork_sidecar").is_some();
        parts.push(format!(
            "artwork={}",
            if embedded {
                "yes"
            } else if sidecar {
                "sidecar"
            } else {
                "no"
            }
        ));
    }
    if let Some(status) = payload.get("lyrics_status").and_then(Value::as_str) {
        parts.push(format!("lyrics={status}"));
    }
    if let Some(faststart) = payload.get("faststart").and_then(Value::as_bool) {
        parts.push(format!("faststart={}", if faststart { "yes" } else { "no" }));
    }
    let warnings = payload
        .get("verification")
        .and_then(|v| v.get("warnings"))
        .and_then(Value::as_array);
    if let Some(warnings) = warnings {
        if !warnings.is_empty() {
            parts.push(format!("warnings={}", warnings.len()));
        }
    }
    if parts.is_empty() {
        "run: ok".to_owned()
    } else {
        format!("run: {}", parts.join(" | "))
    }
}
