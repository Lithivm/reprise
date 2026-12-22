//! TOML configuration (hiro `config.py`, AGPL-3.0-only).
//!
//! `--config <path>` 或默认 `./reprise.toml`；全局段（`defaults`/`global`/
//! `network`）+ 每命令段（`[run]`、`[session.check]` 等）。CLI flag 优先于
//! 配置（main 里仅在 flag 缺席时应用配置值）。键名规范化：小写、`-`→`_`。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use reprise_auth::live::artwork::validate_artwork_format;
use reprise_net::error::{Error, Result};
use reprise_net::pipeline::validate_concurrency;
use reprise_net::urls::{
    parse_track_selection, validate_dir_template, validate_disc_dir_template, validate_name_template,
    validate_quality, validate_quality_priority, validate_template_tag, validate_video_quality,
};

pub const DEFAULT_CONFIG_FILENAME: &str = "reprise.toml";

const GLOBAL_SECTIONS: &[&str] = &["defaults", "global", "network"];
const FLAT_COMMANDS: &[&str] = &["run", "login", "doctor"];
const NESTED_COMMANDS: &[(&str, &[&str])] = &[
    ("session", &["show", "check"]),
    (
        "device",
        &[
            "new", "import", "list", "show", "verify", "export", "remove", "slots", "unbind",
        ],
    ),
];

/// hiro `_STRING_KEYS`。
const STRING_KEYS: &[&str] = &[
    "state",
    "store_state",
    "session",
    "cert",
    "out",
    "batch_file",
    "proxy",
    "cacert",
    "email",
    "password_file",
    "two_factor",
    "session_out",
    "pod",
    "bag_url",
    "start_url",
    "storefront",
];

/// hiro `_NON_EMPTY_STRING_KEYS`。
const NON_EMPTY_STRING_KEYS: &[&str] = &["state"];

/// hiro `_BOOL_KEYS`。
const BOOL_KEYS: &[&str] = &[
    "overwrite",
    "skip_precheck",
    "relogin",
    "dry_run",
    "list_variants",
    "insecure",
    "verbose",
    "quiet",
    "net",
    "selftest",
    "no_sap",
    "ffmpeg_verify",
    "save_playlist",
    "lease",
];

/// hiro `_INVERTED_BOOL_PAIRS`：`no_*` 形式取反写入目标键。
fn inverted_pair(key: &str) -> Option<(&str, bool)> {
    Some(match key {
        "metadata" | "artwork" | "faststart" | "alac_repair" => (dest_of(key), true),
        "no_metadata" | "no_artwork" | "no_faststart" | "no_alac_repair" => (dest_of(key), false),
        "lyrics" | "fetch_lyrics" => ("fetch_lyrics", false),
        "no_lyrics" => ("fetch_lyrics", true),
        "embed_lyrics" | "lyrics_sidecar" | "embed_artwork" | "artwork_sidecar"
        | "save_sidecars" | "progressive" | "resume" | "fsync" => (dest_of(key), false),
        "no_embed_lyrics" | "no_lyrics_sidecar" | "no_embed_artwork" | "no_artwork_sidecar"
        | "no_sidecars" | "no_progressive" | "no_resume" | "no_fsync" => (dest_of(key), true),
        _ => return None,
    })
}

fn dest_of(key: &str) -> &str {
    match key {
        "metadata" | "no_metadata" => "no_metadata",
        "artwork" | "no_artwork" => "no_artwork",
        "faststart" | "no_faststart" => "no_faststart",
        "alac_repair" | "no_alac_repair" => "no_alac_repair",
        "lyrics" | "fetch_lyrics" | "no_lyrics" => "fetch_lyrics",
        "embed_lyrics" | "no_embed_lyrics" => "embed_lyrics",
        "lyrics_sidecar" | "no_lyrics_sidecar" => "lyrics_sidecar",
        "embed_artwork" | "no_embed_artwork" => "embed_artwork",
        "artwork_sidecar" | "no_artwork_sidecar" => "artwork_sidecar",
        "save_sidecars" | "no_sidecars" => "save_sidecars",
        "progressive" | "no_progressive" => "progressive",
        "resume" | "no_resume" => "resume",
        "fsync" | "no_fsync" => "fsync",
        other => other,
    }
}

/// 解析并校验后的 reprise TOML 配置（hiro `HiroConfig`）。
#[derive(Debug, Default)]
pub struct RepriseConfig {
    pub path: Option<PathBuf>,
    global_values: BTreeMap<String, Value>,
    command_values: BTreeMap<Vec<String>, BTreeMap<String, Value>>,
}

