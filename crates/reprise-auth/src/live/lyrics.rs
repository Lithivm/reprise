//! AMP lyrics fetch, TTML parsing, and plain/LRC/karaoke rendering.
//!
//! Port of hiro/live.py lyrics helpers (AGPL-3.0, reimplemented).

use std::collections::BTreeMap;

use quick_xml::events::Event;
use quick_xml::reader::Reader;
use serde_json::{Map, Value};

use reprise_net::http::HttpGet;
use reprise_net::tokens::AMP_WEB;

use crate::live::catalog::{storefront_country_code, AMP_LYRICS_URL};
use crate::{Error, Result};

pub const LYRICS_FORMATS: [&str; 4] = ["plain", "lrc", "karaoke", "ttml"];

/// Response payload of the AMP lyrics endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AmpLyrics {
    pub ttml: String,
    pub plain: String,
    pub play_params: Map<String, Value>,
}

/// One text run of a TTML lyric line, optionally carrying word timing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TtmlSegment {
    pub text: String,
    pub begin_ms: Option<i64>,
    pub end_ms: Option<i64>,
}

/// One `<p>` lyric line with its timing, word segments, and translation extras.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TtmlLine {
    pub text: String,
    pub begin_ms: Option<i64>,
    pub end_ms: Option<i64>,
    pub segments: Vec<TtmlSegment>,
    pub key: String,
    pub translation: String,
    pub transliteration: String,
    /// 对唱/角色属性（`ttm:agent`）。
    pub agent: String,
    /// 背景人声（`ttm:role="x-bg"`）。
    pub background: bool,
    /// 主行内嵌的背景人声文本（`<span ttm:role="x-bg">`）。
    pub background_text: String,
    pub background_segments: Vec<TtmlSegment>,
}

/// A parsed TTML lyric document grouped into stanzas (one per `<div>`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TtmlLyrics {
    pub stanzas: Vec<Vec<TtmlLine>>,
    pub language: String,
    pub translation_type: String,
    pub source: String,
}

impl TtmlLyrics {
    /// Flatten every stanza into one line sequence.
    pub fn lines(&self) -> Vec<&TtmlLine> {
        self.stanzas.iter().flatten().collect()
    }

    /// Return `true` when no lyric line was parsed.
    pub fn is_empty(&self) -> bool {
        self.stanzas.is_empty()
    }
}

struct XmlNode {
    name: String,
    attrs: Vec<(String, String)>,
    text: String,
    tail: String,
    children: Vec<XmlNode>,
}

fn local_name(raw: &str) -> String {
    let raw = match raw.rsplit_once('}') {
        Some((_, local)) => local,
        None => raw,
    };
    match raw.rsplit_once(':') {
        Some((_, local)) => local,
        None => raw,
    }
    .to_owned()
}

fn node_from_start(element: &quick_xml::events::BytesStart<'_>) -> Option<XmlNode> {
    let name = local_name(element.name().as_ref());
    let mut attrs = Vec::new();
    for attribute in element.attributes() {
        let attribute = attribute.ok()?;
        let key_raw = attribute.key.as_ref();
        let value = attribute
            .normalized_value(quick_xml::XmlVersion::Implicit1_0)
            .ok()?;
        attrs.push((local_name(key_raw), value.into_owned()));
    }
    Some(XmlNode {
        name,
        attrs,
        text: String::new(),
        tail: String::new(),
        children: Vec::new(),
    })
}

fn resolve_reference(name: &str) -> String {
    match name {
        "amp" => "&".to_owned(),
        "lt" => "<".to_owned(),
        "gt" => ">".to_owned(),
        "quot" => "\"".to_owned(),
        "apos" => "'".to_owned(),
        _ => {
            let parsed = if let Some(hex) = name.strip_prefix("#x").or_else(|| name.strip_prefix("#X")) {
                u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
            } else if let Some(decimal) = name.strip_prefix('#') {
                decimal.parse::<u32>().ok().and_then(char::from_u32)
            } else {
                None
            };
            match parsed {
                Some(character) => character.to_string(),
                None => format!("&{name};"),
            }
        }
    }
}

fn append_text(stack: &mut [XmlNode], text: &str) {
    let Some(top) = stack.last_mut() else {
        return;
    };
    if let Some(last_child) = top.children.last_mut() {
        last_child.tail.push_str(text);
    } else {
        top.text.push_str(text);
    }
}

