//! 设置读写：与 CLI 共用同一份 `reprise.toml`。
//!
//! - 标准键（out/proxy/concurrency/song_concurrency/name_template/dir_template/overwrite）
//!   写在 `[defaults]` 段，CLI 可识别；可选字符串键为空时不落盘（CLI 会拒绝空模板）；
//! - GUI 私有键（theme/language/每供应商质量链/cover/lyrics）写在 `[gui]` 段，
//!   CLI 解析时跳过该段（见 reprise-cli config.rs）。

use reprise_runtime::library::{ReplayGainMode, ReplayGainSettings};
use reprise_runtime::player::{EqBandKind, EqConfig, OutputPreference, RepeatMode};
use std::path::Path;

pub const CONFIG_PATH: &str = "reprise.toml";

/// 把输出目录解析为绝对路径：相对路径按当前工作目录解析。
pub fn resolve_out_dir(raw: &str) -> String {
    let path = Path::new(raw);
    if path.is_absolute() {
        return raw.to_owned();
    }
    let base = std::env::current_dir().unwrap_or_default();
    base.join(path).display().to_string()
}

#[derive(Clone, PartialEq)]
pub struct Settings {
    pub language: Option<crate::i18n::Lang>,
    pub theme: String,
    pub theme_family: String,
    /// 自定义主题色（accent）；None 跟随主题族预设。存 [gui] accent = "rrggbb"。
    /// 整套配色的逐 token 覆盖存 [gui.palette]（键 = Palette 字段名，值 = "rrggbb"）。
    pub custom_accent: Option<u32>,
    pub palette_overrides: std::collections::BTreeMap<String, u32>,
    pub out_dir: String,
    pub proxy: String,
    pub concurrency: u32,
    pub song_concurrency: u32,
    pub name_template: String,
    pub dir_template: String,
    pub overwrite: bool,
    pub embed_cover: bool,
    pub fetch_lyrics: bool,
    /// 每供应商全局质量偏好链（左→右命中即停）。
    pub chain_apple: Vec<String>,
    pub chain_netease: Vec<String>,
    pub chain_qobuz: Vec<String>,
    /// [Apple, Qobuz, 网易云] 搜索源开关。
    pub search_sources: [bool; 3],
    /// 搜索类型筛选：all | track | album。
    pub search_filter: String,
    /// 单曲视图排序（"title_asc"/"title_desc"），持久化独立于专辑排序。
    pub track_sort: String,
    /// 日志时间排序倒序（新在上），持久化独立。
    pub log_sort_desc: bool,
    /// 网易云取流源：auto（未登录走 GD Studio，已登录走官方）| official | gd。
    pub netease_source: String,
    /// 响度扫描参考目标（LUFS，默认 ReplayGain 2.0 的 -18）。
    pub replaygain_target_lufs: f64,
    /// 响度扫描 True Peak 过采样倍数（1/2/4/8）。
    pub replaygain_true_peak_oversample: u32,
    /// 播放时是否应用增益：off | track | album（等播放器接入）。
    pub replaygain_mode: String,
    /// 播放增益前级偏移（dB）。
    pub replaygain_preamp_db: f64,
    /// 播放时按峰值防削波。
    pub replaygain_prevent_clipping: bool,
    /// 多声道源在设备不支持时按 ATSC Lo/Ro 自动下混（默认开）。
    pub downmix_multichannel: bool,
    /// 信号处理组总开关（默认关）：关闭时全部 DSP 旁路，比特完美输出不受影响。
    pub processing_enabled: bool,
    /// 无缝衔接（SP-ENG-08）；fade>0 时引擎强制走重协商路径（与淡入淡出互斥）。
    pub processing_gapless: bool,
    /// 淡入淡出时长毫秒（0=禁用）。
    pub processing_fade_ms: u32,
    /// 参数 EQ 总开关（EqConfig.enabled）。
    pub eq_enabled: bool,
    /// EQ 前级偏移（dB，防削波用负值）。
    pub eq_preamp_db: f64,
    /// 16 段参数：开关/频点(Hz)/类型 key/增益(dB)/Q。
    pub eq_band_enabled: [bool; 16],
    pub eq_band_freq: [f64; 16],
    pub eq_band_kind: [String; 16],
    pub eq_band_gain_db: [f64; 16],
    pub eq_band_q: [f64; 16],
    /// 是否同时写 R128 标签（仅 FLAC/Ogg/Opus 生效）。
    pub replaygain_write_r128: bool,
    pub playback_endpoint_id: String,
    pub playback_endpoint_name: String,
    pub playback_output: OutputPreference,
    pub playback_volume: u8,
    pub playback_shuffle: bool,
    pub playback_repeat: RepeatMode,
    /// DSD 直通模式：仅 dop（native 随 ASIO 阶段开放）。
    pub dsd_mode: String,
    /// DoP 失败策略：固定 error（不回退共享/PCM/重采样）。
    pub dsd_dop_fallback: String,
    pub lyrics_offset_ms: i64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: None,
            theme: "system".into(),
            theme_family: "nethub".into(),
            custom_accent: None,
            palette_overrides: std::collections::BTreeMap::new(),
            out_dir: "downloads".into(),
            proxy: String::new(),
            concurrency: 4,
            song_concurrency: 4,
            name_template: String::new(),
            dir_template: String::new(),
            overwrite: false,
            embed_cover: true,
            fetch_lyrics: true,
            // 等价于旧 alac（≤192kHz 自动取源最高），但档位显式可见。
            chain_apple: vec!["hi-res-192".into(), "hi-res-96".into(), "lossless-48".into()],
            chain_netease: vec!["lossless".into(), "higher".into()],
            chain_qobuz: vec!["best".into()],
            search_sources: [true; 3],
            search_filter: "all".into(),
            track_sort: "title_asc".into(),
            log_sort_desc: false,
            netease_source: "auto".into(),
            replaygain_target_lufs: -18.0,
            replaygain_true_peak_oversample: 4,
            replaygain_mode: "off".into(),
            replaygain_preamp_db: 0.0,
            replaygain_prevent_clipping: true,
            downmix_multichannel: true,
            processing_enabled: false,
            processing_gapless: true,
            processing_fade_ms: 0,
            eq_enabled: false,
            eq_preamp_db: 0.0,
            eq_band_enabled: [false; 16],
            eq_band_freq: {
                let flat = EqConfig::flat_16();
                let mut freqs = [0.0; 16];
                for (index, band) in flat.bands.iter().enumerate() {
                    freqs[index] = band.freq;
                }
                freqs
            }, // ISO 266 序列（20Hz–20kHz），与曲线编辑器/下拉刻度一致
            eq_band_kind: {
                let mut kinds = vec!["lowshelf".to_owned()];
                kinds.extend(std::iter::repeat("peaking".to_owned()).take(14));
                kinds.push("highshelf".to_owned());
                kinds.try_into().unwrap()
            },
            eq_band_gain_db: [0.0; 16],
            eq_band_q: [1.1; 16],
            replaygain_write_r128: false,
            playback_endpoint_id: String::new(),
            playback_endpoint_name: String::new(),
            playback_output: OutputPreference::Shared,
            playback_volume: 100,
            playback_shuffle: false,
            playback_repeat: RepeatMode::Off,
            dsd_mode: "dop".into(),
            dsd_dop_fallback: "error".into(),
            lyrics_offset_ms: 0,
        }
    }
}

