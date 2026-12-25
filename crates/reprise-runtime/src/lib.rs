//! Upper-layer orchestration shared by the reprise CLI and the GPUI desktop app.
//!
//! Business logic lives here (run-session serialization, the runtime facade and the
//! backend ports); the CLI and GUI are thin shells that only parse flags and render.
//! Ported from hiro's `session.py` / `runtime.py` / `backends/port.py` (AGPL-3.0).

pub mod bg_isolation;
pub mod classic_fallback;
pub mod cover_visual;
pub mod device_admin;
pub mod device_remote;
pub mod doctor;
pub mod dsd;
pub mod inspect;
pub mod library;
pub mod lyrics;
pub mod media_finalize;
pub mod media_outputs;
pub mod orchestrate;
pub mod player;
pub mod port;
pub mod prefetch;
pub mod resilience;
pub mod run;
pub mod run_context;
pub mod runtime;
pub mod session;
pub mod single_track;
pub mod song_meta;
pub mod sources;
pub mod traced_http;
pub mod update;
