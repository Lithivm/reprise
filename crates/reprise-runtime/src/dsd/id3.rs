//! 最小 ID3v2.3/2.4 文本帧解析（供 DFF 的 'ID3 ' 块使用；DSF 由 lofty 原生解析）。
//!
//! 只提取资料库所需字段与封面存在性，保留零新依赖；帧头与文本编码按 ID3v2.3/2.4
//! 规范处理（v2.4 帧大小为 synchsafe，v2.3 为普通 u32 BE）。

#[derive(Debug, Default, PartialEq, Eq)]
pub struct DsdTags {
    pub title: String,
    pub artist: String,
    pub album_artist: String,
    pub album: String,
    pub genre: String,
    pub track_no: Option<u32>,
    pub disc_no: Option<u32>,
    pub year: Option<i32>,
    pub has_embedded_cover: bool,
    pub mb_release_id: Option<String>,
    pub mb_release_group_id: Option<String>,
}

fn synchsafe(b: &[u8]) -> Option<usize> {
    if b.len() < 4 || b.iter().any(|v| v & 0x80 != 0) {
        return None;
    }
    Some(((b[0] as usize) << 21) | ((b[1] as usize) << 14) | ((b[2] as usize) << 7) | (b[3] as usize))
}

fn decode_text(encoding: u8, bytes: &[u8]) -> String {
    match encoding {
        0 => bytes.iter().map(|&b| b as char).collect(),
        3 => String::from_utf8_lossy(bytes).into_owned(),
        1 | 2 => {
            let units: Vec<u16> = bytes
                .chunks_exact(2)
                .map(|c| {
                    if encoding == 1 {
                        u16::from_le_bytes([c[0], c[1]])
                    } else {
                        u16::from_be_bytes([c[0], c[1]])
                    }
                })
                .collect();
            // 跳过 UTF-16 BOM，按 UTF-16 码元解码（代理对按替换字符处理，足够标签文本）。
            let units = units
                .strip_prefix(&[0xFEFF])
                .or_else(|| units.strip_prefix(&[0xFFFE]))
                .unwrap_or(&units);
            units
                .iter()
                .filter_map(|&u| char::from_u32(u32::from(u)))
                .collect()
        }
        _ => String::new(),
    }
}

fn num_pair(text: &str) -> Option<u32> {
    text.split('/').next()?.trim().parse().ok()
}

fn non_empty(text: String) -> Option<String> {
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// 解析 ID3v2 标签字节；损坏或不支持版本时返回已解析部分（不 panic）。
pub fn parse_id3v2(bytes: &[u8]) -> DsdTags {
    let mut tags = DsdTags::default();
    if bytes.len() < 10 || &bytes[0..3] != b"ID3" {
        return tags;
    }
    let version = bytes[3];
    if version != 3 && version != 4 {
        return tags;
    }
    let flags = bytes[5];
    let Some(tag_size) = synchsafe(&bytes[6..10]) else {
        return tags;
    };
    let end = 10usize.saturating_add(tag_size).min(bytes.len());
    let mut p = 10usize;
    if flags & 0x40 != 0 && p + 4 <= end {
        // 扩展头长度（v2.3 为 u32 BE；v2.4 为 synchsafe），含自身 4 字节。
        let ext = if version == 4 {
            synchsafe(&bytes[p..p + 4]).unwrap_or(0)
        } else {
            u32::from_be_bytes(bytes[p..p + 4].try_into().unwrap()) as usize
        };
        p = p.saturating_add(ext).min(end);
    }
    while p + 10 <= end {
        let id = &bytes[p..p + 4];
        if id[0] == 0 {
            break;
        }
        let size = if version == 4 {
            synchsafe(&bytes[p + 4..p + 8])
        } else {
            Some(u32::from_be_bytes(bytes[p + 4..p + 8].try_into().unwrap()) as usize)
        };
        let Some(size) = size else {
            break;
        };
        let body = p + 10;
        let body_end = body.saturating_add(size).min(end);
        if body_end > body {
            let payload = &bytes[body..body_end];
            match id {
                b"APIC" | b"PIC " => tags.has_embedded_cover = true,
                b"TIT2" | b"TPE1" | b"TPE2" | b"TALB" | b"TCON" | b"TRCK" | b"TPOS"
                | b"TYER" | b"TDRC" => {
                    let encoding = payload.first().copied().unwrap_or(0);
                    let text = decode_text(encoding, payload.get(1..).unwrap_or(&[]));
                    match id {
                        b"TIT2" => tags.title = text.trim().to_owned(),
                        b"TPE1" => tags.artist = text.trim().to_owned(),
                        b"TPE2" => tags.album_artist = text.trim().to_owned(),
                        b"TALB" => tags.album = text.trim().to_owned(),
                        b"TCON" => tags.genre = text.trim().to_owned(),
                        b"TRCK" => tags.track_no = num_pair(&text),
                        b"TPOS" => tags.disc_no = num_pair(&text),
                        b"TYER" | b"TDRC" => {
                            tags.year = text.trim().get(0..4).and_then(|s| s.parse().ok());
                        }
                        _ => {}
                    }
                }
                b"TXXX" => {
                    let encoding = payload.first().copied().unwrap_or(0);
                    let text = decode_text(encoding, payload.get(1..).unwrap_or(&[]));
                    let mut parts = text.splitn(2, '\0');
                    let desc = parts.next().unwrap_or_default();
                    let value = parts.next().unwrap_or_default().trim();
                    match desc {
                        "MusicBrainz Album Id" => tags.mb_release_id = non_empty(value.to_owned()),
                        "MusicBrainz Release Group Id" => {
                            tags.mb_release_group_id = non_empty(value.to_owned())
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        p = body_end;
    }
    tags
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(id: &[u8; 4], encoding: u8, text: &str) -> Vec<u8> {
        let mut body = vec![encoding];
        body.extend_from_slice(text.as_bytes());
        let mut out = id.to_vec();
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        out.extend_from_slice(&[0, 0]);
        out.extend_from_slice(&body);
        out
    }

    #[test]
    fn parses_v23_text_and_picture_frames() {
        let frames = [
            frame(b"TIT2", 0, "Song"),
            frame(b"TPE1", 0, "Artist"),
            frame(b"TALB", 0, "Album"),
            frame(b"TRCK", 0, "3/12"),
            frame(b"TYER", 0, "2024"),
            b"APIC\x00\x00\x00\x01\x00\x00\x00".to_vec(),
        ]
        .concat();
        let size = frames.len();
        let mut tag = b"ID3\x03\x00\x00".to_vec();
        tag.extend_from_slice(&[
            ((size >> 21) & 0x7f) as u8,
            ((size >> 14) & 0x7f) as u8,
            ((size >> 7) & 0x7f) as u8,
            (size & 0x7f) as u8,
        ]);
        tag.extend_from_slice(&frames);
        let tags = parse_id3v2(&tag);
        assert_eq!(tags.title, "Song");
        assert_eq!(tags.artist, "Artist");
        assert_eq!(tags.album, "Album");
        assert_eq!(tags.track_no, Some(3));
        assert_eq!(tags.year, Some(2024));
        assert!(tags.has_embedded_cover);
    }
}
