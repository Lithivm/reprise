//! 本地资料库（L1）：文件系统是唯一事实来源，SQLite 仅作可删重建的查询缓存。
//!
//! - [`config`]：`reprise.toml` 的 `[library] roots`（缺省自动纳入默认下载目录）
//! - [`db`]：`state/library.db` 的 schema、重建与根目录同步

pub mod config;
pub mod cover;
pub mod db;
pub mod edit;
pub mod loudness;
pub mod lookup;
pub mod metadata;
pub mod query;
pub mod replaygain;
pub mod scan;
pub mod watch;

pub use config::LibraryConfig;
pub use db::{db_path, LibraryDb};
pub use edit::{
    edit_tracks, r128_q7_8, read_editable, write_album_cover, write_replaygain_tags,
    write_track_cover, write_track_patch, write_track_tags, BatchEditOptions, BatchEditProgress,
    BatchEditReport, EditableTags, FieldPatch, ReplayGainTags, TagPatch,
};
pub use loudness::{gain_db, measure_album, AlbumLoudness, TrackLoudness};
pub use lookup::{search_recordings, MbCandidate};
pub use metadata::{resolve_album, read_meta, AlbumIdentity, TrackMeta};
pub use query::{
    album_detail, list_albums, list_roots, list_tracks, search, stats, AlbumDetail, AlbumSort,
    AlbumSummary, LibraryStats, RootInfo, SearchResults, TrackRow, TrackSort,
};
pub use replaygain::{
    compute_playback_gain, parse_gain_db, parse_peak, r128_to_replaygain, read_replaygain_tags,
    PlaybackGain, ReplayGainMode, ReplayGainSettings, ReplayGainSource, ReplayGainTagValues,
};
pub use scan::{scan, ScanError, ScanOptions, ScanProgress, ScanReport};
pub use watch::LibraryWatcher;
