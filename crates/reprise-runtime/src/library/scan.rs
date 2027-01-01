//! 资料库扫描器（L1）：递归遍历、白名单过滤、增量跳过、缺失标记、根离线、进度/取消。
//!
//! 扫描只读音乐文件；文件系统是事实来源，SQLite 仅作缓存。
//! - 增量判定：`path + file_size + mtime_ns` 未变且未标缺失 → 跳过（不读标签）；
//! - 缺失：本次遍历未出现的库内路径标记 `missing_since` 并隐藏（不真删）；
//! - 根离线：根目录不存在/不可读 → `library_roots.offline=1`，其曲目不算缺失、保留记录；
//! - 取消：中止当前遍历，但不做缺失标记（避免把未遍历到的文件误标缺失）。

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use reprise_net::error::{Error, Result};
use rusqlite::{params, Connection};

use super::cover::{extract_embedded_cover, find_external_cover, find_lyrics, lyrics_mtime_ns};
use super::db::LibraryDb;
use super::metadata::{
    is_supported_audio, path_string, read_meta, resolve_album, track_artist_or_album_artist,
    track_title_or_stem,
};

/// 扫描进度（回调给 GUI；`processed`/`skipped` 为累计值）。
#[derive(Debug, Clone, Default)]
pub struct ScanProgress {
    pub root: String,
    pub current_path: Option<String>,
    pub discovered: usize,
    pub processed: usize,
    pub skipped: usize,
    pub errors: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanError {
    pub path: String,
    pub message: String,
}

#[derive(Debug, Clone, Default)]
pub struct ScanReport {
    pub tracks_seen: usize,
    pub processed: usize,
    pub skipped: usize,
    pub missing_marked: usize,
    pub errors: Vec<ScanError>,
    pub offline_roots: Vec<String>,
    pub cancelled: bool,
}

/// 扫描配置项的当前状态（供日志/测试），未使用的路径忽略。
pub struct ScanOptions<'a> {
    pub cancel: Option<&'a AtomicBool>,
    pub progress: Option<&'a dyn Fn(&ScanProgress)>,
}

impl Default for ScanOptions<'_> {
    fn default() -> Self {
        Self {
            cancel: None,
            progress: None,
        }
    }
}

fn sql_err(context: &str, error: rusqlite::Error) -> Error {
    Error::new(format!("library scan {context}: {error}"))
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn mtime_ns(metadata: &fs::Metadata) -> i64 {
    metadata
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos().min(i64::MAX as u128) as i64)
        .unwrap_or(0)
}

fn ignored_dir_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    name.starts_with('.')
        || matches!(
            lower.as_str(),
            "$recycle.bin" | "system volume information" | "lost+found"
        )
}

fn is_cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|flag| flag.load(Ordering::Relaxed))
}