fn str_val(table: &toml::Table, key: &str, fallback: &str) -> String {
    table
        .get(key)
        .and_then(|v| v.as_str())
        .unwrap_or(fallback)
        .to_owned()
}

fn bool_val(table: &toml::Table, key: &str, fallback: bool) -> bool {
    table.get(key).and_then(|v| v.as_bool()).unwrap_or(fallback)
}

fn float_val(table: &toml::Table, key: &str, fallback: f64) -> f64 {
    table
        .get(key)
        .and_then(|v| v.as_float().or_else(|| v.as_integer().map(|i| i as f64)))
        .unwrap_or(fallback)
}

fn num_val(table: &toml::Table, key: &str, fallback: u32) -> u32 {
    table
        .get(key)
        .and_then(|v| v.as_integer())
        .unwrap_or(fallback as i64) as u32
}

/// 定长 [f64; N] 数组读取：元素不足或类型不符时整体回退（None）。
fn float_array<const N: usize>(table: &toml::Table, key: &str) -> Option<[f64; N]> {
    let items = table.get(key)?.as_array()?;
    if items.len() != N {
        return None;
    }
    let mut out = [0.0; N];
    for (index, item) in items.iter().enumerate() {
        out[index] = item.as_float().or_else(|| item.as_integer().map(|i| i as f64))?;
    }
    Some(out)
}

