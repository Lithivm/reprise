//! Mirrors hiro/tests/test_mux.py SyntheticMuxTests (the ffmpeg-gated
//! RealMuxIntegrationTests are skipped here). Builders replicate
//! hiro/tests/test_defrag.py build_init / build_fragment.

use reprise_crypto::defrag::trak_track_id;
use reprise_crypto::media::iter_boxes;
use reprise_crypto::mux::{build_merged_moov, mux_av_fmp4_files, mux_mv, split_init_fragments};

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
        let mut body = vec![0x0003_01u32.to_be_bytes(), (samples.len() as u32).to_be_bytes(), data_offset.to_be_bytes()].concat();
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
    let mut ids = Vec::new();
    let boxes = iter_boxes(moov, 0, moov.len()).unwrap();
    let moov_box = &boxes[0];
    for b in iter_boxes(moov, moov_box.payload_start(), moov_box.end()).unwrap() {
        if b.kind == *b"trak" {
            ids.push(trak_track_id(&moov[b.start..b.end()]));
        }
    }
    ids
}

fn trex_count(moov: &[u8]) -> usize {
    let boxes = iter_boxes(moov, 0, moov.len()).unwrap();
    let moov_box = &boxes[0];
    for b in iter_boxes(moov, moov_box.payload_start(), moov_box.end()).unwrap() {
        if b.kind == *b"mvex" {
            return iter_boxes(moov, b.payload_start(), b.end())
                .unwrap()
                .iter()
                .filter(|c| c.kind == *b"trex")
                .count();
        }
    }
    0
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

fn fixtures() -> (Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>) {
    let vinit = build_init(1, 90000, b"vide", b"avc1");
    let ainit = build_init(1, 44100, b"soun", b"mp4a");
    let vfrag = build_fragment(1, &(vec![vec![1, 2, 3, 4], vec![5, 6]].into_iter().zip([3750u32, 3750]).collect::<Vec<_>>()), 0);
    let afrag = build_fragment(1, &(vec![vec![7, 8, 9]].into_iter().zip([1024u32]).collect::<Vec<_>>()), 0);
    (vinit, ainit, vfrag, afrag)
}

#[test]
fn mux_mv_renumbers_and_merges_tracks() {
    let (vinit, ainit, vfrag, afrag) = fixtures();
    let out = mux_mv(&vinit, &ainit, &[vfrag], &[afrag], 1, 2).unwrap();
    let types = top_types(&out);
    assert_eq!(types[0], *b"ftyp");
    assert_eq!(types.iter().filter(|t| **t == *b"moof").count(), 2);
    assert_eq!(types.iter().filter(|t| **t == *b"mdat").count(), 2);
    let moov = moov_of(&out);
    assert_eq!(trak_ids(&moov), vec![1, 2]);
    assert_eq!(trex_count(&moov), 2);
}

#[test]
fn fragments_interleaved_video_then_audio_on_tie() {
    let (vinit, ainit, vfrag, afrag) = fixtures();
    let out = mux_mv(&vinit, &ainit, &[vfrag], &[afrag], 1, 2).unwrap();
    assert_eq!(fragment_track_ids(&out), vec![1, 2]);
}

#[test]
fn build_merged_moov_reports_track_ids_and_timescales() {
    let (vinit, ainit, _vfrag, _afrag) = fixtures();
    let merged = build_merged_moov(&vinit, &ainit, 1, 2).unwrap();
    assert_eq!(&merged.ftyp[4..8], b"ftyp");
    assert_eq!(merged.video_track_id, 1);
    assert_eq!(merged.audio_track_id, 1);
    assert!(merged.video_timescale > 0);
    assert!(merged.audio_timescale > 0);
}

#[test]
fn split_init_fragments_separates_init_and_moof_mdat() {
    let vinit = build_init(1, 90000, b"vide", b"avc1");
    let frag = build_fragment(1, &(vec![vec![9, 9]].into_iter().zip([100u32]).collect::<Vec<_>>()), 0);
    // A synthetic fragmented file is the init segment (ftyp+moov) followed by a fragment.
    let mut file = vinit.clone();
    file.extend_from_slice(&frag);
    let (init, frags) = split_init_fragments(&file).unwrap();
    assert_eq!(init.len(), vinit.len());
    assert_eq!(frags.len(), 1);
    assert_eq!(frags[0], frag);
}

#[test]
fn mux_av_fmp4_files_writes_merged_output() {
    let (vinit, ainit, vfrag, afrag) = fixtures();
    let dir = std::env::temp_dir().join(format!("reprise_mux_test_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let vpath = dir.join("v.mp4");
    let apath = dir.join("a.m4a");
    let out = dir.join("mux.mp4");
    let mut vfile = vinit.clone();
    vfile.extend_from_slice(&vfrag);
    let mut afile = ainit.clone();
    afile.extend_from_slice(&afrag);
    std::fs::write(&vpath, &vfile).unwrap();
    std::fs::write(&apath, &afile).unwrap();

    let counts = mux_av_fmp4_files(&vpath, &apath, &out, 1, 2, Some(&dir)).unwrap();
    assert_eq!(counts.video_fragments, 1);
    assert_eq!(counts.audio_fragments, 1);
    let out_bytes = std::fs::read(&out).unwrap();
    let types = top_types(&out_bytes);
    assert_eq!(types[0], *b"ftyp");
    assert_eq!(types.iter().filter(|t| **t == *b"moof").count(), 2);
    let moov = moov_of(&out_bytes);
    assert_eq!(trak_ids(&moov), vec![1, 2]);

    std::fs::remove_dir_all(&dir).ok();
}