/// 扫描所有根目录：同步 `library_roots`、逐根增量扫描、标记缺失、重建专辑缓存。
pub fn scan(
    db: &mut LibraryDb,
    roots: &[PathBuf],
    options: &ScanOptions<'_>,
) -> Result<ScanReport> {
    let scan_log = reprise_net::log::get_logger("library");
    let started = std::time::Instant::now();
    scan_log.info(&format!(
        "资料库扫描开始: {} 个根目录",
        roots.len()
    ));
    db.sync_roots(roots)?;
    let now = now_unix();
    let covers_dir = db.covers_dir();
    let mut dir_covers: std::collections::HashMap<PathBuf, Option<PathBuf>> =
        std::collections::HashMap::new();
    let mut report = ScanReport::default();
    let mut progress = ScanProgress::default();
    let emit = |progress: &ScanProgress| {
        if let Some(callback) = options.progress {
            callback(progress);
        }
    };

    for root in roots {
        if is_cancelled(options.cancel) {
            report.cancelled = true;
            break;
        }
        let root_str = path_string(root);
        progress.root = root_str.clone();
        progress.current_path = None;

        if !root.is_dir() {
            // 根离线：保留曲目记录、不标缺失；专辑缓存排除该根。
            set_root_status(db.conn(), &root_str, true, now)?;
            report.offline_roots.push(root_str.clone());
            emit(&progress);
            continue;
        }
        set_root_status(db.conn(), &root_str, false, now)?;

        let existing = load_stubs(db.conn(), &root_str)?;
        let mut seen: HashSet<String> = HashSet::new();
        let mut cancelled_here = false;
        let mut files: Vec<PathBuf> = Vec::new();
        let walk_result = collect_files(root, root, options.cancel, &mut files, &mut report, &mut progress, &emit);
        if let Err(error) = walk_result {
            scan_log.warning(&format!("目录遍历失败: {root_str}: {error}"));
            report.errors.push(ScanError {
                path: root_str.clone(),
                message: error.to_string(),
            });
            progress.errors = report.errors.len();
        }
        if is_cancelled(options.cancel) {
            cancelled_here = true;
        }
        if cancelled_here {
            report.cancelled = true;
            break;
        }

        // 移动/重命名候选：本次未在旧路径出现的既有条目，按 (size, mtime) 建索引，1:1 复用。
        let discovered_lower: HashSet<String> = files
            .iter()
            .map(|path| path_string(path).to_ascii_lowercase())
            .collect();
        let mut moved_candidates: std::collections::HashMap<(i64, i64), Vec<usize>> =
            std::collections::HashMap::new();
        for (index, stub) in existing.iter().enumerate() {
            if !discovered_lower.contains(&stub.path.to_ascii_lowercase()) {
                moved_candidates
                    .entry((stub.file_size, stub.mtime_ns))
                    .or_default()
                    .push(index);
            }
        }
        let mut reused_ids: HashSet<i64> = HashSet::new();

        let tx = db
            .conn()
            .unchecked_transaction()
            .map_err(|e| sql_err("begin root tx", e))?;
        for path in files {
            if is_cancelled(options.cancel) {
                report.cancelled = true;
                cancelled_here = true;
                break;
            }
            let path_str = path_string(&path);
            let Ok(metadata) = fs::metadata(&path) else {
                // 遍历后被删除：留给缺失标记阶段处理。
                continue;
            };
            let size = metadata.len() as i64;
            let mtime = mtime_ns(&metadata);
            seen.insert(path_str.to_ascii_lowercase());
            report.tracks_seen += 1;
            progress.discovered = report.tracks_seen;
            progress.current_path = Some(path_str.clone());

            let stub = existing
                .iter()
                .find(|stub| stub.path.eq_ignore_ascii_case(&path_str));
            let unchanged = stub.is_some_and(|stub| {
                stub.file_size == size && stub.mtime_ns == mtime && stub.missing_since.is_none()
            });
            if let Some(stub) = stub.filter(|_| unchanged) {
                // 音频未变：仍检查侧车（外置封面/歌词）是否新增或变更。
                let (sidecars, sidecar_error) = resolve_sidecars(
                    &path,
                    &stub.title,
                    &stub.artist,
                    stub.has_embedded_cover,
                    stub.cover_path.as_deref(),
                    stub.cover_source.as_deref(),
                    &covers_dir,
                    &mut dir_covers,
                );
                if let Some(message) = sidecar_error {
                    scan_log.warning(&format!("封面/歌词提取失败: {path_str}: {message}"));
                    report.errors.push(ScanError {
                        path: path_str.clone(),
                        message,
                    });
                    progress.errors = report.errors.len();
                }
                let sidecars_changed = stub.cover_path != sidecars.cover_path
                    || stub.cover_source != sidecars.cover_source
                    || stub.external_cover != sidecars.external_cover
                    || stub.lyrics_path != sidecars.lyrics_path
                    || stub.lyrics_mtime_ns != sidecars.lyrics_mtime_ns;
                if sidecars_changed {
                    tx.execute(
                        "UPDATE tracks SET cover_path = ?1, cover_source = ?2, external_cover = ?3,
                                           lyrics_path = ?4, lyrics_mtime_ns = ?5, last_seen = ?6
                         WHERE id = ?7",
                        params![
                            sidecars.cover_path,
                            sidecars.cover_source,
                            sidecars.external_cover,
                            sidecars.lyrics_path,
                            sidecars.lyrics_mtime_ns,
                            now,
                            stub.id
                        ],
                    )
                    .map_err(|e| sql_err("update sidecars", e))?;
                    report.processed += 1;
                    progress.processed = report.processed;
                } else {
                    report.skipped += 1;
                    progress.skipped = report.skipped;
                }
                emit(&progress);
                continue;
            }

            match read_meta(&path) {
                Ok(meta) => {
                    let album = resolve_album(&meta, &path, root);
                    let title = track_title_or_stem(&meta, &path);
                    let artist = track_artist_or_album_artist(&meta, &album);
                    let moved_stub = if stub.is_none() {
                        take_moved_stub(&mut moved_candidates, (size, mtime), &existing)
                    } else {
                        None
                    };
                    let first_seen = moved_stub
                        .or(stub)
                        .map(|stub| stub.first_seen)
                        .unwrap_or(now);
                    let (stored_cover_path, stored_cover_source) = match moved_stub {
                        Some(stub) => (stub.cover_path.as_deref(), stub.cover_source.as_deref()),
                        None => (None, None),
                    };
                    let (sidecars, sidecar_error) = resolve_sidecars(
                        &path,
                        &title,
                        &artist,
                        meta.has_embedded_cover,
                        stored_cover_path,
                        stored_cover_source,
                        &covers_dir,
                        &mut dir_covers,
                    );
                    if let Some(message) = sidecar_error {
                        report.errors.push(ScanError {
                            path: path_str.clone(),
                            message,
                        });
                        progress.errors = report.errors.len();
                    }
                    if let Some(stub) = moved_stub {
                        migrate_track(
                            &tx,
                            stub.id,
                            &path_str,
                            &root_str,
                            size,
                            mtime,
                            &meta,
                            &title,
                            &artist,
                            &album,
                            &sidecars,
                            now,
                        )?;
                        reused_ids.insert(stub.id);
                    } else {
                        upsert_track(
                            &tx,
                            &path_str,
                            &root_str,
                            size,
                            mtime,
                            &meta,
                            &title,
                            &artist,
                            &album,
                            &sidecars,
                            first_seen,
                            now,
                        )?;
                    }
                    report.processed += 1;
                    progress.processed = report.processed;
                }
                Err(error) => {
                    report.errors.push(ScanError {
                        path: path_str,
                        message: error.to_string(),
                    });
                    progress.errors = report.errors.len();
                }
            }
            emit(&progress);
        }

        if cancelled_here {
            let _ = tx.rollback();
            break;
        }

        // 缺失标记：库内有、本次未见到的曲目（已迁移复用 id 的旧路径不算缺失）。
        for stub in &existing {
            if stub.missing_since.is_some() || reused_ids.contains(&stub.id) {
                continue;
            }
            if !seen.contains(&stub.path.to_ascii_lowercase()) {
                tx.execute(
                    "UPDATE tracks SET missing_since = ?1 WHERE id = ?2 AND missing_since IS NULL",
                    params![now, stub.id],
                )
                .map_err(|e| sql_err("mark missing", e))?;
                report.missing_marked += 1;
            }
        }
        tx.commit().map_err(|e| sql_err("commit root tx", e))?;
    }

    db.refresh_albums()?;
    emit(&progress);
    scan_log.info(&format!(
        "资料库扫描完成: {}s，新增/更新 {}、跳过 {}、标记缺失 {}、错误 {}",
        started.elapsed().as_secs_f32() as u64,
        report.processed,
        report.skipped,
        report.missing_marked,
        report.errors.len(),
    ));
    Ok(report)
}

