//! 网易云数据模型（移植自 XDflight/NeteaseMusicDownloader `ncm-api/src/models.rs`，AGPL-3.0）。
//!
//! 与参考差异：不派生 serde（reprise-runtime 不引入 serde derive 依赖），JSON 解析沿用
//! 参考的手写 `Value` 宽松解析（`from_json` 系列）。

use serde_json::Value;

// ---------------------------------------------------------------- 音质等级

/// 服务端提供的音质档位，由低到高（枚举顺序即优先级，`Ord` 用于「服务端实供 < 请求」判定）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Level {
    Standard,
    Higher,
    Exhigh,
    Lossless,
    Hires,
    Jyeffect,
    Sky,
    Jymaster,
}

impl Level {
    pub const ALL: [Level; 8] = [
        Level::Standard,
        Level::Higher,
        Level::Exhigh,
        Level::Lossless,
        Level::Hires,
        Level::Jyeffect,
        Level::Sky,
        Level::Jymaster,
    ];

    /// `level` 请求参数的取值。
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Standard => "standard",
            Level::Higher => "higher",
            Level::Exhigh => "exhigh",
            Level::Lossless => "lossless",
            Level::Hires => "hires",
            Level::Jyeffect => "jyeffect",
            Level::Sky => "sky",
            Level::Jymaster => "jymaster",
        }
    }

    pub fn parse(s: &str) -> Option<Level> {
        Level::ALL
            .into_iter()
            .find(|l| l.as_str().eq_ignore_ascii_case(s.trim()))
    }

    pub fn label(self) -> &'static str {
        match self {
            Level::Standard => "Standard",
            Level::Higher => "Higher",
            Level::Exhigh => "Very High",
            Level::Lossless => "Lossless",
            Level::Hires => "Hi-Res",
            Level::Jyeffect => "高清环绕声",
            Level::Sky => "Immersive",
            Level::Jymaster => "Master",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Level::Standard => "MP3 · 128 kbps",
            Level::Higher => "MP3 · 192 kbps",
            Level::Exhigh => "MP3 · 320 kbps",
            Level::Lossless => "FLAC · 16 bit / 44.1–48 kHz",
            Level::Hires => "FLAC · 24-bit / 96 kHz and above",
            Level::Jyeffect => "Spatial audio · VIP",
            Level::Sky => "Immersive · SVIP",
            Level::Jymaster => "Master quality · SVIP",
        }
    }

    /// 该档不可用时依次尝试的下一档。
    pub fn downgrade(self) -> Option<Level> {
        match self {
            Level::Jymaster => Some(Level::Sky),
            Level::Sky => Some(Level::Jyeffect),
            Level::Jyeffect => Some(Level::Hires),
            Level::Hires => Some(Level::Lossless),
            Level::Lossless => Some(Level::Exhigh),
            Level::Exhigh => Some(Level::Higher),
            Level::Higher => Some(Level::Standard),
            Level::Standard => None,
        }
    }
}

