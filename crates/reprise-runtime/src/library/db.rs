//! 资料库 SQLite 索引：schema、删库重建、根目录同步。
//!
//! 索引是可删除重建的查询缓存；文件系统与 `[library] roots` 配置才是事实来源。

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use reprise_net::error::{Error, Result};
use rusqlite::{params, Connection};

use super::config::same_path;

pub const DB_FILENAME: &str = "library.db";
pub const SCHEMA_VERSION: i64 = 3;

/// `state_dir` 下的索引文件路径。
pub fn db_path(state_dir: &Path) -> PathBuf {
    state_dir.join(DB_FILENAME)
}

const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS library_roots (
    path TEXT PRIMARY KEY,
    added_at INTEGER NOT NULL,
    last_scan_at INTEGER,
    offline INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS albums (
    album_key TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    album_artist TEXT NOT NULL DEFAULT '',
    year INTEGER,
    cover_path TEXT,
    track_count INTEGER NOT NULL DEFAULT 0,
    duration_ms INTEGER NOT NULL DEFAULT 0,
    sort_title TEXT NOT NULL DEFAULT '',
    sort_artist TEXT NOT NULL DEFAULT '',
    manual_order INTEGER,
    built_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS tracks (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    root TEXT NOT NULL,
    path TEXT NOT NULL UNIQUE,
    file_size INTEGER NOT NULL,
    mtime_ns INTEGER NOT NULL,
    format TEXT NOT NULL DEFAULT '',
    title TEXT NOT NULL DEFAULT '',
    artist TEXT NOT NULL DEFAULT '',
    album_artist TEXT NOT NULL DEFAULT '',
    artists_json TEXT,
    album TEXT NOT NULL DEFAULT '',
    album_key TEXT NOT NULL,
    disc_no INTEGER,
    track_no INTEGER,
    year INTEGER,
    genre TEXT,
    duration_ms INTEGER,
    sample_rate INTEGER,
    bits_per_sample INTEGER,
    bitrate INTEGER,
    has_embedded_cover INTEGER NOT NULL DEFAULT 0,
    cover_path TEXT,
    cover_source TEXT,
    external_cover TEXT,
    lyrics_path TEXT,
    lyrics_mtime_ns INTEGER,
    missing_since INTEGER,
    first_seen INTEGER NOT NULL,
    last_seen INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_tracks_album_key ON tracks(album_key);
CREATE INDEX IF NOT EXISTS idx_tracks_root ON tracks(root);

-- 播放历史（每次完整收听≥30s 记一行）；schema 版本升级的 DROP 名单不含它，跨重建保留。
CREATE TABLE IF NOT EXISTS play_history (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    path TEXT NOT NULL,
    played_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_play_history_time ON play_history(played_at);
CREATE INDEX IF NOT EXISTS idx_play_history_path ON play_history(path);
"#;

fn sql_err(context: &str, error: rusqlite::Error) -> Error {
    Error::new(format!("library db {context}: {error}"))
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub struct LibraryDb {
    conn: Connection,
    path: PathBuf,
}

impl LibraryDb {
    /// 打开（不存在则创建）索引库；版本不匹配时直接重建全部表（索引可重建）。
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| {
                    Error::new(format!("create library state dir {}: {e}", parent.display()))
                })?;
            }
        }
        let conn = Connection::open(path)
            .map_err(|e| sql_err(&format!("open {}", path.display()), e))?;
        let db = Self {
            conn,
            path: path.to_path_buf(),
        };
        db.migrate()?;
        Ok(db)
    }

    /// 删库重建（用于「删 DB 可重建」与测试）。
    pub fn reset(path: &Path) -> Result<Self> {
        if path.exists() {
            std::fs::remove_file(path).map_err(|e| {
                Error::new(format!("remove library db {}: {e}", path.display()))
            })?;
        }
        Self::open(path)
    }

    fn migrate(&self) -> Result<()> {
        let version: i64 = self
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(|e| sql_err("read user_version", e))?;
        if version != SCHEMA_VERSION {
            self.conn
                .execute_batch(
                    "PRAGMA foreign_keys=OFF;
                     DROP TABLE IF EXISTS tracks;
                     DROP TABLE IF EXISTS albums;
                     DROP TABLE IF EXISTS library_roots;",
                )
                .map_err(|e| sql_err("drop old schema", e))?;
        }
        self.conn
            .execute_batch(SCHEMA_SQL)
            .map_err(|e| sql_err("create schema", e))?;
        if version != SCHEMA_VERSION {
            self.conn
                .execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION};"))
                .map_err(|e| sql_err("set user_version", e))?;
        }
        Ok(())
    }

    /// 用配置中的根目录同步 `library_roots`：
    /// - 新增根插入（保留已有根的扫描时间/离线状态）；
    /// - 移除的根连同其曲目一起清理；
    /// - 清理没有曲目的孤儿专辑缓存。
    pub fn sync_roots(&mut self, roots: &[PathBuf]) -> Result<()> {
        let tx = self
            .conn
            .transaction()
            .map_err(|e| sql_err("begin sync roots", e))?;
        let existing: Vec<String> = {
            let mut stmt = tx
                .prepare("SELECT path FROM library_roots")
                .map_err(|e| sql_err("query roots", e))?;
            let rows = stmt
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(|e| sql_err("query roots", e))?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(|e| sql_err("query roots", e))?);
            }
            out
        };
        for path in existing {
            let keep = roots
                .iter()
                .any(|root| same_path(root, Path::new(&path)));
            if !keep {
                tx.execute("DELETE FROM tracks WHERE root = ?1", params![path])
                    .map_err(|e| sql_err("delete removed root tracks", e))?;
                tx.execute(
                    "DELETE FROM library_roots WHERE path = ?1",
                    params![path],
                )
                .map_err(|e| sql_err("delete removed root", e))?;
            }
        }
        let now = now_unix();
        for root in roots {
            let path = root.to_string_lossy().into_owned();
            tx.execute(
                "INSERT OR IGNORE INTO library_roots (path, added_at, offline) VALUES (?1, ?2, 0)",
                params![path, now],
            )
            .map_err(|e| sql_err("insert root", e))?;
        }
        tx.execute(
            "DELETE FROM albums WHERE album_key NOT IN (SELECT DISTINCT album_key FROM tracks)",
            [],
        )
        .map_err(|e| sql_err("prune albums", e))?;
        tx.commit().map_err(|e| sql_err("commit sync roots", e))?;
        Ok(())
    }

    /// 当前索引中的根目录（按路径排序）。
    pub fn roots(&self) -> Result<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT path FROM library_roots ORDER BY path")
            .map_err(|e| sql_err("query roots", e))?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| sql_err("query roots", e))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| sql_err("query roots", e))?);
        }
        Ok(out)
    }

    /// 全量重建可物化的 `albums` 缓存（只统计可见曲目：未缺失且所在根在线）。
    ///
    /// 卡片归属是展示层规则：`unknown` 组以及可见曲目数恰好为 1 的组统一汇聚到
    /// 「未知专辑」卡（`album_key = "unknown"`），其余组各自成卡；`tracks.album_key`
    /// 保持真实身份不变，曲目新增/缺失恢复后重建即可自动拆分。
    pub fn refresh_albums(&mut self) -> Result<()> {
        let tx = self
            .conn
            .transaction()
            .map_err(|e| sql_err("begin refresh albums", e))?;
        tx.execute("DELETE FROM albums", [])
            .map_err(|e| sql_err("clear albums", e))?;
        let rows: Vec<(String, String, String, Option<i64>, i64, i64, Option<String>)> = {
            let mut stmt = tx
                .prepare(
                    "SELECT t.album_key, COALESCE(MAX(t.album), ''), COALESCE(MAX(t.album_artist), ''),
                            MAX(t.year), COUNT(*), COALESCE(SUM(t.duration_ms), 0),
                            COALESCE(MAX(t.external_cover), MAX(t.cover_path))
                     FROM tracks t
                     LEFT JOIN library_roots r ON r.path = t.root
                     WHERE t.missing_since IS NULL AND COALESCE(r.offline, 0) = 0
                     GROUP BY t.album_key",
                )
                .map_err(|e| sql_err("prepare refresh albums", e))?;
            let mapped = stmt
                .query_map([], |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                        row.get(6)?,
                    ))
                })
                .map_err(|e| sql_err("query refresh albums", e))?;
            let mut out = Vec::new();
            for row in mapped {
                out.push(row.map_err(|e| sql_err("read refresh albums", e))?);
            }
            out
        };
        let mut unknown_count: i64 = 0;
        let mut unknown_duration: i64 = 0;
        let now = now_unix();
        for (key, title, artist, year, count, duration_ms, cover_path) in rows {
            if key == "unknown" || count == 1 {
                unknown_count += count;
                unknown_duration += duration_ms;
                continue;
            }
            let sort_title = super::metadata::sort_key(&title);
            let sort_artist = super::metadata::sort_key(&artist);
            tx.execute(
                "INSERT INTO albums (album_key, title, album_artist, year, cover_path, track_count,
                                     duration_ms, sort_title, sort_artist, built_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    key,
                    title,
                    artist,
                    year,
                    cover_path,
                    count,
                    duration_ms,
                    sort_title,
                    sort_artist,
                    now
                ],
            )
            .map_err(|e| sql_err("insert album cache", e))?;
        }
        if unknown_count > 0 {
            tx.execute(
                "INSERT INTO albums (album_key, title, album_artist, year, cover_path, track_count,
                                     duration_ms, sort_title, sort_artist, built_at)
                 VALUES ('unknown', '', '', NULL, NULL, ?1, ?2, '', '', ?3)",
                params![unknown_count, unknown_duration, now],
            )
            .map_err(|e| sql_err("insert unknown album cache", e))?;
        }
        tx.commit()
            .map_err(|e| sql_err("commit refresh albums", e))?;
        Ok(())
    }

    /// 封面缓存目录：`<state>/library_cache/covers`（与 `state/library.db` 同级）。
    pub fn covers_dir(&self) -> PathBuf {
        self.path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("library_cache")
            .join("covers")
    }

    pub(crate) fn conn(&self) -> &Connection {
        &self.conn
    }

    // ---- 播放统计（play_history）----

    /// 记一次播放（GUI 在每轨收听结算时调用）。
    pub fn record_play(&self, path: &str, played_at: i64) -> Result<()> {
        self.conn
            .execute(
                "INSERT INTO play_history(path, played_at) VALUES (?1, ?2)",
                params![path, played_at],
            )
            .map_err(|e| sql_err("insert play_history", e))?;
        Ok(())
    }

    /// 播放总次数。
    pub fn play_count_total(&self) -> Result<i64> {
        self.conn
            .query_row("SELECT COUNT(*) FROM play_history", [], |row| row.get(0))
            .map_err(|e| sql_err("count play_history", e))
    }

    /// 曲库内有效曲目数。
    pub fn track_count(&self) -> Result<i64> {
        self.conn
            .query_row(
                "SELECT COUNT(*) FROM tracks WHERE missing_since IS NULL",
                [],
                |row| row.get(0),
            )
            .map_err(|e| sql_err("count tracks", e))
    }

    /// 自 `since`（unix 秒）以来的播放次数。
    pub fn play_count_since(&self, since: i64) -> Result<i64> {
        self.conn
            .query_row(
                "SELECT COUNT(*) FROM play_history WHERE played_at >= ?1",
                params![since],
                |row| row.get(0),
            )
            .map_err(|e| sql_err("count play_history since", e))
    }

    /// 逐日播放次数（近 `days` 天，含今天；缺数日补 0）。
    pub fn play_trend_days(&self, days: usize) -> Result<Vec<(String, i64)>> {
        let start = day_start_unix(days as i64 - 1);
        let mut stmt = self
            .conn
            .prepare(
                "SELECT played_at / 86400 AS day, COUNT(*) FROM play_history
                 WHERE played_at >= ?1 GROUP BY day",
            )
            .map_err(|e| sql_err("prepare play trend", e))?;
        let mut counts: std::collections::HashMap<i64, i64> = std::collections::HashMap::new();
        let rows = stmt
            .query_map(params![start], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
            })
            .map_err(|e| sql_err("query play trend", e))?;
        for row in rows {
            let (day, count) = row.map_err(|e| sql_err("read play trend", e))?;
            counts.insert(day, count);
        }
        let today = day_start_unix(0);
        Ok((0..days)
            .map(|offset| {
                let day = today / 86400 - (days as i64 - 1 - offset as i64);
                (day_date_label(day * 86400), counts.get(&day).copied().unwrap_or(0))
            })
            .collect())
    }

    /// 最常播放曲目（按播放次数降序，最多 `limit` 条；未入曲库的路径按文件名显示）。
    pub fn top_played_tracks(&self, limit: usize) -> Result<Vec<(String, String, i64)>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT COALESCE(NULLIF(t.title, ''), REPLACE(p.path, RTRIM(p.path, REPLACE(p.path, '/', '')), '')),
                        COALESCE(NULLIF(t.artist, ''), ''), COUNT(*)
                 FROM play_history p
                 LEFT JOIN tracks t ON t.path = p.path
                 GROUP BY p.path ORDER BY COUNT(*) DESC, MAX(p.played_at) DESC LIMIT ?1",
            )
            .map_err(|e| sql_err("prepare top played", e))?;
        let rows = stmt
            .query_map(params![limit as i64], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .map_err(|e| sql_err("query top played", e))?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|e| sql_err("read top played", e))
    }
}

