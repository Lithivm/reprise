//! 本地曲目歌词读取、解析与统一时间轴模型。
//!
//! 支持来源：TTML（Apple，逐词）、网易云 YRC（逐词）、增强 LRC（`<mm:ss.xx>` 逐词）、
//! 普通 LRC（行级）、纯文本。加载时统一归一化为行/词模型，由渲染层按是否有逐词时间
//! 自动选择“精准逐词扫亮”或“匀速整行扫亮”。

use std::path::Path;

use lofty::file::TaggedFileExt;
use lofty::tag::ItemKey;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LyricWord {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
}

impl LyricWord {
    pub fn progress(&self, position_ms: u64) -> f32 {
        if self.end_ms <= self.start_ms {
            return if position_ms >= self.start_ms { 1.0 } else { 0.0 };
        }
        let elapsed = position_ms.saturating_sub(self.start_ms);
        (elapsed as f32 / (self.end_ms - self.start_ms) as f32).clamp(0.0, 1.0)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LyricLine {
    pub start_ms: Option<u64>,
    pub end_ms: Option<u64>,
    /// 该行扫亮动画的结束时间（行级时间时按文本长度估算并截断，避免扫过整段间奏）。
    pub sweep_end_ms: Option<u64>,
    pub text: String,
    pub words: Vec<LyricWord>,
    pub translation: String,
    pub transliteration: String,
    pub agent: String,
    pub background: bool,
}

impl LyricLine {
    pub fn has_timing(&self) -> bool {
        self.start_ms.is_some()
    }

    pub fn has_words(&self) -> bool {
        self.words.len() >= 1
    }

    /// 当前行整体扫亮进度（无逐词时间时用于匀速扫亮）。
    pub fn progress(&self, position_ms: u64) -> f32 {
        let Some(start) = self.start_ms else {
            return 0.0;
        };
        let end = self.sweep_end_ms.or(self.end_ms).unwrap_or(start);
        if end <= start {
            return if position_ms >= start { 1.0 } else { 0.0 };
        }
        let elapsed = position_ms.saturating_sub(start);
        (elapsed as f32 / (end - start) as f32).clamp(0.0, 1.0)
    }

    /// 当前词的进度索引与进度值：`(word_index, progress)`。
    /// 有逐词时间时返回最后一个已开始的词及该词内进度；无逐词时间返回 None。
    pub fn word_progress(&self, position_ms: u64) -> Option<(usize, f32)> {
        if self.words.is_empty() {
            return None;
        }
        let index = self
            .words
            .partition_point(|word| word.start_ms <= position_ms);
        let index = index.saturating_sub(1);
        let progress = self
            .words
            .get(index)
            .map(|word| word.progress(position_ms))
            .unwrap_or(1.0);
        Some((index, progress))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Lyrics {
    pub lines: Vec<LyricLine>,
    /// 至少有一行带时间戳。
    pub timed: bool,
    /// 至少有一行带逐词时间。
    pub word_timed: bool,
}

impl Lyrics {
    /// 当前播放时间对应的行下标；纯文本歌词返回 None。
    pub fn active_line(&self, position_ms: u64) -> Option<usize> {
        if !self.timed {
            return None;
        }
        let index = self
            .lines
            .partition_point(|line| line.start_ms.is_some_and(|time| time <= position_ms));
        let mut index = index.checked_sub(1)?;
        while self.lines.get(index).is_some_and(|line| line.background) {
            index = index.checked_sub(1)?;
        }
        Some(index)
    }

    /// 当前是否处于两行歌词之间的长间奏：返回 `(前一行下标, 后一行下标, 间奏起点, 间奏终点)`。
    /// `lead_ms` 允许间奏点提前淡入（在上一行最后一段结束前开始）。
    pub fn interlude_at_with_lead(
        &self,
        position_ms: u64,
        lead_ms: u64,
    ) -> Option<(usize, usize, u64, u64)> {
        if !self.timed {
            return None;
        }
        for index in 0..self.lines.len().saturating_sub(1) {
            let line = &self.lines[index];
            let Some(start) = line.start_ms else {
                continue;
            };
            let line_end = line
                .end_ms
                .filter(|end| *end > start)
                .or(line.sweep_end_ms)
                .unwrap_or(start);
            let Some(next_start) = self.lines[index + 1].start_ms else {
                continue;
            };
            if next_start > line_end + 2_500
                && position_ms.saturating_add(lead_ms) >= line_end
                && position_ms < next_start
            {
                return Some((index, index + 1, line_end, next_start));
            }
        }
        None
    }

    pub fn interlude_at(&self, position_ms: u64) -> Option<(usize, usize, u64, u64)> {
        self.interlude_at_with_lead(position_ms, 0)
    }
}

/// 从音频文件读取歌词：同目录侧车（.ttml/.yrc/.lrc/.txt）优先，其次内嵌歌词标签。
pub fn load_for_track(path: &Path, title: &str, artist: &str) -> Option<Lyrics> {
    let sidecar = crate::library::cover::find_lyrics(path, title, artist);
    let mut lyrics = if let Some(sidecar) = &sidecar {
        std::fs::read_to_string(sidecar).ok().and_then(|text| {
            let ext = sidecar
                .extension()
                .and_then(|ext| ext.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            parse_with_hint(&text, Some(&ext))
        })
    } else {
        None
    };
    if lyrics.is_none() {
        lyrics = embedded_lyrics(path).and_then(|text| parse(&text));
    }
    if let (Some(lyrics), Some(sidecar)) = (&mut lyrics, sidecar) {
        merge_attached_lyrics(lyrics, &sidecar);
    }
    lyrics
}

fn merge_attached_lyrics(lyrics: &mut Lyrics, sidecar: &Path) {
    let stem = sidecar
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("");
    if stem.is_empty() {
        return;
    }
    let dir = sidecar.parent().unwrap_or_else(|| Path::new(""));
    let translation_path = dir.join(format!("{stem}.translation.lrc"));
    let romaji_path = dir.join(format!("{stem}.romaji.lrc"));
    merge_auxiliary(lyrics, &translation_path, true);
    merge_auxiliary(lyrics, &romaji_path, false);
}

fn merge_auxiliary(lyrics: &mut Lyrics, path: &Path, translation: bool) {
    let Ok(text) = std::fs::read_to_string(path) else {
        return;
    };
    let Some(aux) = parse(&text) else {
        return;
    };
    for aux_line in &aux.lines {
        let Some(time) = aux_line.start_ms else {
            continue;
        };
        if let Some(line) = lyrics.lines.iter_mut().find(|line| {
            !line.background && line.start_ms.is_some_and(|start| start.abs_diff(time) <= 50)
        }) {
            if translation && line.translation.trim().is_empty() {
                line.translation = aux_line.text.clone();
            } else if !translation && line.transliteration.trim().is_empty() {
                line.transliteration = aux_line.text.clone();
            }
        }
    }
}

pub fn embedded_lyrics(path: &Path) -> Option<String> {
    let tagged = lofty::read_from_path(path).ok()?;
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag())?;
    tag.get_string(ItemKey::Lyrics)
        .or_else(|| tag.get_string(ItemKey::UnsyncLyrics))
        .map(str::to_owned)
        .filter(|text| !text.trim().is_empty())
}

/// 自动识别歌词文本格式并归一化。
pub fn parse(input: &str) -> Option<Lyrics> {
    parse_with_hint(input, None)
}

fn parse_with_hint(input: &str, extension: Option<&str>) -> Option<Lyrics> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    let looks_ttml = trimmed.starts_with("<tt")
        || trimmed.contains("<tt ")
        || trimmed.contains("xmlns=\"http://www.w3.org/ns/ttml\"")
        || trimmed.contains("xmlns='http://www.w3.org/ns/ttml'");
    if looks_ttml || extension == Some("ttml") {
        let lines = parse_ttml_lines(trimmed);
        if let Some(lyrics) = normalize(lines) {
            return Some(lyrics);
        }
    }
    let looks_yrc = trimmed.lines().any(|line| {
        let line = line.trim_start();
        line.starts_with('[') && line.contains("](") && line.as_bytes().contains(&b',')
    });
    if looks_yrc || extension == Some("yrc") {
        let lines = parse_yrc_lines(trimmed);
        if let Some(lyrics) = normalize(lines) {
            return Some(lyrics);
        }
    }
    let lines = parse_lrc_lines(trimmed);
    normalize(lines)
}

fn normalize(mut lines: Vec<LyricLine>) -> Option<Lyrics> {
    lines.retain(|line| {
        !line.text.trim().is_empty()
            || !line.translation.trim().is_empty()
            || !line.transliteration.trim().is_empty()
    });
    if lines.is_empty() {
        return None;
    }
    let timed = lines.iter().any(|line| line.start_ms.is_some());
    if timed {
        lines.sort_by_key(|line| line.start_ms.unwrap_or(u64::MAX));
    }
    if !timed {
        return Some(Lyrics {
            lines,
            timed: false,
            word_timed: false,
        });
    }
    for index in 0..lines.len() {
        let next_start = lines[index + 1..]
            .iter()
            .find_map(|line| line.start_ms);
        let Some(start) = start_ms_of(&lines[index]) else {
            continue;
        };
        let estimate = estimate_duration_ms(&lines[index].text);
        let line_end = lines[index].end_ms;
        // 词结束时间补齐。
        if !lines[index].words.is_empty() {
            let word_count = lines[index].words.len();
            for wi in 0..word_count {
                let next_word_start = lines[index]
                    .words
                    .get(wi + 1)
                    .map(|word| word.start_ms);
                let start = lines[index].words[wi].start_ms;
                let estimated = start + estimate_word_ms(&lines[index].words[wi].text);
                let end = if lines[index].words[wi].end_ms <= start {
                    next_word_start
                        .or(line_end)
                        .or(next_start.map(|next| next.min(estimated)))
                        .unwrap_or(estimated)
                        .max(start + 1)
                } else {
                    lines[index].words[wi].end_ms
                };
                lines[index].words[wi].end_ms = end;
            }
            let last_word_end = lines[index]
                .words
                .last()
                .map(|word| word.end_ms)
                .unwrap_or(start);
            lines[index].sweep_end_ms = Some(last_word_end);
        } else {
            let sweep_end = match line_end {
                Some(end) if end > start => end,
                _ => next_start
                    .unwrap_or(start + estimate)
                    .min(start + estimate)
                    .max(start + 1),
            };
            lines[index].sweep_end_ms = Some(sweep_end);
        }
    }
    let word_timed = lines.iter().any(|line| !line.words.is_empty());
    Some(Lyrics {
        lines,
        timed: true,
        word_timed,
    })
}

fn start_ms_of(line: &LyricLine) -> Option<u64> {
    line.start_ms
}

fn estimate_duration_ms(text: &str) -> u64 {
    let chars = text.chars().filter(|c| !c.is_whitespace()).count() as u64;
    (chars * 220).clamp(1_200, 4_000)
}

fn estimate_word_ms(text: &str) -> u64 {
    let chars = text.chars().filter(|c| !c.is_whitespace()).count() as u64;
    (chars * 120).clamp(250, 1_200)
}

fn normalize_line_text(text: &str) -> String {
    text.replace('\n', " ").trim().to_owned()
}

fn parse_ttml_lines(input: &str) -> Vec<LyricLine> {
    let document = reprise_auth::live::lyrics::parse_ttml(input);
    let mut out = Vec::new();
    for stanza in &document.stanzas {
        for line in stanza {
            let text = normalize_line_text(&line.text);
            if text.is_empty()
                && line.translation.trim().is_empty()
                && line.transliteration.trim().is_empty()
            {
                continue;
            }
            let start_ms = line.begin_ms.filter(|value| *value >= 0).map(|v| v as u64);
            let end_ms = line.end_ms.filter(|value| *value >= 0).map(|v| v as u64);
            let mut words = Vec::new();
            let mut timed_segments = 0usize;
            let mut text_segments = 0usize;
            for segment in &line.segments {
                let piece = segment.text.replace('\n', " ");
                if piece.is_empty() {
                    continue;
                }
                if !piece.trim().is_empty() {
                    text_segments += 1;
                }
                if let Some(begin) = segment.begin_ms.filter(|value| *value >= 0) {
                    let end = segment
                        .end_ms
                        .filter(|value| *value >= 0)
                        .map(|value| value as u64)
                        .unwrap_or(0);
                    if !piece.is_empty() {
                        words.push(LyricWord {
                            start_ms: begin as u64,
                            end_ms: end,
                            text: piece,
                        });
                        if !words.last().is_some_and(|word| word.text.trim().is_empty()) {
                            timed_segments += 1;
                        }
                    }
                } else if !piece.is_empty() {
                    words.push(LyricWord {
                        start_ms: 0,
                        end_ms: 0,
                        text: piece,
                    });
                }
            }
            trim_word_boundaries(&mut words);
            let words_text: String = words.iter().map(|word| word.text.as_str()).collect();
            let words_valid = !words.is_empty()
                && text_segments > 0
                && timed_segments == text_segments
                && words_text == text;
            if !words_valid {
                words.clear();
            } else {
                // 统一把行首时间作为兜底。
                for word in &mut words {
                    if word.start_ms == 0 {
                        if let Some(start) = start_ms {
                            word.start_ms = start;
                        }
                    }
                }
            }
            out.push(LyricLine {
                start_ms,
                end_ms,
                sweep_end_ms: None,
                text,
                words,
                translation: normalize_line_text(&line.translation),
                transliteration: normalize_line_text(&line.transliteration),
                agent: line.agent.clone(),
                background: line.background,
            });
            let background_text = normalize_line_text(&line.background_text);
            if !background_text.is_empty() && !line.background {
                let bg_start = line
                    .background_segments
                    .iter()
                    .filter_map(|segment| segment.begin_ms.filter(|value| *value >= 0))
                    .min()
                    .map(|value| value as u64)
                    .or(start_ms);
                let bg_end = line
                    .background_segments
                    .iter()
                    .filter_map(|segment| segment.end_ms.filter(|value| *value >= 0))
                    .max()
                    .map(|value| value as u64)
                    .or(end_ms);
                out.push(LyricLine {
                    start_ms: bg_start,
                    end_ms: bg_end,
                    sweep_end_ms: None,
                    text: background_text,
                    words: Vec::new(),
                    translation: String::new(),
                    transliteration: String::new(),
                    agent: line.agent.clone(),
                    background: true,
                });
            }
        }
    }
    out
}

fn parse_lrc_lines(input: &str) -> Vec<LyricLine> {
    let mut timed_lines: Vec<LyricLine> = Vec::new();
    let mut plain_lines: Vec<String> = Vec::new();
    for raw in input.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let mut rest = line;
        let mut stamps: Vec<u64> = Vec::new();
        while rest.starts_with('[') {
            let Some(end) = rest.find(']') else {
                break;
            };
            let tag = &rest[1..end];
            if let Some(time) = parse_timestamp(tag) {
                stamps.push(time);
                rest = rest[end + 1..].trim_start();
            } else if is_metadata_tag(tag) {
                rest = rest[end + 1..].trim_start();
            } else {
                break;
            }
        }
        if stamps.is_empty() {
            if !is_lrc_header_line(line) {
                plain_lines.push(line.to_owned());
            }
            continue;
        }
        let parsed = parse_word_tags(rest);
        let text = parsed.text;
        if text.is_empty() {
            continue;
        }
        let words = parsed.words;
        for time in stamps {
            let mut line_words = words.clone();
            for word in &mut line_words {
                if word.start_ms == 0 {
                    word.start_ms = time;
                }
            }
            timed_lines.push(LyricLine {
                start_ms: Some(time),
                end_ms: None,
                sweep_end_ms: None,
                text: text.clone(),
                words: line_words.clone(),
                translation: String::new(),
                transliteration: String::new(),
                agent: String::new(),
                background: false,
            });
        }
    }
    if !timed_lines.is_empty() {
        // 双语 LRC 常见写法：主歌词与翻译/拼音共用同一时间戳连续出现，
        // 合并到同一行的 translation/transliteration，避免活动行落到副行上。
        let mut merged: Vec<LyricLine> = Vec::with_capacity(timed_lines.len());
        for line in timed_lines {
            if let Some(last) = merged.last_mut() {
                if last.start_ms.is_some() && last.start_ms == line.start_ms {
                    if looks_like_transliteration(&line.text) {
                        if last.transliteration.is_empty() {
                            last.transliteration = line.text.clone();
                            continue;
                        }
                    } else if last.translation.is_empty() {
                        last.translation = line.text.clone();
                        continue;
                    }
                    if last.translation.is_empty() {
                        last.translation = line.text.clone();
                        continue;
                    }
                    if last.transliteration.is_empty() {
                        last.transliteration = line.text.clone();
                        continue;
                    }
                }
            }
            merged.push(line);
        }
        return merged;
    }
    plain_lines
        .into_iter()
        .map(|text| LyricLine {
            start_ms: None,
            end_ms: None,
            sweep_end_ms: None,
            text,
            words: Vec::new(),
            translation: String::new(),
            transliteration: String::new(),
            agent: String::new(),
            background: false,
        })
        .collect()
}

struct ParsedWords {
    text: String,
    words: Vec<LyricWord>,
}

/// 判断同一时间戳的副行是否为注音/罗马音：以拉丁字母为主且不含 CJK/假名/谚文。
fn looks_like_transliteration(text: &str) -> bool {
    let mut letters = 0usize;
    let mut latin = 0usize;
    for ch in text.chars().filter(|ch| ch.is_alphabetic()) {
        letters += 1;
        if ch.is_ascii_alphabetic() {
            latin += 1;
        }
    }
    letters > 0 && latin * 10 >= letters * 7
}

fn parse_word_tags(input: &str) -> ParsedWords {
    let mut raw: Vec<(Option<u64>, String)> = Vec::new();
    let mut rest = input;
    let mut current_time: Option<u64> = None;
    let mut buffer = String::new();
    let mut saw_tag = false;
    while let Some(open) = rest.find('<') {
        if open > 0 {
            buffer.push_str(&rest[..open]);
        }
        let after = &rest[open + 1..];
        let Some(close) = after.find('>') else {
            buffer.push('<');
            buffer.push_str(after);
            rest = "";
            break;
        };
        let tag = &after[..close];
        if let Some(time) = parse_timestamp(tag) {
            saw_tag = true;
            if current_time.is_some() || !buffer.is_empty() {
                raw.push((current_time, std::mem::take(&mut buffer)));
            }
            current_time = Some(time);
            rest = &after[close + 1..];
        } else {
            buffer.push('<');
            buffer.push_str(&after[..=close]);
            rest = &after[close + 1..];
        }
    }
    buffer.push_str(rest);
    if !buffer.is_empty() || current_time.is_some() {
        raw.push((current_time, buffer));
    }
    if !saw_tag {
        return ParsedWords {
            text: normalize_line_text(input),
            words: Vec::new(),
        };
    }
    let mut words = Vec::new();
    let mut pending_start: Option<u64> = None;
    let mut pending_text = String::new();
    for (time, text) in raw {
        if let Some(start) = time {
            if pending_start.is_some() {
                words.push(LyricWord {
                    start_ms: pending_start.unwrap_or(0),
                    end_ms: start,
                    text: std::mem::take(&mut pending_text),
                });
            }
            pending_start = Some(start);
            pending_text = text;
        } else {
            if pending_start.is_some() || !text.is_empty() {
                pending_text.push_str(&text);
            } else {
                pending_text.push_str(&text);
            }
        }
    }
    if let Some(start) = pending_start {
        words.push(LyricWord {
            start_ms: start,
            end_ms: 0,
            text: pending_text,
        });
    } else if !pending_text.is_empty() {
        return ParsedWords {
            text: normalize_line_text(&pending_text),
            words: Vec::new(),
        };
    }
    trim_word_boundaries(&mut words);
    let text = words.iter().map(|word| word.text.as_str()).collect::<String>();
    if text.is_empty() {
        return ParsedWords {
            text: normalize_line_text(input),
            words: Vec::new(),
        };
    }
    ParsedWords { text, words }
}

fn parse_yrc_lines(input: &str) -> Vec<LyricLine> {
    let mut out = Vec::new();
    for raw in input.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(parsed) = parse_yrc_line(line) {
            out.push(parsed);
        }
    }
    out
}

fn parse_yrc_line(line: &str) -> Option<LyricLine> {
    let rest = line.strip_prefix('[')?;
    let close = rest.find(']')?;
    let header = &rest[..close];
    let (start_str, dur_str) = header.split_once(',')?;
    let line_start = start_str.trim().parse::<u64>().ok()?;
    let line_dur = dur_str.trim().parse::<u64>().ok().unwrap_or(0);
    let mut rest = &rest[close + 1..];
    let mut words: Vec<LyricWord> = Vec::new();
    let mut text = String::new();
    while let Some(open) = rest.find('(') {
        if open > 0 {
            let chunk = &rest[..open];
            if let Some(last) = words.last_mut() {
                last.text.push_str(chunk);
            }
            text.push_str(chunk);
            rest = &rest[open..];
        }
        let after = &rest[1..];
        let close = after.find(')')?;
        let group = &after[..close];
        let fields: Vec<&str> = group.split(',').map(str::trim).collect();
        if fields.len() < 2
            || !fields[0].chars().all(|c| c.is_ascii_digit())
            || !fields[1].chars().all(|c| c.is_ascii_digit())
        {
            // 普通括号文本，归入上一词/文本。
            text.push('(');
            if let Some(last) = words.last_mut() {
                last.text.push('(');
            }
            rest = after;
            continue;
        }
        let start = fields[0].parse::<u64>().ok()?;
        let duration = fields[1].parse::<u64>().ok().unwrap_or(0);
        rest = &after[close + 1..];
        let next_open = find_next_yrc_group(rest);
        let chunk = &rest[..next_open];
        let word_text = chunk.to_owned();
        rest = &rest[next_open..];
        text.push_str(&word_text);
        words.push(LyricWord {
            start_ms: start,
            end_ms: if duration > 0 { start + duration } else { 0 },
            text: word_text,
        });
    }
    if !rest.is_empty() {
        text.push_str(rest);
        if let Some(last) = words.last_mut() {
            last.text.push_str(rest);
        }
    }
    trim_word_boundaries(&mut words);
    let text = if words.is_empty() {
        normalize_line_text(&text)
    } else {
        words.iter().map(|word| word.text.as_str()).collect::<String>()
    };
    if text.is_empty() {
        return None;
    }
    if words.iter().any(|word| word.start_ms == 0) && line_start > 0 {
        for word in &mut words {
            if word.start_ms == 0 {
                word.start_ms = line_start;
            }
        }
    }
    Some(LyricLine {
        start_ms: Some(line_start),
        end_ms: Some(line_start + line_dur),
        sweep_end_ms: None,
        text,
        words,
        translation: String::new(),
        transliteration: String::new(),
        agent: String::new(),
        background: false,
    })
}

fn find_next_yrc_group(rest: &str) -> usize {
    let mut cursor = 0;
    while let Some(open) = rest[cursor..].find('(') {
        let position = cursor + open;
        let after = &rest[position + 1..];
        if let Some(close) = after.find(')') {
            let group = &after[..close];
            let fields: Vec<&str> = group.split(',').map(str::trim).collect();
            if fields.len() >= 2
                && fields[0].chars().all(|c| c.is_ascii_digit())
                && fields[1].chars().all(|c| c.is_ascii_digit())
            {
                return position;
            }
        }
        cursor = position + 1;
    }
    rest.len()
}

fn trim_word_boundaries(words: &mut Vec<LyricWord>) {
    while let Some(first) = words.first_mut() {
        let trimmed = first.text.trim_start().to_owned();
        if trimmed.is_empty() {
            words.remove(0);
        } else {
            first.text = trimmed;
            break;
        }
    }
    while let Some(last) = words.last_mut() {
        let trimmed = last.text.trim_end().to_owned();
        if trimmed.is_empty() {
            words.pop();
        } else {
            last.text = trimmed;
            break;
        }
    }
}

fn parse_timestamp(tag: &str) -> Option<u64> {
    let tag = tag.trim();
    let (minutes, seconds_fraction) = tag.split_once(':')?;
    if minutes.is_empty() || !minutes.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let minutes: u64 = minutes.parse().ok()?;
    let seconds = if let Some((seconds, fraction)) = seconds_fraction.split_once('.') {
        let seconds: u64 = seconds.parse().ok()?;
        let fraction: u64 = match fraction.len() {
            0 => 0,
            1 => fraction.parse::<u64>().ok()? * 100,
            2 => fraction.parse::<u64>().ok()? * 10,
            3 => fraction.parse::<u64>().ok()?,
            _ => return None,
        };
        seconds * 1000 + fraction
    } else if let Some((seconds, fraction)) = seconds_fraction.split_once(':') {
        let seconds: u64 = seconds.parse().ok()?;
        let fraction: u64 = fraction.parse::<u64>().ok()?;
        let fraction = if fraction < 100 { fraction * 10 } else { fraction };
        seconds * 1000 + fraction
    } else {
        seconds_fraction.parse::<u64>().ok()? * 1000
    };
    Some(minutes * 60_000 + seconds)
}

fn is_metadata_tag(tag: &str) -> bool {
    let bytes = tag.as_bytes();
    bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && tag[2..].chars().all(|c| c.is_ascii_graphic() || c == ' ')
}

fn is_lrc_header_line(line: &str) -> bool {
    line.starts_with('[') && line.ends_with(']') && is_metadata_tag(&line[1..line.len() - 1])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_timestamped_lrc_and_finds_active_line() {
        let lyrics =
            parse("[ar:Radiohead]\n[00:12.50]Line A\n[00:20.00][01:00.00]Line B\n").expect("lyrics");
        assert!(lyrics.timed);
        assert!(!lyrics.word_timed);
        assert_eq!(lyrics.lines.len(), 3);
        assert_eq!(lyrics.active_line(0), None);
        assert_eq!(lyrics.active_line(12_499), None);
        assert_eq!(lyrics.active_line(12_500), Some(0));
        assert_eq!(lyrics.active_line(59_999), Some(1));
        assert_eq!(lyrics.active_line(60_000), Some(2));
        assert_eq!(lyrics.lines[2].text, "Line B");
        assert!(lyrics.lines[0].progress(12_500) < 0.01);
        assert!(lyrics.lines[0].progress(20_000) <= 1.0);
    }

    #[test]
    fn falls_back_to_plain_lines() {
        let lyrics = parse("First line\n\nSecond line\n").expect("lyrics");
        assert!(!lyrics.timed);
        assert_eq!(lyrics.lines.len(), 2);
        assert_eq!(lyrics.active_line(1000), None);
    }

    #[test]
    fn parses_enhanced_lrc_word_timestamps() {
        let lyrics = parse("[00:10.00]<00:10.00>Hello <00:10.50>world\n[00:12.00]Next\n")
            .expect("lyrics");
        assert!(lyrics.timed);
        assert!(lyrics.word_timed);
        assert_eq!(lyrics.lines[0].text, "Hello world");
        let words = &lyrics.lines[0].words;
        assert_eq!(words.len(), 2);
        assert_eq!(words[0].start_ms, 10_000);
        assert_eq!(words[1].start_ms, 10_500);
        assert!(words[0].end_ms >= 10_500);
        let (index, progress) = lyrics.lines[0].word_progress(10_250).expect("progress");
        assert_eq!(index, 0);
        assert!((progress - 0.5).abs() < 0.01);
    }

    #[test]
    fn parses_netease_yrc_word_timing() {
        let lyrics = parse("[1000,2000](1000,500,0)你(1500,500,0)好\n").expect("lyrics");
        assert!(lyrics.word_timed);
        assert_eq!(lyrics.lines[0].text, "你好");
        assert_eq!(lyrics.lines[0].words.len(), 2);
        assert_eq!(lyrics.lines[0].words[1].start_ms, 1500);
    }

    #[test]
    fn parses_ttml_word_timing() {
        let ttml = r#"<tt xmlns="http://www.w3.org/ns/ttml"><body><div><p begin="00:01.000" end="00:03.000"><span begin="00:01.000" end="00:01.500">Hello </span><span begin="00:01.500" end="00:03.000">world</span></p></div></body></tt>"#;
        let lyrics = parse(ttml).expect("lyrics");
        assert!(lyrics.word_timed);
        assert_eq!(lyrics.lines[0].text, "Hello world");
        assert_eq!(lyrics.lines[0].words.len(), 2);
    }

    #[test]
    fn merges_bilingual_lrc_duplicate_timestamps() {
        let lyrics = parse(
            "[00:10.00]Hello world\n[00:10.00]你好世界\n[00:10.00]konnichiwa\n[00:15.00]Next\n",
        )
        .expect("lyrics");
        assert_eq!(lyrics.lines.len(), 2);
        assert_eq!(lyrics.lines[0].text, "Hello world");
        assert_eq!(lyrics.lines[0].translation, "你好世界");
        assert_eq!(lyrics.lines[0].transliteration, "konnichiwa");
        assert_eq!(lyrics.active_line(10_000), Some(0));
        assert_eq!(lyrics.lines[1].text, "Next");
    }

    #[test]
    fn merges_cantonese_lrc_pinyin_into_transliteration() {
        let lyrics = parse("[00:25.81]隕石旁的天際是我的家園\n[00:25.81]wan sek pong dik tin zai si ngo dik gaa jyun\n")
            .expect("lyrics");
        assert_eq!(lyrics.lines.len(), 1);
        assert_eq!(lyrics.lines[0].text, "隕石旁的天際是我的家園");
        assert_eq!(lyrics.lines[0].translation, "");
        assert_eq!(
            lyrics.lines[0].transliteration,
            "wan sek pong dik tin zai si ngo dik gaa jyun"
        );
        assert_eq!(lyrics.active_line(25_810), Some(0));
    }
}
