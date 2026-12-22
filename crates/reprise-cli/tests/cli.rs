//! reprise CLI 集成测试：config 解析、CLI>配置>默认 优先级、run 解析、摘要格式。
//!
//! 全部离线：不触网、不需要账号状态（设计原则：agent 友好、可重试）。

use std::path::PathBuf;

use reprise_cli::cli::RunArgs;
use reprise_cli::commands::run::{format_run_summary, resolve};
use reprise_cli::config::{extract_config_flag, load_config, RepriseConfig};
use serde_json::json;

fn song_url() -> String {
    "https://music.apple.com/us/song/1".to_owned()
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("reprise-cli-tests-{tag}"));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_config(tag: &str, content: &str) -> PathBuf {
    let path = temp_dir(tag).join("reprise.toml");
    std::fs::write(&path, content).unwrap();
    path
}

fn config_from(tag: &str, content: &str) -> RepriseConfig {
    let path = write_config(tag, content);
    load_config(Some(path.to_str().unwrap())).unwrap()
}

// ---- 解析优先级：CLI > 配置 > 默认 ----

#[test]
fn resolve_defaults_without_config() {
    let config = RepriseConfig::default();
    let args = RunArgs {
        urls: vec![song_url()],
        ..Default::default()
    };
    let resolved = resolve(&args, &config).unwrap();
    assert_eq!(resolved.options.quality, "alac");
    assert_eq!(resolved.options.source, "subplayback");
    assert_eq!(resolved.options.concurrency, 4);
    assert_eq!(resolved.options.artwork_size, 5000);
    assert_eq!(resolved.options.artwork_format, "jpg");
    assert!(resolved.options.fetch_lyrics);
    assert!(resolved.options.embed_artwork);
    assert!(resolved.options.embed_metadata);
    assert!(resolved.options.save_sidecars);
    assert!(resolved.options.progressive);
    assert!(resolved.options.resume);
    assert!(resolved.options.fsync);
    assert!(!resolved.batch_mode);
    assert_eq!(resolved.urls.len(), 1);
    assert_eq!(resolved.state, "state");
}

#[test]
fn resolve_config_quality_applies() {
    let config = config_from("cfg-quality", "[run]\nquality = \"hi-res\"\n");
    let args = RunArgs {
        urls: vec![song_url()],
        ..Default::default()
    };
    let resolved = resolve(&args, &config).unwrap();
    assert_eq!(resolved.options.quality, "hi-res");
}

#[test]
fn resolve_cli_beats_config() {
    let config = config_from("cfg-quality-cli", "[run]\nquality = \"hi-res\"\n");
    let args = RunArgs {
        urls: vec![song_url()],
        quality: Some("aac".to_owned()),
        ..Default::default()
    };
    let resolved = resolve(&args, &config).unwrap();
    assert_eq!(resolved.options.quality, "aac");
}

#[test]
fn resolve_config_scalar_fields() {
    let config = config_from(
        "cfg-scalars",
        "[run]\nstate = \"mystate\"\nstore_state = \"mystore\"\nconcurrency = 2\nartwork_size = 1200\nsource = \"enhanced-hls\"\nmuxer = \"auto\"\n",
    );
    let args = RunArgs {
        urls: vec![song_url()],
        ..Default::default()
    };
    let resolved = resolve(&args, &config).unwrap();
    assert_eq!(resolved.state, "mystate");
    assert_eq!(resolved.store_state.as_deref(), Some("mystore"));
    assert_eq!(resolved.options.concurrency, 2);
    assert_eq!(resolved.options.artwork_size, 1200);
    assert_eq!(resolved.options.source, "enhanced-hls");
    assert_eq!(resolved.options.muxer, "auto");
}

// ---- 反向布尔（hiro _INVERTED_BOOL_PAIRS） ----

#[test]
fn resolve_inverted_bool_config() {
    // no_lyrics = true → fetch_lyrics = false
    let config = config_from("inv-1", "[run]\nno_lyrics = true\n");
    let args = RunArgs {
        urls: vec![song_url()],
        ..Default::default()
    };
    assert!(!resolve(&args, &config).unwrap().options.fetch_lyrics);

    // lyrics = false → fetch_lyrics = false
    let config = config_from("inv-2", "[run]\nlyrics = false\n");
    assert!(!resolve(&args, &config).unwrap().options.fetch_lyrics);

    // metadata = false → no_metadata = true → embed_metadata = false
    let config = config_from("inv-3", "[run]\nmetadata = false\n");
    assert!(!resolve(&args, &config).unwrap().options.embed_metadata);

    // artwork = true → no_artwork = false → embed_artwork = true（默认）
    let config = config_from("inv-4", "[run]\nartwork = true\n");
    assert!(resolve(&args, &config).unwrap().options.embed_artwork);
}