/// `days` 天前的当地零点（unix 秒，按本地时区日历日）。
fn day_start_unix(days_ago: i64) -> i64 {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let offset = local_utc_offset_secs();
    let local_day = (now + offset) / 86400 - days_ago;
    local_day * 86400 - offset
}

/// unix 秒 → `MM-DD` 标签（本地时区）。
fn day_date_label(unix: i64) -> String {
    let offset = local_utc_offset_secs();
    let local = time::OffsetDateTime::from_unix_timestamp(unix + offset)
        .unwrap_or_else(|_| time::OffsetDateTime::from_unix_timestamp(0).unwrap())
        .to_offset(time::UtcOffset::UTC);
    format!("{:02}-{:02}", u32::from(local.month() as u8), local.day())
}

fn local_utc_offset_secs() -> i64 {
    i64::from(
        time::UtcOffset::current_local_offset()
            .unwrap_or(time::UtcOffset::UTC)
            .whole_seconds(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_db(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "reprise-library-db-{}-{}-{name}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        db_path(&dir)
    }

    #[test]
    fn open_creates_schema_and_version() {
        let path = temp_db("schema");
        let db = LibraryDb::open(&path).unwrap();
        let version: i64 = db
            .conn()
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        for table in ["library_roots", "albums", "tracks"] {
            let count: i64 = db
                .conn()
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
                    params![table],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(count, 1, "missing table {table}");
        }
        assert!(db.roots().unwrap().is_empty());
    }

    #[test]
    fn reset_recreates_and_clears_data() {
        let path = temp_db("reset");
        {
            let mut db = LibraryDb::open(&path).unwrap();
            db.sync_roots(&[PathBuf::from("C:/Music")]).unwrap();
            assert_eq!(db.roots().unwrap().len(), 1);
        }
        let db = LibraryDb::reset(&path).unwrap();
        assert!(db.roots().unwrap().is_empty());
    }

    #[test]
    fn sync_roots_adds_new_removes_stale_and_prunes_albums() {
        let path = temp_db("sync");
        let mut db = LibraryDb::open(&path).unwrap();
        let a = PathBuf::from("C:/Music/A");
        let b = PathBuf::from("C:/Music/B");
        db.sync_roots(&[a.clone(), b.clone()]).unwrap();
        assert_eq!(db.roots().unwrap().len(), 2);

        // 为 B 根插入一首曲目与专辑缓存。
        db.conn()
            .execute(
                "INSERT INTO albums (album_key, title, built_at) VALUES ('k1', 'Album', 1)",
                [],
            )
            .unwrap();
        db.conn()
            .execute(
                "INSERT INTO tracks (root, path, file_size, mtime_ns, album_key, first_seen, last_seen)
                 VALUES (?1, 'C:/Music/B/1.flac', 10, 20, 'k1', 1, 1)",
                params![b.to_string_lossy().into_owned()],
            )
            .unwrap();

        // 移除 B：其曲目与孤儿专辑一并清理。
        db.sync_roots(&[a.clone()]).unwrap();
        assert_eq!(db.roots().unwrap(), vec![a.to_string_lossy().into_owned()]);
        let tracks: i64 = db
            .conn()
            .query_row("SELECT COUNT(*) FROM tracks", [], |row| row.get(0))
            .unwrap();
        let albums: i64 = db
            .conn()
            .query_row("SELECT COUNT(*) FROM albums", [], |row| row.get(0))
            .unwrap();
        assert_eq!((tracks, albums), (0, 0));

        // 再次同步保留已有根不重复插入。
        db.sync_roots(&[a]).unwrap();
        assert_eq!(db.roots().unwrap().len(), 1);
    }
}
