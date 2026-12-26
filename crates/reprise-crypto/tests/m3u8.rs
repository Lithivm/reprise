use reprise_crypto::m3u8::{
    is_audio_group_quality, parse_alac_audio_group, parse_master, parse_media, parse_range,
    validate_audio_group_name, MasterPlaylist,
};

const MASTER: &str = "\
#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=256000,CODECS=\"mp4a.40.2\",AUDIO=\"audio-stereo-256\"
aac.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=9000000,CODECS=\"alac\",AUDIO=\"audio-alac-stereo-192000-24\"
alac_hires.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=1200000,CODECS=\"alac\",AUDIO=\"audio-alac-stereo-44100-16\"
alac.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=768000,CODECS=\"ec-3\",AUDIO=\"audio-atmos-16\"
atmos.m3u8";

const MEDIA: &str = "\
#EXTM3U
#EXT-X-MAP:URI=\"init.mp4\"
#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"skd://amp-api.example/p1/c1\",KEYFORMAT=\"com.apple.streamingkeydelivery\"
seg1.m4s
seg2.m4s";

const VIDEO_MASTER: &str = "\
#EXTM3U
#EXT-X-VERSION:7
#EXT-X-MEDIA:TYPE=AUDIO,LANGUAGE=\"en\",GROUP-ID=\"audio-stereo-128\",NAME=\"English\",DEFAULT=YES,AUTOSELECT=YES,CHANNELS=\"2\",URI=\"audio_128.m3u8\"
#EXT-X-MEDIA:TYPE=AUDIO,LANGUAGE=\"en\",GROUP-ID=\"audio-stereo-256\",NAME=\"English\",DEFAULT=YES,AUTOSELECT=YES,CHANNELS=\"2\",URI=\"audio_256.m3u8\"
#EXT-X-STREAM-INF:BANDWIDTH=1500000,AVERAGE-BANDWIDTH=1200000,HDCP-LEVEL=NONE,ALLOWED-CPC=\"com.apple.streamingkeydelivery:Baseline/AppleBaseline\",VIDEO-RANGE=SDR,CODECS=\"avc1.64001f\",RESOLUTION=864x486,AUDIO=\"audio-stereo-128\"
video_480p.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=6000000,AVERAGE-BANDWIDTH=5500000,HDCP-LEVEL=TYPE-0,ALLOWED-CPC=\"com.apple.streamingkeydelivery:Baseline/AppleBaseline\",VIDEO-RANGE=SDR,CODECS=\"avc1.640028\",RESOLUTION=1920x1080,AUDIO=\"audio-stereo-256\"
video_1080p_avc.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=5200000,AVERAGE-BANDWIDTH=4800000,HDCP-LEVEL=TYPE-0,ALLOWED-CPC=\"com.apple.streamingkeydelivery:Baseline/AppleBaseline\",VIDEO-RANGE=SDR,CODECS=\"hvc1.2.20000000.L123.B0\",RESOLUTION=1920x1080,AUDIO=\"audio-stereo-256\"
video_1080p_hevc.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=18000000,AVERAGE-BANDWIDTH=16000000,HDCP-LEVEL=TYPE-1,ALLOWED-CPC=\"com.apple.streamingkeydelivery:Main/AppleMain\",VIDEO-RANGE=SDR,CODECS=\"hvc1.2.20000000.L150.B0\",RESOLUTION=3840x2160,AUDIO=\"audio-stereo-256\"
video_4k.m3u8";

const QUALITY_MASTER: &str = "\
#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=64000,CODECS=\"mp4a.40.2\",AUDIO=\"audio-HE-stereo-64\"
he64.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=128000,CODECS=\"mp4a.40.2\",AUDIO=\"audio-stereo-128\"
stereo128.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=256000,CODECS=\"mp4a.40.2\",AUDIO=\"audio-stereo-256\"
stereo256.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=9000000,CODECS=\"alac\",AUDIO=\"audio-alac-stereo-192000-24\"
alac_hires.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=1200000,CODECS=\"alac\",AUDIO=\"audio-alac-stereo-44100-16\"
alac.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=768000,CODECS=\"ec-3\",AUDIO=\"audio-atmos-16\"
atmos.m3u8";

fn uri_of<'a>(playlist: &'a MasterPlaylist, quality: &str) -> &'a str {
    playlist
        .by_quality(quality)
        .unwrap_or_else(|e| panic!("{quality}: {e}"))
        .unwrap_or_else(|| panic!("{quality}: no variant"))
        .uri
        .as_str()
}