/// 定长 [bool; N] 数组读取。
fn bool_array<const N: usize>(table: &toml::Table, key: &str) -> Option<[bool; N]> {
    let items = table.get(key)?.as_array()?;
    if items.len() != N {
        return None;
    }
    let mut out = [false; N];
    for (index, item) in items.iter().enumerate() {
        out[index] = item.as_bool()?;
    }
    Some(out)
}

fn str_list(table: &toml::Table, key: &str, fallback: Vec<String>) -> Vec<String> {
    table
        .get(key)
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or(fallback)
}

impl Settings {
    pub fn replaygain_settings(&self) -> ReplayGainSettings {
        ReplayGainSettings {
            mode: ReplayGainMode::parse(&self.replaygain_mode),
            preamp_db: self.replaygain_preamp_db,
            prevent_clipping: self.replaygain_prevent_clipping,
        }
    }

    /// 参数 EQ 配置：默认频点/类型取 flat_16 的 ISO 266 序列，覆盖为已持久化的参数。
    pub fn eq_config(&self) -> EqConfig {
        let mut config = EqConfig::flat_16();
        config.enabled = self.eq_enabled;
        config.preamp_db = self.eq_preamp_db;
        for index in 0..16 {
            let band = &mut config.bands[index];
            band.enabled = self.eq_band_enabled[index];
            // 频点 0 视为未持久化（旧配置/异常值），保留 flat_16 的 ISO 默认
            if self.eq_band_freq[index] > 0.0 {
                band.freq = self.eq_band_freq[index];
            }
            band.gain_db = self.eq_band_gain_db[index];
            band.q = self.eq_band_q[index];
            band.kind = EqBandKind::from_key(&self.eq_band_kind[index]).unwrap_or(band.kind);
        }
        config
    }