impl RepriseConfig {
    /// 全局 + 命令前缀段合并（hiro `values_for`）。
    pub fn values_for(&self, command_path: &[&str]) -> BTreeMap<String, Value> {
        let mut merged = self.global_values.clone();
        for length in 1..=command_path.len() {
            let prefix: Vec<String> = command_path[..length]
                .iter()
                .map(|part| (*part).to_owned())
                .collect();
            if let Some(section) = self.command_values.get(&prefix) {
                merged.extend(section.clone());
            }
        }
        merged
    }
}

fn normalize_key(raw: &str) -> String {
    raw.trim().to_lowercase().replace('-', "_")
}

fn config_error(message: String, path: &Path, section: &str, key: &str) -> Error {
    Error::new(format!(
        "{message} (section={section}, key={key}, path={})",
        path.display()
    ))
}

/// 校验单个段内的键（hiro `_validate_section_entries`）。
fn validate_section_entries(
    raw: &toml::Table,
    path: &Path,
    section: &str,
) -> Result<BTreeMap<String, Value>> {
    let mut parsed: BTreeMap<String, Value> = BTreeMap::new();
    let mut seen_dest_sources: BTreeMap<String, String> = BTreeMap::new();
    for (raw_key, value) in raw {
        if value.is_table() {
            return Err(config_error(
                format!("unexpected nested table {raw_key:?} in [{section}]"),
                path,
                section,
                raw_key,
            ));
        }
        let key = normalize_key(raw_key);
        let json_value = toml_value_to_json(value)
            .map_err(|error| config_error(error, path, section, raw_key))?;

        if STRING_KEYS.contains(&key.as_str()) {
            let allow_empty = !NON_EMPTY_STRING_KEYS.contains(&key.as_str());
            let text = json_value
                .as_str()
                .ok_or_else(|| config_error(format!("config key {raw_key:?} must be a string"), path, section, raw_key))?
                .to_owned();
            if !allow_empty && text.trim().is_empty() {
                return Err(config_error(
                    format!("config key {raw_key:?} must be a non-empty string"),
                    path,
                    section,
                    raw_key,
                ));
            }
            parsed.insert(key, json!(text));
            continue;
        }
        if BOOL_KEYS.contains(&key.as_str()) {
            let flag = json_value
                .as_bool()
                .ok_or_else(|| config_error(format!("config key {raw_key:?} must be a boolean"), path, section, raw_key))?;
            parsed.insert(key, json!(flag));
            continue;
        }
        if let Some((dest, invert)) = inverted_pair(&key) {
            if let Some(previous) = seen_dest_sources.get(dest) {
                return Err(config_error(
                    format!("conflicting config keys {previous:?} and {raw_key:?}"),
                    path,
                    section,
                    raw_key,
                ));
            }
            seen_dest_sources.insert(dest.to_owned(), raw_key.clone());
            let flag = json_value
                .as_bool()
                .ok_or_else(|| config_error(format!("config key {raw_key:?} must be a boolean"), path, section, raw_key))?;
            parsed.insert(dest.to_owned(), json!(if invert { !flag } else { flag }));
            continue;
        }
        if key == "quality" {
            let text = json_value
                .as_str()
                .ok_or_else(|| config_error(format!("config key {raw_key:?} must be a string"), path, section, raw_key))?;
            let normalized = validate_quality(text)
                .map_err(|error| config_error(error.to_string(), path, section, raw_key))?;
            parsed.insert(key, json!(normalized));
            continue;
        }
        if key == "quality_priority" {
            // hiro：字符串（逗号分隔）或字符串数组。
            let spec = match &json_value {
                Value::Array(items) => {
                    let mut parts = Vec::new();
                    for (index, item) in items.iter().enumerate() {
                        let text = item.as_str().ok_or_else(|| {
                            config_error(
                                format!("config key {raw_key:?} array item {index} must be a non-empty string"),
                                path,
                                section,
                                raw_key,
                            )
                        })?;
                        if text.trim().is_empty() {
                            return Err(config_error(
                                format!("config key {raw_key:?} array item {index} must be a non-empty string"),
                                path,
                                section,
                                raw_key,
                            ));
                        }
                        parts.push(text.to_owned());
                    }
                    parts.join(",")
                }
                Value::String(text) => text.clone(),
                _ => {
                    return Err(config_error(
                        format!("config key {raw_key:?} must be a string or array of strings"),
                        path,
                        section,
                        raw_key,
                    ));
                }
            };
            let normalized = validate_quality_priority(&spec)
                .map_err(|error| config_error(error.to_string(), path, section, raw_key))?;
            parsed.insert(key, json!(normalized.join(",")));
            continue;
        }
        if key == "muxer" {
            let text = require_str(&json_value, raw_key, path, section)?;
            let muxer = text.trim().to_lowercase();
            if muxer != "auto" && muxer != "none" {
                return Err(config_error(
                    "config key 'muxer' must be 'auto' or 'none'".to_owned(),
                    path,
                    section,
                    raw_key,
                ));
            }
            parsed.insert(key, json!(muxer));
            continue;
        }
        if key == "subtitles" {
            let text = require_str(&json_value, raw_key, path, section)?;
            if !matches!(text.as_str(), "off" | "embed" | "sidecar") {
                return Err(config_error(
                    "config key 'subtitles' must be 'off', 'embed' or 'sidecar'".to_owned(),
                    path,
                    section,
                    raw_key,
                ));
            }
            parsed.insert(key, json!(text));
            continue;
        }
        if key == "video_quality" {
            let text = require_str(&json_value, raw_key, path, section)?;
            validate_video_quality(&text)
                .map_err(|error| config_error(error.to_string(), path, section, raw_key))?;
            parsed.insert(key, json!(text));
            continue;
        }
        if key == "duration" {
            let number = require_number(&json_value, raw_key, path, section)?;
            if number <= 0.0 {
                return Err(config_error(
                    "config key 'duration' must be a positive number".to_owned(),
                    path,
                    section,
                    raw_key,
                ));
            }
            parsed.insert(key, json!(number));
            continue;
        }
        if key == "limit" {
            let number = require_int(&json_value, raw_key, path, section)?;
            if number < 0 {
                return Err(config_error(
                    "config key 'limit' must be a non-negative integer".to_owned(),
                    path,
                    section,
                    raw_key,
                ));
            }
            parsed.insert(key, json!(number));
            continue;
        }
        if key == "concurrency" || key == "song_concurrency" {
            let number = require_int(&json_value, raw_key, path, section)?;
            validate_concurrency(number as usize)
                .map_err(|error| config_error(error.to_string(), path, section, raw_key))?;
            parsed.insert(key, json!(number));
            continue;
        }
        if key == "source" {
            let text = require_str(&json_value, raw_key, path, section)?;
            let source = text.trim().to_lowercase();
            if source != "subplayback" && source != "enhanced-hls" {
                return Err(config_error(
                    "config key 'source' must be 'subplayback' or 'enhanced-hls'".to_owned(),
                    path,
                    section,
                    raw_key,
                ));
            }
            parsed.insert(key, json!(source));
            continue;
        }
        if key == "tracks" {
            let text = require_str(&json_value, raw_key, path, section)?;
            parse_track_selection(&text)
                .map_err(|error| config_error(error.to_string(), path, section, raw_key))?;
            parsed.insert(key, json!(text.trim()));
            continue;
        }
        if key == "name_template" || key == "playlist_name_template" {
            let text = require_str(&json_value, raw_key, path, section)?;
            validate_name_template(&text)
                .map_err(|error| config_error(error.to_string(), path, section, raw_key))?;
            parsed.insert(key, json!(text));
            continue;
        }
        if key == "dir_template" || key == "playlist_dir_template" {
            let text = require_str(&json_value, raw_key, path, section)?;
            validate_dir_template(&text)
                .map_err(|error| config_error(error.to_string(), path, section, raw_key))?;
            parsed.insert(key, json!(text));
            continue;
        }
        if key == "disc_dir_template" {
            let text = require_str(&json_value, raw_key, path, section)?;
            validate_disc_dir_template(&text)
                .map_err(|error| config_error(error.to_string(), path, section, raw_key))?;
            parsed.insert(key, json!(text));
            continue;
        }
        if key == "explicit_tag" || key == "clean_tag" || key == "apple_master_tag" {
            let text = require_str(&json_value, raw_key, path, section)?;
            validate_template_tag(&text, &key)
                .map_err(|error| config_error(error.to_string(), path, section, raw_key))?;
            parsed.insert(key, json!(text));
            continue;
        }
        if key == "lyrics_format" {
            let text = require_str(&json_value, raw_key, path, section)?;
            let format = text.trim().to_lowercase();
            if !matches!(format.as_str(), "plain" | "lrc" | "karaoke" | "ttml") {
                return Err(config_error(
                    "config key 'lyrics_format' must be one of plain, lrc, karaoke, ttml".to_owned(),
                    path,
                    section,
                    raw_key,
                ));
            }
            parsed.insert(key, json!(format));
            continue;
        }
        if key == "artwork_size" {
            let number = require_int(&json_value, raw_key, path, section)?;
            if number <= 0 {
                return Err(config_error(
                    "config key 'artwork_size' must be a positive integer".to_owned(),
                    path,
                    section,
                    raw_key,
                ));
            }
            parsed.insert(key, json!(number));
            continue;
        }
        if key == "artwork_format" {
            let text = require_str(&json_value, raw_key, path, section)?;
            validate_artwork_format(&text)
                .map_err(|error| config_error(error.to_string(), path, section, raw_key))?;
            parsed.insert(key, json!(text));
            continue;
        }
        if key == "timeout" {
            let number = require_number(&json_value, raw_key, path, section)?;
            if number <= 0.0 {
                return Err(config_error(
                    "config key 'timeout' must be a positive number".to_owned(),
                    path,
                    section,
                    raw_key,
                ));
            }
            parsed.insert(key, json!(number));
            continue;
        }
        if key == "retries" {
            let number = require_int(&json_value, raw_key, path, section)?;
            if number < 0 {
                return Err(config_error(
                    "config key 'retries' must be a non-negative integer".to_owned(),
                    path,
                    section,
                    raw_key,
                ));
            }
            parsed.insert(key, json!(number));
            continue;
        }
        return Err(config_error(
            format!("unknown config key {raw_key:?} in [{section}]"),
            path,
            section,
            raw_key,
        ));
    }
    Ok(parsed)
}

