//! mp4stream tests mirroring hiro's tests/test_mp4stream.py.

use std::fs;
use std::path::PathBuf;

use reprise_crypto::mp4stream::{
    iter_boxes, parse_boxes, resume_offset, StreamingMP4Parser,
};

fn box_of(kind: &[u8; 4], payload: &[u8], largesize: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 + payload.len());
    if largesize {
        out.extend_from_slice(&1u32.to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(&(16u64 + payload.len() as u64).to_be_bytes());
    } else {
        out.extend_from_slice(&((8 + payload.len()) as u32).to_be_bytes());
        out.extend_from_slice(kind);
    }
    out.extend_from_slice(payload);
    out
}

fn uuid_box(usertype: &[u8; 16], payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(24 + payload.len());
    out.extend_from_slice(&((8 + 16 + payload.len()) as u32).to_be_bytes());
    out.extend_from_slice(b"uuid");
    out.extend_from_slice(usertype);
    out.extend_from_slice(payload);
    out
}

fn temp_path(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("reprise-mp4stream-{tag}-{}.part", std::process::id()))
}

#[test]
fn whole_parse_offsets_and_payloads() {
    let ftyp = box_of(b"ftyp", b"M4A \0\0\0\0M4A mp42isom", false);
    let moov = box_of(b"moov", b"moov-payload", false);
    let moof = box_of(b"moof", b"moof-payload", false);
    let mdat = box_of(b"mdat", &(b"media-data".repeat(10)), false);
    let mut data = ftyp.clone();
    data.extend_from_slice(&moov);
    data.extend_from_slice(&moof);
    data.extend_from_slice(&mdat);
    let events = parse_boxes(&data, true).unwrap();
    let kinds: Vec<[u8; 4]> = events.iter().map(|e| e.kind).collect();
    assert_eq!(kinds, vec![*b"ftyp", *b"moov", *b"moof", *b"mdat"]);
    assert_eq!(events[0].offset, 0);
    assert_eq!(events[1].offset, ftyp.len() as u64);
    assert_eq!(events[3].offset, (ftyp.len() + moov.len() + moof.len()) as u64);
    assert_eq!(events[1].payload, b"moov-payload");
    assert_eq!(events[3].size, mdat.len() as u64);
    assert_eq!(events.iter().map(|e| e.size).sum::<u64>() as usize, data.len());
    assert_eq!(events[3].payload, b"media-data".repeat(10));
}

#[test]
fn chunked_feeding_matches_whole() {
    let usertype: [u8; 16] = {
        let mut arr = [0u8; 16];
        arr.copy_from_slice(&(0..16u8).collect::<Vec<u8>>());
        arr
    };
    let mut data = box_of(b"ftyp", b"12345678", false);
    data.extend_from_slice(&box_of(b"moov", &(0..64u8).collect::<Vec<u8>>(), false));
    data.extend_from_slice(&uuid_box(&usertype, b"uuiddata"));
    data.extend_from_slice(&box_of(b"moof", &vec![b'm'; 33], true));
    data.extend_from_slice(&box_of(b"mdat", &vec![b'x'; 1000], false));
    let whole = parse_boxes(&data, true).unwrap();
    // 确定性分块（与 hiro 的随机分块等价覆盖）：1..37 循环步长
    let mut step = 1usize;
    let mut idx = 0usize;
    let mut parser = StreamingMP4Parser::new(true);
    let mut got = Vec::new();
    while idx < data.len() {
        let take = step.min(data.len() - idx);
        got.extend(parser.feed(&data[idx..idx + take]).unwrap());
        idx += take;
        step = step % 37 + 1;
    }
    got.extend(parser.finish().unwrap());
    assert_eq!(got, whole);
    // 逐字节喂入也必须一致
    let mut parser = StreamingMP4Parser::new(true);
    let mut got = Vec::new();
    for i in 0..data.len() {
        got.extend(parser.feed(&data[i..i + 1]).unwrap());
    }
    got.extend(parser.finish().unwrap());
    assert_eq!(got, whole);
}

#[test]
fn largesize_uuid_and_eof_boxes() {
    let payload = vec![b'L'; 50000];
    let events = parse_boxes(&box_of(b"mdat", &payload, true), true).unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].kind, *b"mdat");
    assert_eq!(events[0].header_size, 16);
    assert_eq!(events[0].size, 16 + payload.len() as u64);
    assert_eq!(events[0].payload, payload);

    let usertype: [u8; 16] = {
        let mut arr = [0u8; 16];
        arr.copy_from_slice(&(0..16u8).collect::<Vec<u8>>());
        arr
    };
    let events = parse_boxes(&uuid_box(&usertype, b"payload"), true).unwrap();
    assert_eq!(events[0].kind, *b"uuid");
    assert_eq!(events[0].header_size, 24);
    assert_eq!(events[0].usertype.as_deref(), Some(usertype.as_slice()));
    assert_eq!(events[0].payload, b"payload");

    // size=0 的 mdat 延伸到流末尾，仅在 finish 时发出
    let mut data = box_of(b"ftyp", b"head1234", false);
    let mut eof_mdat = vec![0u8; 4];
    eof_mdat.extend_from_slice(b"mdat");
    eof_mdat.extend_from_slice(b"tail-data");
    data.extend_from_slice(&eof_mdat);
    let mut parser = StreamingMP4Parser::new(true);
    let events = parser.feed(&data).unwrap();
    assert_eq!(events.iter().map(|e| e.kind).collect::<Vec<_>>(), vec![*b"ftyp"]);
    let events2 = parser.finish().unwrap();
    assert_eq!(events2.iter().map(|e| e.kind).collect::<Vec<_>>(), vec![*b"mdat"]);
    assert_eq!(events2[0].size, eof_mdat.len() as u64);
    assert_eq!(events2[0].payload, b"tail-data");
    assert!(parser.complete());
}

