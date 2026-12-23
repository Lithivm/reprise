//! 资料库配置：`reprise.toml` 的 `[library] roots`。
//!
//! 根目录是用户设置，不依赖索引：配置里没有 `[library]` 段（或没有 `roots` 键）时，
//! 自动纳入 `[defaults].out`（默认下载目录）；一旦写入 `roots`（哪怕是空数组），
//! 就以配置为准（用户可移除默认下载目录）。

use std::path::{Path, PathBuf};

use reprise_net::error::{Error, Result};

pub const LIBRARY_SECTION: &str = "library";
pub const ROOTS_KEY: &str = "roots";
pub const ALBUM_ORDER_KEY: &str = "album_order";
pub const DEFAULTS_SECTION: &str = "defaults";
pub const OUT_KEY: &str = "out";
pub const DEFAULT_OUT: &str = "downloads";

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LibraryConfig {
    pub roots: Vec<PathBuf>,
    /// 手工排序下的专辑键顺序（用户数据，进配置不依赖索引）。
    pub album_order: Vec<String>,
}

/// 相对路径按当前工作目录解析为绝对路径（与 GUI `resolve_out_dir` 一致）。
pub fn absolute_path(raw: &str) -> PathBuf {
    let path = Path::new(raw);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_default()
            .join(path)
    }
}

/// Windows 路径大小写不敏感；统一分隔符并小写比较，避免重复根目录。
pub(crate) fn same_path(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        let s = p.to_string_lossy().replace('/', "\\");
        if cfg!(windows) {
            s.to_lowercase()
        } else {
            s
        }
    };
    norm(a) == norm(b)
}

fn read_doc(config_path: &Path) -> toml::Table {
    std::fs::read_to_string(config_path)
        .ok()
        .and_then(|text| text.parse::<toml::Table>().ok())
        .unwrap_or_default()
}

impl LibraryConfig {
    /// 读取配置；缺省自动纳入 `[defaults].out`（默认 `downloads`）。
    pub fn load(config_path: &Path) -> Self {
        let doc = read_doc(config_path);
        if let Some(table) = doc
            .get(LIBRARY_SECTION)
            .and_then(toml::Value::as_table)
        {
            if let Some(arr) = table.get(ROOTS_KEY).and_then(toml::Value::as_array) {
                let mut cfg = Self::default();
                for value in arr {
                    if let Some(raw) = value.as_str() {
                        cfg.add_root(absolute_path(raw));
                    }
                }
                if let Some(order) = table.get(ALBUM_ORDER_KEY).and_then(toml::Value::as_array) {
                    cfg.album_order = order
                        .iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect();
                }
                return cfg;
            }
        }
        let out = doc
            .get(DEFAULTS_SECTION)
            .and_then(toml::Value::as_table)
            .and_then(|table| table.get(OUT_KEY))
            .and_then(toml::Value::as_str)
            .filter(|raw| !raw.trim().is_empty())
            .unwrap_or(DEFAULT_OUT);
        let mut cfg = Self::default();
        cfg.add_root(absolute_path(out));
        cfg
    }

    /// 写回 `reprise.toml`：保留未知段与其他配置键，只覆盖 `[library].roots`。
    pub fn save(&self, config_path: &Path) -> Result<()> {
        let mut doc = read_doc(config_path);
        let mut library = doc
            .get(LIBRARY_SECTION)
            .and_then(toml::Value::as_table)
            .cloned()
            .unwrap_or_default();
        library.insert(
            ROOTS_KEY.into(),
            toml::Value::Array(
                self.roots
                    .iter()
                    .map(|path| toml::Value::String(path.to_string_lossy().into_owned()))
                    .collect(),
            ),
        );
        library.insert(
            ALBUM_ORDER_KEY.into(),
            toml::Value::Array(
                self.album_order
                    .iter()
                    .map(|key| toml::Value::String(key.clone()))
                    .collect(),
            ),
        );
        doc.insert(LIBRARY_SECTION.into(), toml::Value::Table(library));
        let text = toml::to_string(&doc)
            .map_err(|e| Error::new(format!("serialize config: {e}")))?;
        crate::session::atomic_write_text(config_path, &text)
    }

    /// 添加根目录（重复路径返回 false）。
    pub fn add_root(&mut self, path: PathBuf) -> bool {
        if self.roots.iter().any(|existing| same_path(existing, &path)) {
            return false;
        }
        self.roots.push(path);
        true
    }

    /// 移除根目录（不存在返回 false）。
    pub fn remove_root(&mut self, path: &Path) -> bool {
        let before = self.roots.len();
        self.roots.retain(|existing| !same_path(existing, path));
        self.roots.len() != before
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_config(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "reprise-library-cfg-{}-{}-{name}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("reprise.toml")
    }

    #[test]
    fn missing_section_defaults_to_out_dir() {
        let path = temp_config("default");
        std::fs::write(
            &path,
            "[defaults]\nout = \"downloads\"\n\n[gui]\ntheme = \"dark\"\n",
        )
        .unwrap();
        let cfg = LibraryConfig::load(&path);
        assert_eq!(cfg.roots, vec![absolute_path("downloads")]);
    }

    #[test]
    fn absent_out_defaults_to_downloads() {
        let path = temp_config("noout");
        let cfg = LibraryConfig::load(&path);
        assert_eq!(cfg.roots, vec![absolute_path("downloads")]);
    }

    #[test]
    fn explicit_empty_roots_stays_empty() {
        let path = temp_config("empty");
        std::fs::write(&path, "[defaults]\nout = \"downloads\"\n\n[library]\nroots = []\n")
            .unwrap();
        let cfg = LibraryConfig::load(&path);
        assert!(cfg.roots.is_empty());
    }

    #[test]
    fn save_round_trip_preserves_other_sections() {
        let path = temp_config("roundtrip");
        std::fs::write(
            &path,
            "[defaults]\nout = \"downloads\"\ntimeout = 30\n\n[gui]\ntheme = \"dark\"\n",
        )
        .unwrap();
        let mut cfg = LibraryConfig::load(&path);
        cfg.album_order = vec!["tag:a".into(), "tag:b".into()];
        let extra = std::env::temp_dir().join("music-extra");
        assert!(cfg.add_root(extra.clone()));
        assert!(!cfg.add_root(extra.clone()));
        cfg.save(&path).unwrap();

        let text = std::fs::read_to_string(&path).unwrap();
        let doc: toml::Table = text.parse().unwrap();
        assert_eq!(doc["defaults"]["timeout"].as_integer(), Some(30));
        assert_eq!(doc["gui"]["theme"].as_str(), Some("dark"));
        let reloaded = LibraryConfig::load(&path);
        assert_eq!(reloaded.roots.len(), 2);
        assert!(reloaded.roots.iter().any(|p| same_path(p, &extra)));
        assert_eq!(reloaded.album_order, vec!["tag:a", "tag:b"]);
    }

    #[test]
    fn remove_root_matches_case_insensitively_on_windows() {
        let mut cfg = LibraryConfig {
            roots: vec![PathBuf::from("C:/Music/Rock")],
            ..LibraryConfig::default()
        };
        let present = cfg.remove_root(Path::new("C:/Music/Rock"));
        assert!(present);
        assert!(cfg.roots.is_empty());
        assert!(!cfg.remove_root(Path::new("C:/Music/Rock")));
    }
}