fn require_str(value: &Value, raw_key: &str, path: &Path, section: &str) -> Result<String> {
    value
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| config_error(format!("config key {raw_key:?} must be a string"), path, section, raw_key))
}

fn require_int(value: &Value, raw_key: &str, path: &Path, section: &str) -> Result<i64> {
    match value.as_i64() {
        Some(number) => Ok(number),
        None => Err(config_error(
            format!("config key {raw_key:?} must be an integer"),
            path,
            section,
            raw_key,
        )),
    }
}

fn require_number(value: &Value, raw_key: &str, path: &Path, section: &str) -> Result<f64> {
    value
        .as_f64()
        .ok_or_else(|| config_error(format!("config key {raw_key:?} must be a number"), path, section, raw_key))
}

fn toml_value_to_json(value: &toml::Value) -> std::result::Result<Value, String> {
    match value {
        toml::Value::String(text) => Ok(json!(text)),
        toml::Value::Integer(number) => Ok(json!(number)),
        toml::Value::Float(number) => Ok(json!(number)),
        toml::Value::Boolean(flag) => Ok(json!(flag)),
        toml::Value::Array(items) => {
            let mut out = Vec::new();
            for item in items {
                out.push(toml_value_to_json(item)?);
            }
            Ok(Value::Array(out))
        }
        toml::Value::Datetime(_) => Err("datetime values are not supported".to_owned()),
        toml::Value::Table(_) => Ok(Value::Object(Default::default())),
    }
}