    /// 读取 `reprise.toml`（不存在则全默认）。解析失败不致命：回默认值。
    pub fn load(path: &Path) -> Self {
        let mut s = Settings::default();
        let Ok(text) = std::fs::read_to_string(path) else {
            s.out_dir = resolve_out_dir(&s.out_dir);
            return s;
        };
        let Ok(doc) = text.parse::<toml::Table>() else {
            s.out_dir = resolve_out_dir(&s.out_dir);
            return s;
        };
        if let Some(defaults) = doc.get("defaults").and_then(|v| v.as_table()) {
            s.out_dir = str_val(defaults, "out", &s.out_dir);
            s.proxy = str_val(defaults, "proxy", &s.proxy);
            s.concurrency = num_val(defaults, "concurrency", s.concurrency);
            s.song_concurrency = num_val(defaults, "song_concurrency", s.song_concurrency);
            s.name_template = str_val(defaults, "name_template", &s.name_template);
            s.dir_template = str_val(defaults, "dir_template", &s.dir_template);
            s.overwrite = bool_val(defaults, "overwrite", s.overwrite);
        }
        if let Some(gui) = doc.get("gui").and_then(|v| v.as_table()) {
            s.language = match gui.get("language").and_then(toml::Value::as_str) {
                Some("zh") => Some(crate::i18n::Lang::Zh),
                Some("en") => Some(crate::i18n::Lang::En),
                _ => None,
            };
            s.theme = str_val(gui, "theme", &s.theme);
            s.theme_family = str_val(gui, "theme_family", &s.theme_family);
            s.custom_accent = gui
                .get("accent")
                .and_then(toml::Value::as_str)
                .and_then(|hex| u32::from_str_radix(hex.trim_start_matches('#'), 16).ok())
                .map(|rgb| rgb & 0xffffff);
            if let Some(palette) = gui.get("palette").and_then(toml::Value::as_table) {
                for (key, value) in palette {
                    if let Some(rgb) = value
                        .as_str()
                        .and_then(|hex| u32::from_str_radix(hex.trim_start_matches('#'), 16).ok())
                    {
                        s.palette_overrides.insert(key.clone(), rgb & 0xffffff);
                    }
                }
            }
            s.embed_cover = bool_val(gui, "embed_cover", s.embed_cover);
            s.fetch_lyrics = bool_val(gui, "fetch_lyrics", s.fetch_lyrics);
            s.chain_apple = str_list(gui, "chain_apple", s.chain_apple);
            s.chain_netease = str_list(gui, "chain_netease", s.chain_netease);
            s.chain_qobuz = str_list(gui, "chain_qobuz", s.chain_qobuz);
            if let Some(arr) = gui.get("search_sources").and_then(|v| v.as_array()) {
                s.search_sources = [false; 3];
                for value in arr {
                    match value.as_str() {
                        Some("apple") => s.search_sources[0] = true,
                        Some("qobuz") => s.search_sources[1] = true,
                        Some("netease") => s.search_sources[2] = true,
                        _ => {}
                    }
                }
            }
            let filter = str_val(gui, "search_filter", &s.search_filter);
            s.search_filter = match filter.as_str() {
                "all" | "track" | "album" => filter,
                _ => "all".into(),
            };
            let netease_source = str_val(gui, "netease_source", &s.netease_source);
            s.netease_source = match netease_source.as_str() {
                "official" | "gd" | "auto" => netease_source,
                _ => "auto".into(),
            };
            s.replaygain_target_lufs =
                float_val(gui, "replaygain_target_lufs", s.replaygain_target_lufs);
            s.replaygain_true_peak_oversample = num_val(
                gui,
                "replaygain_true_peak_oversample",
                s.replaygain_true_peak_oversample,
            );
            let rg_mode = str_val(gui, "replaygain_mode", &s.replaygain_mode);
            s.replaygain_mode = match rg_mode.as_str() {
                "off" | "track" | "album" => rg_mode,
                _ => "off".into(),
            };
            s.replaygain_preamp_db = float_val(gui, "replaygain_preamp_db", s.replaygain_preamp_db);
            s.replaygain_prevent_clipping = bool_val(
                gui,
                "replaygain_prevent_clipping",
                s.replaygain_prevent_clipping,
            );
            s.replaygain_write_r128 =
                bool_val(gui, "replaygain_write_r128", s.replaygain_write_r128);
            s.downmix_multichannel = bool_val(gui, "downmix_multichannel", s.downmix_multichannel);
            s.processing_enabled = bool_val(gui, "processing_enabled", s.processing_enabled);
            s.processing_gapless = bool_val(gui, "processing_gapless", s.processing_gapless);
            s.processing_fade_ms = num_val(gui, "processing_fade_ms", s.processing_fade_ms);
            s.eq_enabled = bool_val(gui, "eq_enabled", s.eq_enabled);
            s.eq_preamp_db = float_val(gui, "eq_preamp_db", s.eq_preamp_db);
            if let (Some(enabled), Some(freqs), Some(kinds), Some(gains), Some(qs)) = (
                bool_array::<16>(gui, "eq_band_enabled"),
                float_array::<16>(gui, "eq_band_freq"),
                gui.get("eq_band_kind").and_then(toml::Value::as_array).map(
                    |items| {
                        items
                            .iter()
                            .filter_map(|v| v.as_str())
                            .map(str::to_owned)
                            .collect::<Vec<_>>()
                    },
                ),
                float_array::<16>(gui, "eq_band_gain_db"),
                float_array::<16>(gui, "eq_band_q"),
            ) {
                for index in 0..16 {
                    s.eq_band_enabled[index] = enabled[index];
                    s.eq_band_freq[index] = freqs[index];
                    s.eq_band_gain_db[index] = gains[index];
                    s.eq_band_q[index] = qs[index];
                    if let Some(kind) = kinds.get(index) {
                        if EqBandKind::from_key(kind).is_some() {
                            s.eq_band_kind[index] = kind.clone();
                        }
                    }
                }
            }
            // 旧版配置可能写入 freq=0：归一化为 flat_16 的 ISO 默认频点
            let flat = EqConfig::flat_16();
            for index in 0..16 {
                if s.eq_band_freq[index] <= 0.0 {
                    s.eq_band_freq[index] = flat.bands[index].freq;
                }
            }
            s.track_sort = str_val(gui, "track_sort", &s.track_sort);
            s.log_sort_desc = bool_val(gui, "log_sort_desc", s.log_sort_desc);
            s.playback_endpoint_id = str_val(gui, "playback_endpoint_id", "");
            s.playback_endpoint_name = str_val(gui, "playback_endpoint_name", "");
            s.playback_output = match gui.get("playback_output").and_then(toml::Value::as_str) {
                Some("exclusive") => OutputPreference::Exclusive,
                Some("shared") => OutputPreference::Shared,
                Some("exclusive_with_fallback") => OutputPreference::ExclusiveWithFallback,
                _ => gui
                    .get("playback_shared")
                    .and_then(toml::Value::as_bool)
                    .map_or(OutputPreference::Shared, OutputPreference::from),
            };
            s.playback_volume = gui
                .get("playback_volume")
                .and_then(toml::Value::as_integer)
                .filter(|volume| (0..=100).contains(volume))
                .unwrap_or(100) as u8;
            s.playback_shuffle = bool_val(gui, "playback_shuffle", s.playback_shuffle);
            s.playback_repeat = match gui.get("playback_repeat").and_then(toml::Value::as_str) {
                Some("all") => RepeatMode::All,
                Some("one") => RepeatMode::One,
                _ => RepeatMode::Off,
            };
            let mode = str_val(gui, "dsd_mode", &s.dsd_mode);
            s.dsd_mode = if mode == "native" { "native" } else { "dop" }.into();
            s.dsd_dop_fallback = "error".into();
            s.lyrics_offset_ms = gui
                .get("lyrics_offset_ms")
                .and_then(toml::Value::as_integer)
                .map(|value| value.clamp(-5000, 5000))
                .unwrap_or(s.lyrics_offset_ms);
        }
        s.out_dir = resolve_out_dir(&s.out_dir);
        s
    }