#[test]
fn master_variants_and_quality_selection() {
    let master = parse_master(MASTER).unwrap();
    assert_eq!(master.variants.len(), 4);

    let chosen = master.by_quality("hi-res").unwrap().unwrap();
    assert_eq!(chosen.uri, "alac_hires.m3u8");
    assert_eq!(chosen.sample_rate(), 192000);
    assert_eq!(chosen.bit_depth(), 24);

    assert_eq!(uri_of(&master, "alac"), "alac_hires.m3u8");
    let capped = master.by_quality_capped("alac", 48000).unwrap().unwrap();
    assert_eq!(capped.uri, "alac.m3u8");
    assert_eq!(uri_of(&master, "atmos"), "atmos.m3u8");
    assert_eq!(uri_of(&master, "aac"), "aac.m3u8");
    assert_eq!(uri_of(&master, "auto"), "alac_hires.m3u8");
    assert!(master.by_quality("flac").is_err());
}

#[test]
fn aac_prefers_standard_stereo_over_downmix_and_binaural() {
    let playlist = parse_master(
        "\
#EXTM3U
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"audio-stereo-256-downmix\",AUTOSELECT=YES,CHANNELS=\"2/-/DOWNMIX\",NAME=\"songEnhanced\"
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"audio-stereo-256-binaural\",AUTOSELECT=YES,CHANNELS=\"2/-/BINAURAL\",NAME=\"songEnhanced\"
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"audio-stereo-256\",AUTOSELECT=YES,CHANNELS=\"2\",NAME=\"songEnhanced\"
#EXT-X-STREAM-INF:BANDWIDTH=273782,CODECS=\"mp4a.40.2\",AUDIO=\"audio-stereo-256-downmix\"
aac_dm.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=272708,CODECS=\"mp4a.40.2\",AUDIO=\"audio-stereo-256-binaural\"
aac_bm.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=270450,CODECS=\"mp4a.40.2\",AUDIO=\"audio-stereo-256\"
aac_stereo.m3u8",
    )
    .unwrap();
    assert_eq!(uri_of(&playlist, "aac"), "aac_stereo.m3u8");
    assert_eq!(uri_of(&playlist, "audio-stereo-256-downmix"), "aac_dm.m3u8");
    assert_eq!(uri_of(&playlist, "audio-stereo-256-binaural"), "aac_bm.m3u8");

    let by_channels = parse_master(
        "\
#EXTM3U
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud-sp\",CHANNELS=\"2/-/DOWNMIX\",NAME=\"Spatial\"
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud-st\",CHANNELS=\"2\",NAME=\"Stereo\"
#EXT-X-STREAM-INF:BANDWIDTH=280000,CODECS=\"mp4a.40.2\",AUDIO=\"aud-sp\"
spatial.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=260000,CODECS=\"mp4a.40.2\",AUDIO=\"aud-st\"
stereo.m3u8",
    )
    .unwrap();
    assert_eq!(uri_of(&by_channels, "aac"), "stereo.m3u8");

    let spatial_only = parse_master(
        "\
#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=273000,CODECS=\"mp4a.40.2\",AUDIO=\"audio-stereo-256-downmix\"
aac_dm.m3u8",
    )
    .unwrap();
    assert_eq!(uri_of(&spatial_only, "aac"), "aac_dm.m3u8");
}

#[test]
fn media_playlist_key_and_segments() {
    let media = parse_media(MEDIA).unwrap();
    assert_eq!(media.segments, vec!["seg1.m4s", "seg2.m4s"]);
    let key = media.key.expect("key");
    assert_eq!(key.method, "SAMPLE-AES");
    assert_eq!(key.uri, "skd://amp-api.example/p1/c1");
    assert_eq!(key.keyformat, "com.apple.streamingkeydelivery");
    assert_eq!(media.map_uri, "init.mp4");
    assert_eq!(media.parts.len(), 2);
    assert!(!media.parts[0].ranged());

    let no_key = parse_media("#EXTM3U\na.m4s").unwrap();
    assert!(no_key.key.is_none());
    assert!(parse_media("#EXTM3U").is_err());
}