/// hiro `extract_config_flag`：从 argv 预扫描 `--config <path>` / `--config=<path>`。
pub fn extract_config_flag(argv: &[String]) -> Result<Option<String>> {
    let mut selected: Option<String> = None;
    let mut index = 0;
    while index < argv.len() {
        let token = argv[index].as_str();
        if token == "--" {
            break;
        }
        if token == "--config" {
            if index + 1 >= argv.len() {
                return Err(Error::new("--config requires a file path"));
            }
            let value = argv[index + 1].trim();
            if value.is_empty() {
                return Err(Error::new("--config requires a non-empty file path"));
            }
            selected = Some(value.to_owned());
            index += 2;
            continue;
        }
        if let Some(value) = token.strip_prefix("--config=") {
            if value.trim().is_empty() {
                return Err(Error::new("--config requires a non-empty file path"));
            }
            selected = Some(value.to_owned());
        }
        index += 1;
    }
    Ok(selected)
}

/// hiro `resolve_config_path`：显式 `--config`（必须存在且为文件）或默认
/// `./reprise.toml`（存在才用）。
pub fn resolve_config_path(explicit: Option<&str>) -> Result<Option<PathBuf>> {
    if let Some(explicit_path) = explicit {
        let target = expanduser_path(explicit_path);
        if !target.exists() {
            return Err(Error::new(format!(
                "config file not found (path={})",
                target.display()
            )));
        }
        if !target.is_file() {
            return Err(Error::new(format!(
                "config path is not a file (path={})",
                target.display()
            )));
        }
        return Ok(Some(target));
    }
    let candidate = std::env::current_dir()
        .map(|cwd| cwd.join(DEFAULT_CONFIG_FILENAME))
        .map_err(|error| Error::new(format!("cannot resolve cwd: {error}")))?;
    if candidate.exists() {
        if !candidate.is_file() {
            return Err(Error::new(format!(
                "default config path is not a file (path={})",
                candidate.display()
            )));
        }
        return Ok(Some(candidate));
    }
    Ok(None)
}

