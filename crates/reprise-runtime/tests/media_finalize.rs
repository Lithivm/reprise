//! 对照 hiro `runtime.py` 的 `_write_track_sidecars` / `_write_lyrics_sidecar` /
//! `_write_cover_sidecar` / `_cover_sidecar_extension` / `_finalize_alac_output`：
//! sidecar 写出（独占创建、overwrite 截断、封面位置簿记）与 ALAC 损坏帧
//! 修复 + `AlacBroken` freeform 标签。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use reprise_crypto::mp4::{read_mp4_freeform_tag_file, FREE_FORM_MEAN, MP4_ALAC_BROKEN_KEY};
use reprise_runtime::media_finalize::{
    cover_sidecar_extension, finalize_alac_output, write_track_sidecars,
};
use reprise_runtime::media_outputs::MediaOutputs;
use reprise_runtime::run_context::{ReloginOptions, RunContext, RunSource, SessionCore};
use reprise_runtime::song_meta::MediaMetaInfo;

// ---------------------------------------------------------------------------
// RunContext 构造（与 tests/song_meta.rs 同一模式）
// ---------------------------------------------------------------------------

static SEQ: AtomicUsize = AtomicUsize::new(0);

fn ctx() -> RunContext {
    use reprise_auth::adi_state::{StateBody, PROFILE_STORE};
    use reprise_auth::profile::DeviceProfile;
    use reprise_auth::store::{StoreClient, StoreSession};
    use reprise_net::http::UreqClient;
    use reprise_net::net::Clock;
    use reprise_runtime::traced_http::TracedHttp;
    use std::sync::{Arc, Mutex};

    let clock = Arc::new(Clock::new(0.0));
    let traced = TracedHttp::new(Arc::new(UreqClient::new()), Arc::clone(&clock), false);
    let profile = DeviceProfile::new(
        "android",
        "profile-guid",
        StateBody {
            profile: PROFILE_STORE,
            profile_data: vec![7u8; 60],
            secondary: vec![0u8; 272],
            encrypted_seed: vec![0u8; 32],
            extra_data: vec![0u8; 8],
            option: None,
        },
    );
    let client = StoreClient::from_profile(
        traced.clone(),
        profile.clone(),
        None,
        Some(Box::new(move || clock.now()) as Box<dyn Fn() -> f64 + Send + Sync>),
    )
    .unwrap();
    RunContext {
        normalized_source: RunSource::Subplayback,
        store_profile: profile,
        store_state: None,
        session_path: None,
        traced_http: traced,
        client,
        session_core: Mutex::new(SessionCore {
            session: Arc::new(StoreSession {
                guid: "session-guid".to_owned(),
                user_agent: String::new(),
                machine_id: String::new(),
                storefront: "143441-1,29".to_owned(),
                cookies: Default::default(),
                account: serde_json::json!({"dsPersonId": "123"}),
            }),
            session_file_path: None,
            certificate: None,
            cert_info: None,
            developer_token: None,
            api_token: None,
            media_user_token: None,
            media_user_token_source: None,
            amp_token_attempted: false,
            amp_token_error: None,
            relogin_attempted: false,
            relogged_in: false,
            generation: 0,
        }),
        relogin_gate: Mutex::new(()),
        token_gate: Mutex::new(()),
        cert_path: None,
        artwork_cache: std::collections::HashMap::new(),
        meta_cache: Default::default(),
        lyrics_format: "plain".to_owned(),
        alac_repair: true,
        ffmpeg_verify: false,
        save_sidecars: false,
        cover_positions: Default::default(),
        written_cover_positions: Default::default(),
        quality_priority: Vec::new(),
        save_playlist: false,
        muxer: "none".to_owned(),
        progressive: true,
        resume: true,
        fsync: false,
        segment_progress: None,
        relogin_options: ReloginOptions {
            enabled: false,
            email: None,
            password_file: None,
            password_provider: None,
            two_factor: None,
        },
        skip_precheck: false,
        precheck: None,
        lease_enabled: false,
        lease_state: None,
        lease_summary: None,
        lease_renew_buffer: 0.0,
    }
}

