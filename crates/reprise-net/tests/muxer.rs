//! Port of hiro/tests/test_impl_h.py MuxerWiringTests and the
//! DualTrackHlsPipelineTests from hiro/tests/test_media_pipeline.py.
//! Builders replicate hiro/tests/test_defrag.py build_init / build_fragment
//! and hiro/tests/_fixtures_mp4.py build_init(video=True) / build_segment.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use reprise_crypto::defrag::trak_track_id;
use reprise_crypto::media::iter_boxes;
use reprise_crypto::m3u8::parse_media;
use reprise_net::http::{HttpGet, HttpError, HttpResponse};
use reprise_net::pipeline::{
    download_and_decrypt_dual_hls, mux_av_tracks, resolve_muxer, DualHlsOptions, MuxerBackend,
    MuxTracksOptions,
};

fn box_(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + payload.len());
    out.extend_from_slice(&((8 + payload.len()) as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(payload);
    out
}

fn full_box(kind: &[u8; 4], version: u8, flags: u32, payload: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(4 + payload.len());
    body.extend_from_slice(&(((version as u32) << 24) | flags).to_be_bytes());
    body.extend_from_slice(payload);
    box_(kind, &body)
}

fn padded(u32s: &[u32], pad: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for v in u32s {
        out.extend_from_slice(&v.to_be_bytes());
    }
    out.extend(std::iter::repeat(0u8).take(pad));
    out
}

fn build_init(track_id: u32, timescale: u32, handler: &[u8; 4], codec: &[u8; 4]) -> Vec<u8> {
    let mvhd = full_box(b"mvhd", 0, 0, &padded(&[0, 0, timescale, 0], 80));
    let tkhd = full_box(b"tkhd", 0, 0, &padded(&[0, 0, track_id, 0, 0], 60));
    let mdhd = full_box(b"mdhd", 0, 0, &padded(&[0, 0, timescale, 0], 4));
    let mut hdlr_payload = vec![0u8; 4];
    hdlr_payload.extend_from_slice(handler);
    hdlr_payload.extend(std::iter::repeat(0u8).take(12));
    let hdlr = full_box(b"hdlr", 0, 0, &hdlr_payload);
    let sample_entry = box_(codec, &vec![0u8; 8]);
    let stsd = full_box(b"stsd", 0, 0, &[1u32.to_be_bytes().to_vec(), sample_entry].concat());
    let stts = full_box(b"stts", 0, 0, &0u32.to_be_bytes());
    let stsc = full_box(b"stsc", 0, 0, &0u32.to_be_bytes());
    let stsz = full_box(b"stsz", 0, 0, &[0u32.to_be_bytes(), 0u32.to_be_bytes()].concat());
    let stco = full_box(b"stco", 0, 0, &0u32.to_be_bytes());
    let stbl = box_(b"stbl", &[stsd, stts, stsc, stsz, stco].concat());
    let minf = box_(b"minf", &stbl);
    let mdia = box_(b"mdia", &[mdhd, hdlr, minf].concat());
    let trak = box_(b"trak", &[tkhd, mdia].concat());
    let trex = full_box(b"trex", 0, 0, &padded(&[track_id, 1, 0, 0, 0], 0));
    let moov = box_(b"moov", &[mvhd, trak, box_(b"mvex", &trex)].concat());
    let ftyp = box_(b"ftyp", b"iso6\0\0\0\0iso6mp41");
    [ftyp, moov].concat()
}

fn build_fragment(track_id: u32, samples: &[(Vec<u8>, u32)], tfdt: u64) -> Vec<u8> {
    let tfhd = box_(b"tfhd", &[0x0002_0000u32.to_be_bytes(), track_id.to_be_bytes()].concat());
    let tfdt_box = full_box(b"tfdt", 1, 0, &tfdt.to_be_bytes());
    let make_trun = |data_offset: i32| -> Vec<u8> {
        let mut body = vec![
            0x0003_01u32.to_be_bytes(),
            (samples.len() as u32).to_be_bytes(),
            data_offset.to_be_bytes(),
        ]
        .concat();
        for (data, duration) in samples {
            body.extend_from_slice(&duration.to_be_bytes());
            body.extend_from_slice(&(data.len() as u32).to_be_bytes());
        }
        box_(b"trun", &body)
    };
    let placeholder = box_(
        b"moof",
        &box_(b"traf", &[tfhd.clone(), tfdt_box.clone(), make_trun(0)].concat()),
    );
    let moof = box_(
        b"moof",
        &box_(b"traf", &[tfhd, tfdt_box, make_trun(placeholder.len() as i32 + 8)].concat()),
    );
    let mut mdat_payload = Vec::new();
    for (data, _) in samples {
        mdat_payload.extend_from_slice(data);
    }
    let mdat = box_(b"mdat", &mdat_payload);
    [moof, mdat].concat()
}

fn top_types(data: &[u8]) -> Vec<[u8; 4]> {
    iter_boxes(data, 0, data.len())
        .unwrap()
        .iter()
        .map(|b| b.kind)
        .collect()
}

fn moov_of(data: &[u8]) -> Vec<u8> {
    for b in iter_boxes(data, 0, data.len()).unwrap() {
        if b.kind == *b"moov" {
            return data[b.start..b.end()].to_vec();
        }
    }
    panic!("no moov");
}

fn trak_ids(moov: &[u8]) -> Vec<u32> {
    let boxes = iter_boxes(moov, 0, moov.len()).unwrap();
    let moov_box = &boxes[0];
    let mut ids = Vec::new();
    for b in iter_boxes(moov, moov_box.payload_start(), moov_box.end()).unwrap() {
        if b.kind == *b"trak" {
            ids.push(trak_track_id(&moov[b.start..b.end()]));
        }
    }
    ids
}

fn fragment_track_ids(data: &[u8]) -> Vec<u32> {
    let mut ids = Vec::new();
    for moof in iter_boxes(data, 0, data.len()).unwrap() {
        if moof.kind != *b"moof" {
            continue;
        }
        for traf in iter_boxes(data, moof.payload_start(), moof.end()).unwrap() {
            if traf.kind != *b"traf" {
                continue;
            }
            for tfhd in iter_boxes(data, traf.payload_start(), traf.end()).unwrap() {
                if tfhd.kind == *b"tfhd" {
                    let p = tfhd.payload_start();
                    ids.push(u32::from_be_bytes(data[p + 4..p + 8].try_into().unwrap()));
                }
            }
        }
    }
    ids
}

struct MockHttp {
    routes: BTreeMap<String, Vec<u8>>,
    calls: Mutex<Vec<String>>,
}

impl MockHttp {
    fn new() -> Self {
        Self {
            routes: BTreeMap::new(),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn route(mut self, url: &str, body: impl Into<Vec<u8>>) -> Self {
        self.routes.insert(url.to_owned(), body.into());
        self
    }
}

impl HttpGet for MockHttp {
    fn get(
        &self,
        url: &str,
        _headers: &BTreeMap<String, String>,
        _range: Option<(u64, u64)>,
    ) -> Result<HttpResponse, HttpError> {
        self.calls.lock().unwrap().push(url.to_owned());
        match self.routes.get(url) {
            Some(body) => Ok(HttpResponse {
                status: 200,
                body: body.clone(),
                headers: Vec::new(),
            }),
            None => Ok(HttpResponse {
                status: 404,
                body: Vec::new(),
                headers: Vec::new(),
            }),
        }
    }
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "reprise-muxer-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
}

fn fixture(name: &str) -> Vec<u8> {
    fs::read(fixtures_dir().join(name)).unwrap_or_else(|e| panic!("read {name}: {e}"))
}

fn key() -> Vec<u8> {
    (0u8..16).collect()
}

#[test]
fn resolve_muxer_mapping_matches_hiro() {
    assert_eq!(resolve_muxer("none").unwrap(), MuxerBackend::Python);
    assert_eq!(resolve_muxer("python").unwrap(), MuxerBackend::Python);
    assert_eq!(resolve_muxer("py").unwrap(), MuxerBackend::Python);
    assert_eq!(resolve_muxer("").unwrap(), MuxerBackend::Python);
    assert_eq!(resolve_muxer("  PyThOn ").unwrap(), MuxerBackend::Python);
    assert_eq!(resolve_muxer("ffmpeg").unwrap(), MuxerBackend::Ffmpeg);
    assert_eq!(resolve_muxer("auto").unwrap(), MuxerBackend::Auto);
    assert!(resolve_muxer("bogus").is_err());
}

#[test]
fn mux_av_tracks_python_backend_merges_video_and_audio() {
    let dir = temp_dir("python-merge");
    let video = dir.join("v.mp4");
    let audio = dir.join("a.m4a");
    fs::write(
        &video,
        [
            build_init(1, 90000, b"vide", b"avc1"),
            build_fragment(1, &[(vec![1, 2, 3, 4], 1024)], 0),
            build_fragment(1, &[(vec![5, 6, 7], 1024)], 2048),
        ]
        .concat(),
    )
    .unwrap();
    fs::write(
        &audio,
        [
            build_init(1, 44100, b"soun", b"mp4a"),
            build_fragment(1, &[(vec![9; 16], 2048)], 0),
        ]
        .concat(),
    )
    .unwrap();
    let out = dir.join("out.mp4");
    let written = mux_av_tracks(
        &video,
        &audio,
        &out,
        &MuxTracksOptions {
            faststart: false,
            ..MuxTracksOptions::default()
        },
    )
    .unwrap();
    assert_eq!(written, out);
    let data = fs::read(&out).unwrap();
    assert_eq!(&top_types(&data)[..2], &[ *b"ftyp", *b"moov"]);
    let ids = trak_ids(&moov_of(&data));
    assert_eq!(ids, vec![1, 2]);
    // hiro quirk preserved: `_fragment_tfdt` cannot find a tfdt inside a plain
    // moof+mdat fragment (find_child searches the children of the first
    // top-level box, i.e. the moof's own children), so every fragment keeps
    // time 0 and the store sorts by kind only: all video fragments first,
    // then all audio fragments, each in insertion order.
    let frag_ids = fragment_track_ids(&data);
    assert_eq!(frag_ids, vec![1, 1, 2]);
    assert!(!part_path_exists(&out));
    let _ = fs::remove_dir_all(&dir);
}

fn part_path_exists(target: &Path) -> bool {
    let part = target
        .file_name()
        .map(|name| {
            let mut name = name.to_os_string();
            name.push(".part");
            target.with_file_name(name)
        })
        .unwrap_or_else(|| target.to_path_buf());
    part.exists()
}

#[test]
fn mux_av_tracks_ffmpeg_backend_reports_missing_binary() {
    let dir = temp_dir("ffmpeg-missing");
    let video = dir.join("v.mp4");
    let audio = dir.join("a.m4a");
    fs::write(&video, b"v").unwrap();
    fs::write(&audio, b"a").unwrap();
    let out = dir.join("out.mp4");
    let error = mux_av_tracks(
        &video,
        &audio,
        &out,
        &MuxTracksOptions {
            muxer: "ffmpeg",
            ffmpeg_bin: "definitely-not-a-real-ffmpeg-binary",
            ..MuxTracksOptions::default()
        },
    )
    .err()
    .expect("missing ffmpeg must fail");
    let message = error.to_string();
    assert!(
        message.contains("ffmpeg is required to mux dual-track HLS media"),
        "unexpected message: {message}"
    );
    assert!(!out.exists());
    assert!(!part_path_exists(&out));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn mux_av_tracks_auto_falls_back_to_ffmpeg_when_python_fails() {
    // Invalid inputs make the pure-Rust muxer fail; the auto backend must then
    // fall through to ffmpeg (which is missing here, so the fallback is proven
    // by the ffmpeg-specific error message rather than the muxer error).
    let dir = temp_dir("auto-fallback");
    let video = dir.join("v.mp4");
    let audio = dir.join("a.m4a");
    fs::write(&video, b"v").unwrap();
    fs::write(&audio, b"a").unwrap();
    let out = dir.join("out.mp4");
    let error = mux_av_tracks(
        &video,
        &audio,
        &out,
        &MuxTracksOptions {
            muxer: "auto",
            ffmpeg_bin: "definitely-not-a-real-ffmpeg-binary",
            ..MuxTracksOptions::default()
        },
    )
    .err()
    .expect("auto backend must fail when both muxers fail");
    let message = error.to_string();
    assert!(
        message.contains("ffmpeg is required to mux dual-track HLS media"),
        "python muxer error should have fallen back to ffmpeg: {message}"
    );
    assert!(!part_path_exists(&out));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn mux_av_tracks_refuses_overwrite_without_flag() {
    let dir = temp_dir("overwrite");
    let video = dir.join("v.mp4");
    let audio = dir.join("a.m4a");
    fs::write(
        &video,
        [build_init(1, 90000, b"vide", b"avc1"), build_fragment(1, &[(vec![1], 1024)], 0)].concat(),
    )
    .unwrap();
    fs::write(
        &audio,
        [build_init(1, 44100, b"soun", b"mp4a"), build_fragment(1, &[(vec![2], 2048)], 0)].concat(),
    )
    .unwrap();
    let out = dir.join("out.mp4");
    fs::write(&out, b"existing").unwrap();
    let error = mux_av_tracks(&video, &audio, &out, &MuxTracksOptions::default())
        .err()
        .expect("overwrite must be refused");
    assert!(error.to_string().contains("refusing to overwrite"));
    assert_eq!(fs::read(&out).unwrap(), b"existing");
    let _ = fs::remove_dir_all(&dir);
}

fn media_playlist_text(map_uri: &str, segment_uri: &str) -> String {
    format!(
        "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:10\n\
         #EXT-X-MAP:URI=\"{map_uri}\"\n#EXTINF:10,\n{segment_uri}\n#EXT-X-ENDLIST\n"
    )
}

#[test]
fn download_and_decrypt_dual_hls_merges_and_reports_info() {
    let dir = temp_dir("dual-hls");
    let init_video = fixture("init_video.bin");
    let init_audio = fixture("init.bin");
    let segment = fixture("segment.bin");
    let http = MockHttp::new()
        .route("https://cdn.example/video/init.mp4", init_video.clone())
        .route("https://cdn.example/video/vseg.m4s", segment.clone())
        .route("https://cdn.example/audio/init.mp4", init_audio.clone())
        .route("https://cdn.example/audio/aseg.m4s", segment.clone());
    let video_media = parse_media(&media_playlist_text("init.mp4", "vseg.m4s")).unwrap();
    let audio_media = parse_media(&media_playlist_text("init.mp4", "aseg.m4s")).unwrap();
    let out = dir.join("out.mp4");
    let (path, info) = download_and_decrypt_dual_hls(
        &http,
        &video_media,
        "https://cdn.example/video/",
        &key(),
        &audio_media,
        "https://cdn.example/audio/",
        &key(),
        &out,
        &DualHlsOptions::default(),
    )
    .unwrap();
    assert_eq!(path, out);
    assert_eq!(info.video_segments, 1);
    assert_eq!(info.audio_segments, 1);
    assert!(info.video_bytes > 0);
    assert!(info.audio_bytes > 0);
    assert_eq!(info.total_bytes, fs::metadata(&out).unwrap().len());
    assert!(info.faststart);
    assert_eq!(info.muxer, "python");

    let data = fs::read(&out).unwrap();
    let ids = trak_ids(&moov_of(&data));
    assert_eq!(ids, vec![1, 2]);
    assert!(fragment_track_ids(&data).contains(&1));
    assert!(fragment_track_ids(&data).contains(&2));

    // The temp directory next to the target is cleaned up.
    let leftovers: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .filter_map(|entry| entry.ok())
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("reprise_dual_hls_")
        })
        .collect();
    assert!(leftovers.is_empty(), "temp dirs left behind: {leftovers:?}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn download_and_decrypt_dual_hls_reports_resolved_muxer_for_auto() {
    let dir = temp_dir("dual-hls-auto");
    let init_video = fixture("init_video.bin");
    let init_audio = fixture("init.bin");
    let segment = fixture("segment.bin");
    let http = MockHttp::new()
        .route("https://cdn.example/video/init.mp4", init_video.clone())
        .route("https://cdn.example/video/vseg.m4s", segment.clone())
        .route("https://cdn.example/audio/init.mp4", init_audio.clone())
        .route("https://cdn.example/audio/aseg.m4s", segment.clone());
    let video_media = parse_media(&media_playlist_text("init.mp4", "vseg.m4s")).unwrap();
    let audio_media = parse_media(&media_playlist_text("init.mp4", "aseg.m4s")).unwrap();
    let out = dir.join("out.mp4");
    let (_path, info) = download_and_decrypt_dual_hls(
        &http,
        &video_media,
        "https://cdn.example/video/",
        &key(),
        &audio_media,
        "https://cdn.example/audio/",
        &key(),
        &out,
        &DualHlsOptions {
            muxer: "auto",
            ..DualHlsOptions::default()
        },
    )
    .unwrap();
    assert_eq!(info.muxer, "auto");
    let _ = fs::remove_dir_all(&dir);
}