#[derive(Default)]
struct Sidecars {
    cover_path: Option<String>,
    cover_source: Option<String>,
    external_cover: Option<String>,
    lyrics_path: Option<String>,
    lyrics_mtime_ns: Option<i64>,
}

/// 确定当前曲目的有效封面与歌词（外置 > 内嵌提取；歌词同名优先）。
#[allow(clippy::too_many_arguments)]
fn resolve_sidecars(
    audio_path: &Path,
    title: &str,
    artist: &str,
    has_embedded_cover: bool,
    stored_cover_path: Option<&str>,
    stored_cover_source: Option<&str>,
    covers_dir: &Path,
    dir_covers: &mut std::collections::HashMap<PathBuf, Option<PathBuf>>,
) -> (Sidecars, Option<String>) {
    let mut sidecars = Sidecars::default();
    let mut error = None;
    let dir = audio_path.parent().unwrap_or_else(|| Path::new(""));
    let external = dir_covers
        .entry(dir.to_path_buf())
        .or_insert_with(|| find_external_cover(dir));
    if let Some(path) = external {
        sidecars.external_cover = Some(path_string(path));
    }
    if has_embedded_cover {
        // 曲目封面：内嵌优先（提取到内容 hash 缓存）；已在缓存则不重复读图。
        let cached = stored_cover_source == Some("embedded")
            && stored_cover_path.is_some_and(|p| Path::new(p).is_file());
        if cached {
            sidecars.cover_path = stored_cover_path.map(str::to_owned);
            sidecars.cover_source = Some("embedded".to_owned());
        } else {
            match extract_embedded_cover(audio_path, covers_dir) {
                Ok(Some(path)) => {
                    sidecars.cover_path = Some(path_string(&path));
                    sidecars.cover_source = Some("embedded".to_owned());
                }
                Ok(None) => {}
                Err(e) => error = Some(e.to_string()),
            }
        }
    } else if let Some(path) = external {
        sidecars.cover_path = Some(path_string(path));
        sidecars.cover_source = Some("external".to_owned());
    }
    if let Some(path) = find_lyrics(audio_path, title, artist) {
        sidecars.lyrics_mtime_ns = lyrics_mtime_ns(&path);
        sidecars.lyrics_path = Some(path_string(&path));
    }
    (sidecars, error)
}

