//! Mirrors hiro/tests/test_alac_repair.py hermetic tests (the ffmpeg-gated
//! decoder-vs-ffmpeg tests are skipped here). Fixture builders replicate
//! hiro/tests/test_alac_repair.py _make_escape_packet / _build_alac_stsd /
//! _build_classic_mp4 / _build_fmp4 / _BitWriter / _encode_rice_scalar.

use reprise_crypto::alac_repair::{
    decode_alac_packet, decode_packet_bits, decode_rice_block, escape_frame_ok,
    extract_package_info, format_alac_broken_tag, is_chunk_size_signature, repair_alac_bytes,
    repair_alac_file, scan_alac_bytes, scan_alac_file, AlacBrokenRef, AlacConfig, BitReader,
    BrokenTagOptions, RepairParams, MAX_ALAC_BROKEN_FRAMES,
};

// ---------------------------------------------------------------------------
// Box / fixture builders
// ---------------------------------------------------------------------------

fn box_(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + payload.len());
    out.extend_from_slice(&((8 + payload.len()) as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(payload);
    out
}

fn u32be(v: u32) -> Vec<u8> {
    v.to_be_bytes().to_vec()
}

/// Encode a valid ALAC escape packet (END=111 + zero padding).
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

fn build_alac_stsd(frame_len: u32, bits: u32, channels: u32, sample_rate: u32) -> Vec<u8> {
    let mut cfg = Vec::new();
    cfg.extend_from_slice(&frame_len.to_be_bytes()); // I frame_length
    cfg.push(0); // B compatible_version
    cfg.push(bits as u8); // B bit_depth
    cfg.push(40); // B pb
    cfg.push(10); // B mb
    cfg.push(14); // B kb
    cfg.push(channels as u8); // B channels
    cfg.extend_from_slice(&255u16.to_be_bytes()); // H max_run
    let mfb = frame_len * channels * (bits / 8) + 4;
    cfg.extend_from_slice(&mfb.to_be_bytes()); // I max_frame_bytes
    cfg.extend_from_slice(&0u32.to_be_bytes()); // I avg_bit_rate
    cfg.extend_from_slice(&sample_rate.to_be_bytes()); // I sample_rate
    let inner_alac = box_(b"alac", &[vec![0u8; 4], cfg].concat());
    let mut sample_entry_hdr = vec![0u8; 6];
    sample_entry_hdr.extend_from_slice(&1u16.to_be_bytes());
    sample_entry_hdr.extend(std::iter::repeat(0u8).take(20));
    let entry = box_(b"alac", &[sample_entry_hdr, inner_alac].concat());
    let stsd_payload = [vec![0u8; 4], u32be(1), entry].concat();
    box_(b"stsd", &stsd_payload)
}

#[allow(clippy::too_many_arguments)]
fn build_classic_mp4(
    packets: &[Vec<u8>],
    frame_len: u32,
    bits: u32,
    channels: u32,
    sample_rate: u32,
    leading_free: bool,
    use_co64: bool,
) -> Vec<u8> {
    let ftyp = box_(b"ftyp", b"M4A \0\0\0\0M4A isom");
    let free = if leading_free { box_(b"free", &vec![0u8; 24]) } else { Vec::new() };
    let skip = if leading_free { box_(b"skip", &vec![0u8; 8]) } else { Vec::new() };
    let stsd = build_alac_stsd(frame_len, bits, channels, sample_rate);
    let mut stsz_payload = vec![0u8; 8];
    stsz_payload.extend_from_slice(&(packets.len() as u32).to_be_bytes());
    for p in packets {
        stsz_payload.extend_from_slice(&(p.len() as u32).to_be_bytes());
    }
    let stsz = box_(b"stsz", &stsz_payload);
    let stsc = box_(
        b"stsc",
        &[vec![0u8; 4], u32be(1), u32be(1), u32be(packets.len() as u32), u32be(1)].concat(),
    );
    let mdat_payload: Vec<u8> = packets.concat();

    let build_moov = |mdat_data_offset: u64| -> Vec<u8> {
        let co = if use_co64 {
            let mut pl = vec![0u8; 4];
            pl.extend_from_slice(&1u32.to_be_bytes());
            pl.extend_from_slice(&mdat_data_offset.to_be_bytes());
            box_(b"co64", &pl)
        } else {
            let mut pl = vec![0u8; 4];
            pl.extend_from_slice(&1u32.to_be_bytes());
            pl.extend_from_slice(&(mdat_data_offset as u32).to_be_bytes());
            box_(b"stco", &pl)
        };
        let mut stbl = Vec::new();
        stbl.extend_from_slice(&stsd);
        stbl.extend_from_slice(&stsz);
        stbl.extend_from_slice(&stsc);
        stbl.extend_from_slice(&co);
        let stbl = box_(b"stbl", &stbl);
        let minf = box_(b"minf", &stbl);
        let mdia = box_(b"mdia", &minf);
        let tkhd = box_(
            b"tkhd",
            &[vec![0u8; 12], u32be(1), vec![0u8; 68]].concat(),
        );
        let trak = box_(b"trak", &[tkhd, mdia].concat());
        box_(b"moov", &trak)
    };

    let probe_moov = build_moov(0);
    let mdat_data_offset =
        (ftyp.len() + free.len() + skip.len() + probe_moov.len() + 8) as u64;
    let moov = build_moov(mdat_data_offset);
    let mdat = box_(b"mdat", &mdat_payload);
    [ftyp, free, skip, moov, mdat].concat()
}

fn build_fmp4(packets: &[Vec<u8>], frame_len: u32, bits: u32, channels: u32, sample_rate: u32) -> Vec<u8> {
    let ftyp = box_(b"ftyp", b"iso5\x00\x00\x00\x01iso5mp41");
    let stsd = build_alac_stsd(frame_len, bits, channels, sample_rate);
    let stbl = box_(b"stbl", &stsd);
    let minf = box_(b"minf", &stbl);
    let mdia = box_(b"mdia", &minf);
    let tkhd = box_(b"tkhd", &[vec![0u8; 12], u32be(1), vec![0u8; 68]].concat());
    let trak = box_(b"trak", &[tkhd, mdia].concat());
    let mut trex_pl = vec![0u8; 4];
    for v in [1u32, 1, frame_len, 0, 0] {
        trex_pl.extend_from_slice(&v.to_be_bytes());
    }
    let trex = box_(b"trex", &trex_pl);
    let mvex = box_(b"mvex", &trex);
    let moov = box_(b"moov", &[trak, mvex].concat());
    let tfhd = box_(b"tfhd", &[vec![0u8; 4], u32be(1)].concat());
    let sizes: Vec<u8> = packets
        .iter()
        .map(|p| (p.len() as u32).to_be_bytes().to_vec())
        .collect::<Vec<_>>()
        .concat();
    let trun_flags = 0x000201u32;
    let mut dummy_trun_pl = u32be(trun_flags);
    dummy_trun_pl.extend_from_slice(&(packets.len() as u32).to_be_bytes());
    dummy_trun_pl.extend_from_slice(&0u32.to_be_bytes());
    dummy_trun_pl.extend_from_slice(&sizes);
    let dummy_trun = box_(b"trun", &dummy_trun_pl);
    let dummy_traf = box_(b"traf", &[tfhd.as_slice(), dummy_trun.as_slice()].concat());
    let moof_size = box_(b"moof", &dummy_traf).len();
    let data_offset = (moof_size + 8) as i32;
    let mut trun_pl = u32be(trun_flags);
    trun_pl.extend_from_slice(&(packets.len() as u32).to_be_bytes());
    trun_pl.extend_from_slice(&data_offset.to_be_bytes());
    trun_pl.extend_from_slice(&sizes);
    let trun = box_(b"trun", &trun_pl);
    let moof_traf = box_(b"traf", &[tfhd.as_slice(), trun.as_slice()].concat());
    let moof = box_(b"moof", &moof_traf);
    let mdat = box_(b"mdat", &packets.concat());
    [ftyp, moov, moof, mdat].concat()
}

// ---------------------------------------------------------------------------
// BitWriter / rice scalar encoder (test helpers)
// ---------------------------------------------------------------------------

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

fn encode_rice_scalar(bw: &mut BitWriter, coded: u64, k: u32, bps: u32) {
    if k == 0 {
        if coded == 0 {
            bw.write(0, 1);
            return;
        }
        bw.write(0b111111111, 9);
        bw.write(coded, bps);
        return;
    }
    if k == 1 {
        if coded <= 8 {
            for _ in 0..coded {
                bw.write(1, 1);
            }
            bw.write(0, 1);
            return;
        }
        bw.write(0b111111111, 9);
        bw.write(coded, bps);
        return;
    }
    let m = (1u64 << k) - 1;
    let q = coded / m;
    let b = coded % m;
    if q > 8 {
        bw.write(0b111111111, 9);
        bw.write(coded, bps);
        return;
    }
    for _ in 0..q {
        bw.write(1, 1);
    }
    bw.write(0, 1);
    if b == 0 {
        bw.write(0, k - 1);
    } else {
        let t = b + 1;
        bw.write(t >> 1, k - 1);
        bw.write(t & 1, 1);
    }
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

// ---------------------------------------------------------------------------
// Hermetic mono compressed fixture (real ffmpeg-encoded SCE frame)
// ---------------------------------------------------------------------------

const FIXTURE_MONO_HEX: &str = "000010000001000000130c0136016600a200b000f9ff09ff1866f4e7fc9167fc9ba5913434b3a7fc09ff56184cd30eca9c2a987ba68e3a7a0c5d35b37b036dadeadf6c5459661abf8ab397119696b6d2ed17985b5ed331a636b0d213291ea950115bd41edf12e8cb26c9db4a72238a916920092adec4f8d5e92ca10f75e962af75ae698e301c5bc7ba22dd9378c31fc812eb6b09c8aa615b6b2df83961d216c23e276ba2680620117536e43abad729c0dcda507e068f928f26d8ad65eba9f78c99580d3b9ece9cbe9c43ac07fdc2b012ed507ccf5704b1cb34f3eba7e5f704bd8b91a5c6d9533c9571ec8f49f0717628ea0710d9f0";

const FIXTURE_MONO_PCM: [i64; 128] = [
    3123, 2535, -2118, 2129, 2429, 2352, 2247, 2437, -193, 5513, 4519, 2065, 4973, 6447, 5441,
    1209, 5932, 2414, 2322, 3492, 6223, 2199, 7730, 8574, 4476, 5862, 9222, 4855, 8361, 6673,
    4174, 5950, 4106, 5723, 9508, 8506, 6270, 6238, 10385, 7704, 6479, 5965, 9899, 10370, 9425,
    11415, 11908, 8918, 7053, 11487, 11499, 10308, 10085, 6453, 12517, 6878, 8454, 7406, 12436,
    11894, 8441, 9861, 13064, 8788, 10636, 9427, 6826, 12778, 7752, 10075, 7199, 9739, 11196,
    10642, 12530, 7353, 7574, 7627, 6496, 12069, 5934, 7018, 5326, 9306, 10060, 7093, 5846, 6499,
    8172, 9003, 6774, 7653, 4466, 3769, 6640, 7384, 3585, 9008, 5590, 6950, 2859, 7598, 2125,
    3712, 4325, 5280, 3299, 6833, 4334, 476, 4886, 5917, 3169, -537, -728, 2361, 4804, -1069,
    3225, -1525, -588, -2256, -2333, 1202, 358, -1340, -2995, -851,
];

fn hex_to_bytes(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[test]
fn compressed_frame_returns_none() {
    let pkt = [0x20u8, 0x00, 0x00, 0x11, 0x22, 0x33];
    assert_eq!(escape_frame_ok(&pkt, 4096, 2, 16), None);
}

#[test]
fn valid_16bit_and_24bit_escape_frames() {
    let l16 = vec![100i64; 4096];
    let r16 = vec![-200i64; 4096];
    let p16 = make_escape_packet(&l16, Some(&r16), 16, 4096);
    assert_eq!(p16.len(), 16388);
    assert_eq!(p16[p16.len() - 1], 0xC0);
    assert_eq!(escape_frame_ok(&p16, 4096, 2, 16), Some(true));

    let l24 = vec![100000i64; 4096];
    let r24 = vec![-200000i64; 4096];
    let p24 = make_escape_packet(&l24, Some(&r24), 24, 4096);
    assert_eq!(p24.len(), 24580);
    assert_eq!(p24[p24.len() - 1], 0xC0);
    assert_eq!(escape_frame_ok(&p24, 4096, 2, 24), Some(true));
}

#[test]
fn valid_partial_escape_frame() {
    let l = vec![10i64, 20, 30, 40];
    let r = vec![-10i64, -20, -30, -40];
    let p = make_escape_packet(&l, Some(&r), 16, 4096);
    assert_eq!(escape_frame_ok(&p, 4096, 2, 16), Some(true));
}

#[test]
fn corrupted_chunk_size_and_invisible_end_tag_detected() {
    let l = vec![100i64; 4096];
    let r = vec![-200i64; 4096];
    let mut p16 = make_escape_packet(&l, Some(&r), 16, 4096);
    let tail = p16.len() - 4;
    p16[tail..].copy_from_slice(&hex_to_bytes("50800000"));
    assert_eq!(escape_frame_ok(&p16, 4096, 2, 16), Some(false));
    assert!(is_chunk_size_signature(&p16[tail..], Some(16)));

    // Invisible corruption: END=111 preserved but non-zero padding.
    let l24 = vec![1000i64; 4096];
    let r24 = vec![2000i64; 4096];
    let mut p24 = make_escape_packet(&l24, Some(&r24), 24, 4096);
    let t24 = p24.len() - 4;
    p24[t24..].copy_from_slice(&hex_to_bytes("005f2dfd"));
    assert_eq!(escape_frame_ok(&p24, 4096, 2, 24), Some(false));
    assert!(!is_chunk_size_signature(&p24[t24..], Some(24)));
    assert!(is_chunk_size_signature(&hex_to_bytes("10600000"), Some(24)));
    assert!(is_chunk_size_signature(&hex_to_bytes("10800000"), Some(24)));
}

#[test]
fn classic_mp4_with_leading_free_and_co64() {
    let (l, r) = synth_stereo_sine(512, 12000.0);
    let mut p0 = make_escape_packet(&l[..256], Some(&r[..256]), 16, 256);
    let p1 = make_escape_packet(&l[256..], Some(&r[256..]), 16, 256);
    let tail = p0.len() - 4;
    p0[tail..].copy_from_slice(&hex_to_bytes("50800000"));
    for use_co64 in [false, true] {
        let mp4 = build_classic_mp4(&[p0.clone(), p1.clone()], 256, 16, 2, 44100, true, use_co64);
        let scan = scan_alac_bytes(&mp4).unwrap();
        assert_eq!(scan.container_kind, "mp4");
        assert_eq!(scan.total_frames, 2);
        assert_eq!(scan.escape_frames, 2);
        assert_eq!(scan.damaged_frames.len(), 1);
        let dmg = &scan.damaged_frames[0];
        assert_eq!(dmg.frame_index, 0);
        assert!(dmg.chunk_size_match);
        assert!(!dmg.invisible_to_end_check);
        let (lo, hi) = dmg.l_anchor_range.unwrap();
        assert!(lo <= l[255]);
        assert!(l[255] <= hi);
    }
}

#[test]
fn fmp4_16bit_repair_recovers_last_sample() {
    let (l, r) = synth_stereo_sine(1024, 15000.0);
    let p0_clean = make_escape_packet(&l[..512], Some(&r[..512]), 16, 512);
    let p1_clean = make_escape_packet(&l[512..], Some(&r[512..]), 16, 512);
    let mut p0_bad = p0_clean.clone();
    let tail = p0_bad.len() - 4;
    p0_bad[tail..].copy_from_slice(&hex_to_bytes("50800000"));
    let fmp4 = build_fmp4(&[p0_bad, p1_clean], 512, 16, 2, 44100);

    let params = RepairParams {
        order: 8,
        half_window: 200,
        ..Default::default()
    };
    let (repaired, report) = repair_alac_bytes(&fmp4, &params).unwrap();
    assert_eq!(report.container_kind, "fmp4");
    assert_eq!(report.damaged_count, 1);
    assert_eq!(report.repaired_count, 1);
    let rec = &report.records[0];
    assert_eq!(rec.method, "16bit_anchored_bruteforce_var2");
    assert!(!rec.bit_perfect);
    assert!(rec.candidates_evaluated > 128);
    assert_eq!(rec.new_tail4[rec.new_tail4.len() - 1], 0xC0);
    assert!((rec.repaired_l - l[511]).abs() < 15);
    assert!((rec.repaired_r.unwrap_or(0) - r[511]).abs() < 25);
    let diff_bytes = fmp4
        .iter()
        .zip(repaired.iter())
        .filter(|(a, b)| a != b)
        .count();
    assert!(diff_bytes <= 4);
    let post_scan = scan_alac_bytes(&repaired).unwrap();
    assert_eq!(post_scan.damaged_frames.len(), 0);
}

#[test]
fn fmp4_24bit_invisible_damage_repair() {
    let (l, r) = synth_stereo_sine(1024, 4_000_000.0);
    let p0_clean = make_escape_packet(&l[..512], Some(&r[..512]), 24, 512);
    let p1_clean = make_escape_packet(&l[512..], Some(&r[512..]), 24, 512);
    let mut p0_bad = p0_clean.clone();
    let tail = p0_bad.len() - 4;
    p0_bad[tail..].copy_from_slice(&hex_to_bytes("005f2dfd"));
    let fmp4 = build_fmp4(&[p0_bad, p1_clean], 512, 24, 2, 48000);

    let scan = scan_alac_bytes(&fmp4).unwrap();
    assert_eq!(scan.damaged_frames.len(), 1);
    assert!(scan.damaged_frames[0].invisible_to_end_check);
    assert_eq!(scan.damaged_frames[0].corrupted_l, Some(l[511]));

    let params = RepairParams {
        order: 8,
        half_window: 200,
        ..Default::default()
    };
    let (_repaired, report) = repair_alac_bytes(&fmp4, &params).unwrap();
    let rec = &report.records[0];
    assert_eq!(rec.method, "24bit_var2_ar_interpolation");
    assert!(!rec.bit_perfect);
    assert_eq!(rec.repaired_l, l[511]);
    let rr = rec.repaired_r.unwrap();
    assert_eq!(rr < 0, r[511] < 0);
    assert!((rr - r[511]).abs() < 5000);
    assert_eq!(scan_alac_bytes(&repaired_bytes(&fmp4, &params)).unwrap().damaged_frames.len(), 0);
}

fn repaired_bytes(data: &[u8], params: &RepairParams) -> Vec<u8> {
    repair_alac_bytes(data, params).unwrap().0
}

#[test]
fn clean_file_unchanged_and_file_api_works() {
    let (l, r) = synth_stereo_sine(256, 5000.0);
    let p0 = make_escape_packet(&l, Some(&r), 16, 256);
    let mp4 = build_classic_mp4(&[p0], 256, 16, 2, 44100, true, false);
    let (out, report) = repair_alac_bytes(&mp4, &RepairParams::default()).unwrap();
    assert_eq!(out, mp4);
    assert_eq!(report.damaged_count, 0);
    assert_eq!(report.repaired_count, 0);

    // Damaged single-frame file (no right context).
    let (l2, r2) = synth_stereo_sine(256, 5000.0);
    let mut p0_bad = make_escape_packet(&l2, Some(&r2), 16, 256);
    let tail = p0_bad.len() - 4;
    p0_bad[tail..].copy_from_slice(&hex_to_bytes("10600000"));
    let mp4_bad = build_classic_mp4(&[p0_bad], 256, 16, 2, 44100, true, false);

    let dir = std::env::temp_dir().join(format!("reprise_alac_test_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("in.m4a");
    let dst = dir.join("out.m4a");
    std::fs::write(&src, &mp4_bad).unwrap();
    let params = RepairParams {
        order: 6,
        half_window: 100,
        ..Default::default()
    };
    let rep = repair_alac_file(&src, Some(&dst), &params).unwrap();
    assert_eq!(rep.repaired_count, 1);
    let post = scan_alac_file(&dst).unwrap();
    assert_eq!(post.damaged_frames.len(), 0);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn missing_moov_raises() {
    let ftyp_only = box_(b"ftyp", b"M4A \0\0\0\0");
    assert!(scan_alac_bytes(&ftyp_only).is_err());
}

#[test]
fn mono_compressed_decoder_fixture() {
    let cfg = AlacConfig {
        frame_length: 4096,
        compatible_version: 0,
        bit_depth: 16,
        pb: 40,
        mb: 10,
        kb: 14,
        channels: 1,
        max_run: 0,
        max_frame_bytes: 8196,
        avg_bit_rate: 705600,
        sample_rate: 44100,
    };
    let pkt = hex_to_bytes(FIXTURE_MONO_HEX);
    let (left, right) = decode_alac_packet(&pkt, &cfg).unwrap();
    assert!(right.is_empty());
    assert_eq!(left, FIXTURE_MONO_PCM.to_vec());
    let (_l, _r, end_bit) = decode_packet_bits(&pkt, &cfg).unwrap();
    assert!(pkt.len() * 8 - end_bit <= 10);
}

fn build_post_zrun_trigger_bits(bps: u32, trigger_coded: u64, next_coded: u64, next_k: u32) -> Vec<u8> {
    let mut bw = BitWriter::new();
    encode_rice_scalar(&mut bw, 0, 1, bps);
    encode_rice_scalar(&mut bw, 1, 4, 16);
    encode_rice_scalar(&mut bw, trigger_coded, 1, bps);
    encode_rice_scalar(&mut bw, next_coded, next_k, bps);
    bw.to_bytes()
}

#[test]
fn rice_clamp_regression() {
    // coded=0xFFFF (val=0x10000) must NOT clamp history -> k=12 recovers 2500.
    let bw16 = build_post_zrun_trigger_bits(16, 0xFFFF, 5000, 12);
    let mut br = BitReader::new(&bw16);
    let got16 = decode_rice_block(&mut br, 4, 16, 40, 14, 10);
    assert_eq!(got16, vec![0, 0, -32768, 2500]);

    let bw24 = build_post_zrun_trigger_bits(24, 0xFFFF, 5000, 12);
    let mut br = BitReader::new(&bw24);
    let got24 = decode_rice_block(&mut br, 4, 24, 40, 14, 10);
    assert_eq!(got24, vec![0, 0, 32768, 2500]);

    // Contrast: coded=0x10000 (> 0xFFFF) MUST clamp history=0xFFFF -> k=7.
    let bw_clamp = build_post_zrun_trigger_bits(24, 0x10000, 200, 7);
    let mut br = BitReader::new(&bw_clamp);
    let got_clamp = decode_rice_block(&mut br, 4, 24, 40, 14, 10);
    assert_eq!(got_clamp, vec![0, 0, -32769, 100]);
}

#[test]
fn compressed_mono_packet_decodes_post_zrun_exact() {
    let mut bw = BitWriter::new();
    bw.write(0, 3); // SCE tag
    bw.write(0, 4); // inst
    bw.write(0, 12); // unused
    bw.write(1, 1); // has_size
    bw.write(0, 2); // extra_bytes
    bw.write(0, 1); // is_uncompressed
    bw.write(4, 32); // num_samples = 4
    bw.write(0, 8); // mix_bits
    bw.write(0, 8); // mix_res
    bw.write(0, 4); // pt
    bw.write(0, 4); // qs
    bw.write(4, 3); // rm=4 -> rice_mod = (4*40)/4 = 40
    bw.write(0, 5); // od=0
    encode_rice_scalar(&mut bw, 0, 1, 16);
    encode_rice_scalar(&mut bw, 1, 4, 16);
    encode_rice_scalar(&mut bw, 0xFFFF, 1, 16);
    encode_rice_scalar(&mut bw, 5000, 12, 16);
    let expected_end_bit = bw.bits.len();
    bw.write(0b111, 3);
    let pkt = bw.to_bytes();

    let cfg = AlacConfig {
        frame_length: 4096,
        compatible_version: 0,
        bit_depth: 16,
        pb: 40,
        mb: 10,
        kb: 14,
        channels: 1,
        max_run: 0,
        max_frame_bytes: 1024,
        avg_bit_rate: 705600,
        sample_rate: 44100,
    };
    let (left, right, end_bit) = decode_packet_bits(&pkt, &cfg).unwrap();
    assert!(right.is_empty());
    assert_eq!(left, vec![0, 0, -32768, 2500]);
    assert_eq!(end_bit, expected_end_bit);
    assert_eq!(
        decode_alac_packet(&pkt, &cfg).unwrap().0,
        vec![0, 0, -32768, 2500]
    );
}

#[test]
fn extract_package_info_cases() {
    // mvhd creation time for 2024-05-12T08:30:00Z in Mac-epoch seconds.
    let mac_secs: u64 = 3_798_347_400;
    // (version, creation, swre payload or None, want_time, want_pkg)
    struct Case {
        ver: u8,
        creation: u64,
        swre: Option<Vec<u8>>,
        want_time: &'static str,
        want_pkg: &'static str,
    }
    let cases = vec![
        Case {
            ver: 0,
            creation: mac_secs,
            swre: Some(b"\x00\x00\x00\x00\x55\xc4Apple Core Media 1.25.36.42\x00".to_vec()),
            want_time: "2024-05-12T08:30:00Z",
            want_pkg: "Apple Core Media 1.25.36.42",
        },
        Case {
            ver: 1,
            creation: mac_secs,
            swre: Some(b"\x55\xc41.25.36.42".to_vec()),
            want_time: "2024-05-12T08:30:00Z",
            want_pkg: "1.25.36.42",
        },
        Case {
            ver: 0,
            creation: 0,
            swre: Some(b"ApplePackager 2.0\x00".to_vec()),
            want_time: "",
            want_pkg: "ApplePackager 2.0",
        },
        Case {
            ver: 0,
            creation: mac_secs,
            swre: None,
            want_time: "2024-05-12T08:30:00Z",
            want_pkg: "",
        },
        Case {
            ver: 0,
            creation: 0,
            swre: Some(b"\x00\x00\x00\x00\x55\xc4\xff\xfe".to_vec()),
            want_time: "",
            want_pkg: "",
        },
    ];
    for case in cases {
        let mvhd = if case.ver == 1 {
            let mut pl = vec![1u8, 0, 0, 0];
            pl.extend_from_slice(&case.creation.to_be_bytes());
            pl.extend(std::iter::repeat(0u8).take(20));
            box_(b"mvhd", &pl)
        } else {
            let mut pl = vec![0u8, 0, 0, 0];
            pl.extend_from_slice(&(case.creation as u32).to_be_bytes());
            pl.extend(std::iter::repeat(0u8).take(12));
            box_(b"mvhd", &pl)
        };
        let children = match &case.swre {
            Some(sw) => [mvhd, box_(b"udta", &box_(b"swre", sw))].concat(),
            None => mvhd,
        };
        let moov = box_(b"moov", &children);
        let info = extract_package_info(&moov);
        assert_eq!(info.packaged_at, case.want_time);
        assert_eq!(info.packager, case.want_pkg);
    }
}

#[test]
fn format_alac_broken_tag_matches_amdl_contract() {
    let cfg = AlacConfig {
        frame_length: 4096,
        compatible_version: 0,
        bit_depth: 16,
        pb: 40,
        mb: 10,
        kb: 14,
        channels: 2,
        max_run: 255,
        max_frame_bytes: 16388,
        avg_bit_rate: 0,
        sample_rate: 44100,
    };
    let checked: i64 = 1_797_368_100; // 2026-12-15T20:55:00Z

    assert_eq!(
        format_alac_broken_tag(None, &BrokenTagOptions {
            checked_at_unix: Some(checked),
            ..Default::default()
        }),
        ""
    );
    assert_eq!(
        format_alac_broken_tag(
            Some(AlacBrokenRef::Scan(&reprise_crypto::alac_repair::ScanResult {
                config: cfg,
                container_kind: "mp4".into(),
                total_frames: 10,
                escape_frames: 1,
                damaged_frames: vec![],
                packaged_at: String::new(),
                packager: String::new(),
            })),
            &BrokenTagOptions {
                checked_at_unix: Some(checked),
                ..Default::default()
            },
        ),
        ""
    );

    let damaged = vec![dummy_damaged(124, false), dummy_damaged(658, true)];
    let report_end_only = reprise_crypto::alac_repair::RepairReport {
        config: cfg,
        container_kind: "mp4".into(),
        total_frames: 2108,
        escape_frames: 25,
        damaged_count: 2,
        repaired_count: 2,
        records: vec![dummy_record(124, "end_tag_only"), dummy_record(658, "end_tag_only")],
        damaged_frames: damaged.clone(),
        packaged_at: "2024-01-01T00:00:00Z".into(),
        packager: "Apple;Pack=1.25".into(),
    };
    let got = format_alac_broken_tag(
        Some(AlacBrokenRef::Repair(&report_end_only)),
        &BrokenTagOptions {
            checked_at_unix: Some(checked),
            by: "amdl",
            ..Default::default()
        },
    );
    assert_eq!(
        got,
        "result=damaged; noEnd=1; hidden=1; oversize=0; frames=2108; escapes=25; \
         format=16/44100; bad=#124@11.517:noEnd,#658@61.115:hidden; \
         packaged=2024-01-01T00:00:00Z; packager=Apple Pack 1.25; \
         endTagRepair=on; checked=2026-12-15T20:55:00Z; by=amdl"
    );

    // Hiro VAR concealment.
    let report_concealed = reprise_crypto::alac_repair::RepairReport {
        records: vec![
            dummy_record(124, "16bit_anchored_bruteforce_var2"),
            dummy_record(658, "16bit_anchored_bruteforce_var2"),
        ],
        ..report_end_only.clone()
    };
    let got_hiro = format_alac_broken_tag(
        Some(AlacBrokenRef::Repair(&report_concealed)),
        &BrokenTagOptions {
            checked_at_unix: Some(checked),
            ..Default::default()
        },
    );
    assert!(got_hiro.contains("endTagRepair=on; conceal=on; checked=2026-12-15T20:55:00Z; by=hiro"));

    // Scan-only emits endTagRepair=off without conceal=on.
    let scan_only = reprise_crypto::alac_repair::ScanResult {
        config: cfg,
        container_kind: "mp4".into(),
        total_frames: 2108,
        escape_frames: 25,
        damaged_frames: damaged,
        packaged_at: "2024-01-01T00:00:00Z".into(),
        packager: "Apple;Pack=1.25".into(),
    };
    let got_scan = format_alac_broken_tag(
        Some(AlacBrokenRef::Scan(&scan_only)),
        &BrokenTagOptions {
            checked_at_unix: Some(checked),
            ..Default::default()
        },
    );
    assert!(got_scan.contains("endTagRepair=off; checked=2026-12-15T20:55:00Z; by=hiro"));
    assert!(!got_scan.contains("conceal=on"));

    // >50 damaged frames truncates bad= with ",…".
    let many: Vec<_> = (0..(MAX_ALAC_BROKEN_FRAMES + 10)).map(|i| dummy_damaged(i as u32, false)).collect();
    let cfg48 = AlacConfig {
        bit_depth: 24,
        max_frame_bytes: 24580,
        sample_rate: 48000,
        ..cfg
    };
    let got_many = format_alac_broken_tag(
        Some(AlacBrokenRef::Scan(&reprise_crypto::alac_repair::ScanResult {
            config: cfg48,
            container_kind: "mp4".into(),
            total_frames: 100,
            escape_frames: 60,
            damaged_frames: many,
            packaged_at: String::new(),
            packager: String::new(),
        })),
        &BrokenTagOptions {
            end_tag_repaired: Some(true),
            checked_at_unix: Some(checked),
            ..Default::default()
        },
    );
    assert!(got_many.contains("noEnd=60; hidden=0; oversize=0;"));
    assert!(got_many.contains(",\u{2026}; endTagRepair=on;"));
}

fn dummy_damaged(frame_index: u32, invisible: bool) -> reprise_crypto::alac_repair::DamagedFrame {
    reprise_crypto::alac_repair::DamagedFrame {
        frame_index,
        offset: 0,
        size: 16388,
        bit_depth: 16,
        channels: 2,
        sample_rate: 44100,
        sample_count: 4096,
        tail4: if invisible {
            vec![0x00, 0x5f, 0x2d, 0xfd]
        } else {
            vec![0x50, 0x80, 0x00, 0x00]
        },
        tail4_le32: 0,
        escape_ok: false,
        chunk_size_match: !invisible,
        invisible_to_end_check: invisible,
        corrupted_l: Some(0),
        corrupted_r: Some(0),
        l_anchor_range: None,
        r_sign_bit: None,
    }
}

fn dummy_record(frame_index: u32, method: &'static str) -> reprise_crypto::alac_repair::FrameRepairRecord {
    reprise_crypto::alac_repair::FrameRepairRecord {
        frame_index,
        offset: 0,
        size: 16388,
        bit_depth: 16,
        method,
        bit_perfect: false,
        corrupted_l: 0,
        corrupted_r: Some(0),
        repaired_l: 0,
        repaired_r: Some(0),
        old_tail4: vec![0x50, 0x80, 0x00, 0x00],
        new_tail4: vec![0x00, 0x00, 0x01, 0xC0],
        channel_correlation: 0.0,
        candidates_evaluated: 0,
        cost_before: 0.0,
        cost_after: 0.0,
        elapsed_ms: 0.1,
    }
}