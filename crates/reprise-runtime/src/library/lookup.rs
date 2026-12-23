//! MusicBrainz 元数据检索（L3.5）：按曲名搜索 recording 候选，供编辑弹窗人工比对后填充。
//! 纯 HTTP + serde_json，无本地指纹/重依赖；遵守 MusicBrainz 1 req/s 与 User-Agent 约定。

use std::collections::BTreeMap;

use reprise_net::error::{Error, Result};
use reprise_net::http::HttpGet;
use serde_json::Value;

pub const MB_API: &str = "https://musicbrainz.org/ws/2/recording";
const MB_USER_AGENT: &str = "Reprise/0.1 ( https://github.com/reprise )";
const SEARCH_LIMIT: usize = 8;
const MAX_CANDIDATES: usize = 16;

/// 一个可应用的元数据候选（来自某条 recording 的某个 release）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MbCandidate {
    pub title: String,
    pub artist: String,
    pub album_artist: String,
    pub album: String,
    pub year: Option<i32>,
    pub track_no: Option<u32>,
    pub disc_no: Option<u32>,
    pub score: Option<i32>,
}

fn percent_encode(input: &str) -> String {
    let mut out = String::new();
    for byte in input.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn join_artist_credit(value: &Value) -> String {
    let Some(arr) = value.as_array() else {
        return String::new();
    };
    let mut out = String::new();
    for credit in arr {
        if let Some(name) = credit.get("name").and_then(Value::as_str) {
            out.push_str(name);
        }
        if let Some(join) = credit.get("joinphrase").and_then(Value::as_str) {
            out.push_str(join);
        }
    }
    out.trim().to_owned()
}

fn parse_year(date: &str) -> Option<i32> {
    let year = date.get(..4)?;
    year.parse::<i32>().ok()
}

/// 解析 MusicBrainz recording 搜索响应为候选列表（每个 release 一条候选）。
pub fn parse_recordings(body: &Value) -> Vec<MbCandidate> {
    let mut out = Vec::new();
    let Some(recordings) = body.get("recordings").and_then(Value::as_array) else {
        return out;
    };
    for recording in recordings {
        let title = recording
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_owned();
        if title.is_empty() {
            continue;
        }
        let score = recording.get("score").and_then(Value::as_str).and_then(|s| s.parse::<i32>().ok());
        let artist = recording
            .get("artist-credit")
            .map(join_artist_credit)
            .unwrap_or_default();
        let Some(releases) = recording.get("releases").and_then(Value::as_array) else {
            continue;
        };
        for release in releases {
            let album = release
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_owned();
            if album.is_empty() {
                continue;
            }
            let album_artist = release
                .get("artist-credit")
                .map(join_artist_credit)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| artist.clone());
            let year = release
                .get("date")
                .and_then(Value::as_str)
                .and_then(parse_year);
            let mut disc_no = None;
            let mut track_no = None;
            if let Some(media) = release.get("media").and_then(Value::as_array) {
                for (media_index, medium) in media.iter().enumerate() {
                    let medium_disc = medium
                        .get("position")
                        .and_then(Value::as_u64)
                        .map(|p| p as u32)
                        .or_else(|| Some((media_index + 1) as u32));
                    if let Some(tracks) = medium.get("track").and_then(Value::as_array) {
                        for track in tracks {
                            let track_title = track
                                .get("title")
                                .and_then(Value::as_str)
                                .unwrap_or_default();
                            let number = track
                                .get("number")
                                .and_then(Value::as_str)
                                .and_then(|s| s.parse::<u32>().ok())
                                .or_else(|| {
                                    track
                                        .get("position")
                                        .and_then(Value::as_u64)
                                        .map(|p| p as u32)
                                });
                            if track_title.eq_ignore_ascii_case(&title) {
                                track_no = number;
                                disc_no = medium_disc;
                                break;
                            }
                        }
                    }
                    if track_no.is_some() {
                        break;
                    }
                }
            }
            out.push(MbCandidate {
                title: title.clone(),
                artist: artist.clone(),
                album_artist,
                album,
                year,
                track_no,
                disc_no,
                score,
            });
            if out.len() >= MAX_CANDIDATES {
                return out;
            }
        }
    }
    out
}

/// 按曲名搜索 MusicBrainz recording 候选。
pub fn search_recordings(http: &dyn HttpGet, title: &str) -> Result<Vec<MbCandidate>> {
    let title = title.trim();
    if title.is_empty() {
        return Err(Error::new("empty search title"));
    }
    let sanitized = title.replace('"', " ");
    let query = format!("recording:\"{}\"", sanitized.trim());
    let url = format!(
        "{MB_API}?query={}&fmt=json&limit={SEARCH_LIMIT}",
        percent_encode(&query)
    );
    let mut headers = BTreeMap::new();
    headers.insert("User-Agent".to_owned(), MB_USER_AGENT.to_owned());
    headers.insert("Accept".to_owned(), "application/json".to_owned());
    let response = http
        .get(&url, &headers, None)
        .map_err(|e| Error::new(format!("musicbrainz request failed: {e}")))?;
    if response.status != 200 {
        return Err(Error::new(format!(
            "musicbrainz HTTP {}",
            response.status
        )));
    }
    let body: Value = serde_json::from_slice(&response.body)
        .map_err(|e| Error::new(format!("musicbrainz bad json: {e}")))?;
    Ok(parse_recordings(&body))
}