#[test]
fn resolve_cli_negative_flags() {
    let config = RepriseConfig::default();
    let args = RunArgs {
        urls: vec![song_url()],
        no_lyrics: true,
        no_metadata: true,
        no_faststart: true,
        no_progressive: true,
        no_resume: true,
        no_fsync: true,
        no_alac_repair: true,
        no_artwork: true,
        ..Default::default()
    };
    let options = resolve(&args, &config).unwrap().options;
    assert!(!options.fetch_lyrics);
    assert!(!options.embed_metadata);
    assert!(!options.faststart);
    assert!(!options.progressive);
    assert!(!options.resume);
    assert!(!options.fsync);
    assert!(!options.alac_repair);
    assert!(!options.embed_artwork);
}

#[test]
fn resolve_cli_beats_config_negative() {
    // 配置开歌词，CLI --no-lyrics 关
    let config = config_from("neg-cli", "[run]\nlyrics = true\n");
    let args = RunArgs {
        urls: vec![song_url()],
        no_lyrics: true,
        ..Default::default()
    };
    assert!(!resolve(&args, &config).unwrap().options.fetch_lyrics);
}

// ---- MediaOutputs ----

#[test]
fn resolve_media_outputs() {
    let config = config_from("media", "[run]\nembed_artwork = false\nno_sidecars = true\n");
    let args = RunArgs {
        urls: vec![song_url()],
        no_embed_lyrics: true,
        ..Default::default()
    };
    let options = resolve(&args, &config).unwrap().options;
    assert!(!options.media_outputs.embed_lyrics); // CLI
    assert!(!options.media_outputs.embed_artwork); // 配置
    assert!(!options.save_sidecars); // 配置 no_sidecars
    assert!(options.media_outputs.lyrics_sidecar); // 未显式关 → 默认开（run 内再与 save_sidecars 合并）
}

// ---- 校验错误 ----

#[test]
fn resolve_invalid_inputs_error() {
    let config = RepriseConfig::default();
    let args = RunArgs {
        urls: vec![song_url()],
        quality: Some("bogus".to_owned()),
        ..Default::default()
    };
    assert!(resolve(&args, &config).is_err());

    let args = RunArgs {
        urls: vec![],
        ..Default::default()
    };
    assert!(resolve(&args, &config).is_err());

    let args = RunArgs {
        urls: vec![song_url()],
        artwork_format: Some("bmp".to_owned()),
        ..Default::default()
    };
    assert!(resolve(&args, &config).is_err());

    let args = RunArgs {
        urls: vec![song_url()],
        concurrency: Some(99),
        ..Default::default()
    };
    assert!(resolve(&args, &config).is_err());
}

// ---- --batch-file ----

#[test]
fn resolve_batch_file_extends_urls() {
    let dir = temp_dir("batch");
    let batch = dir.join("urls.txt");
    std::fs::write(
        &batch,
        "https://music.apple.com/us/song/1\n# 注释行\n\nhttps://music.apple.com/us/song/2\n",
    )
    .unwrap();
    let config = RepriseConfig::default();
    let args = RunArgs {
        batch_file: Some(batch.to_str().unwrap().to_owned()),
        ..Default::default()
    };
    let resolved = resolve(&args, &config).unwrap();
    assert_eq!(resolved.urls.len(), 2);
    assert!(resolved.batch_mode);
}

#[test]
fn resolve_positional_plus_batch_is_batch_mode() {
    let dir = temp_dir("batch-mixed");
    let batch = dir.join("urls.txt");
    std::fs::write(&batch, "https://music.apple.com/us/song/2\n").unwrap();
    let config = RepriseConfig::default();
    let args = RunArgs {
        urls: vec![song_url()],
        batch_file: Some(batch.to_str().unwrap().to_owned()),
        ..Default::default()
    };
    let resolved = resolve(&args, &config).unwrap();
    assert_eq!(resolved.urls.len(), 2);
    assert!(resolved.batch_mode);
}

// ---- config：--config 提取 / 段合并 / 校验 ----

#[test]
fn config_extract_flag_forms() {
    assert_eq!(
        extract_config_flag(&["--config".to_owned(), "x.toml".to_owned()])
            .unwrap()
            .as_deref(),
        Some("x.toml")
    );
    assert_eq!(
        extract_config_flag(&["--config=x.toml".to_owned()])
            .unwrap()
            .as_deref(),
        Some("x.toml")
    );
    assert!(extract_config_flag(&["run".to_owned()]).unwrap().is_none());
    assert!(extract_config_flag(&["--config".to_owned()]).is_err());
    assert!(extract_config_flag(&["--config=  ".to_owned()]).is_err());
}

