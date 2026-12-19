//! 识别用户引用歌单/专辑/单曲的各种方式（移植自 XDflight/NeteaseMusicDownloader
//! `ncm-api/src/link.rs`，AGPL-3.0）：桌面客户端分享链接、移动端 web 链接、短链、裸 id。
//!
//! 与参考差异：不引入 `url` crate，手工解析 host/path/query/fragment（形态足够简单）。
//! 短链（`163cn.tv`）需跟随重定向解析——reprised 的 `HttpAll` 不暴露重定向后的最终 URL，
//! 本期不支持（`ParsedInput::ShortLink` 仍被识别，由调用方给出干净报错）。

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceKind {
    Playlist,
    Album,
    Song,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Resource {
    pub kind: ResourceKind,
    pub id: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedInput {
    Resource(Resource),
    /// 需跟随重定向解析的 `163cn.tv` 分享短链。
    ShortLink(String),
    /// 仅数字；由调用方决定种类。
    BareId(u64),
    Unrecognized,
}

pub fn parse_input(text: &str) -> ParsedInput {
    let text = text.trim();
    if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) {
        return text.parse().map(ParsedInput::BareId).unwrap_or(ParsedInput::Unrecognized);
    }
    let Some(url) = extract_url(text) else {
        return ParsedInput::Unrecognized;
    };
    let Some(parsed) = parse_url(&url) else {
        return ParsedInput::Unrecognized;
    };
    let host = parsed.host.to_ascii_lowercase();

    if host == "163cn.tv" || host.ends_with(".163cn.tv") {
        return ParsedInput::ShortLink(url);
    }
    if !(host == "music.163.com" || host.ends_with(".music.163.com")) {
        return ParsedInput::Unrecognized;
    }

    // Web 链接用 hash 路由：https://music.163.com/#/playlist?id=123
    let (path, query) = match parsed.fragment {
        Some(frag) if frag.starts_with('/') => {
            let (p, q) = frag.split_once('?').unwrap_or((frag, ""));
            (p.to_owned(), q.to_owned())
        }
        _ => (parsed.path.to_owned(), parsed.query.unwrap_or_default().to_owned()),
    };

    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let kind = segments.iter().rev().find_map(|s| match *s {
        "playlist" | "toplist" => Some(ResourceKind::Playlist),
        "album" => Some(ResourceKind::Album),
        "song" => Some(ResourceKind::Song),
        _ => None,
    });
    let Some(kind) = kind else {
        return ParsedInput::Unrecognized;
    };

    let id = query
        .split('&')
        .filter_map(|kv| kv.split_once('='))
        .find(|(k, _)| *k == "id")
        .and_then(|(_, v)| v.parse::<u64>().ok())
        .or_else(|| segments.last().and_then(|s| s.parse::<u64>().ok()));
    match id {
        Some(id) => ParsedInput::Resource(Resource { kind, id }),
        None => ParsedInput::Unrecognized,
    }
}

/// 从自由文本中取出第一个 URL，如
/// `分享歌单: 我喜欢的音乐 https://music.163.com/playlist?id=1&userid=2 (来自@网易云音乐)`。
fn extract_url(text: &str) -> Option<String> {
    let start = text
        .find("http://")
        .or_else(|| text.find("https://"))?;
    let url: String = text[start..]
        .chars()
        .take_while(|c| {
            c.is_ascii()
                && !c.is_ascii_whitespace()
                && !matches!(c, '"' | '\'' | '<' | '>' | ')' | ']')
        })
        .collect();
    Some(url)
}

/// 极简 URL 拆解（scheme://host[:port]/path?query#fragment）。
struct ParsedUrl<'a> {
    host: &'a str,
    path: &'a str,
    query: Option<&'a str>,
    fragment: Option<&'a str>,
}

fn parse_url(url: &str) -> Option<ParsedUrl<'_>> {
    let rest = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))?;
    // fragment 先切（query 在 fragment 之前）。
    let (before_fragment, fragment) = match rest.split_once('#') {
        Some((b, f)) => (b, Some(f)),
        None => (rest, None),
    };
    let (authority, path) = match before_fragment.split_once('/') {
        Some((a, p)) => (a, p),
        None => (before_fragment, ""),
    };
    let host = match authority.split_once(':') {
        Some((h, _)) => h,
        None => authority,
    };
    if host.is_empty() {
        return None;
    }
    let (path, query) = match path.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (path, None),
    };
    Some(ParsedUrl {
        host,
        path,
        query,
        fragment,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn res(kind: ResourceKind, id: u64) -> ParsedInput {
        ParsedInput::Resource(Resource { kind, id })
    }

    #[test]
    fn web_and_mobile_links() {
        assert_eq!(
            parse_input("https://music.163.com/#/playlist?id=3778678"),
            res(ResourceKind::Playlist, 3778678)
        );
        assert_eq!(
            parse_input("https://music.163.com/playlist?id=3778678&userid=1"),
            res(ResourceKind::Playlist, 3778678)
        );
        assert_eq!(
            parse_input("https://y.music.163.com/m/playlist?id=42&creatorId=7"),
            res(ResourceKind::Playlist, 42)
        );
        assert_eq!(
            parse_input("https://music.163.com/#/album?id=34209"),
            res(ResourceKind::Album, 34209)
        );
        assert_eq!(
            parse_input("https://music.163.com/song?id=347230"),
            res(ResourceKind::Song, 347230)
        );
        assert_eq!(
            parse_input("https://music.163.com/#/discover/toplist?id=19723756"),
            res(ResourceKind::Playlist, 19723756)
        );
    }

    #[test]
    fn share_text_and_short_links() {
        let share = "分享歌单: 我喜欢的音乐 https://music.163.com/playlist?id=99&userid=5 (来自@网易云音乐)";
        assert_eq!(parse_input(share), res(ResourceKind::Playlist, 99));
        assert_eq!(
            parse_input("分享 https://163cn.tv/AbC123 (来自@网易云音乐)"),
            ParsedInput::ShortLink("https://163cn.tv/AbC123".into())
        );
    }

    #[test]
    fn bare_and_garbage() {
        assert_eq!(parse_input(" 12345 "), ParsedInput::BareId(12345));
        assert_eq!(parse_input("hello"), ParsedInput::Unrecognized);
        assert_eq!(parse_input("https://example.com/playlist?id=1"), ParsedInput::Unrecognized);
    }
}