    pub fn save_search_state(&self, path: &Path) -> std::io::Result<()> {
        let mut doc = match std::fs::read_to_string(path) {
            Ok(text) => text.parse::<toml::Table>().map_err(std::io::Error::other)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => toml::Table::new(),
            Err(error) => return Err(error),
        };
        let gui = doc
            .entry("gui")
            .or_insert_with(|| toml::Value::Table(toml::Table::new()));
        self.write_search_state(
            gui.as_table_mut()
                .ok_or_else(|| std::io::Error::other("gui is not a TOML table"))?,
        );
        let text = toml::to_string(&doc).map_err(std::io::Error::other)?;
        reprise_runtime::session::atomic_write_text(path, &text).map_err(std::io::Error::other)
    }

    fn write_search_state(&self, gui: &mut toml::Table) {
        gui.insert(
            "search_sources".into(),
            toml::Value::Array(
                ["apple", "qobuz", "netease"]
                    .iter()
                    .zip(self.search_sources)
                    .filter(|(_, enabled)| *enabled)
                    .map(|(name, _)| toml::Value::String((*name).into()))
                    .collect(),
            ),
        );
        gui.insert(
            "search_filter".into(),
            toml::Value::String(self.search_filter.clone()),
        );
    }

    /// 写回 `reprise.toml`：保留未知段与 `defaults`/`gui` 内非 GUI 管理的键（CLI 键如
    /// `session_out`/`timeout` 等），只覆盖本结构拥有的键。
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let mut doc = std::fs::read_to_string(path)
            .ok()
            .and_then(|t| t.parse::<toml::Table>().ok())
            .unwrap_or_default();

        let mut defaults = doc
            .get("defaults")
            .and_then(|v| v.as_table())
            .cloned()
            .unwrap_or_default();
        defaults.insert("out".into(), toml::Value::String(self.out_dir.clone()));
        defaults.insert(
            "concurrency".into(),
            toml::Value::Integer(self.concurrency as i64),
        );
        defaults.insert(
            "song_concurrency".into(),
            toml::Value::Integer(self.song_concurrency as i64),
        );
        // 可选字符串键：为空时不写入，并移除文件里已有的空值 —— CLI 对
        // name/dir 模板做非空校验，写入空串会让 CLI 解析配置直接报错。
        for (key, value) in [
            ("proxy", self.proxy.as_str()),
            ("name_template", self.name_template.as_str()),
            ("dir_template", self.dir_template.as_str()),
        ] {
            if value.trim().is_empty() {
                defaults.remove(key);
            } else {
                defaults.insert(key.into(), toml::Value::String(value.to_owned()));
            }
        }
        defaults.insert("overwrite".into(), toml::Value::Boolean(self.overwrite));
        doc.insert("defaults".into(), toml::Value::Table(defaults));