// ---------------------------------------------------------------- 目录模型

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Artist {
    pub id: u64,
    pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AlbumRef {
    pub id: u64,
    pub name: String,
    pub pic_url: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Privilege {
    pub fee: i32,
    pub payed: i32,
    /// 当前账号不可用时为负（匿名看 VIP 曲目为 -100，其他负值为下架等）。
    pub st: i32,
    /// 当前账号可播放的最高码率（0 = 不可播）。
    pub pl: i64,
    /// 当前账号可下载的最高码率（0 = 不可下）。
    pub dl: i64,
    pub max_br: i64,
    /// `freeTrialPrivilege.cannotListenReason`；`1` 表示「需 VIP」。
    pub cannot_listen_reason: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Availability {
    Ok,
    VipRequired,
    PurchaseRequired,
    Unavailable,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Track {
    pub id: u64,
    pub name: String,
    pub aliases: Vec<String>,
    pub translated_names: Vec<String>,
    pub artists: Vec<Artist>,
    pub album: AlbumRef,
    pub duration_ms: u64,
    pub track_no: u32,
    pub disc: String,
    pub publish_time_ms: Option<i64>,
    pub fee: i32,
    pub privilege: Privilege,
}

impl Track {
    pub fn artist_names(&self, sep: &str) -> String {
        self.artists
            .iter()
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>()
            .join(sep)
    }

    /// `fee == 1` 标记需 VIP 订阅的曲目。
    pub fn is_vip_only(&self) -> bool {
        self.fee == 1 || self.privilege.fee == 1
    }

    /// 目录数据的尽力判定；权威答案以 URL 查询为准。
    pub fn availability(&self) -> Availability {
        let p = &self.privilege;
        if p.pl > 0 || p.dl > 0 {
            return Availability::Ok;
        }
        let fee = p.fee.max(self.fee);
        if fee == 1 || p.cannot_listen_reason == Some(1) {
            Availability::VipRequired
        } else if fee == 4 {
            Availability::PurchaseRequired
        } else if p.st < 0 {
            Availability::Unavailable
        } else {
            Availability::Ok
        }
    }

    pub fn year(&self) -> Option<i32> {
        self.publish_time_ms
            .filter(|t| *t > 0)
            .map(year_from_unix_ms)
    }

    /// 解析 `songs` / `tracks` 数组的一项（附其 privilege，若有）。
    pub fn from_json(song: &Value, privilege: Option<&Value>) -> Option<Track> {
        let id = song.get("id")?.as_u64()?;
        let artists = first_array(song, &["ar", "artists"])
            .map(|a| a.iter().map(parse_artist).collect())
            .unwrap_or_default();
        let al = song.get("al").or_else(|| song.get("album"));
        let album = al
            .map(|al| AlbumRef {
                id: al.get("id").and_then(Value::as_u64).unwrap_or(0),
                name: str_of(al, "name"),
                pic_url: al
                    .get("picUrl")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
            })
            .unwrap_or_default();
        let priv_json = privilege.or_else(|| song.get("privilege"));
        Some(Track {
            id,
            name: str_of(song, "name"),
            aliases: string_list(song, &["alia", "alias"]),
            translated_names: string_list(song, &["tns", "transNames"]),
            artists,
            album,
            duration_ms: song
                .get("dt")
                .or_else(|| song.get("duration"))
                .and_then(Value::as_u64)
                .unwrap_or(0),
            track_no: song.get("no").and_then(Value::as_u64).unwrap_or(0) as u32,
            disc: str_of(song, "cd"),
            publish_time_ms: song.get("publishTime").and_then(Value::as_i64),
            fee: song.get("fee").and_then(Value::as_i64).unwrap_or(0) as i32,
            privilege: priv_json.map(parse_privilege).unwrap_or_default(),
        })
    }
}

fn parse_artist(a: &Value) -> Artist {
    Artist {
        id: a.get("id").and_then(Value::as_u64).unwrap_or(0),
        name: str_of(a, "name"),
    }
}

fn parse_privilege(p: &Value) -> Privilege {
    let i = |k: &str| p.get(k).and_then(Value::as_i64).unwrap_or(0);
    Privilege {
        fee: i("fee") as i32,
        payed: i("payed") as i32,
        st: i("st") as i32,
        pl: i("pl"),
        dl: i("dl"),
        max_br: i("maxbr"),
        cannot_listen_reason: p
            .get("freeTrialPrivilege")
            .and_then(|f| f.get("cannotListenReason"))
            .and_then(Value::as_i64),
    }
}

fn first_array<'a>(v: &'a Value, keys: &[&str]) -> Option<&'a Vec<Value>> {
    keys.iter().find_map(|k| v.get(*k).and_then(Value::as_array))
}

fn string_list(v: &Value, keys: &[&str]) -> Vec<String> {
    first_array(v, keys)
        .map(|a| {
            a.iter()
                .filter_map(|s| s.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn str_of(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// Unix 毫秒时间戳的日历年（UTC，proleptic Gregorian；Howard Hinnant civil_from_days）。
fn year_from_unix_ms(ms: i64) -> i32 {
    let days = ms.div_euclid(86_400_000);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }) as i32
}

// ---------------------------------------------------------------- 合集

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlaylistSummary {
    pub id: u64,
    pub name: String,
    pub cover_url: Option<String>,
    pub track_count: u32,
    pub creator_id: u64,
    pub creator_name: String,
    pub description: String,
    /// `true` 表示他人的歌单、仅被收藏。
    pub subscribed: bool,
    /// 0 = 公开，10 = 私密。
    pub privacy: i32,
    /// 5 = 用户的「我喜欢的音乐」。
    pub special_type: i32,
}

impl PlaylistSummary {
    pub fn is_private(&self) -> bool {
        self.privacy == 10
    }

    pub fn from_json(p: &Value) -> Option<Self> {
        let creator = p.get("creator");
        Some(Self {
            id: p.get("id")?.as_u64()?,
            name: str_of(p, "name"),
            cover_url: p
                .get("coverImgUrl")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            track_count: p.get("trackCount").and_then(Value::as_u64).unwrap_or(0) as u32,
            creator_id: creator
                .and_then(|c| c.get("userId"))
                .and_then(Value::as_u64)
                .unwrap_or(0),
            creator_name: creator.map(|c| str_of(c, "nickname")).unwrap_or_default(),
            description: str_of(p, "description"),
            subscribed: p.get("subscribed").and_then(Value::as_bool).unwrap_or(false),
            privacy: p.get("privacy").and_then(Value::as_i64).unwrap_or(0) as i32,
            special_type: p.get("specialType").and_then(Value::as_i64).unwrap_or(0) as i32,
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AlbumSummary {
    pub id: u64,
    pub name: String,
    pub artist: String,
    pub cover_url: Option<String>,
}

/// 歌手摘要（搜索结果）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ArtistSummary {
    pub id: u64,
    pub name: String,
}

impl ArtistSummary {
    pub fn from_json(artist: &Value) -> Option<Self> {
        Some(Self {
            id: artist.get("id")?.as_u64()?,
            name: str_of(artist, "name"),
        })
    }
}

impl AlbumSummary {
    pub fn from_json(album: &Value) -> Option<Self> {
        let artist = album
            .get("artist")
            .map(|a| str_of(a, "name"))
            .filter(|s| !s.is_empty())
            .or_else(|| {
                ["artists", "ar"].into_iter().find_map(|key| {
                    album
                        .get(key)
                        .and_then(Value::as_array)
                        .and_then(|a| a.first())
                        .map(|a| str_of(a, "name"))
                        .filter(|s| !s.is_empty())
                })
            })
            .unwrap_or_default();
        let cover_url = ["picUrl", "coverUrl"]
            .into_iter()
            .find_map(|key| {
                album
                    .get(key)
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            });
        Some(Self {
            id: album.get("id")?.as_u64()?,
            name: str_of(album, "name"),
            artist,
            cover_url,
        })
    }
}

/// 已解析的曲目列表（歌单/专辑/单曲），可供下载。
#[derive(Debug, Clone, Default)]
pub struct Collection {
    pub kind: CollectionKind,
    pub id: u64,
    pub name: String,
    pub cover_url: Option<String>,
    pub creator: String,
    pub tracks: Vec<Track>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CollectionKind {
    #[default]
    Playlist,
    Album,
    Song,
}

// ---------------------------------------------------------------- 音频 / 歌词

#[derive(Debug, Clone, Default)]
pub struct SongUrl {
    pub id: u64,
    pub url: Option<String>,
    pub code: i64,
    pub br: u32,
    pub size: u64,
    pub md5: Option<String>,
    /// 服务端报告的文件类型：`mp3`、`flac`、`m4a`……
    pub kind: Option<String>,
    /// 实际提供的音质档（可能低于请求值）。
    pub level: Option<String>,
    pub fee: i32,
    /// `true` 表示仅为 VIP 曲目的试听片段。
    pub is_trial: bool,
}

impl SongUrl {
    pub fn from_json(d: &Value) -> Option<Self> {
        let opt_str = |k: &str| {
            d.get(k)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        Some(Self {
            id: d.get("id")?.as_u64()?,
            url: opt_str("url"),
            code: d.get("code").and_then(Value::as_i64).unwrap_or(0),
            br: d.get("br").and_then(Value::as_u64).unwrap_or(0) as u32,
            size: d.get("size").and_then(Value::as_u64).unwrap_or(0),
            md5: opt_str("md5"),
            kind: opt_str("type").map(|t| t.to_ascii_lowercase()),
            level: opt_str("level"),
            fee: d.get("fee").and_then(Value::as_i64).unwrap_or(0) as i32,
            is_trial: d
                .get("freeTrialInfo")
                .is_some_and(|v| !v.is_null())
                || d
                    .get("freeTrialPrivilege")
                    .and_then(|p| p.get("cannotListenReason"))
                    .is_some_and(|v| !v.is_null()),
        })
    }

    pub fn is_usable(&self) -> bool {
        self.url.is_some() && !self.is_trial
    }
}

#[derive(Debug, Clone, Default)]
pub struct Lyrics {
    /// 原文歌词（LRC 格式；纯音乐为空）。
    pub lrc: Option<String>,
    /// 翻译歌词（LRC）。
    pub translation: Option<String>,
    /// 罗马音歌词（LRC）。
    pub romaji: Option<String>,
    /// 逐字歌词（yrc），若该曲有。
    pub word_by_word: Option<String>,
    pub instrumental: bool,
}

impl Lyrics {
    pub fn from_json(v: &Value) -> Self {
        let text = |k: &str| {
            v.get(k)
                .and_then(|o| o.get("lyric"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        Self {
            lrc: text("lrc"),
            translation: text("tlyric"),
            romaji: text("romalrc"),
            word_by_word: text("yrc"),
            instrumental: v.get("pureMusic").and_then(Value::as_bool).unwrap_or(false),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.lrc.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_album_summary() {
        let album = serde_json::json!({
            "id": 34209,
            "name": "Album",
            "artist": {"name": "Artist"},
            "picUrl": "http://p1.music.126.net/cover.jpg",
        });
        let summary = AlbumSummary::from_json(&album).unwrap();
        assert_eq!(summary.id, 34209);
        assert_eq!(summary.name, "Album");
        assert_eq!(summary.artist, "Artist");
        assert_eq!(
            summary.cover_url.as_deref(),
            Some("http://p1.music.126.net/cover.jpg")
        );
        let with_artists = serde_json::json!({
            "id": 1,
            "name": "A",
            "artists": [{"name": "B"}],
            "picUrl": "",
        });
        let summary = AlbumSummary::from_json(&with_artists).unwrap();
        assert_eq!(summary.artist, "B");
        assert_eq!(summary.cover_url, None);
    }

    #[test]
    fn parses_artist_summary() {
        let artist = serde_json::json!({"id": 6452, "name": "Daft Punk"});
        let summary = ArtistSummary::from_json(&artist).unwrap();
        assert_eq!(summary.id, 6452);
        assert_eq!(summary.name, "Daft Punk");
        assert!(ArtistSummary::from_json(&serde_json::json!({"name": "No Id"})).is_none());
    }

    #[test]
    fn year_conversion() {
        assert_eq!(year_from_unix_ms(0), 1970);
        assert_eq!(year_from_unix_ms(1_577_836_800_000), 2020); // 2020-01-01
        assert_eq!(year_from_unix_ms(1_577_836_799_999), 2019);
        assert_eq!(year_from_unix_ms(-86_400_000), 1969);
    }

    #[test]
    fn level_roundtrip() {
        for l in Level::ALL {
            assert_eq!(Level::parse(l.as_str()), Some(l));
        }
        assert_eq!(Level::Jymaster.downgrade(), Some(Level::Sky));
        assert_eq!(Level::Standard.downgrade(), None);
        // 枚举顺序即优先级（服务端实供低于请求的判定依赖它）。
        assert!(Level::Lossless > Level::Exhigh);
        assert!(Level::Jymaster > Level::Sky);
    }

    #[test]
    fn parses_song() {
        let song = serde_json::json!({
            "id": 347230, "name": "海阔天空", "dt": 326000, "no": 3, "cd": "1", "fee": 8,
            "publishTime": 1_577_836_800_000i64,
            "ar": [{"id": 11127, "name": "Beyond"}],
            "al": {"id": 34209, "name": "海阔天空", "picUrl": "http://p1.music.126.net/x.jpg"},
            "alia": [], "tns": []
        });
        let p = serde_json::json!({"fee": 8, "st": 0, "pl": 320000, "dl": 320000, "maxbr": 999000});
        let t = Track::from_json(&song, Some(&p)).unwrap();
        assert_eq!(t.artist_names("/"), "Beyond");
        assert_eq!(t.year(), Some(2020));
        assert_eq!(t.availability(), Availability::Ok);
    }

    #[test]
    fn vip_track_seen_anonymously_is_vip_required() {
        // 实测形态：无 VIP 会话看到的 VIP 曲目。
        let song = serde_json::json!({"id": 347230, "name": "x", "fee": 1, "ar": [], "al": {}});
        let p = serde_json::json!({
            "fee": 0, "st": -100, "pl": 0, "dl": 0, "maxbr": 999000,
            "freeTrialPrivilege": {"cannotListenReason": 1, "resConsumable": true}
        });
        let t = Track::from_json(&song, Some(&p)).unwrap();
        assert_eq!(t.availability(), Availability::VipRequired);
        assert!(t.is_vip_only());
    }

    #[test]
    fn song_url_trial_detection() {
        let d = serde_json::json!({"id": 1, "url": "http://x/a.mp3", "br": 320000, "size": 100, "md5": "abc"});
        let s = SongUrl::from_json(&d).unwrap();
        assert!(s.is_usable());
        // 试听片段：freeTrialInfo 非空。
        let mut d2 = d.clone();
        d2["freeTrialInfo"] = serde_json::json!({"start": 0, "end": 30000});
        assert!(!SongUrl::from_json(&d2).unwrap().is_usable());
        // 无 url → 不可用。
        let mut d3 = d.clone();
        d3["url"] = serde_json::json!(null);
        assert!(!SongUrl::from_json(&d3).unwrap().is_usable());
    }

    #[test]
    fn lyrics_extraction() {
        let v = serde_json::json!({
            "lrc": {"lyric": "[00:00.00] 词\n[00:01.00] 曲\n"},
            "tlyric": {"lyric": "[00:00.00] translation"},
            "pureMusic": false
        });
        let l = Lyrics::from_json(&v);
        assert_eq!(l.lrc.as_deref(), Some("[00:00.00] 词\n[00:01.00] 曲"));
        assert_eq!(l.translation.as_deref(), Some("[00:00.00] translation"));
        assert!(!l.is_empty());
        let empty = Lyrics::from_json(&serde_json::json!({"pureMusic": true}));
        assert!(empty.is_empty());
        assert!(empty.instrumental);
    }
}