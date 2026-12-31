//! 资料库查询 API（L1e）：专辑墙列表与排序、专辑详情、搜索、统计、根状态。
//!
//! 只返回可见曲目/专辑：`missing_since IS NULL` 且所在根目录在线。

use reprise_net::error::{Error, Result};
use rusqlite::{params, Row};

use super::db::LibraryDb;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlbumSummary {
    pub key: String,
    pub title: String,
    pub album_artist: String,
    pub year: Option<i32>,
    pub cover_path: Option<String>,
    pub track_count: u32,
    pub duration_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlbumSort {
    TitleAsc,
    TitleDesc,
}

/// 单曲视图排序（持久化独立于专辑）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackSort {
    TitleAsc,
    TitleDesc,
    AlbumAsc,
    AlbumDesc,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackRow {
    pub id: i64,
    pub album_key: String,
    pub path: String,
    pub file_size: i64,
    pub title: String,
    pub artist: String,
    pub album_artist: String,
    pub album: String,
    pub disc_no: Option<u32>,
    pub track_no: Option<u32>,
    pub year: Option<i32>,
    pub genre: String,
    pub duration_ms: Option<i64>,
    pub format: String,
    pub bitrate: Option<u32>,
    pub sample_rate: Option<u32>,
    pub bits_per_sample: Option<u32>,
    pub cover_path: Option<String>,
    pub lyrics_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlbumDetail {
    pub album: AlbumSummary,
    pub tracks: Vec<TrackRow>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchResults {
    pub albums: Vec<AlbumSummary>,
    pub tracks: Vec<TrackRow>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LibraryStats {
    pub albums: u32,
    pub tracks: u32,
    pub duration_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootInfo {
    pub path: String,
    pub offline: bool,
    pub last_scan_at: Option<i64>,
}

fn sql_err(context: &str, error: rusqlite::Error) -> Error {
    Error::new(format!("library query {context}: {error}"))
}

fn escape_like(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

fn album_from_row(row: &Row<'_>) -> rusqlite::Result<(AlbumSummary, String, String)> {
    let album = AlbumSummary {
        key: row.get(0)?,
        title: row.get(1)?,
        album_artist: row.get(2)?,
        year: row.get(3)?,
        cover_path: row.get(4)?,
        track_count: row.get(5)?,
        duration_ms: row.get(6)?,
    };
    let sort_title: String = row.get(7)?;
    let sort_artist: String = row.get(8)?;
    Ok((album, sort_title, sort_artist))
}

const ALBUM_COLUMNS: &str =
    "album_key, title, album_artist, year, cover_path, track_count, duration_ms, sort_title, sort_artist";

/// 首字排序分组：字母 → 中文 → 数字 → 符号（空串归符号组，排在末尾附近）。
fn sort_rank(value: &str) -> u8 {
    match value.chars().next() {
        Some(c) if is_cjk(c) => 1,
        Some(c) if c.is_alphabetic() => 0,
        Some(c) if c.is_numeric() => 2,
        _ => 3,
    }
}

fn is_cjk(c: char) -> bool {
    matches!(
        c as u32,
        0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0x20000..=0x2A6DF
            | 0x2A700..=0x2B73F
            | 0x2B740..=0x2B81F
            | 0x2B820..=0x2CEAF
            | 0x2CEB0..=0x2EBEF
            | 0x30000..=0x3134F
    )
}

fn sort_albums(
    mut rows: Vec<(AlbumSummary, String, String)>,
    sort: AlbumSort,
) -> Vec<AlbumSummary> {
    rows.sort_by(|(a, a_title, a_artist), (b, b_title, b_artist)| {
        let ord = (
            sort_rank(a_title),
            a_title.as_str(),
            a_artist.as_str(),
            a.key.as_str(),
        )
            .cmp(&(
                sort_rank(b_title),
                b_title.as_str(),
                b_artist.as_str(),
                b.key.as_str(),
            ));
        match sort {
            AlbumSort::TitleAsc => ord,
            AlbumSort::TitleDesc => ord.reverse(),
        }
    });
    rows.into_iter().map(|(album, _, _)| album).collect()
}

fn matches_ci(haystack: &str, needle_lower: &str) -> bool {
    haystack.to_lowercase().contains(needle_lower)
}

/// 专辑墙列表：可按标题/艺人子串过滤，首字正/反序。
pub fn list_albums(
    db: &LibraryDb,
    sort: AlbumSort,
    query: Option<&str>,
) -> Result<Vec<AlbumSummary>> {
    let mut rows = {
        let sql = format!("SELECT {ALBUM_COLUMNS} FROM albums");
        let mut stmt = db
            .conn()
            .prepare(&sql)
            .map_err(|e| sql_err("prepare albums", e))?;
        let mapped = stmt
            .query_map([], album_from_row)
            .map_err(|e| sql_err("query albums", e))?;
        let mut out = Vec::new();
        for row in mapped {
            out.push(row.map_err(|e| sql_err("read album", e))?);
        }
        out
    };
    if let Some(query) = query {
        let needle = query.trim().to_lowercase();
        if !needle.is_empty() {
            rows.retain(|(album, _, _)| {
                matches_ci(&album.title, &needle) || matches_ci(&album.album_artist, &needle)
            });
        }
    }
    Ok(sort_albums(rows, sort))
}

const TRACK_COLUMNS: &str = "t.id, t.album_key, t.path, t.file_size, t.title, t.artist, \
     t.album_artist, t.album, t.disc_no, t.track_no, t.year, t.genre, t.duration_ms, \
     t.format, t.bitrate, t.sample_rate, t.bits_per_sample, t.cover_path, t.lyrics_path";

fn track_from_row(row: &Row<'_>) -> rusqlite::Result<TrackRow> {
    Ok(TrackRow {
        id: row.get(0)?,
        album_key: row.get(1)?,
        path: row.get(2)?,
        file_size: row.get(3)?,
        title: row.get(4)?,
        artist: row.get(5)?,
        album_artist: row.get(6)?,
        album: row.get(7)?,
        disc_no: row.get(8)?,
        track_no: row.get(9)?,
        year: row.get(10)?,
        genre: row.get(11)?,
        duration_ms: row.get(12)?,
        format: row.get(13)?,
        bitrate: row.get(14)?,
        sample_rate: row.get(15)?,
        bits_per_sample: row.get(16)?,
        cover_path: row.get(17)?,
        lyrics_path: row.get(18)?,
    })
}

/// 专辑详情与可见曲目。
///
/// 普通专辑按碟号、曲目号、标题排序；「未知专辑」汇聚 `unknown` 组与所有可见曲目数为 1
/// 的组，按艺人、标题排序。
pub fn album_detail(db: &LibraryDb, album_key: &str) -> Result<Option<AlbumDetail>> {
    let album = {
        let sql = format!("SELECT {ALBUM_COLUMNS} FROM albums WHERE album_key = ?1");
        let mut stmt = db
            .conn()
            .prepare(&sql)
            .map_err(|e| sql_err("prepare album detail", e))?;
        let mut mapped = stmt
            .query_map(params![album_key], album_from_row)
            .map_err(|e| sql_err("query album detail", e))?;
        match mapped.next() {
            Some(row) => Some(row.map_err(|e| sql_err("read album detail", e))?.0),
            None => None,
        }
    };
    let Some(album) = album else {
        return Ok(None);
    };
    let order = if album.key == "unknown" {
        "t.artist COLLATE NOCASE, t.title COLLATE NOCASE, t.id"
    } else {
        "COALESCE(t.disc_no, 1),
         CASE WHEN t.track_no IS NULL THEN 1 ELSE 0 END,
         COALESCE(t.track_no, 0),
         t.title COLLATE NOCASE"
    };
    let sql = format!(
        "SELECT {TRACK_COLUMNS}
         FROM tracks t
         LEFT JOIN library_roots r ON r.path = t.root
         WHERE t.missing_since IS NULL AND COALESCE(r.offline, 0) = 0
           AND (t.album_key = ?1
                OR (?1 = 'unknown' AND t.album_key IN (
                    SELECT t2.album_key
                    FROM tracks t2
                    LEFT JOIN library_roots r2 ON r2.path = t2.root
                    WHERE t2.missing_since IS NULL AND COALESCE(r2.offline, 0) = 0
                      AND t2.album_key <> 'unknown'
                    GROUP BY t2.album_key
                    HAVING COUNT(*) = 1
                )))
         ORDER BY {order}"
    );
    let mut stmt = db
        .conn()
        .prepare(&sql)
        .map_err(|e| sql_err("prepare album tracks", e))?;
    let mapped = stmt
        .query_map(params![album_key], track_from_row)
        .map_err(|e| sql_err("query album tracks", e))?;
    let mut tracks = Vec::new();
    for row in mapped {
        tracks.push(row.map_err(|e| sql_err("read album track", e))?);
    }
    Ok(Some(AlbumDetail { album, tracks }))
}

/// 单曲视图：全库可见曲目，标题/艺人/专辑子串过滤，标题正/反序。
///
/// 可见性口径与 `album_detail` 一致：缺失文件（`missing_since`）与离线根不显示。
pub fn list_tracks(db: &LibraryDb, sort: TrackSort, query: Option<&str>) -> Result<Vec<TrackRow>> {
    let sql = format!(
        "SELECT {TRACK_COLUMNS}
         FROM tracks t
         LEFT JOIN library_roots r ON r.path = t.root
         WHERE t.missing_since IS NULL AND COALESCE(r.offline, 0) = 0"
    );
    let mut stmt = db
        .conn()
        .prepare(&sql)
        .map_err(|e| sql_err("prepare tracks", e))?;
    let mapped = stmt
        .query_map([], track_from_row)
        .map_err(|e| sql_err("query tracks", e))?;
    let mut rows: Vec<TrackRow> = Vec::new();
    for row in mapped {
        rows.push(row.map_err(|e| sql_err("read track", e))?);
    }
    if let Some(query) = query {
        let needle = query.trim().to_lowercase();
        if !needle.is_empty() {
            rows.retain(|track| {
                matches_ci(&track.title, &needle)
                    || matches_ci(&track.artist, &needle)
                    || matches_ci(&track.album, &needle)
            });
        }
    }
    rows.sort_by(|a, b| {
        let ord = match sort {
            TrackSort::TitleAsc | TrackSort::TitleDesc => (
                a.title.to_lowercase(),
                a.artist.to_lowercase(),
                a.album.to_lowercase(),
                a.id,
            )
                .cmp(&(
                    b.title.to_lowercase(),
                    b.artist.to_lowercase(),
                    b.album.to_lowercase(),
                    b.id,
                )),
            // 专辑序：专辑名分组，组内按曲目号，无号则按标题。
            TrackSort::AlbumAsc | TrackSort::AlbumDesc => (
                a.album.to_lowercase(),
                a.track_no.unwrap_or(0),
                a.title.to_lowercase(),
                a.id,
            )
                .cmp(&(
                    b.album.to_lowercase(),
                    b.track_no.unwrap_or(0),
                    b.title.to_lowercase(),
                    b.id,
                )),
        };
        match sort {
            TrackSort::TitleAsc | TrackSort::AlbumAsc => ord,
            TrackSort::TitleDesc | TrackSort::AlbumDesc => ord.reverse(),
        }
    });
    Ok(rows)
}

/// 跨专辑元数据搜索（专辑：标题/专辑艺人；曲目：标题/艺人/专辑艺人/专辑/流派，ASCII 大小写不敏感）。
pub fn search(db: &LibraryDb, query: &str) -> Result<SearchResults> {
    let needle = query.trim();
    if needle.is_empty() {
        return Ok(SearchResults::default());
    }
    let pattern = format!("%{}%", escape_like(needle));

    let albums = {
        let sql = format!(
            "SELECT {ALBUM_COLUMNS} FROM albums
             WHERE title LIKE ?1 ESCAPE '\\' OR album_artist LIKE ?1 ESCAPE '\\'"
        );
        let mut stmt = db
            .conn()
            .prepare(&sql)
            .map_err(|e| sql_err("prepare album search", e))?;
        let mapped = stmt
            .query_map(params![pattern], album_from_row)
            .map_err(|e| sql_err("query album search", e))?;
        let mut rows = Vec::new();
        for row in mapped {
            rows.push(row.map_err(|e| sql_err("read album search", e))?);
        }
        sort_albums(rows, AlbumSort::TitleAsc)
    };

    let tracks = {
        let sql = format!(
            "SELECT {TRACK_COLUMNS}
             FROM tracks t
             LEFT JOIN library_roots r ON r.path = t.root
             WHERE t.missing_since IS NULL AND COALESCE(r.offline, 0) = 0
               AND (t.title LIKE ?1 ESCAPE '\\'
                    OR t.artist LIKE ?1 ESCAPE '\\'
                    OR t.album_artist LIKE ?1 ESCAPE '\\'
                    OR t.album LIKE ?1 ESCAPE '\\'
                    OR t.genre LIKE ?1 ESCAPE '\\')
             ORDER BY t.title COLLATE NOCASE
             LIMIT 200"
        );
        let mut stmt = db
            .conn()
            .prepare(&sql)
            .map_err(|e| sql_err("prepare track search", e))?;
        let mapped = stmt
            .query_map(params![pattern], track_from_row)
            .map_err(|e| sql_err("query track search", e))?;
        let mut out = Vec::new();
        for row in mapped {
            out.push(row.map_err(|e| sql_err("read track search", e))?);
        }
        out
    };

    Ok(SearchResults { albums, tracks })
}

/// 可见曲目/专辑统计。
pub fn stats(db: &LibraryDb) -> Result<LibraryStats> {
    let albums: i64 = db
        .conn()
        .query_row("SELECT COUNT(*) FROM albums", [], |r| r.get(0))
        .map_err(|e| sql_err("count albums", e))?;
    let (tracks, duration_ms): (i64, i64) = db
        .conn()
        .query_row(
            "SELECT COUNT(*), COALESCE(SUM(t.duration_ms), 0)
             FROM tracks t
             LEFT JOIN library_roots r ON r.path = t.root
             WHERE t.missing_since IS NULL AND COALESCE(r.offline, 0) = 0",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(|e| sql_err("count tracks", e))?;
    Ok(LibraryStats {
        albums: albums as u32,
        tracks: tracks as u32,
        duration_ms,
    })
}

/// 根目录状态列表（按路径排序）。
pub fn list_roots(db: &LibraryDb) -> Result<Vec<RootInfo>> {
    let mut stmt = db
        .conn()
        .prepare("SELECT path, offline, last_scan_at FROM library_roots ORDER BY path")
        .map_err(|e| sql_err("prepare roots", e))?;
    let mapped = stmt
        .query_map([], |row| {
            Ok(RootInfo {
                path: row.get(0)?,
                offline: row.get::<_, i64>(1)? != 0,
                last_scan_at: row.get(2)?,
            })
        })
        .map_err(|e| sql_err("query roots", e))?;
    let mut out = Vec::new();
    for row in mapped {
        out.push(row.map_err(|e| sql_err("read root", e))?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::scan::{scan, ScanOptions};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "reprise-library-query-{}-{}-{name}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_wav(path: &Path) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let sample_rate: u32 = 8_000;
        let data_len: u32 = 800;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVE");
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&sample_rate.to_le_bytes());
        bytes.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        bytes.resize(bytes.len() + data_len as usize, 0);
        std::fs::write(path, bytes).unwrap();
    }

    fn setup(name: &str) -> (PathBuf, LibraryDb, PathBuf) {
        let root = temp_dir(name);
        write_wav(&root.join("Alpha").join("b.wav"));
        write_wav(&root.join("Alpha").join("a.wav"));
        write_wav(&root.join("beta").join("c.wav"));
        let state = temp_dir(&format!("{name}-state"));
        let mut db = LibraryDb::open(&state.join("library.db")).unwrap();
        scan(&mut db, &[root.clone()], &ScanOptions::default()).unwrap();
        (root, db, state)
    }

    #[test]
    fn list_tracks_sorts_filters_and_respects_visibility() {
        let (root, db, _state) = setup("list-tracks");
        // 三首可见曲目（Alpha 两首 + beta 一首），标题为文件名去扩展名。
        let asc = list_tracks(&db, TrackSort::TitleAsc, None).unwrap();
        let titles: Vec<&str> = asc.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(titles, vec!["a", "b", "c"]);
        let desc = list_tracks(&db, TrackSort::TitleDesc, None).unwrap();
        let titles: Vec<&str> = desc.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(titles, vec!["c", "b", "a"]);

        // 专辑序：专辑名分组，同专辑内按曲目号。
        let album_asc = list_tracks(&db, TrackSort::AlbumAsc, None).unwrap();
        let album_titles: Vec<(&str, &str)> = album_asc
            .iter()
            .map(|t| (t.album.as_str(), t.title.as_str()))
            .collect();
        assert!(album_titles.windows(2).all(|w| w[0].0 <= w[1].0));
        let album_desc = list_tracks(&db, TrackSort::AlbumDesc, None).unwrap();
        let albums: Vec<&str> = album_desc.iter().map(|t| t.album.as_str()).collect();
        assert!(albums.windows(2).all(|w| w[0] >= w[1]));

        // 子串过滤：标题/艺人/专辑均命中。
        assert_eq!(list_tracks(&db, TrackSort::TitleAsc, Some("b")).unwrap().len(), 2);

        // 可见性：标记缺失后不再出现。
        db.conn()
            .execute(
                "UPDATE tracks SET missing_since = '2026-01-01' WHERE title = 'a'",
                [],
            )
            .unwrap();
        let visible = list_tracks(&db, TrackSort::TitleAsc, None).unwrap();
        assert_eq!(visible.len(), 2);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn list_albums_sorts_and_gathers_singleton_into_unknown() {
        let (root, db, _state) = setup("sort");
        // beta 只有一首可见曲目 → 汇聚进「未知专辑」（title 为空，排末尾）。
        let asc = list_albums(&db, AlbumSort::TitleAsc, None).unwrap();
        let titles: Vec<&str> = asc.iter().map(|a| a.title.as_str()).collect();
        assert_eq!(titles, vec!["Alpha", ""]);
        assert_eq!(asc[0].track_count, 2);
        assert_eq!(asc[1].key, "unknown");
        assert_eq!(asc[1].track_count, 1);
        let desc = list_albums(&db, AlbumSort::TitleDesc, None).unwrap();
        let titles: Vec<&str> = desc.iter().map(|a| a.title.as_str()).collect();
        assert_eq!(titles, vec!["", "Alpha"]);

        let filtered = list_albums(&db, AlbumSort::TitleAsc, Some("alp")).unwrap();
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].title, "Alpha");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn list_albums_orders_letters_before_chinese_digits_and_symbols() {
        let root = temp_dir("sort-categories");
        for name in ["beta", "Alpha", "中文专辑", "01 - 数字", "#符号", "éclair"] {
            write_wav(&root.join(name).join("a.wav"));
            write_wav(&root.join(name).join("b.wav"));
        }
        let state = temp_dir("sort-categories-state");
        let mut db = LibraryDb::open(&state.join("library.db")).unwrap();
        scan(&mut db, &[root.clone()], &ScanOptions::default()).unwrap();
        let asc = list_albums(&db, AlbumSort::TitleAsc, None).unwrap();
        let titles: Vec<&str> = asc.iter().map(|a| a.title.as_str()).collect();
        assert_eq!(
            titles,
            vec!["Alpha", "beta", "éclair", "中文专辑", "01 - 数字", "#符号"]
        );
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&state);
    }

    #[test]
    fn unknown_album_gathers_untagged_and_singletons_and_splits_when_second_arrives() {
        let root = temp_dir("unknown-gather");
        write_wav(&root.join("orphan.wav"));
        write_wav(&root.join("Solo").join("only.wav"));
        let state = temp_dir("unknown-gather-state");
        let mut db = LibraryDb::open(&state.join("library.db")).unwrap();
        scan(&mut db, &[root.clone()], &ScanOptions::default()).unwrap();

        let albums = list_albums(&db, AlbumSort::TitleAsc, None).unwrap();
        assert_eq!(albums.len(), 1);
        assert_eq!(albums[0].key, "unknown");
        assert_eq!(albums[0].track_count, 2);
        assert_eq!(albums[0].cover_path, None);
        let detail = album_detail(&db, "unknown").unwrap().unwrap();
        let titles: Vec<&str> = detail.tracks.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(titles, vec!["only", "orphan"]);

        // 第二首落进 Solo 目录 → 该组变两首，自动拆回独立卡片。
        write_wav(&root.join("Solo").join("second.wav"));
        scan(&mut db, &[root.clone()], &ScanOptions::default()).unwrap();
        let albums = list_albums(&db, AlbumSort::TitleAsc, None).unwrap();
        let titles: Vec<&str> = albums.iter().map(|a| a.title.as_str()).collect();
        assert_eq!(titles, vec!["Solo", ""]);
        let solo = albums.iter().find(|a| a.title == "Solo").unwrap();
        assert_eq!(solo.track_count, 2);
        assert_eq!(
            list_albums(&db, AlbumSort::TitleAsc, None)
                .unwrap()
                .iter()
                .find(|a| a.key == "unknown")
                .unwrap()
                .track_count,
            1
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn batch_tag_patch_merges_unknown_tracks_into_new_album() {
        use crate::library::edit::{edit_tracks, BatchEditOptions, FieldPatch, TagPatch};

        let root = temp_dir("unknown-merge");
        write_wav(&root.join("orphan.wav"));
        write_wav(&root.join("Solo").join("only.wav"));
        let state = temp_dir("unknown-merge-state");
        let mut db = LibraryDb::open(&state.join("library.db")).unwrap();
        scan(&mut db, &[root.clone()], &ScanOptions::default()).unwrap();

        let unknown = album_detail(&db, "unknown").unwrap().unwrap();
        let paths: Vec<String> = unknown.tracks.iter().map(|t| t.path.clone()).collect();
        let patch = TagPatch {
            album: FieldPatch::Set("Merged".into()),
            album_artist: FieldPatch::Set("Various Artists".into()),
            ..TagPatch::default()
        };
        let report = edit_tracks(&paths, &patch, &BatchEditOptions::default());
        assert_eq!(report.updated, 2);
        assert!(report.failures.is_empty());

        scan(&mut db, &[root.clone()], &ScanOptions::default()).unwrap();
        let albums = list_albums(&db, AlbumSort::TitleAsc, None).unwrap();
        assert_eq!(albums.len(), 1);
        assert_eq!(albums[0].title, "Merged");
        assert_eq!(albums[0].track_count, 2);
        let merged = album_detail(&db, &albums[0].key).unwrap().unwrap();
        assert_eq!(merged.tracks.len(), 2);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn album_detail_orders_tracks_and_hides_missing() {
        let (root, mut db, _state) = setup("detail");
        let key = list_albums(&db, AlbumSort::TitleAsc, None)
            .unwrap()
            .into_iter()
            .find(|a| a.title == "Alpha")
            .unwrap()
            .key;
        let mut detail = album_detail(&db, &key).unwrap().unwrap();
        // 无 tags 时曲名来自文件名（a.wav / b.wav），按标题排序。
        let titles: Vec<&str> = detail.tracks.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(titles, vec!["a", "b"]);

        // 人为设置碟号/曲号验证排序。
        let b_id = detail.tracks[1].id;
        let a_id = detail.tracks[0].id;
        db.conn()
            .execute("UPDATE tracks SET track_no = 2, disc_no = 1 WHERE id = ?1", params![a_id])
            .unwrap();
        db.conn()
            .execute("UPDATE tracks SET track_no = 1, disc_no = 1 WHERE id = ?1", params![b_id])
            .unwrap();
        detail = album_detail(&db, &key).unwrap().unwrap();
        let titles: Vec<&str> = detail.tracks.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(titles, vec!["b", "a"]);

        // 删除一首 → Alpha 只剩 1 首可见，折进未知专辑；被删曲目隐藏。
        std::fs::remove_file(root.join("Alpha").join("a.wav")).unwrap();
        scan(&mut db, &[root.clone()], &ScanOptions::default()).unwrap();
        assert!(album_detail(&db, &key).unwrap().is_none());
        let unknown = album_detail(&db, "unknown").unwrap().unwrap();
        let titles: Vec<&str> = unknown.tracks.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(titles, vec!["b", "c"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn search_matches_albums_tracks_and_escapes_wildcards() {
        let (root, db, _state) = setup("search");
        let results = search(&db, "alp").unwrap();
        assert_eq!(results.albums.len(), 1);
        assert_eq!(results.tracks.len(), 2);
        // beta 是单曲，已折进未知专辑卡片；曲目本身仍可搜到。
        let results = search(&db, "beta").unwrap();
        assert_eq!(results.albums.len(), 0);
        assert_eq!(results.tracks.len(), 1);
        let wildcard = search(&db, "%").unwrap();
        assert!(wildcard.albums.is_empty() && wildcard.tracks.is_empty());
        let blank = search(&db, "  ").unwrap();
        assert!(blank.albums.is_empty() && blank.tracks.is_empty());

        // 专辑艺人与流派也参与曲目元数据检索。
        db.conn()
            .execute(
                "UPDATE tracks SET album_artist = 'Various Artists', genre = 'Jazz'
                 WHERE path LIKE '%a.wav'",
                [],
            )
            .unwrap();
        let by_album_artist = search(&db, "various").unwrap();
        assert_eq!(by_album_artist.tracks.len(), 1);
        assert_eq!(by_album_artist.tracks[0].album_artist, "Various Artists");
        let by_genre = search(&db, "jazz").unwrap();
        assert_eq!(by_genre.tracks.len(), 1);
        assert_eq!(by_genre.tracks[0].genre, "Jazz");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn stats_and_roots_reflect_visibility() {
        let (root, mut db, _state) = setup("stats");
        let s = stats(&db).unwrap();
        assert_eq!(s.albums, 2);
        assert_eq!(s.tracks, 3);
        assert!(s.duration_ms > 0);
        let roots = list_roots(&db).unwrap();
        assert_eq!(roots.len(), 1);
        assert!(!roots[0].offline);
        assert!(roots[0].last_scan_at.is_some());

        // 根离线：统计只算可见。
        let offline_root = root.with_file_name(format!(
            "{}-moved",
            root.file_name().unwrap().to_string_lossy()
        ));
        std::fs::rename(&root, &offline_root).unwrap();
        scan(&mut db, &[root.clone()], &ScanOptions::default()).unwrap();
        let s = stats(&db).unwrap();
        assert_eq!((s.albums, s.tracks), (0, 0));
        let roots = list_roots(&db).unwrap();
        assert!(roots[0].offline);
        let _ = std::fs::remove_dir_all(&offline_root);
    }
}
