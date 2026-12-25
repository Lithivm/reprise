//! DSD 容器解复用（DSF/DFF），仅用于直通播放，不做 DSD→PCM 软解。

pub mod container;
pub mod id3;

pub use container::{DsdInfo, DsdStream, DsdVariant};
pub use id3::{parse_id3v2, DsdTags};