#[test]
fn media_playlist_keyformat_versions_and_byterange() {
    let text = "\
#EXTM3U
#EXT-X-MAP:URI=\"init.mp4\"
#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"skd://example/p1/c2\",KEYFORMAT=\"com.apple.streamingkeydelivery\",KEYFORMATVERSIONS=\"2\"
#EXT-X-BYTERANGE:200@50
seg0.m4s
seg1.m4s
#EXT-X-KEY:METHOD=NONE
clear.m4s";
    let media = parse_media(text).unwrap();
    assert_eq!(
        media.parts[0].key.as_ref().unwrap().keyformat_versions,
        "2"
    );
    assert!(media.key.is_none());
    assert_eq!(media.parts[0].offset, 50);
    assert_eq!(media.parts[0].length, 200);
    assert!(media.parts[0].ranged());
    assert_eq!(media.parts[0].key.as_ref().unwrap().uri, "skd://example/p1/c2");
    assert_eq!(media.parts[1].offset, -1);
    assert!(!media.parts[1].ranged());
    assert!(media.parts[2].key.is_none());
    assert_eq!(parse_range("200@50"), Some((50, 200)));
    assert_eq!(parse_range("200"), Some((0, 200)));
    assert_eq!(parse_range(""), None);
    assert_eq!(parse_range("abc"), None);
}

#[test]
fn video_master_renditions_and_selection() {
    let master = parse_master(VIDEO_MASTER).unwrap();
    let renditions = master.audio_renditions(None);
    assert_eq!(renditions.len(), 2);
    assert_eq!(renditions[1].group_id, "audio-stereo-256");
    assert_eq!(renditions[1].bitrate_hint(), 256);
    assert!(renditions[1].default);

    let best = master.select_video("best", true).unwrap().unwrap();
    assert_eq!(best.uri, "video_4k.m3u8");
    assert_eq!((best.width(), best.height()), (3840, 2160));
    assert_eq!(best.hdcp_level, "TYPE-1");
    assert!(best.allowed_cpc.contains("Main"));

    let hevc = master.select_video("1080p", true).unwrap().unwrap();
    assert_eq!(hevc.uri, "video_1080p_hevc.m3u8");
    let avc = master.select_video("1080p", false).unwrap().unwrap();
    assert_eq!(avc.uri, "video_1080p_avc.m3u8");
    let sd = master.select_video("480p", true).unwrap().unwrap();
    assert_eq!(sd.uri, "video_480p.m3u8");
    assert!(master.select_video("8k", true).is_err());

    let aud = master.select_audio_for(best).unwrap();
    assert_eq!(aud.uri, "audio_256.m3u8");
    let aud480 = master.select_audio_for(sd).unwrap();
    assert_eq!(aud480.uri, "audio_128.m3u8");
}

#[test]
fn alac_group_parsing_matrix() {
    let cases = [
        ("audio-alac-stereo-44100-16", 44100, 16),
        ("audio-alac-44100-16", 44100, 16),
        ("audio-alac-stereo-44-16", 44100, 16),
        ("audio-alac-44.1-16", 44100, 16),
        ("audio-alac-stereo-48-24", 48000, 24),
        ("audio-alac-96-24", 96000, 24),
        ("audio-alac-stereo-96000-24", 96000, 24),
        ("audio-alac-stereo-192000-24", 192000, 24),
        ("audio-alac-stereo-48-20", 48000, 20),
    ];
    for (group, rate, depth) in cases {
        assert_eq!(parse_alac_audio_group(group), Some((rate, depth)), "{group}");
    }
    for group in [
        "audio-alac-stereo-4-16",
        "audio-alac-stereo-999999-24",
        "audio-alac-stereo-48-8",
        "audio-aac-48-24",
        "",
        "audio-alac-48",
        "audio-alac-44-1",
    ] {
        assert_eq!(parse_alac_audio_group(group), None, "{group}");
    }
    let master = parse_master(
        "\
#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=900000,CODECS=\"alac\",AUDIO=\"audio-alac-stereo-44-16\"
low.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=3000000,CODECS=\"alac\",AUDIO=\"audio-alac-stereo-96-24\"
high.m3u8",
    )
    .unwrap();
    let chosen = master.by_quality("alac").unwrap().unwrap();
    assert_eq!(chosen.uri, "high.m3u8");
    assert_eq!((chosen.sample_rate(), chosen.bit_depth()), (96000, 24));
    assert_eq!(master.variants[0].sample_rate(), 44100);
    assert_eq!(master.variants[0].bit_depth(), 16);
}

