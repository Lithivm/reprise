//! Independent destinations for song lyrics and artwork.
//!
//! Ported from hiro's `runtime.MediaOutputs` / `_media_outputs` (AGPL-3.0-only).

/// Where fetched lyrics and artwork end up: embedded in the media file, written
/// as a sidecar, both, or neither.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MediaOutputs {
    pub embed_lyrics: bool,
    pub lyrics_sidecar: bool,
    pub embed_artwork: bool,
    pub artwork_sidecar: bool,
}

impl Default for MediaOutputs {
    fn default() -> Self {
        Self {
            embed_lyrics: true,
            lyrics_sidecar: true,
            embed_artwork: true,
            artwork_sidecar: true,
        }
    }
}

impl MediaOutputs {
    /// Apply the run-wide `--fetch-lyrics` / `--embed-artwork` / `--save-sidecars`
    /// switches before fetching any media.
    pub fn enabled(&self, lyrics: bool, artwork: bool, sidecars: bool) -> Self {
        Self {
            embed_lyrics: lyrics && self.embed_lyrics,
            lyrics_sidecar: lyrics && sidecars && self.lyrics_sidecar,
            embed_artwork: artwork && self.embed_artwork,
            artwork_sidecar: artwork && sidecars && self.artwork_sidecar,
        }
    }

    /// Whether either destination requires cover data.
    pub fn needs_artwork(&self) -> bool {
        self.embed_artwork || self.artwork_sidecar
    }

    /// Whether either destination requires lyrics data.
    pub fn needs_lyrics(&self) -> bool {
        self.embed_lyrics || self.lyrics_sidecar
    }
}

/// Older callers only supplied `save_sidecars`; apply it to both files.
///
/// hiro's `_media_outputs(ctx)`: when the context carries an explicit
/// `media_outputs`, use it; otherwise derive both sidecar flags from
/// `save_sidecars`.
pub fn media_outputs_from_flags(media_outputs: Option<MediaOutputs>, save_sidecars: bool) -> MediaOutputs {
    match media_outputs {
        Some(outputs) => outputs,
        None => MediaOutputs {
            lyrics_sidecar: save_sidecars,
            artwork_sidecar: save_sidecars,
            ..MediaOutputs::default()
        },
    }
}