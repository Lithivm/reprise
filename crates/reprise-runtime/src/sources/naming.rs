//! 跨源命名模板桥接（M5⑤）。
//!
//! 网易云 / Qobuz 的下载路径原本用硬编码命名（`{no:02} - {title}`）。本模块把源
//! 曲目元数据映射成 [`reprise_net::urls`] 模板引擎能读取的扁平 JSON（`title` /
//! `artist` / `album` / `track_number` / `disc_number` / …），从而复用 Apple 路线已
//! 有的 `--name-template` / `--dir-template` / `--disc-dir-template` 校验与渲染。
//!
//! 仅在调用方**显式提供模板**时使用；缺省命名保持不变（外科手术式：不改既有行为）。

use serde_json::{Map, Value};

use reprise_net::error::Result;
use reprise_net::urls::{
    DirRenderOptions, TrackFormatOptions, format_dir_name, format_disc_dir_name,
    format_track_filename,
};

/// 模板可用的曲目字段（全部可选；缺省 → 空串 / 无该键）。
///
/// 键名与 [`reprise_net::urls::extract_template_values`] 读取的扁平键对齐。
#[derive(Debug, Clone, Default)]
pub struct TemplateFields {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_artist: Option<String>,
    pub track_number: Option<i64>,
    pub track_total: Option<i64>,
    pub disc_number: Option<i64>,
    pub disc_total: Option<i64>,
    pub year: Option<String>,
    pub genre: Option<String>,
    /// 源内 ID（模板 `{id}`）。
    pub id: Option<String>,
}

impl TemplateFields {
    /// 转成 urls.rs 模板引擎可读的扁平 JSON。
    pub fn to_value(&self) -> Value {
        let mut map = Map::new();
        map.insert("title".to_owned(), Value::String(self.title.clone()));
        map.insert("artist".to_owned(), Value::String(self.artist.clone()));
        map.insert("album".to_owned(), Value::String(self.album.clone()));
        insert_opt_str(&mut map, "album_artist", &self.album_artist);
        insert_opt_int(&mut map, "track_number", self.track_number);
        insert_opt_int(&mut map, "track_total", self.track_total);
        insert_opt_int(&mut map, "disc_number", self.disc_number);
        insert_opt_int(&mut map, "disc_total", self.disc_total);
        insert_opt_str(&mut map, "year", &self.year);
        insert_opt_str(&mut map, "genre", &self.genre);
        insert_opt_str(&mut map, "id", &self.id);
        Value::Object(map)
    }
}

fn insert_opt_str(map: &mut Map<String, Value>, key: &str, value: &Option<String>) {
    if let Some(text) = value.as_ref().filter(|t| !t.is_empty()) {
        map.insert(key.to_owned(), Value::String(text.clone()));
    }
}

fn insert_opt_int(map: &mut Map<String, Value>, key: &str, value: Option<i64>) {
    if let Some(number) = value {
        map.insert(key.to_owned(), Value::Number(number.into()));
    }
}

/// 用 `--name-template` 渲染曲目文件名（含扩展名）。
pub fn render_name(fields: &TemplateFields, template: &str, ext: &str) -> Result<String> {
    let value = fields.to_value();
    let options = TrackFormatOptions {
        template,
        ext: Some(ext),
        ..TrackFormatOptions::default()
    };
    format_track_filename(&value, &options)
}

/// 用 `--name-template` 渲染曲目文件名主干（不含扩展名）。
///
/// 供扩展名由回退链动态决定的源（Qobuz）使用：渲染后由调用方追加扩展名。
pub fn render_stem(fields: &TemplateFields, template: &str) -> Result<String> {
    render_name(fields, template, "")
}

/// 用 `--dir-template` 渲染相对目录（已 sanitize、`/` 分隔）。
pub fn render_dir(fields: &TemplateFields, template: &str) -> Result<String> {
    let value = fields.to_value();
    format_dir_name(&value, template, &DirRenderOptions::default())
}

/// 用 `--disc-dir-template` 渲染多碟子目录（单碟/缺省 → 空串）。
pub fn render_disc_dir(fields: &TemplateFields, template: &str) -> Result<String> {
    let value = fields.to_value();
    format_disc_dir_name(&value, template)
}

/// 下载时可选的命名模板（M5⑤）。
///
/// 两个字段都为 `None` 时，调用方应保持既有硬编码命名（不改既有行为）。
#[derive(Debug, Clone, Default)]
pub struct NamingTemplates {
    pub name_template: Option<String>,
    pub dir_template: Option<String>,
}

impl NamingTemplates {
    pub fn is_empty(&self) -> bool {
        self.name_template.is_none() && self.dir_template.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields() -> TemplateFields {
        TemplateFields {
            title: "海阔天空".into(),
            artist: "Beyond".into(),
            album: "乐与怒".into(),
            album_artist: Some("Beyond".into()),
            track_number: Some(3),
            track_total: Some(10),
            disc_number: Some(1),
            disc_total: Some(2),
            year: Some("1993".into()),
            genre: Some("Rock".into()),
            id: Some("123".into()),
        }
    }

    #[test]
    fn to_value_has_flat_template_keys() {
        let value = fields().to_value();
        assert_eq!(value["title"], "海阔天空");
        assert_eq!(value["track_number"], 3);
        assert_eq!(value["disc_total"], 2);
        assert_eq!(value["year"], "1993");
        // 缺省可选键不写入。
        assert!(value.get("label").is_none());
    }

    #[test]
    fn render_name_uses_template_fields() {
        let name = render_name(
            &fields(),
            "{artist} - {title} [{year}]",
            "flac",
        )
        .expect("render");
        assert_eq!(name, "Beyond - 海阔天空 [1993].flac");
    }

    #[test]
    fn render_name_pads_track_number() {
        let name = render_name(&fields(), "{track:02d} {title}", "flac").expect("render");
        assert_eq!(name, "03 海阔天空.flac");
    }

    #[test]
    fn render_dir_sanitizes_segments() {
        let dir = render_dir(&fields(), "{album_artist}/{album}").expect("render");
        assert_eq!(dir, "Beyond/乐与怒");
    }

    #[test]
    fn render_disc_dir_only_for_multi_disc() {
        // 双碟 → 渲染子目录。
        let sub = render_disc_dir(&fields(), "CD{disc}").expect("render");
        assert_eq!(sub, "CD1");
        // 单碟 → 空串。
        let mut single = fields();
        single.disc_total = Some(1);
        assert_eq!(render_disc_dir(&single, "CD{disc}").expect("render"), "");
    }

    #[test]
    fn render_rejects_unknown_template_field() {
        // 未知占位符 → 校验报错（复用 urls.rs 的模板校验）。
        assert!(render_name(&fields(), "{nope}", "flac").is_err());
    }
}