fn parse_xml_dom(input: &str) -> Option<XmlNode> {
    let mut reader = Reader::from_str(input);
    let mut stack: Vec<XmlNode> = Vec::new();
    let mut root: Option<XmlNode> = None;
    loop {
        match reader.read_event().ok()? {
            Event::Start(element) => {
                stack.push(node_from_start(&element)?);
            }
            Event::Empty(element) => {
                let node = node_from_start(&element)?;
                if let Some(top) = stack.last_mut() {
                    top.children.push(node);
                } else if root.is_none() {
                    root = Some(node);
                } else {
                    return None;
                }
            }
            Event::End(_) => {
                let finished = stack.pop()?;
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(finished);
                } else if root.is_none() {
                    root = Some(finished);
                } else {
                    return None;
                }
            }
            Event::Text(text) => {
                let content = text.xml10_content();
                append_text(&mut stack, &content);
            }
            Event::CData(text) => {
                append_text(&mut stack, text.as_ref());
            }
            Event::GeneralRef(reference) => {
                let name = reference.xml10_content();
                let resolved = resolve_reference(&name);
                append_text(&mut stack, &resolved);
            }
            Event::Comment(_) | Event::Decl(_) | Event::PI(_) | Event::DocType(_) => {}
            Event::Eof => break,
        }
    }
    if !stack.is_empty() {
        return None;
    }
    root
}

fn attr(node: &XmlNode, name: &str) -> String {
    for (key, value) in &node.attrs {
        if key == name && !value.is_empty() {
            return value.trim().to_owned();
        }
    }
    String::new()
}

fn iter_nodes<'a>(node: &'a XmlNode, out: &mut Vec<&'a XmlNode>) {
    out.push(node);
    for child in &node.children {
        iter_nodes(child, out);
    }
}

fn itertext(node: &XmlNode) -> String {
    let mut out = node.text.clone();
    for child in &node.children {
        out.push_str(&itertext(child));
        out.push_str(&child.tail);
    }
    out
}

fn round_half_even(value: f64) -> i64 {
    let floored = value.floor();
    let fraction = value - floored;
    if fraction == 0.5 {
        let floor_int = floored as i64;
        if floor_int % 2 == 0 {
            floor_int
        } else {
            floor_int + 1
        }
    } else {
        value.round() as i64
    }
}

/// Convert a TTML clock value to milliseconds (`hh:mm:ss.mmm`, `12.5s`, `250ms`).
fn ttml_ms(value: Option<&str>) -> Option<i64> {
    let text = value?.trim();
    if text.is_empty() {
        return None;
    }
    if let Some(prefix) = text.strip_suffix("ms") {
        return prefix.parse::<f64>().ok().map(|v| round_half_even(v));
    }
    if let Some(prefix) = text.strip_suffix('s') {
        return prefix
            .parse::<f64>()
            .ok()
            .map(|v| round_half_even(v * 1000.0));
    }
    let fields: Vec<&str> = text.split(':').collect();
    if fields.len() == 3 {
        let hours = fields[0].parse::<i64>().ok()?;
        let minutes = fields[1].parse::<i64>().ok()?;
        let seconds = fields[2].parse::<f64>().ok()?;
        return Some(round_half_even(
            (hours as f64 * 3600.0 + minutes as f64 * 60.0 + seconds) * 1000.0,
        ));
    }
    if fields.len() == 2 {
        let minutes = fields[0].parse::<i64>().ok()?;
        let seconds = fields[1].parse::<f64>().ok()?;
        return Some(round_half_even(
            (minutes as f64 * 60.0 + seconds) * 1000.0,
        ));
    }
    text.parse::<f64>()
        .ok()
        .map(|v| round_half_even(v * 1000.0))
}

fn parse_ttml_attr_ms(node: &XmlNode, name: &str) -> Option<i64> {
    let raw = attr(node, name);
    if raw.is_empty() {
        None
    } else {
        ttml_ms(Some(&raw))
    }
}