struct TrackStub {
    id: i64,
    path: String,
    file_size: i64,
    mtime_ns: i64,
    missing_since: Option<i64>,
    first_seen: i64,
    title: String,
    artist: String,
    has_embedded_cover: bool,
    cover_path: Option<String>,
    cover_source: Option<String>,
    external_cover: Option<String>,
    lyrics_path: Option<String>,
    lyrics_mtime_ns: Option<i64>,
}

fn load_stubs(conn: &Connection, root: &str) -> Result<Vec<TrackStub>> {
    let mut stmt = conn
        .prepare(
            "SELECT id, path, file_size, mtime_ns, missing_since, first_seen, title, artist,
                    has_embedded_cover, cover_path, cover_source, external_cover, lyrics_path,
                    lyrics_mtime_ns
             FROM tracks WHERE root = ?1",
        )
        .map_err(|e| sql_err("prepare stubs", e))?;
    let rows = stmt
        .query_map(params![root], |row| {
            Ok(TrackStub {
                id: row.get(0)?,
                path: row.get(1)?,
                file_size: row.get(2)?,
                mtime_ns: row.get(3)?,
                missing_since: row.get(4)?,
                first_seen: row.get(5)?,
                title: row.get(6)?,
                artist: row.get(7)?,
                has_embedded_cover: row.get::<_, i64>(8)? != 0,
                cover_path: row.get(9)?,
                cover_source: row.get(10)?,
                external_cover: row.get(11)?,
                lyrics_path: row.get(12)?,
                lyrics_mtime_ns: row.get(13)?,
            })
        })
        .map_err(|e| sql_err("query stubs", e))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| sql_err("read stub", e))?);
    }
    Ok(out)
}

fn set_root_status(conn: &Connection, root: &str, offline: bool, now: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO library_roots (path, added_at, last_scan_at, offline)
         VALUES (?1, ?2, ?2, ?3)
         ON CONFLICT(path) DO UPDATE SET last_scan_at = excluded.last_scan_at, offline = excluded.offline",
        params![root, now, offline as i64],
    )
    .map_err(|e| sql_err("update root status", e))?;
    Ok(())
}

fn collect_files(
    root: &Path,
    dir: &Path,
    cancel: Option<&AtomicBool>,
    files: &mut Vec<PathBuf>,
    report: &mut ScanReport,
    progress: &mut ScanProgress,
    emit: &dyn Fn(&ScanProgress),
) -> Result<()> {
    let _ = root;
    if is_cancelled(cancel) {
        return Ok(());
    }
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => {
            report.errors.push(ScanError {
                path: path_string(dir),
                message: format!("read dir: {error}"),
            });
            progress.errors = report.errors.len();
            emit(progress);
            return Ok(());
        }
    };
    let mut items: Vec<(String, PathBuf, fs::FileType)> = Vec::new();
    for entry in entries {
        let Ok(entry) = entry else {
            continue;
        };
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        items.push((name, entry.path(), file_type));
    }
    items.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
    // 先收集文件再递归目录，保证目录内文件顺序稳定。
    for (name, path, file_type) in &items {
        if is_cancelled(cancel) {
            return Ok(());
        }
        if file_type.is_dir() {
            if ignored_dir_name(name) {
                continue;
            }
            collect_files(root, path, cancel, files, report, progress, emit)?;
        } else if file_type.is_file() && is_supported_audio(path) {
            files.push(path.clone());
        }
    }
    Ok(())
}

