//! 设置读写：与 CLI 共用同一份 `reprise.toml`。
//!
//! - 标准键（out/proxy/concurrency/song_concurrency/name_template/dir_template/overwrite）
//!   写在 `[defaults]` 段，CLI 可识别；可选字符串键为空时不落盘（CLI 会拒绝空模板）；
//! - GUI 私有键（theme/language/每供应商质量链/cover/lyrics）写在 `[gui]` 段，
//!   CLI 解析时跳过该段（见 reprise-cli config.rs）。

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

#[derive(Clone, PartialEq, Eq)]
pub struct Settings {
    pub theme: String,
    pub theme_family: String,
    pub language: String, // zh | en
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
    /// 网易云取流源：auto（未登录走 GD Studio，已登录走官方）| official | gd。
    pub netease_source: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: "system".into(),
            theme_family: "nethub".into(),
            language: "zh".into(),
            out_dir: "downloads".into(),
            proxy: String::new(),
            concurrency: 4,
            song_concurrency: 1,
            name_template: String::new(),
            dir_template: String::new(),
            overwrite: false,
            embed_cover: true,
            fetch_lyrics: true,
            chain_apple: vec!["alac".into()],
            chain_netease: vec!["lossless".into(), "higher".into()],
            chain_qobuz: vec!["best".into()],
            search_sources: [true; 3],
            search_filter: "all".into(),
            netease_source: "auto".into(),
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

fn num_val(table: &toml::Table, key: &str, fallback: u32) -> u32 {
    table
        .get(key)
        .and_then(|v| v.as_integer())
        .unwrap_or(fallback as i64) as u32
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
            s.theme = str_val(gui, "theme", &s.theme);
            s.theme_family = str_val(gui, "theme_family", &s.theme_family);
            s.language = str_val(gui, "language", &s.language);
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
        gui.insert("theme".into(), toml::Value::String(self.theme.clone()));
        gui.insert(
            "theme_family".into(),
            toml::Value::String(self.theme_family.clone()),
        );
        gui.insert(
            "language".into(),
            toml::Value::String(self.language.clone()),
        );
        gui.insert(
            "netease_source".into(),
            toml::Value::String(self.netease_source.clone()),
        );
        gui.insert("embed_cover".into(), toml::Value::Boolean(self.embed_cover));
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
        let dir = std::env::temp_dir().join(format!("reprise-gui-empty-tpl-{}", std::process::id()));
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
            doc["library"].as_table().unwrap()["roots"].as_array().unwrap()[0].as_str(),
            Some("C:/Music")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