fn normalize_text(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn index_extra_text(element: &XmlNode, target: &mut BTreeMap<String, String>) {
    let mut nodes = Vec::new();
    iter_nodes(element, &mut nodes);
    for child in &nodes {
        if child.name != "text" {
            continue;
        }
        let key = attr(child, "for");
        if !key.is_empty() && !target.contains_key(&key) {
            target.insert(key, normalize_text(&itertext(child)));
        }
    }
    let key = attr(element, "for");
    if !key.is_empty() && !target.contains_key(&key) {
        target.insert(key, normalize_text(&itertext(element)));
    }
}

fn collect_lyrics_extras(
    root: &XmlNode,
) -> (BTreeMap<String, String>, BTreeMap<String, String>, String) {
    let mut translations: BTreeMap<String, String> = BTreeMap::new();
    let mut transliterations: BTreeMap<String, String> = BTreeMap::new();
    let mut translation_type = String::new();
    let mut nodes = Vec::new();
    iter_nodes(root, &mut nodes);
    for element in nodes {
        match element.name.as_str() {
            "translations" => {
                if translation_type.is_empty() {
                    translation_type = attr(element, "type");
                }
            }
            "translation" => {
                if translation_type.is_empty() {
                    translation_type = attr(element, "type");
                }
                index_extra_text(element, &mut translations);
            }
            "transliteration" => {
                index_extra_text(element, &mut transliterations);
            }
            _ => {}
        }
    }
    (translations, transliterations, translation_type)
}

fn collect_segments_into(
    element: &XmlNode,
    parts: &mut Vec<TtmlSegment>,
    background: &mut Vec<TtmlSegment>,
) {
    let timed = element.name == "span";
    let begin = if timed {
        parse_ttml_attr_ms(element, "begin")
    } else {
        None
    };
    let end = if timed {
        parse_ttml_attr_ms(element, "end")
    } else {
        None
    };
    if !element.text.is_empty() {
        parts.push(TtmlSegment {
            text: element.text.clone(),
            begin_ms: begin,
            end_ms: end,
        });
    }
    for child in &element.children {
        if child.name == "br" {
            parts.push(TtmlSegment {
                text: "\n".to_owned(),
                begin_ms: None,
                end_ms: None,
            });
        } else if attr(child, "role") == "x-bg" {
            collect_segments_into(child, background, &mut Vec::new());
        } else {
            collect_segments_into(child, parts, background);
        }
        if !child.tail.is_empty() {
            if let Some(previous) = parts.last_mut() {
                previous.text.push_str(&child.tail);
            } else {
                parts.push(TtmlSegment {
                    text: child.tail.clone(),
                    begin_ms: None,
                    end_ms: None,
                });
            }
        }
    }
}

fn parse_ttml_line(
    paragraph: &XmlNode,
    translations: &BTreeMap<String, String>,
    transliterations: &BTreeMap<String, String>,
) -> TtmlLine {
    let mut parts: Vec<TtmlSegment> = Vec::new();
    let mut background_segments: Vec<TtmlSegment> = Vec::new();
    collect_segments_into(paragraph, &mut parts, &mut background_segments);
    let background_text = background_segments
        .iter()
        .map(|part| part.text.as_str())
        .collect::<String>();
    let key = attr(paragraph, "key");
    let text = parts.iter().map(|part| part.text.as_str()).collect::<String>();
    let translation = if key.is_empty() {
        String::new()
    } else {
        translations.get(&key).cloned().unwrap_or_default()
    };
    let transliteration = if key.is_empty() {
        String::new()
    } else {
        transliterations.get(&key).cloned().unwrap_or_default()
    };
    let agent = attr(paragraph, "agent");
    let background = attr(paragraph, "role") == "x-bg";
    TtmlLine {
        text,
        begin_ms: parse_ttml_attr_ms(paragraph, "begin"),
        end_ms: parse_ttml_attr_ms(paragraph, "end"),
        segments: parts,
        key,
        translation,
        transliteration,
        agent,
        background,
        background_text,
        background_segments,
    }
}

/// Parse a TTML lyric document into timed lines, stanzas, and translation extras.
pub fn parse_ttml(ttml: &str) -> TtmlLyrics {
    if ttml.trim().is_empty() {
        return TtmlLyrics::default();
    }
    let Some(root) = parse_xml_dom(ttml.trim()) else {
        return TtmlLyrics::default();
    };
    let (translations, transliterations, translation_type) = collect_lyrics_extras(&root);
    let mut all_nodes = Vec::new();
    iter_nodes(&root, &mut all_nodes);
    let body = all_nodes.iter().copied().find(|node| node.name == "body");
    let container = body.unwrap_or(&root);
    let divs: Vec<&XmlNode> = container
        .children
        .iter()
        .filter(|child| child.name == "div")
        .collect();
    let mut stanzas: Vec<Vec<TtmlLine>> = Vec::new();
    if !divs.is_empty() {
        for div in divs {
            let mut div_nodes = Vec::new();
            iter_nodes(div, &mut div_nodes);
            let lines: Vec<TtmlLine> = div_nodes
                .into_iter()
                .filter(|node| node.name == "p")
                .map(|paragraph| parse_ttml_line(paragraph, &translations, &transliterations))
                .collect();
            if !lines.is_empty() {
                stanzas.push(lines);
            }
        }
    } else {
        let mut container_nodes = Vec::new();
        iter_nodes(container, &mut container_nodes);
        let lines: Vec<TtmlLine> = container_nodes
            .into_iter()
            .filter(|node| node.name == "p")
            .map(|paragraph| parse_ttml_line(paragraph, &translations, &transliterations))
            .collect();
        if !lines.is_empty() {
            stanzas.push(lines);
        }
    }
    TtmlLyrics {
        stanzas,
        language: attr(&root, "lang"),
        translation_type,
        source: ttml.to_owned(),
    }
}

fn lrc_stamp(milliseconds: Option<i64>) -> String {
    let Some(milliseconds) = milliseconds else {
        return String::new();
    };
    if milliseconds < 0 {
        return String::new();
    }
    let centiseconds = round_half_even(milliseconds as f64 / 10.0);
    let minutes = centiseconds / 6000;
    let remainder = centiseconds % 6000;
    let seconds = remainder / 100;
    let fraction = remainder % 100;
    format!("{minutes:02}:{seconds:02}.{fraction:02}")
}

fn plain_lines(line: &TtmlLine) -> Vec<String> {
    line.text
        .lines()
        .map(normalize_text)
        .filter(|text| !text.is_empty())
        .collect()
}

fn lrc_line(
    line: &TtmlLine,
    karaoke: bool,
    translation: bool,
    transliteration: bool,
    translation_type: &str,
) -> Vec<String> {
    let stamp = lrc_stamp(line.begin_ms);
    let prefix = if stamp.is_empty() {
        String::new()
    } else {
        format!("[{stamp}]")
    };
    let mut body = plain_lines(line).join(" ");
    let replacement =
        translation && !line.translation.is_empty() && translation_type == "replacement";
    if replacement {
        body = line.translation.clone();
    }
    if karaoke {
        let has_timed = line
            .segments
            .iter()
            .any(|segment| segment.begin_ms.is_some() && !segment.text.is_empty());
        if has_timed {
            let mut pieces = String::new();
            for segment in &line.segments {
                if segment.text.is_empty() {
                    continue;
                }
                let segment_stamp = lrc_stamp(segment.begin_ms);
                if !segment_stamp.is_empty() {
                    pieces.push('<');
                    pieces.push_str(&segment_stamp);
                    pieces.push('>');
                }
                pieces.push_str(&segment.text);
            }
            body = pieces.trim().to_owned();
        }
    }
    let mut rendered = Vec::new();
    if !body.is_empty() || !prefix.is_empty() {
        rendered.push(format!("{prefix}{body}"));
    }
    if translation && !replacement && !line.translation.is_empty() {
        rendered.push(format!("{prefix}{}", line.translation));
    }
    if transliteration && !line.transliteration.is_empty() {
        rendered.push(format!("{prefix}{}", line.transliteration));
    }
    rendered
}

/// Render a TTML lyric document as plain text, LRC, karaoke LRC, or raw TTML.
pub fn render_lyrics(
    ttml: &str,
    fmt: &str,
    translation: bool,
    transliteration: bool,
) -> Result<String> {
    let requested = if fmt.trim().is_empty() {
        "plain".to_owned()
    } else {
        fmt.trim().to_lowercase()
    };
    if !LYRICS_FORMATS.contains(&requested.as_str()) {
        return Err(Error::new(format!(
            "unsupported lyrics format: {fmt:?}"
        )));
    }
    if requested == "ttml" {
        return Ok(ttml.to_owned());
    }
    let document = parse_ttml(ttml);
    if requested == "plain" {
        let mut blocks: Vec<String> = Vec::new();
        for stanza in &document.stanzas {
            let mut lines: Vec<String> = Vec::new();
            for line in stanza {
                lines.extend(plain_lines(line));
            }
            if !lines.is_empty() {
                blocks.push(lines.join("\n"));
            }
        }
        return Ok(blocks.join("\n\n"));
    }
    let karaoke = requested == "karaoke";
    let mut rendered: Vec<String> = Vec::new();
    for stanza in &document.stanzas {
        for line in stanza {
            rendered.extend(lrc_line(
                line,
                karaoke,
                translation,
                transliteration,
                &document.translation_type,
            ));
        }
    }
    Ok(rendered.join("\n"))
}

/// Return the sidecar file name holding lyrics for `audio_path`.
pub fn lyrics_sidecar_name(audio_path: &str, fmt: &str) -> Result<String> {
    let requested = if fmt.trim().is_empty() {
        "plain".to_owned()
    } else {
        fmt.trim().to_lowercase()
    };
    if !LYRICS_FORMATS.contains(&requested.as_str()) {
        return Err(Error::new(format!(
            "unsupported lyrics format: {fmt:?}"
        )));
    }
    let suffix = match requested.as_str() {
        "plain" => ".txt",
        "lrc" | "karaoke" => ".lrc",
        _ => ".ttml",
    };
    let name = audio_path
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim();
    let stem = match name.rsplit_once('.') {
        Some((before, _)) if !before.is_empty() => before,
        _ => name,
    };
    let stem = if stem.is_empty() { "lyrics" } else { stem };
    Ok(format!("{stem}{suffix}"))
}

/// Convert an AMP TTML XML lyrics document into clean newline-separated plain text.
pub fn parse_ttml_lyrics(ttml: &str) -> String {
    render_lyrics(ttml, "plain", true, false).unwrap_or_default()
}

/// Fetch TTML lyrics from the AMP lyrics endpoint.
pub fn fetch_amp_lyrics<H: HttpGet>(
    http: &H,
    adam_id: &str,
    storefront: Option<&str>,
    developer_token: &str,
    media_user_token: &str,
) -> Result<Option<AmpLyrics>> {
    if developer_token.is_empty() || media_user_token.is_empty() {
        return Ok(None);
    }
    let sf = storefront_country_code(storefront, "us");
    let url = AMP_LYRICS_URL
        .replace("{storefront}", &sf)
        .replace("{adam_id}", adam_id);
    let mut headers = BTreeMap::new();
    headers.insert(
        "Authorization".to_owned(),
        format!("Bearer {developer_token}"),
    );
    headers.insert("Media-User-Token".to_owned(), media_user_token.to_owned());
    headers.insert("Origin".to_owned(), AMP_WEB.to_owned());
    headers.insert("Accept".to_owned(), "application/json".to_owned());
    let response = http
        .get(&url, &headers, None)
        .map_err(|error| Error::new(format!("amp lyrics: {error}")))?;
    if response.status == 404 {
        return Ok(None);
    }
    if response.status == 401 || response.status == 403 {
        return Err(Error::new(format!(
            "amp lyrics HTTP {} (token rejected)",
            response.status
        )));
    }
    if response.status != 200 {
        return Err(Error::new(format!("amp lyrics HTTP {}", response.status)));
    }
    let doc: Value = serde_json::from_slice(&response.body)
        .map_err(|_| Error::new("amp lyrics returned invalid JSON"))?;
    let Some(first) = doc
        .get("data")
        .and_then(Value::as_array)
        .and_then(|data| data.first())
        .and_then(Value::as_object)
    else {
        return Ok(None);
    };
    let attrs = first.get("attributes").and_then(Value::as_object);
    let ttml = match attrs.and_then(|attrs| attrs.get("ttml")) {
        Some(Value::String(text)) if !text.trim().is_empty() => text.clone(),
        _ => return Ok(None),
    };
    let play_params = attrs
        .and_then(|attrs| attrs.get("playParams"))
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let plain = parse_ttml_lyrics(&ttml);
    Ok(Some(AmpLyrics {
        ttml,
        plain,
        play_params,
    }))
}