fn take_moved_stub<'a>(
    index: &mut std::collections::HashMap<(i64, i64), Vec<usize>>,
    key: (i64, i64),
    existing: &'a [TrackStub],
) -> Option<&'a TrackStub> {
    let list = index.get_mut(&key)?;
    if list.is_empty() {
        return None;
    }
    let idx = list.remove(0);
    Some(&existing[idx])
}

#[allow(clippy::too_many_arguments)]
fn migrate_track(
    tx: &Connection,
    id: i64,
    path: &str,
    root: &str,
    size: i64,
    mtime: i64,
    meta: &super::metadata::TrackMeta,
    title: &str,
    artist: &str,
    album: &super::metadata::AlbumIdentity,
    sidecars: &Sidecars,
    last_seen: i64,
) -> Result<()> {
    tx.execute(
        "UPDATE tracks SET
             root = ?2, path = ?3, file_size = ?4, mtime_ns = ?5, format = ?6,
             title = ?7, artist = ?8, album_artist = ?9, album = ?10, album_key = ?11,
             disc_no = ?12, track_no = ?13, year = ?14, genre = ?15, duration_ms = ?16,
             sample_rate = ?17, bits_per_sample = ?18, bitrate = ?19, has_embedded_cover = ?20,
             cover_path = ?21, cover_source = ?22, external_cover = ?23, lyrics_path = ?24,
             lyrics_mtime_ns = ?25, last_seen = ?26, missing_since = NULL
         WHERE id = ?1",
        params![
            id,
            root,
            path,
            size,
            mtime,
            meta.format,
            title,
            artist,
            album.album_artist,
            album.title,
            album.key,
            meta.disc_no,
            meta.track_no,
            meta.year,
            meta.genre,
            meta.duration_ms,
            meta.sample_rate,
            meta.bits_per_sample,
            meta.bitrate,
            meta.has_embedded_cover as i64,
            sidecars.cover_path,
            sidecars.cover_source,
            sidecars.external_cover,
            sidecars.lyrics_path,
            sidecars.lyrics_mtime_ns,
            last_seen
        ],
    )
    .map_err(|e| sql_err("migrate track", e))?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn upsert_track(
    tx: &Connection,
    path: &str,
    root: &str,
    size: i64,
    mtime: i64,
    meta: &super::metadata::TrackMeta,
    title: &str,
    artist: &str,
    album: &super::metadata::AlbumIdentity,
    sidecars: &Sidecars,
    first_seen: i64,
    last_seen: i64,
) -> Result<()> {
    tx.execute(
        "INSERT INTO tracks (root, path, file_size, mtime_ns, format, title, artist, album_artist,
                             album, album_key, disc_no, track_no, year, genre, duration_ms,
                             sample_rate, bits_per_sample, bitrate, has_embedded_cover,
                             cover_path, cover_source, external_cover, lyrics_path, lyrics_mtime_ns,
                             first_seen, last_seen)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26)
         ON CONFLICT(path) DO UPDATE SET
             root = excluded.root,
             file_size = excluded.file_size,
             mtime_ns = excluded.mtime_ns,
             format = excluded.format,
             title = excluded.title,
             artist = excluded.artist,
             album_artist = excluded.album_artist,
             album = excluded.album,
             album_key = excluded.album_key,
             disc_no = excluded.disc_no,
             track_no = excluded.track_no,
             year = excluded.year,
             genre = excluded.genre,
             duration_ms = excluded.duration_ms,
             sample_rate = excluded.sample_rate,
             bits_per_sample = excluded.bits_per_sample,
             bitrate = excluded.bitrate,
             has_embedded_cover = excluded.has_embedded_cover,
             cover_path = excluded.cover_path,
             cover_source = excluded.cover_source,
             external_cover = excluded.external_cover,
             lyrics_path = excluded.lyrics_path,
             lyrics_mtime_ns = excluded.lyrics_mtime_ns,
             last_seen = excluded.last_seen,
             missing_since = NULL",
        params![
            root,
            path,
            size,
            mtime,
            meta.format,
            title,
            artist,
            album.album_artist,
            album.title,
            album.key,
            meta.disc_no,
            meta.track_no,
            meta.year,
            meta.genre,
            meta.duration_ms,
            meta.sample_rate,
            meta.bits_per_sample,
            meta.bitrate,
            meta.has_embedded_cover as i64,
            sidecars.cover_path,
            sidecars.cover_source,
            sidecars.external_cover,
            sidecars.lyrics_path,
            sidecars.lyrics_mtime_ns,
            first_seen,
            last_seen
        ],
    )
    .map_err(|e| sql_err("upsert track", e))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;

    static SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "reprise-library-scan-{}-{}-{name}",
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

    fn count_tracks(db: &LibraryDb) -> i64 {
        db.conn()
            .query_row("SELECT COUNT(*) FROM tracks", [], |r| r.get(0))
            .unwrap()
    }

    fn count_albums(db: &LibraryDb) -> i64 {
        db.conn()
            .query_row("SELECT COUNT(*) FROM albums", [], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn scans_recursively_and_skips_unchanged_on_rescan() {
        let root = temp_dir("incremental");
        write_wav(&root.join("flat.wav"));
        write_wav(&root.join("Artist").join("Album").join("01.wav"));
        write_wav(&root.join("Artist").join("Album").join("02.wav"));
        std::fs::write(root.join("cover.jpg"), b"jpg").unwrap();
        std::fs::write(root.join("notes.txt"), b"txt").unwrap();
        std::fs::create_dir_all(root.join(".hidden")).unwrap();
        write_wav(&root.join(".hidden").join("skip.wav"));

        let db_path = root.join("state").join("library.db");
        let mut db = LibraryDb::open(&db_path).unwrap();

        let calls = std::cell::RefCell::new(Vec::new());
        let progress = |p: &ScanProgress| calls.borrow_mut().push((p.processed, p.skipped));
        let report = scan(
            &mut db,
            &[root.clone()],
            &ScanOptions {
                cancel: None,
                progress: Some(&progress),
            },
        )
        .unwrap();
        assert_eq!(report.processed, 3);
        assert_eq!(report.tracks_seen, 3);
        assert_eq!(report.skipped, 0);
        assert!(report.errors.is_empty());
        assert_eq!(count_tracks(&db), 3);
        // 根目录单一未知专辑 + 嵌套目录专辑。
        assert_eq!(count_albums(&db), 2);
        let mut titles: Vec<String> = {
            let mut stmt = db
                .conn()
                .prepare("SELECT title FROM albums ORDER BY title")
                .unwrap();
            stmt.query_map([], |r| r.get(0))
                .unwrap()
                .map(|r| r.unwrap())
                .collect()
        };
        titles.retain(|t| !t.is_empty());
        assert!(titles.contains(&"Album".to_owned()));

        // 第二次：全部未变 → 全部跳过，不重读标签。
        let report = scan(&mut db, &[root.clone()], &ScanOptions::default()).unwrap();
        assert_eq!(report.processed, 0);
        assert_eq!(report.skipped, 3);
        assert_eq!(report.tracks_seen, 3);

        // 修改一首（mtime/size 变）→ 只重读这一首。
        write_wav(&root.join("Artist").join("Album").join("01.wav"));
        let file = root.join("Artist").join("Album").join("01.wav");
        let bytes = std::fs::read(&file).unwrap();
        let mut bigger = bytes.clone();
        bigger.extend_from_slice(&[0u8; 4]);
        std::fs::write(&file, bigger).unwrap(); // size 变化即使 mtime 精度低也能触发
        let report = scan(&mut db, &[root.clone()], &ScanOptions::default()).unwrap();
        assert_eq!(report.processed, 1);
        assert_eq!(report.skipped, 2);
        assert_eq!(count_tracks(&db), 3);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn marks_missing_and_clears_when_file_returns() {
        let root = temp_dir("missing");
        let file = root.join("Album").join("01.wav");
        write_wav(&file);
        let db_path = root.join("state").join("library.db");
        let mut db = LibraryDb::open(&db_path).unwrap();
        scan(&mut db, &[root.clone()], &ScanOptions::default()).unwrap();
        assert_eq!(count_albums(&db), 1);

        std::fs::remove_file(&file).unwrap();
        let report = scan(&mut db, &[root.clone()], &ScanOptions::default()).unwrap();
        assert_eq!(report.missing_marked, 1);
        // 曲目记录保留但标缺失；无可见曲目的专辑缓存被移除。
        assert_eq!(count_tracks(&db), 1);
        let missing: Option<i64> = db
            .conn()
            .query_row("SELECT missing_since FROM tracks", [], |r| r.get(0))
            .unwrap();
        assert!(missing.is_some());
        assert_eq!(count_albums(&db), 0);

        // 文件回来 → 清除缺失、专辑恢复。
        write_wav(&file);
        let report = scan(&mut db, &[root.clone()], &ScanOptions::default()).unwrap();
        assert_eq!(report.processed, 1);
        assert_eq!(count_tracks(&db), 1);
        assert_eq!(count_albums(&db), 1);
        let missing: Option<i64> = db
            .conn()
            .query_row("SELECT missing_since FROM tracks", [], |r| r.get(0))
            .unwrap();
        assert!(missing.is_none());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn offline_root_keeps_tracks_and_hides_albums() {
        let root = temp_dir("offline");
        write_wav(&root.join("Album").join("01.wav"));
        let db_path = temp_dir("offline-state").join("library.db");
        let mut db = LibraryDb::open(&db_path).unwrap();
        scan(&mut db, &[root.clone()], &ScanOptions::default()).unwrap();
        assert_eq!(count_albums(&db), 1);

        let offline_root = root.with_file_name(format!(
            "{}-moved",
            root.file_name().unwrap().to_string_lossy()
        ));
        std::fs::rename(&root, &offline_root).unwrap();
        let report = scan(&mut db, &[root.clone()], &ScanOptions::default()).unwrap();
        assert_eq!(report.offline_roots, vec![path_string(&root)]);
        assert_eq!(count_tracks(&db), 1);
        let missing: Option<i64> = db
            .conn()
            .query_row("SELECT missing_since FROM tracks", [], |r| r.get(0))
            .unwrap();
        assert!(missing.is_none(), "offline root must not mark tracks missing");
        assert_eq!(count_albums(&db), 0);
        let offline: i64 = db
            .conn()
            .query_row(
                "SELECT offline FROM library_roots WHERE path = ?1",
                params![path_string(&root)],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(offline, 1);

        // 根恢复 → 离线标记清除、专辑缓存恢复。
        std::fs::rename(&offline_root, &root).unwrap();
        let report = scan(&mut db, &[root.clone()], &ScanOptions::default()).unwrap();
        assert!(report.offline_roots.is_empty());
        assert_eq!(count_albums(&db), 1);
    }

    #[test]
    fn cancel_stops_without_marking_missing() {
        let root = temp_dir("cancel");
        write_wav(&root.join("01.wav"));
        let db_path = temp_dir("cancel-state").join("library.db");
        let mut db = LibraryDb::open(&db_path).unwrap();
        scan(&mut db, &[root.clone()], &ScanOptions::default()).unwrap();

        write_wav(&root.join("02.wav"));
        let cancel = AtomicBool::new(true);
        let report = scan(
            &mut db,
            &[root.clone()],
            &ScanOptions {
                cancel: Some(&cancel),
                progress: None,
            },
        )
        .unwrap();
        assert!(report.cancelled);
        assert_eq!(report.missing_marked, 0, "cancelled scan must not mark missing");
        let missing: i64 = db
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM tracks WHERE missing_since IS NOT NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(missing, 0);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn bad_audio_file_is_isolated_as_error() {
        let root = temp_dir("bad");
        write_wav(&root.join("good.wav"));
        std::fs::write(root.join("bad.wav"), b"not audio").unwrap();
        let db_path = temp_dir("bad-state").join("library.db");
        let mut db = LibraryDb::open(&db_path).unwrap();
        let report = scan(&mut db, &[root.clone()], &ScanOptions::default()).unwrap();
        assert_eq!(report.processed, 1);
        assert_eq!(report.errors.len(), 1);
        assert!(report.errors[0].path.ends_with("bad.wav"));
        assert_eq!(count_tracks(&db), 1);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn sidecars_cover_and_lyrics_and_incremental_sidecar_refresh() {
        let root = temp_dir("sidecars");
        let wav = root.join("Album").join("01.wav");
        write_wav(&wav);
        write_wav(&root.join("Album").join("02.wav"));
        let db_path = temp_dir("sidecars-state").join("library.db");
        let mut db = LibraryDb::open(&db_path).unwrap();

        // 首次扫描：无封面/歌词。
        scan(&mut db, &[root.clone()], &ScanOptions::default()).unwrap();
        let (cover, lyrics): (Option<String>, Option<String>) = db
            .conn()
            .query_row("SELECT cover_path, lyrics_path FROM tracks", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert!(cover.is_none());
        assert!(lyrics.is_none());

        // 音频未变，新增外置封面与同名歌词 → 增量扫描能识别并刷新。
        let cover_file = root.join("Album").join("cover.jpg");
        std::fs::write(&cover_file, b"fake-jpeg").unwrap();
        let lrc_file = root.join("Album").join("01.lrc");
        std::fs::write(&lrc_file, b"[00:00.00]hello").unwrap();
        let report = scan(&mut db, &[root.clone()], &ScanOptions::default()).unwrap();
        assert_eq!(report.processed, 2);
        assert_eq!(report.skipped, 0);
        let (cover, source, lyrics, lyrics_mtime): (
            Option<String>,
            Option<String>,
            Option<String>,
            Option<i64>,
        ) = db
            .conn()
            .query_row(
                "SELECT cover_path, cover_source, lyrics_path, lyrics_mtime_ns FROM tracks
                 WHERE path = ?1",
                params![path_string(&wav)],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(cover.as_deref(), Some(path_string(&cover_file).as_str()));
        assert_eq!(source.as_deref(), Some("external"));
        assert_eq!(lyrics.as_deref(), Some(path_string(&lrc_file).as_str()));
        assert!(lyrics_mtime.is_some());
        let album_cover: Option<String> = db
            .conn()
            .query_row("SELECT cover_path FROM albums", [], |r| r.get(0))
            .unwrap();
        assert_eq!(album_cover, cover);

        // 再次扫描：侧车未变 → 跳过。
        let report = scan(&mut db, &[root.clone()], &ScanOptions::default()).unwrap();
        assert_eq!(report.processed, 0);
        assert_eq!(report.skipped, 2);
    }

    #[test]
    fn rename_and_move_keep_track_identity() {
        let root = temp_dir("rename");
        let file = root.join("Album").join("01.wav");
        write_wav(&file);
        let db_path = temp_dir("rename-state").join("library.db");
        let mut db = LibraryDb::open(&db_path).unwrap();
        scan(&mut db, &[root.clone()], &ScanOptions::default()).unwrap();
        let (id, first_seen): (i64, i64) = db
            .conn()
            .query_row("SELECT id, first_seen FROM tracks", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();

        // 同目录重命名：保留 id / first_seen，不产生缺失记录。
        let renamed = root.join("Album").join("renamed.wav");
        std::fs::rename(&file, &renamed).unwrap();
        let report = scan(&mut db, &[root.clone()], &ScanOptions::default()).unwrap();
        assert_eq!(report.processed, 1);
        assert_eq!(report.missing_marked, 0);
        assert_eq!(count_tracks(&db), 1);
        let (new_id, new_first, missing, new_path): (i64, i64, Option<i64>, String) = db
            .conn()
            .query_row(
                "SELECT id, first_seen, missing_since, path FROM tracks",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(new_id, id);
        assert_eq!(new_first, first_seen);
        assert!(missing.is_none());
        assert_eq!(new_path, path_string(&renamed));

        // 移动到另一目录：仍复用同一行，专辑键随新父目录更新。
        let moved = root.join("NewAlbum").join("02.wav");
        std::fs::create_dir_all(moved.parent().unwrap()).unwrap();
        std::fs::rename(&renamed, &moved).unwrap();
        let report = scan(&mut db, &[root.clone()], &ScanOptions::default()).unwrap();
        assert_eq!(report.processed, 1);
        assert_eq!(report.missing_marked, 0);
        assert_eq!(count_tracks(&db), 1);
        let (moved_id, moved_missing, album_title): (i64, Option<i64>, String) = db
            .conn()
            .query_row(
                "SELECT id, missing_since, album FROM tracks",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(moved_id, id);
        assert!(moved_missing.is_none());
        assert_eq!(album_title, "NewAlbum");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn scan_does_not_modify_audio_files() {
        let root = temp_dir("readonly");
        let file = root.join("Album").join("01.wav");
        write_wav(&file);
        let before = std::fs::read(&file).unwrap();
        let before_mtime = std::fs::metadata(&file).unwrap().modified().unwrap();
        let db_path = temp_dir("readonly-state").join("library.db");
        let mut db = LibraryDb::open(&db_path).unwrap();
        scan(&mut db, &[root.clone()], &ScanOptions::default()).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), before);
        assert_eq!(
            std::fs::metadata(&file).unwrap().modified().unwrap(),
            before_mtime
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