#[test]
fn alac_tiers_select_expected_sample_rate() {
    let master = parse_master(
        "\
#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=1000000,CODECS=\"alac\",AUDIO=\"audio-alac-stereo-44100-16\"
cd.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=2000000,CODECS=\"alac\",AUDIO=\"audio-alac-stereo-48000-24\"
lossless.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=4000000,CODECS=\"alac\",AUDIO=\"audio-alac-stereo-88200-24\"
hires88.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=5000000,CODECS=\"alac\",AUDIO=\"audio-alac-stereo-96000-24\"
hires96.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=8000000,CODECS=\"alac\",AUDIO=\"audio-alac-stereo-176400-24\"
hires176.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=9000000,CODECS=\"alac\",AUDIO=\"audio-alac-stereo-192000-24\"
hires192.m3u8",
    )
    .unwrap();
    let pick = |q: &str| master.by_quality(q).unwrap().map(|v| v.uri.to_owned());
    assert_eq!(pick("lossless-48"), Some("lossless.m3u8".into()));
    assert_eq!(pick("hi-res-96"), Some("hires96.m3u8".into()));
    assert_eq!(pick("hi-res-192"), Some("hires192.m3u8".into()));
    // 旧别名保持原行为。
    assert_eq!(pick("alac"), Some("hires192.m3u8".into()));
    assert_eq!(pick("hi-res"), Some("hires192.m3u8".into()));
    assert_eq!(pick("auto"), Some("hires192.m3u8".into()));
    // 上限约束生效：仅 48k 源时高阶档无匹配。
    let cd_only = parse_master(
        "\
#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=2000000,CODECS=\"alac\",AUDIO=\"audio-alac-stereo-48000-24\"
lossless.m3u8",
    )
    .unwrap();
    assert_eq!(cd_only.by_quality("lossless-48").unwrap().unwrap().uri, "lossless.m3u8");
    assert!(cd_only.by_quality("hi-res-96").unwrap().is_none());
    assert!(cd_only.by_quality("hi-res-192").unwrap().is_none());
}

#[test]
fn validate_audio_group_names() {
    for group in [
        "audio-HE-stereo-64",
        "audio-HE2-stereo-32",
        "audio-alac-stereo-192000-24",
        "audio-alac-stereo-44-16",
        "audio-alac-44100-16",
        "audio-atmos-256",
        "audio-atmos-16",
        "audio-stereo-256",
        "audio-stereo-256-binaural",
        "audio-stereo-256-downmix",
        "audio-stereo-128",
        "audio-stereo-64",
        "audio-aac-stereo-44100-16",
        "audio-stereo-192000-24",
    ] {
        assert_eq!(validate_audio_group_name(group).unwrap(), group);
    }
    for group in [
        "",
        "audio-",
        "audio-foobar-stereo-256",
        "audio-stereo-",
        "audio-alac-stereo-4-16",
        "audio-alac-stereo-999999-24",
        "audio-alac-stereo-48-8",
        "audio-alac-48",
        "audio-stereo-999999",
        "audio-stereo-4",
        "audio-stereo-0",
        "audio-stereo-192000-8",
        "stereo-256",
    ] {
        assert!(validate_audio_group_name(group).is_err(), "{group}");
    }
    assert!(!is_audio_group_quality("alac"));
    assert!(is_audio_group_quality("audio-stereo-256"));
}

#[test]
fn master_group_selection_and_available_listing() {
    let master = parse_master(QUALITY_MASTER).unwrap();
    assert_eq!(uri_of(&master, "audio-stereo-256"), "stereo256.m3u8");
    assert_eq!(uri_of(&master, "audio-stereo-128"), "stereo128.m3u8");
    assert_eq!(uri_of(&master, "audio-HE-stereo-64"), "he64.m3u8");
    let chosen = master
        .by_quality("audio-alac-stereo-192000-24")
        .unwrap()
        .unwrap();
    assert_eq!(chosen.uri, "alac_hires.m3u8");

    let error = master.by_quality("audio-stereo-999").unwrap_err();
    let message = error.to_string();
    assert!(message.contains("available"), "{message}");
    assert!(message.contains("audio-stereo-256"), "{message}");

    assert_eq!(uri_of(&master, "hi-res"), "alac_hires.m3u8");
    assert_eq!(uri_of(&master, "atmos"), "atmos.m3u8");
    assert_eq!(uri_of(&master, "aac"), "stereo256.m3u8");
}