        let mut gui = doc
            .get("gui")
            .and_then(|v| v.as_table())
            .cloned()
            .unwrap_or_default();
        if let Some(language) = self.language {
            let code = match language {
                crate::i18n::Lang::Zh => "zh",
                crate::i18n::Lang::En => "en",
            };
            gui.insert("language".into(), toml::Value::String(code.into()));
        } else {
            gui.remove("language");
        }
        gui.insert("theme".into(), toml::Value::String(self.theme.clone()));
        gui.insert(
            "theme_family".into(),
            toml::Value::String(self.theme_family.clone()),
        );
        if let Some(accent) = self.custom_accent {
            gui.insert(
                "accent".into(),
                toml::Value::String(format!("{accent:06x}")),
            );
        } else {
            gui.remove("accent");
        }
        if self.palette_overrides.is_empty() {
            gui.remove("palette");
        } else {
            let mut palette = toml::map::Map::new();
            for (key, rgb_value) in &self.palette_overrides {
                palette.insert(
                    key.clone(),
                    toml::Value::String(format!("{rgb_value:06x}")),
                );
            }
            gui.insert("palette".into(), toml::Value::Table(palette));
        }
        gui.insert(
            "netease_source".into(),
            toml::Value::String(self.netease_source.clone()),
        );
        gui.insert(
            "replaygain_target_lufs".into(),
            toml::Value::Float(self.replaygain_target_lufs),
        );
        gui.insert(
            "replaygain_true_peak_oversample".into(),
            toml::Value::Integer(self.replaygain_true_peak_oversample as i64),
        );
        gui.insert(
            "replaygain_mode".into(),
            toml::Value::String(self.replaygain_mode.clone()),
        );
        gui.insert(
            "replaygain_preamp_db".into(),
            toml::Value::Float(self.replaygain_preamp_db),
        );
        gui.insert(
            "replaygain_prevent_clipping".into(),
            toml::Value::Boolean(self.replaygain_prevent_clipping),
        );
        gui.insert(
            "downmix_multichannel".into(),
            toml::Value::Boolean(self.downmix_multichannel),
        );
        gui.insert(
            "processing_enabled".into(),
            toml::Value::Boolean(self.processing_enabled),
        );
        gui.insert(
            "processing_gapless".into(),
            toml::Value::Boolean(self.processing_gapless),
        );
        gui.insert(
            "processing_fade_ms".into(),
            toml::Value::Integer(self.processing_fade_ms as i64),
        );
        gui.insert("eq_enabled".into(), toml::Value::Boolean(self.eq_enabled));
        gui.insert(
            "eq_preamp_db".into(),
            toml::Value::Float(self.eq_preamp_db),
        );
        gui.insert(
            "eq_band_enabled".into(),
            toml::Value::Array(
                self.eq_band_enabled
                    .iter()
                    .map(|v| toml::Value::Boolean(*v))
                    .collect(),
            ),
        );
        gui.insert(
            "eq_band_freq".into(),
            toml::Value::Array(
                self.eq_band_freq
                    .iter()
                    .map(|v| toml::Value::Float(*v))
                    .collect(),
            ),
        );
        gui.insert(
            "eq_band_kind".into(),
            toml::Value::Array(
                self.eq_band_kind
                    .iter()
                    .map(|v| toml::Value::String(v.clone()))
                    .collect(),
            ),
        );
        gui.insert(
            "eq_band_gain_db".into(),
            toml::Value::Array(
                self.eq_band_gain_db
                    .iter()
                    .map(|v| toml::Value::Float(*v))
                    .collect(),
            ),
        );
        gui.insert(
            "eq_band_q".into(),
            toml::Value::Array(
                self.eq_band_q
                    .iter()
                    .map(|v| toml::Value::Float(*v))
                    .collect(),
            ),
        );
        gui.insert(
            "replaygain_write_r128".into(),
            toml::Value::Boolean(self.replaygain_write_r128),
        );
        gui.insert("embed_cover".into(), toml::Value::Boolean(self.embed_cover));
        gui.insert(
            "playback_endpoint_id".into(),
            toml::Value::String(self.playback_endpoint_id.clone()),
        );
        gui.insert(
            "playback_endpoint_name".into(),
            toml::Value::String(self.playback_endpoint_name.clone()),
        );
        gui.remove("playback_shared");
        let playback_output = match self.playback_output {
            OutputPreference::Exclusive => "exclusive",
            OutputPreference::Shared => "shared",
            OutputPreference::ExclusiveWithFallback => "exclusive_with_fallback",
        };
        gui.insert(
            "playback_output".into(),
            toml::Value::String(playback_output.into()),
        );
        gui.insert(
            "playback_volume".into(),
            toml::Value::Integer(i64::from(self.playback_volume)),
        );
        gui.insert(
            "playback_shuffle".into(),
            toml::Value::Boolean(self.playback_shuffle),
        );
        let playback_repeat = match self.playback_repeat {
            RepeatMode::Off => "off",
            RepeatMode::All => "all",
            RepeatMode::One => "one",
        };
        gui.insert(
            "playback_repeat".into(),
            toml::Value::String(playback_repeat.into()),
        );
        gui.insert(
            "dsd_mode".into(),
            toml::Value::String(self.dsd_mode.clone()),
        );
        gui.insert(
            "dsd_dop_fallback".into(),
            toml::Value::String("error".into()),
        );
        gui.insert(
            "lyrics_offset_ms".into(),
            toml::Value::Integer(self.lyrics_offset_ms),
        );
        gui.insert(
            "track_sort".into(),
            toml::Value::String(self.track_sort.clone()),
        );
        gui.insert(
            "log_sort_desc".into(),
            toml::Value::Boolean(self.log_sort_desc),
        );
        gui.insert(
            "fetch_lyrics".into(),
            toml::Value::Boolean(self.fetch_lyrics),
        );
        gui.insert(
            "chain_apple".into(),
            toml::Value::Array(
                self.chain_apple
                    .iter()
                    .map(|v| toml::Value::String(v.clone()))
                    .collect(),
            ),
        );
        gui.insert(
            "chain_netease".into(),
            toml::Value::Array(
                self.chain_netease
                    .iter()
                    .map(|v| toml::Value::String(v.clone()))
                    .collect(),
            ),
        );
        gui.insert(
            "chain_qobuz".into(),
            toml::Value::Array(
                self.chain_qobuz
                    .iter()
                    .map(|v| toml::Value::String(v.clone()))
                    .collect(),
            ),
        );
        self.write_search_state(&mut gui);
        doc.insert("gui".into(), toml::Value::Table(gui));