#[test]
fn config_values_for_merges_sections() {
    let path = write_config("merge", "[global]\nquality = \"aac\"\n[run]\noverwrite = true\n");
    let config = load_config(Some(path.to_str().unwrap())).unwrap();
    let run_values = config.values_for(&["run"]);
    assert_eq!(
        run_values.get("quality").and_then(serde_json::Value::as_str),
        Some("aac")
    );
    assert_eq!(
        run_values.get("overwrite").and_then(serde_json::Value::as_bool),
        Some(true)
    );
    // session 路径不吸收 [run] 段
    let session_values = config.values_for(&["session", "show"]);
    assert_eq!(session_values.get("overwrite"), None);
    assert_eq!(
        session_values.get("quality").and_then(serde_json::Value::as_str),
        Some("aac")
    );
}

#[test]
fn config_unknown_key_rejected() {
    let path = write_config("unknown-key", "bogus = 1\n");
    assert!(load_config(Some(path.to_str().unwrap())).is_err());
}

#[test]
fn config_unknown_section_rejected() {
    let path = write_config("unknown-section", "[nosuchsection]\nquality = \"aac\"\n");
    assert!(load_config(Some(path.to_str().unwrap())).is_err());
}

#[test]
fn config_conflicting_inverted_keys() {
    let path = write_config("conflict", "metadata = true\nno_metadata = false\n");
    assert!(load_config(Some(path.to_str().unwrap())).is_err());
}

#[test]
fn config_nested_session_section() {
    let path = write_config("nested", "[session.check]\nstate = \"x\"\n");
    let config = load_config(Some(path.to_str().unwrap())).unwrap();
    let values = config.values_for(&["session", "check"]);
    assert_eq!(
        values.get("state").and_then(serde_json::Value::as_str),
        Some("x")
    );
}

#[test]
fn config_invalid_quality_rejected() {
    let path = write_config("bad-quality", "[run]\nquality = \"bogus\"\n");
    assert!(load_config(Some(path.to_str().unwrap())).is_err());
}

// ---- 摘要格式（hiro _format_run_summary） ----

#[test]
fn format_batch_summary_sample() {
    let payload = json!({
        "mode": "batch", "total": 2, "succeeded_count": 1, "failed_count": 1,
        "output_dir": "out", "quality": "alac",
        "succeeded": [{"bytes": 2048, "artwork_embedded": true, "lyrics_status": "embedded"}],
        "failed": [{"title": "Song X", "error": "session expired"}],
    });
    let summary = format_run_summary(&payload);
    assert!(summary.contains("run: 1/2 succeeded, 1 failed"), "{summary}");
    assert!(summary.contains("dir=out"), "{summary}");
    assert!(summary.contains("quality=alac"), "{summary}");
    assert!(summary.contains("size=2.00 KiB"), "{summary}");
    assert!(summary.contains("artwork=1/1"), "{summary}");
    assert!(summary.contains("lyrics=1/1"), "{summary}");
    assert!(summary.contains("failed: Song X: session expired"), "{summary}");
}

#[test]
fn format_single_summary_sample() {
    let payload = json!({
        "output": "song.m4a", "bytes": 1024, "quality": "alac",
        "artwork_embedded": true, "lyrics_status": "sidecar", "faststart": true,
    });
    let summary = format_run_summary(&payload);
    assert!(summary.starts_with("run: song.m4a | 1.00 KiB | alac"), "{summary}");
    assert!(summary.contains("artwork=yes"), "{summary}");
    assert!(summary.contains("lyrics=sidecar"), "{summary}");
    assert!(summary.contains("faststart=yes"), "{summary}");
}

#[test]
fn format_single_summary_classic() {
    let payload = json!({
        "output": "song.m4a", "bytes": 512, "quality": "alac",
        "protocol": "classic", "variant": "48khz-16bit",
    });
    let summary = format_run_summary(&payload);
    assert!(summary.contains("alac classic(48khz-16bit)"), "{summary}");
}
#[test]
fn gui_and_library_sections_are_ignored() {
    let config = config_from(
        "gui-library-sections",
        "[defaults]\nquality = \"alac\"\n\n[gui]\ntheme = \"dark\"\n\n[library]\nroots = [\"C:/Music\"]\n",
    );
    let args = RunArgs {
        urls: vec![song_url()],
        ..Default::default()
    };
    let resolved = resolve(&args, &config).unwrap();
    assert_eq!(resolved.options.quality, "alac");
}
