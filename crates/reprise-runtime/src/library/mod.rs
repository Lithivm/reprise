//! 本地资料库（L1）：文件系统是唯一事实来源，SQLite 仅作可删重建的查询缓存。
//!
//! - [`config`]：`reprise.toml` 的 `[library] roots`（缺省自动纳入默认下载目录）
//! - [`db`]：`state/library.db` 的 schema、重建与根目录同步

pub mod config;
pub mod db;
pub mod metadata;

pub use config::LibraryConfig;
pub use db::{db_path, LibraryDb};
pub use metadata::{resolve_album, read_meta, AlbumIdentity, TrackMeta};
