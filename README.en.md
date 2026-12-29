<p align="center">
  <img src="assets/branding/reprise-wordmark-banner.png" alt="Reprise" width="640">
</p>

<h3 align="center">Lossless Multi-Source Downloads · Local Library · Hi-Fi Player</h3>

<p align="center">
  <strong>English</strong> &nbsp;|&nbsp; <a href="README.md"><strong>中文</strong></a>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/license-AGPL--3.0--only-blue.svg" alt="License: AGPL-3.0-only">
  <img src="https://img.shields.io/badge/platform-Windows%20x64-0078D4.svg" alt="Platform: Windows x64">
  <img src="https://img.shields.io/badge/stack-Rust%20%7C%20GPUI%20%7C%20CLI-dea584.svg" alt="Stack: Rust, GPUI, CLI">
  <img src="https://img.shields.io/badge/audio-WASAPI%20%7C%20ASIO%20%7C%20DSD-8b5cf6.svg" alt="Audio: WASAPI, ASIO, DSD">
</p>

Reprise builds on upstream open-source decoding work: Apple Music FairPlay key derivation and stream decryption trace back to Sorrow's original script and zhaarey/apple-music-downloader, with SyngUp/Kotone (MIT) and SyngUp/Hiro (AGPL-3.0) as behavioral references; Chinese-platform local cache decryption is ported from unlock-music / Aaron-gx/KGG-Decryptor (MIT), online protocols follow XDflight/NeteaseMusicDownloader (AGPL-3.0), and Qobuz signing follows loxoron218/qobuz-api (GPL-3.0). Login-free NetEase stream resolution is provided by the third-party download source **GD Music Studio (music.gdstudio.xyz)** public API under CC BY-NC 4.0 (study and personal use only, no commercial use).

---

## 1. Lossless Multi-Source Downloads

Three sources share one download queue, naming template, quality priority chain and integrity verification:

| Source | Quality tiers | Notes |
| --- | --- | --- |
| **Apple Music** | `lossless-48` (24-bit/48kHz), `hi-res-96` (24-bit/96kHz), `hi-res-192` (24-bit/192kHz), Dolby Atmos, AAC, auto | ALAC lossless decryption and escape-frame repair; explicit sample-rate tiers with editable fallback chain |
| **Qobuz** | `best` (up to 24-bit/192kHz), `hires`, `cd`, `mp3` | Subscription required; signed API stream URLs, no stream encryption |
| **NetEase Cloud Music** | 8 official tiers (Standard / Higher / ExHigh / Lossless / Hi-Res / Jyeffect / Sky / Jymaster) | Official eapi with login, or login-free GD Studio API; playlists, albums and songs |

- **Complete CLI**: `reprise run`, `reprise search`, `reprise netease`, `reprise qobuz`, `reprise verify`, `reprise decrypt`, and more; structured `--json` output, logs on stderr, semantic exit codes (0 / 1 / 2) for scripts and agents.
- Downloads automatically fill in cover art, lyrics and tags, with optional ReplayGain tagging.

## 2. Local Library

Scans local folders, groups albums, fetches covers and lyrics, measures loudness, and supports tag editing and manual ordering. The album wall shows 5 albums per row in the default window and 8 per row when maximized, with covers scaling accordingly.

<p align="center">
  <img src="docs/screenshots/library-en.webp" alt="Reprise library view" width="1100">
</p>

## 3. WASAPI + ASIO Hi-Fi Player

The signal path aims to leave every sample untouched: WASAPI exclusive/shared and ASIO (including ASIO 2.2 Native DSD), with no resampling and no superfluous DSP; DoP 1.1 and Native DSD bitstreams pass through untouched, skipping ReplayGain, volume and PCM processing. Fullscreen lyrics playback includes cover-derived color and subtle reactive motion.

<p align="center">
  <img src="docs/screenshots/fullscreen-player.webp" alt="Reprise fullscreen lyrics playback" width="1100">
</p>

### Format and Output Support

| Category | Supported | Notes |
| --- | --- | --- |
| PCM decoding | FLAC, ALAC (M4A/MP4/CAF), WAV/PCM (16/24/32-bit integer, 32-bit float), MP3, AAC | 16/24/32 valid bits; optional ReplayGain 2.0 / R128 gain and clipping prevention |
| DSD decoding | DSF v1, DFF (uncompressed DSDIFF) | DSD64–DSD1024 (44.1/48kHz × 64…× 1024); no DSD→PCM software decoding |
| DSD output | DoP 1.1 (`0x05/0xFA` markers), Native DSD (ASIO 2.2 `INT8_MSB1/LSB1/NER8`) | Bit-exact passthrough; WASAPI cannot do Native DSD; DoP requires exclusive or ASIO |
| Output backends | WASAPI exclusive / shared, ASIO 2.3 (vendored SDK + minimal in-house FFI) | Bit-perfect on exclusive / ASIO with volume at 100% and no ReplayGain or downmix |
| Multichannel PCM | 1–8 standard planar layouts (Mono / Stereo / 3.0 / 4.0 / 3.1 / 5.0 / 4.1 / 5.1 / 6.1 / 7.1) | Optional automatic ATSC A/52 Lo/Ro downmix when the device lacks channels (on by default); downmixed output is not bit-perfect |
| Library scan | `flac` `mp3` `m4a` `mp4` `aac` `wav` `dsf` `dff` | Cover art, lyrics, ReplayGain tags and loudness analysis |
| Not supported | Vorbis / Opus / APE / WavPack / WMA / AIFF / MKV, DST-compressed DSD, DSD software decode, Atmos / 5.1.4 / 7.1.4 height and object channels | — |

---

## Quick Start

1. Download `reprise-windows-x64.zip` from GitHub Releases, extract to a **writable folder** and run `Reprise.exe`. Settings, state and downloads resolve relative to the working directory, so launch from the extracted folder.
2. In **Settings**, pick the appearance, output folder, proxy, quality priority chain and playback endpoint (including ASIO drivers and DSD mode). In **Account**, sign in to Apple Music / Qobuz / NetEase, or select the login-free GD Studio source.
3. **Settings → About & Updates** checks GitHub Releases automatically and verifies the archive's SHA-256 before self-updating.

Build from source (Windows x64):

```powershell
powershell -ExecutionPolicy Bypass -File scripts/setup-env.ps1
cargo build --release -p reprise-gui     # or just double-click build.bat (fast dev build)
cargo build --release -p reprise-cli
```

CLI examples:

```bash
reprise --json search "Kind of Blue"
reprise run --quality hi-res-96 "https://music.apple.com/..." --json
reprise netease song <id> --source auto --json
```

## License and Third-Party Notices

- The project as a whole is **AGPL-3.0-only** (see `LICENSE`); portions derived from Kotone and KGG-Decryptor retain their **MIT** terms and attribution (see `LICENSE-MIT`).
- The ASIO SDK (`third_party/asio-sdk`) is Steinberg **GPLv3**, vendored in this repository and compiled only under the `asio` feature; the ASIO logo is used solely to indicate driver compatibility and does not imply Steinberg endorsement.
- Login-free NetEase resolution uses the **GD Music Studio (music.gdstudio.xyz)** public API under **CC BY-NC 4.0**: study and personal use only, no commercial use; the third-party service may throttle or become unavailable at any time.
- Upstream provenance and licenses are documented in `AGENTS.md` ("Reference Sources and Porting Discipline") and source file headers; design decisions and verification records live in `docs/DESIGN.md`, `docs/PLAYER_SPEC.md` and `DONE.md`.