        let text = toml::to_string(&doc).unwrap_or_default();
        // 原子写（temp+rename）：与 runtime 会话落盘同一助手。
        reprise_runtime::session::atomic_write_text(path, &text)
            .map_err(|e| std::io::Error::other(e.to_string()))
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playback_settings_round_trip_and_fall_back_after_corruption() {
        let path = std::env::temp_dir().join(format!(
            "reprise-playback-settings-{}.toml",
            std::process::id()
        ));
        std::fs::write(&path, "[library]\nroots = ['C:/Music']\n").unwrap();
        let defaults = Settings::load(&path);
        assert!(defaults.playback_endpoint_id.is_empty());
        assert_eq!(
            defaults.playback_output,
            OutputPreference::Shared
        );
        assert_eq!(defaults.playback_volume, 100);
        assert!(!defaults.playback_shuffle);
        assert_eq!(defaults.playback_repeat, RepeatMode::Off);

        let settings = Settings {
            playback_endpoint_id: "saved-endpoint-id".into(),
            playback_endpoint_name: "测试输出设备".into(),
            playback_output: OutputPreference::Shared,
            playback_volume: 67,
            playback_shuffle: true,
            playback_repeat: RepeatMode::One,
            ..defaults
        };
        settings.save(&path).unwrap();
        let loaded = Settings::load(&path);
        assert_eq!(loaded.playback_endpoint_id, settings.playback_endpoint_id);
        assert_eq!(
            loaded.playback_endpoint_name,
            settings.playback_endpoint_name
        );
        assert_eq!(loaded.playback_output, OutputPreference::Shared);
        assert_eq!(loaded.playback_volume, 67);
        assert!(loaded.playback_shuffle);
        assert_eq!(loaded.playback_repeat, RepeatMode::One);
        assert_eq!(loaded.dsd_mode, "dop");
        assert_eq!(loaded.dsd_dop_fallback, "error");
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("[gui]"));
        assert!(text.contains("dsd_mode = \"dop\""));
        assert!(text.contains("dsd_dop_fallback = \"error\""));
        assert!(text.contains("C:/Music"));