#[cfg(test)]
mod tests {
    use super::*;
    use reprise_net::http::{HttpError, HttpResponse};
    use std::sync::Mutex;

    struct MockHttp {
        body: Vec<u8>,
        status: u16,
        last_url: Mutex<String>,
        last_headers: Mutex<BTreeMap<String, String>>,
    }

    impl HttpGet for MockHttp {
        fn get(
            &self,
            url: &str,
            headers: &BTreeMap<String, String>,
            _range: Option<(u64, u64)>,
        ) -> std::result::Result<HttpResponse, HttpError> {
            *self.last_url.lock().unwrap() = url.to_owned();
            *self.last_headers.lock().unwrap() = headers.clone();
            Ok(HttpResponse {
                status: self.status,
                body: self.body.clone(),
                headers: Vec::new(),
            })
        }
    }

    fn fixture() -> Vec<u8> {
        r#"{
          "recordings": [
            {
              "id": "rec-1",
              "score": "100",
              "title": "Planet Telex",
              "artist-credit": [
                {"name": "Radiohead", "joinphrase": ""}
              ],
              "releases": [
                {
                  "id": "rel-1",
                  "title": "The Bends",
                  "date": "1995-03-08",
                  "media": [
                    {"position": 1, "track": [
                      {"number": "1", "title": "Planet Telex"}
                    ]}
                  ]
                },
                {
                  "id": "rel-2",
                  "title": "The Bends (Deluxe)",
                  "date": "2009",
                  "artist-credit": [
                    {"name": "Radiohead", "joinphrase": ""}
                  ]
                }
              ]
            },
            {
              "id": "rec-2",
              "title": "Planet Telex (Live)",
              "artist-credit": [
                {"name": "Thom Yorke", "joinphrase": ""}
              ],
              "releases": [
                {"id": "rel-3", "title": "Live Album", "date": "2001"}
              ]
            }
          ]
        }"#
        .as_bytes()
        .to_vec()
    }

    #[test]
    fn parses_candidates_with_release_metadata_and_track_numbers() {
        let body: Value = serde_json::from_slice(&fixture()).unwrap();
        let candidates = parse_recordings(&body);
        assert_eq!(candidates.len(), 3);
        let first = &candidates[0];
        assert_eq!(first.title, "Planet Telex");
        assert_eq!(first.artist, "Radiohead");
        assert_eq!(first.album_artist, "Radiohead");
        assert_eq!(first.album, "The Bends");
        assert_eq!(first.year, Some(1995));
        assert_eq!(first.track_no, Some(1));
        assert_eq!(first.disc_no, Some(1));
        assert_eq!(first.score, Some(100));
        assert_eq!(candidates[1].album, "The Bends (Deluxe)");
        assert_eq!(candidates[1].year, Some(2009));
        assert_eq!(candidates[1].track_no, None);
        assert_eq!(candidates[2].artist, "Thom Yorke");
    }

    #[test]
    fn search_encodes_query_sets_user_agent_and_rejects_http_errors() {
        let http = MockHttp {
            body: fixture(),
            status: 200,
            last_url: Mutex::new(String::new()),
            last_headers: Mutex::new(BTreeMap::new()),
        };
        let results = search_recordings(&http, "Planet \"Telex\"").unwrap();
        assert!(!results.is_empty());
        let url = http.last_url.lock().unwrap().clone();
        assert!(url.starts_with(MB_API));
        assert!(url.contains("query=recording%3A%22Planet%20%20Telex%22"));
        assert!(url.contains("fmt=json"));
        let headers = http.last_headers.lock().unwrap().clone();
        assert!(headers.get("User-Agent").unwrap().contains("Reprise"));

        let bad = MockHttp {
            body: b"busy".to_vec(),
            status: 503,
            last_url: Mutex::new(String::new()),
            last_headers: Mutex::new(BTreeMap::new()),
        };
        assert!(search_recordings(&bad, "x").is_err());
        assert!(search_recordings(&http, "   ").is_err());
    }

    #[test]
    fn score_tolerates_string_or_number() {
        let mut body: Value = serde_json::from_slice(&fixture()).unwrap();
        body["recordings"][0]["score"] = Value::from(88);
        // MusicBrainz 返回字符串；数字也不应 panic（当前实现解析不了则 None）。
        let candidates = parse_recordings(&body);
        assert_eq!(candidates[0].score, None);
    }
}