fn temp_dir(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "reprise_media_finalize_{}_{}_{}",
        std::process::id(),
        n,
        tag
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn meta_info(ttml: &str, artwork: Option<(&[u8], &str)>) -> MediaMetaInfo {
    MediaMetaInfo {
        metadata_applied: false,
        artwork_embedded: false,
        artwork_bytes: artwork.map(|(bytes, _)| bytes.to_vec()),
        artwork_mime: artwork.map(|(_, mime)| mime.to_owned()).unwrap_or_default(),
        artwork_url: String::new(),
        lyrics_status: if ttml.is_empty() {
            "unavailable".to_owned()
        } else {
            "fetched".to_owned()
        },
        lyrics_ttml: ttml.to_owned(),
        lyrics_format: "plain".to_owned(),
    }
}

const TTML: &str =
    r#"<tt xmlns="http://www.w3.org/ns/ttml"><body><div><p>hello lyrics</p></div></body></tt>"#;

// ---------------------------------------------------------------------------
// cover_sidecar_extension
// ---------------------------------------------------------------------------

#[test]
fn cover_sidecar_extension_maps_mime() {
    assert_eq!(cover_sidecar_extension("image/png"), ".png");
    assert_eq!(cover_sidecar_extension("IMAGE/PNG"), ".png");
    assert_eq!(cover_sidecar_extension("image/webp"), ".webp");
    assert_eq!(cover_sidecar_extension("image/jpeg"), ".jpg");
    assert_eq!(cover_sidecar_extension(""), ".jpg");
    assert_eq!(cover_sidecar_extension("application/octet-stream"), ".jpg");
}

// ---------------------------------------------------------------------------
// write_track_sidecars
// ---------------------------------------------------------------------------

#[test]
fn sidecars_written_and_status_updated() {
    let dir = temp_dir("sidecars");
    let audio = dir.join("track.m4a");
    fs::write(&audio, b"fake-audio").unwrap();
    let mut ctx = ctx();
    let outputs = MediaOutputs {
        embed_lyrics: true,
        lyrics_sidecar: true,
        embed_artwork: true,
        artwork_sidecar: true,
    };
    let info = meta_info(TTML, Some((b"\xff\xd8fake-jpeg", "image/jpeg")));
    let result = write_track_sidecars(&audio, &info, &mut ctx, outputs, false);

    assert_eq!(result.lyrics_status, "sidecar");
    let lyrics_path = result.lyrics_sidecar.clone().expect("lyrics sidecar");
    let lyrics = fs::read_to_string(&lyrics_path).unwrap();
    assert!(lyrics.contains("hello lyrics"), "{lyrics}");
    assert!(lyrics.ends_with('\n'), "lyrics sidecar ends with newline");
    assert_eq!(Path::new(&lyrics_path).extension().unwrap(), "txt");

    let cover_path = result.artwork_sidecar.clone().expect("cover sidecar");
    assert_eq!(fs::read(&cover_path).unwrap(), b"\xff\xd8fake-jpeg");
    assert_eq!(Path::new(&cover_path).file_name().unwrap(), "cover.jpg");
    assert!(!result.artwork_embedded);
}

#[test]
fn existing_files_kept_without_overwrite() {
    let dir = temp_dir("exists");
    let audio = dir.join("track.m4a");
    fs::write(&audio, b"fake-audio").unwrap();
    fs::write(dir.join("track.txt"), b"old lyrics").unwrap();
    fs::write(dir.join("cover.jpg"), b"old cover").unwrap();
    let mut ctx = ctx();
    let outputs = MediaOutputs {
        embed_lyrics: true,
        lyrics_sidecar: true,
        embed_artwork: true,
        artwork_sidecar: true,
    };
    let info = meta_info(TTML, Some((b"new-cover", "image/png")));
    let result = write_track_sidecars(&audio, &info, &mut ctx, outputs, false);

    // 独占创建失败 → 保留旧文件，sidecar 返回 None。
    assert!(result.lyrics_sidecar.is_none());
    assert_eq!(fs::read_to_string(dir.join("track.txt")).unwrap(), "old lyrics");
    // PNG MIME → cover.png（不覆盖已有 cover.jpg）。
    let cover = result.artwork_sidecar.expect("cover.png written");
    assert!(cover.ends_with("cover.png"), "{cover}");
    assert_eq!(fs::read(dir.join("cover.jpg")).unwrap(), b"old cover");
    assert_eq!(fs::read(dir.join("cover.png")).unwrap(), b"new-cover");
}

#[test]
fn overwrite_truncates_sidecars() {
    let dir = temp_dir("overwrite");
    let audio = dir.join("track.m4a");
    fs::write(&audio, b"fake-audio").unwrap();
    fs::write(dir.join("track.txt"), b"old lyrics that is much longer").unwrap();
    let mut ctx = ctx();
    let outputs = MediaOutputs {
        embed_lyrics: true,
        lyrics_sidecar: true,
        embed_artwork: false,
        artwork_sidecar: false,
    };
    let info = meta_info(TTML, None);
    let result = write_track_sidecars(&audio, &info, &mut ctx, outputs, true);
    assert!(result.lyrics_sidecar.is_some());
    let content = fs::read_to_string(dir.join("track.txt")).unwrap();
    assert!(content.contains("hello lyrics"), "{content}");
    assert!(!content.contains("much longer"), "{content}");
}

#[test]
fn disabled_outputs_write_nothing() {
    let dir = temp_dir("disabled");
    let audio = dir.join("track.m4a");
    fs::write(&audio, b"fake-audio").unwrap();
    let mut ctx = ctx();
    let outputs = MediaOutputs {
        embed_lyrics: true,
        lyrics_sidecar: false,
        embed_artwork: true,
        artwork_sidecar: false,
    };
    let info = meta_info(TTML, Some((b"cover", "image/jpeg")));
    let result = write_track_sidecars(&audio, &info, &mut ctx, outputs, false);
    assert!(result.lyrics_sidecar.is_none());
    assert!(result.artwork_sidecar.is_none());
    // hiro 语义：fetched 但 sidecar 关闭 → sidecar_failed。
    assert_eq!(result.lyrics_status, "sidecar_failed");
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
}

// ---------------------------------------------------------------------------
// finalize_alac_output
// ---------------------------------------------------------------------------

// --- ALAC fixture builders（与 crates/reprise-crypto/tests/alac_repair.rs 同源） ---

fn box_of(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + payload.len());
    out.extend_from_slice(&((8 + payload.len()) as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(payload);
    out
}

fn u32be(v: u32) -> Vec<u8> {
    v.to_be_bytes().to_vec()
}

struct BitWriter {
    bits: Vec<u8>,
}

impl BitWriter {
    fn new() -> Self {
        Self { bits: Vec::new() }
    }
    fn write(&mut self, value: u64, nbits: u32) {
        for shift in (0..nbits).rev() {
            self.bits.push(((value >> shift) & 1) as u8);
        }
    }
    fn to_bytes(&self) -> Vec<u8> {
        let mut bits = self.bits.clone();
        while bits.len() % 8 != 0 {
            bits.push(0);
        }
        let mut out = Vec::new();
        for chunk in bits.chunks(8) {
            let mut byte = 0u8;
            for &b in chunk {
                byte = (byte << 1) | b;
            }
            out.push(byte);
        }
        out
    }
}

/// 合法 ALAC escape 包（END=111 + 零填充），与 hiro `_make_escape_packet` 一致。
fn make_escape_packet(left: &[i64], right: Option<&[i64]>, bits: u32, frame_len: u64) -> Vec<u8> {
    let channels = if right.is_some() { 2 } else { 1 };
    let n = left.len();
    let partial = if n as u64 != frame_len { 1 } else { 0 };
    let tag = if channels == 2 { 1u64 } else { 0 };
    let mut bw = BitWriter::new();
    let hdr = (tag << 20) | ((partial as u64) << 3) | 1;
    bw.write(hdr, 23);
    if partial != 0 {
        bw.write(n as u64, 32);
    }
    let mask = (1u64 << bits) - 1;
    for i in 0..n {
        bw.write((left[i] as u64) & mask, bits);
        if let Some(r) = right {
            bw.write((r[i] as u64) & mask, bits);
        }
    }
    bw.write(0b111, 3);
    bw.to_bytes()
}

fn synth_stereo_sine(n: usize, scale: f64) -> (Vec<i64>, Vec<i64>) {
    let mut left = Vec::with_capacity(n);
    let mut right = Vec::with_capacity(n);
    let tau = std::f64::consts::TAU;
    for i in 0..n {
        let x = i as f64;
        left.push((scale * (0.6 * (tau * x / 37.0).sin() + 0.3 * (tau * x / 13.0).cos())).round() as i64);
        right.push((
            scale
                * (0.55 * (tau * x / 37.0 + 0.15).sin() + 0.25 * (tau * x / 13.0 - 0.1).cos())
        )
        .round() as i64);
    }
    (left, right)
}

fn build_alac_stsd(frame_len: u32, bits: u32, channels: u32, sample_rate: u32) -> Vec<u8> {
    let mut cfg = Vec::new();
    cfg.extend_from_slice(&frame_len.to_be_bytes());
    cfg.push(0);
    cfg.push(bits as u8);
    cfg.push(40);
    cfg.push(10);
    cfg.push(14);
    cfg.push(channels as u8);
    cfg.extend_from_slice(&0u32.to_be_bytes());
    let mfb = frame_len * channels * (bits / 8) + 4;
    cfg.extend_from_slice(&mfb.to_be_bytes());
    cfg.extend_from_slice(&0u32.to_be_bytes());
    cfg.extend_from_slice(&sample_rate.to_be_bytes());
    let inner_alac = box_of(b"alac", &[vec![0u8; 4], cfg].concat());
    let mut sample_entry_hdr = vec![0u8; 6];
    sample_entry_hdr.extend_from_slice(&1u16.to_be_bytes());
    sample_entry_hdr.extend(std::iter::repeat(0u8).take(20));
    let entry = box_of(b"alac", &[sample_entry_hdr, inner_alac].concat());
    let stsd_payload = [vec![0u8; 4], u32be(1), entry].concat();
    box_of(b"stsd", &stsd_payload)
}

fn build_classic_mp4(packets: &[Vec<u8>], frame_len: u32, bits: u32, channels: u32, sample_rate: u32) -> Vec<u8> {
    let ftyp = box_of(b"ftyp", b"M4A \0\0\0\0M4A isom");
    let stsd = build_alac_stsd(frame_len, bits, channels, sample_rate);
    let mut stsz_payload = vec![0u8; 8];
    stsz_payload.extend_from_slice(&(packets.len() as u32).to_be_bytes());
    for p in packets {
        stsz_payload.extend_from_slice(&(p.len() as u32).to_be_bytes());
    }
    let stsz = box_of(b"stsz", &stsz_payload);
    let stsc = box_of(
        b"stsc",
        &[vec![0u8; 4], u32be(1), u32be(1), u32be(packets.len() as u32), u32be(1)].concat(),
    );
    let mdat_payload: Vec<u8> = packets.concat();
    let build_moov = |mdat_data_offset: u64| -> Vec<u8> {
        let mut pl = vec![0u8; 4];
        pl.extend_from_slice(&1u32.to_be_bytes());
        pl.extend_from_slice(&(mdat_data_offset as u32).to_be_bytes());
        let stco = box_of(b"stco", &pl);
        let mut stbl = Vec::new();
        stbl.extend_from_slice(&stsd);
        stbl.extend_from_slice(&stsz);
        stbl.extend_from_slice(&stsc);
        stbl.extend_from_slice(&stco);
        let stbl = box_of(b"stbl", &stbl);
        let minf = box_of(b"minf", &stbl);
        let mdia = box_of(b"mdia", &minf);
        let tkhd = box_of(b"tkhd", &[vec![0u8; 12], u32be(1), vec![0u8; 68]].concat());
        let trak = box_of(b"trak", &[tkhd, mdia].concat());
        box_of(b"moov", &trak)
    };
    let probe_moov = build_moov(0);
    let mdat_data_offset = (ftyp.len() + probe_moov.len() + 8) as u64;
    let moov = build_moov(mdat_data_offset);
    let mdat = box_of(b"mdat", &mdat_payload);
    [ftyp, moov, mdat].concat()
}

fn hex_to_bytes(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}

fn damaged_alac_file() -> Vec<u8> {
    let (l, r) = synth_stereo_sine(256, 5000.0);
    let mut packet = make_escape_packet(&l, Some(&r), 16, 256);
    let tail = packet.len() - 4;
    packet[tail..].copy_from_slice(&hex_to_bytes("10600000"));
    build_classic_mp4(&[packet], 256, 16, 2, 44100)
}

#[test]
fn finalize_alac_skips_when_disabled_or_not_alac() {
    let dir = temp_dir("alac-skip");
    let path = dir.join("track.m4a");
    fs::write(&path, b"not-an-mp4").unwrap();
    let mut ctx = ctx();

    // 非 ALAC 品质 → 跳过（即使 alac_repair 开启）。
    assert!(finalize_alac_output(&path, "standard", &mut ctx, None, true).is_none());
    // ALAC 但 alac_repair 关闭 → 跳过。
    ctx.alac_repair = false;
    assert!(finalize_alac_output(&path, "alac", &mut ctx, None, true).is_none());
    // 文件未被动过。
    assert_eq!(fs::read(&path).unwrap(), b"not-an-mp4");
}

#[test]
fn finalize_alac_repairs_damaged_frames_and_tags() {
    let dir = temp_dir("alac-repair");
    let path = dir.join("track.m4a");
    fs::write(&path, damaged_alac_file()).unwrap();
    let mut ctx = ctx();

    let report = finalize_alac_output(&path, "alac", &mut ctx, None, true)
        .expect("ALAC quality produces a report");
    assert_eq!(report.frames, 1);
    assert_eq!(report.damaged, 1);
    let tag = report.alac_broken.as_deref().expect("broken tag present");
    assert!(!tag.is_empty());

    // 标签写进了文件的 moov freeform。
    let written = read_mp4_freeform_tag_file(&path, MP4_ALAC_BROKEN_KEY, FREE_FORM_MEAN)
        .expect("read tag")
        .expect("tag written");
    assert_eq!(written, tag);
}

#[test]
fn finalize_alac_clean_file_has_no_tag() {
    let dir = temp_dir("alac-clean");
    let path = dir.join("track.m4a");
    let (l, r) = synth_stereo_sine(256, 5000.0);
    let packet = make_escape_packet(&l, Some(&r), 16, 256);
    let before = build_classic_mp4(&[packet], 256, 16, 2, 44100);
    fs::write(&path, &before).unwrap();
    let mut ctx = ctx();

    let report = finalize_alac_output(&path, "alac", &mut ctx, None, true)
        .expect("ALAC quality produces a report");
    assert_eq!(report.damaged, 0);
    assert!(report.alac_broken.is_none());
    // 干净文件不被改写。
    assert_eq!(fs::read(&path).unwrap(), before);
}