#[test]
fn next_box_offset_tracks_boundary() {
    let first = box_of(b"ftyp", b"12345678", false);
    let second = box_of(b"moov", &vec![b'a'; 40], false);
    let mut parser = StreamingMP4Parser::new(true);
    parser.feed(&first).unwrap();
    assert_eq!(parser.next_box_offset(), first.len() as u64);
    parser.feed(&second[..5]).unwrap();
    assert_eq!(parser.next_box_offset(), first.len() as u64);
    parser.feed(&second[5..]).unwrap();
    assert_eq!(parser.next_box_offset(), (first.len() + second.len()) as u64);
    parser.feed(&[0, 0, 0, 0x10]).unwrap();
    assert_eq!(parser.next_box_offset(), (first.len() + second.len()) as u64);

    let mut parser = StreamingMP4Parser::new(true);
    parser.feed(&[0, 0]).unwrap();
    assert_eq!(parser.next_box_offset(), 0);
}

#[test]
fn error_paths() {
    // 声明尺寸小于 header
    let mut bad = vec![0, 0, 0, 4];
    bad.extend_from_slice(b"mdat");
    assert!(parse_boxes(&bad, true).is_err());
    // finish 之后 feed 报错
    let mut parser = StreamingMP4Parser::new(true);
    parser.finish().unwrap();
    assert!(parser.feed(b"x").is_err());
}

#[test]
fn retain_payload_false_is_metadata_only() {
    let ftyp = box_of(b"ftyp", b"12345678", false);
    let mdat = box_of(b"mdat", &vec![b'z'; 100], false);
    let mut data = ftyp.clone();
    data.extend_from_slice(&mdat);
    let events = parse_boxes(&data, false).unwrap();
    assert!(events.iter().all(|e| e.payload.is_empty()));
    assert_eq!(
        events.iter().map(|e| e.size).collect::<Vec<_>>(),
        vec![ftyp.len() as u64, mdat.len() as u64]
    );
}

#[test]
fn iter_boxes_lazy_matches_parse_boxes() {
    let data = box_of(b"ftyp", b"12345678", false);
    let chunks: Vec<&[u8]> = vec![&data[..4], &data[4..]];
    let events: Vec<_> = iter_boxes(chunks, true).collect::<Result<Vec<_>, _>>().unwrap();
    assert_eq!(events, parse_boxes(&data, true).unwrap());
}

fn join(parts: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    for part in parts {
        out.extend_from_slice(part);
    }
    out
}

#[test]
fn resume_offset_boundaries() {
    let dir = std::env::temp_dir().join(format!("reprise-mp4stream-dir-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("stream.part");

    // 完整边界
    let first = box_of(b"ftyp", b"12345678", false);
    let second = box_of(b"moov", &vec![b'a'; 40], false);
    fs::write(&path, join(&[&first[..], &second[..]])).unwrap();
    assert_eq!(resume_offset(&path).unwrap(), (first.len() + second.len()) as u64);

    // 尾部残 box 回滚
    fs::write(&path, join(&[&first[..], &second[..], &[0u8, 0, 0, 5]])).unwrap();
    assert_eq!(resume_offset(&path).unwrap(), (first.len() + second.len()) as u64);

    // 截断 header 回滚
    fs::write(&path, join(&[&first[..], &[0u8, 0]])).unwrap();
    assert_eq!(resume_offset(&path).unwrap(), first.len() as u64);

    // largesize 边界
    let large = box_of(b"mdat", &vec![b'L'; 50000], true);
    fs::write(&path, join(&[&large[..], &[0xffu8, 0xff, 0xff]])).unwrap();
    assert_eq!(resume_offset(&path).unwrap(), large.len() as u64);

    // size=0 视为完整到 EOF
    let eof = join(&[&[0u8, 0, 0, 0], b"mdat", b"tail"]);
    fs::write(&path, &eof).unwrap();
    assert_eq!(resume_offset(&path).unwrap(), eof.len() as u64);

    // 空文件
    fs::write(&path, &[]).unwrap();
    assert_eq!(resume_offset(&path).unwrap(), 0);
    let _ = fs::remove_dir_all(&dir);
}