        std::fs::write(&path, "[gui]\nplayback_shared = false\n").unwrap();
        assert_eq!(
            Settings::load(&path).playback_output,
            OutputPreference::Exclusive
        );
        std::fs::write(&path, "[gui\n").unwrap();
        let recovered = Settings::load(&path);
        assert!(recovered.playback_endpoint_id.is_empty());
        assert_eq!(
            recovered.playback_output,
            OutputPreference::Shared
        );
        assert_eq!(recovered.playback_volume, 100);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn search_state_round_trips_without_changing_other_settings() {
        let temp = std::env::temp_dir().join(format!(
            "reprise-search-settings-{}.toml",
            std::process::id()
        ));
        let path = temp;
        std::fs::write(&path, "[defaults]\ntimeout = 17\n[gui]\ntheme = 'dark'\n").unwrap();
        let settings = Settings {
            search_sources: [false; 3],
            search_filter: "album".into(),
            ..Settings::default()
        };
        settings.save_search_state(&path).unwrap();
        let loaded = Settings::load(&path);
        assert_eq!(loaded.search_sources, [false; 3]);
        assert_eq!(loaded.search_filter, "album");
        assert_eq!(loaded.theme, "dark");
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("timeout = 17")
        );
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn save_omits_empty_optional_strings_and_cleans_polluted_file() {
        let dir =
            std::env::temp_dir().join(format!("reprise-gui-empty-tpl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("reprise.toml");
        // 模拟历史污染：GUI 曾写入空模板/空代理，CLI 解析这些键会报错。
        std::fs::write(
            &path,
            "[defaults]\nname_template = \"\"\ndir_template = \"\"\nproxy = \"\"\ntimeout = 30\n",
        )
        .unwrap();
        let settings = Settings::load(&path);
        settings.save(&path).unwrap();
        let doc: toml::Table = std::fs::read_to_string(&path).unwrap().parse().unwrap();
        let d = doc["defaults"].as_table().unwrap();
        assert!(d.get("name_template").is_none());
        assert!(d.get("dir_template").is_none());
        assert!(d.get("proxy").is_none());
        assert_eq!(d["timeout"].as_integer(), Some(30));
        // 非空时照常写入。
        let mut settings = Settings::load(&path);
        settings.name_template = "{artist} - {title}".into();
        settings.save(&path).unwrap();
        let doc: toml::Table = std::fs::read_to_string(&path).unwrap().parse().unwrap();
        let d = doc["defaults"].as_table().unwrap();
        assert_eq!(d["name_template"].as_str(), Some("{artist} - {title}"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn relative_out_dir_resolves_to_absolute() {
        let abs = std::env::current_dir().unwrap().join("downloads");
        assert_eq!(resolve_out_dir("downloads"), abs.display().to_string());
        let already = "C:\\music\\reprise";
        assert_eq!(resolve_out_dir(already), already);
    }

    #[test]
    fn save_preserves_unknown_keys() {
        let dir = std::env::temp_dir().join(format!("reprise-gui-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("reprise.toml");
        std::fs::write(
            &path,
            "[defaults]\nout = \"old\"\nsession_out = \"keep.json\"\ntimeout = 30\n\n[gui]\ntheme = \"dark\"\ncustom_gui = 1\n\n[library]\nroots = [\"C:/Music\"]\n\n[other]\nkeep = true\n",
        )
        .unwrap();
        let mut s = Settings::load(&path);
        s.out_dir = "new".into();
        s.theme = "light".into();
        s.theme_family = "ayu".into();
        s.save(&path).unwrap();
        let doc: toml::Table = std::fs::read_to_string(&path).unwrap().parse().unwrap();
        let d = doc["defaults"].as_table().unwrap();
        assert_eq!(d["out"].as_str(), Some("new"));
        assert_eq!(d["session_out"].as_str(), Some("keep.json"));
        assert_eq!(d["timeout"].as_integer(), Some(30));
        let g = doc["gui"].as_table().unwrap();
        assert_eq!(g["theme"].as_str(), Some("light"));
        assert_eq!(g["theme_family"].as_str(), Some("ayu"));
        assert_eq!(g["custom_gui"].as_integer(), Some(1));
        assert!(doc["other"].as_table().unwrap()["keep"].as_bool().unwrap());
        assert_eq!(
            doc["library"].as_table().unwrap()["roots"]
                .as_array()
                .unwrap()[0]
                .as_str(),
            Some("C:/Music")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