fn expanduser_path(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
            return Path::new(&home).join(rest);
        }
    }
    PathBuf::from(raw)
}

/// hiro `load_config`：解析并校验 `--config` 或 `./reprise.toml`。
pub fn load_config(explicit: Option<&str>) -> Result<RepriseConfig> {
    let target = resolve_config_path(explicit)?;
    let Some(target) = target else {
        return Ok(RepriseConfig::default());
    };
    let text = std::fs::read_to_string(&target)
        .map_err(|error| Error::new(format!("failed to read config {}: {error}", target.display())))?;
    let document: toml::Table = text
        .parse()
        .map_err(|error| Error::new(format!("failed to parse config {}: {error}", target.display())))?;

    let mut top_scalars = toml::Table::new();
    let mut section_globals: BTreeMap<String, toml::Table> = BTreeMap::new();
    let mut command_values: BTreeMap<Vec<String>, toml::Table> = BTreeMap::new();

    for (raw_key, value) in &document {
        if !value.is_table() {
            top_scalars.insert(raw_key.clone(), value.clone());
            continue;
        }
        let table = value.as_table().unwrap();
        let section = raw_key.trim().to_lowercase();
        // GUI 私有段（主题/语言/每供应商质量链等）与资料库段：CLI 不消费，
        // 直接跳过，避免 GUI 写入的 reprise.toml 让 CLI 报 unknown section。
        if section == "gui" || section == "library" {
            continue;
        }
        if GLOBAL_SECTIONS.contains(&section.as_str()) {
            section_globals.insert(section, table.clone());
            continue;
        }
        if FLAT_COMMANDS.contains(&section.as_str()) {
            command_values.insert(vec![section.clone()], table.clone());
            continue;
        }
        if let Some((_, allowed_subs)) = NESTED_COMMANDS
            .iter()
            .find(|(name, _)| *name == section.as_str())
        {
            let mut cmd_scalars = toml::Table::new();
            for (sub_key, sub_value) in table {
                if sub_value.is_table() {
                    let sub_name = sub_key.trim().to_lowercase();
                    if !allowed_subs.contains(&sub_name.as_str()) {
                        return Err(config_error(
                            format!("unknown config section [{section}.{sub_key}]"),
                            &target,
                            &format!("{section}.{sub_key}"),
                            sub_key,
                        ));
                    }
                    command_values.insert(
                        vec![section.clone(), sub_name],
                        sub_value.as_table().unwrap().clone(),
                    );
                } else {
                    cmd_scalars.insert(sub_key.clone(), sub_value.clone());
                }
            }
            if !cmd_scalars.is_empty() {
                command_values.insert(vec![section.clone()], cmd_scalars);
            }
            continue;
        }
        return Err(config_error(
            format!("unknown config section [{raw_key}]"),
            &target,
            &section,
            raw_key,
        ));
    }

    let mut global_values: BTreeMap<String, Value> = BTreeMap::new();
    for section_name in ["defaults", "global", "network"] {
        if let Some(section) = section_globals.get(section_name) {
            global_values.extend(validate_section_entries(section, &target, section_name)?);
        }
    }
    if !top_scalars.is_empty() {
        global_values.extend(validate_section_entries(&top_scalars, &target, "root")?);
    }
    let mut parsed_command_values: BTreeMap<Vec<String>, BTreeMap<String, Value>> =
        BTreeMap::new();
    for (prefix, section) in command_values {
        let section_name = prefix.join(".");
        parsed_command_values.insert(
            prefix,
            validate_section_entries(&section, &target, &section_name)?,
        );
    }

    Ok(RepriseConfig {
        path: Some(target),
        global_values,
        command_values: parsed_command_values,
    })
}