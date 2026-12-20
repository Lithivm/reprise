//! 对照 hiro `runtime.py` 的 `_bind_classic_subkeybag` / `_try_execute_classic_assets`：
//! 守卫路径、sbsync MAC 校验、subKeyBag 解密失败、空资产与密钥派生失败降级。
//!
//! 说明：bind 的 bound=true 成功路径需要真实设备 42+ 字节 h3 记录（fixture 里的
//! BAG h3 只有 16 字节，`decode_sids_records` 拒绝），故在 crypto 层验证其错误
//! 语义（`invalid sids length`），运行时层覆盖全部 false 路径。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use reprise_auth::adi_state::{StateBody, PROFILE_STORE};
use reprise_auth::profile::DeviceProfile;
use reprise_auth::store::{StoreClient, StoreSession};
use reprise_crypto::classic_seed::ClassicSeedContext;
use reprise_net::classic::ClassicAsset;
use reprise_net::http::{UreqClient};
use reprise_net::net::Clock;
use reprise_runtime::classic_fallback::{ClassicRunOptions, TargetResolver};
use reprise_runtime::run_context::{ReloginOptions, RunContext, RunSource, SessionCore};
use reprise_runtime::runtime::Runtime;
use reprise_net::urls::StoreLink;

/// sbsync fixture 的 dsid / machine_id18（与 reprise-crypto/tests/sbsync.rs 同源）。
const SBSYNC_DSID: u64 = 0x3E843A243;
const SBSYNC_GUID: &str = "3b28f739c3319708347dde1836c1ab6eb66a";

include!("classic_fallback_fixtures.rs");

fn hexd(s: &str) -> Vec<u8> {
    let digits: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    let mut out = Vec::with_capacity(digits.len() / 2);
    for pair in digits.chunks_exact(2) {
        let hi = (pair[0] as char).to_digit(16).unwrap() as u8;
        let lo = (pair[1] as char).to_digit(16).unwrap() as u8;
        out.push((hi << 4) | lo);
    }
    out
}

fn crypto_fixture(name: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .join("reprise-crypto")
        .join("tests")
        .join("fixtures")
        .join(name);
    fs::read(&path).unwrap_or_else(|e| panic!("read fixture {}: {e}", path.display()))
}

static SEQ: AtomicUsize = AtomicUsize::new(0);

fn temp_dir(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "reprise_classic_fallback_{}_{}_{}",
        std::process::id(),
        n,
        tag
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn test_runtime(seed_ctx: ClassicSeedContext, tag: &str) -> Runtime {
    Runtime {
        state_dir: temp_dir(tag),
        http: Arc::new(UreqClient::new()),
        clock: Arc::new(Clock::new(0.0)),
        user_agent: "reprise-test".to_owned(),
        store_state_dir: None,
        backend_name: "port".to_owned(),
        classic_seed_ctx: std::sync::Mutex::new(seed_ctx),
    }
}

fn run_ctx(guid: &str, dsid: &str) -> RunContext {
    let clock = Arc::new(Clock::new(0.0));
    let traced = reprise_runtime::traced_http::TracedHttp::new(
        Arc::new(UreqClient::new()),
        Arc::clone(&clock),
        false,
    );
    let profile = DeviceProfile::new(
        "android",
        guid,
        StateBody {
            profile: PROFILE_STORE,
            profile_data: vec![7u8; 60],
            secondary: vec![0u8; 272],
            encrypted_seed: vec![0u8; 32],
            extra_data: vec![0u8; 8],
            option: None,
        },
    );
    let client = StoreClient::from_profile(
        traced.clone(),
        profile.clone(),
        None,
        Some(Box::new(move || clock.now()) as Box<dyn Fn() -> f64 + Send + Sync>),
    )
    .unwrap();
    RunContext {
        normalized_source: RunSource::Subplayback,
        store_profile: profile,
        store_state: None,
        session_path: None,
        traced_http: traced,
        client,
        session_core: Mutex::new(SessionCore {
            session: Arc::new(StoreSession {
                guid: "session-guid".to_owned(),
                user_agent: String::new(),
                machine_id: String::new(),
                storefront: "143441-1,29".to_owned(),
                cookies: Default::default(),
                account: serde_json::json!({"dsPersonId": dsid}),
            }),
            session_file_path: None,
            certificate: None,
            cert_info: None,
            developer_token: None,
            api_token: None,
            media_user_token: None,
            media_user_token_source: None,
            amp_token_attempted: false,
            amp_token_error: None,
            relogin_attempted: false,
            relogged_in: false,
            generation: 0,
        }),
        relogin_gate: Mutex::new(()),
        token_gate: Mutex::new(()),
        cert_path: None,
        artwork_cache: std::collections::HashMap::new(),
        meta_cache: Default::default(),
        lyrics_format: "plain".to_owned(),
        alac_repair: true,
        ffmpeg_verify: false,
        save_sidecars: false,
        cover_positions: Default::default(),
        written_cover_positions: Default::default(),
        quality_priority: Vec::new(),
        save_playlist: false,
        muxer: "none".to_owned(),
        progressive: true,
        resume: true,
        fsync: false,
        segment_progress: None,
        relogin_options: ReloginOptions {
            enabled: false,
            email: None,
            password_file: None,
            password_provider: None,
            two_factor: None,
        },
        skip_precheck: false,
        precheck: None,
        lease_enabled: false,
        lease_state: None,
        lease_summary: None,
        lease_renew_buffer: 0.0,
    }
}

fn doc_with_bag(bag: &[u8]) -> plist::Value {
    let mut root = plist::Dictionary::new();
    root.insert("subKeyBag".to_owned(), plist::Value::Data(bag.to_vec()));
    plist::Value::Dictionary(root)
}

fn doc_without_bag() -> plist::Value {
    plist::Value::Dictionary(plist::Dictionary::new())
}

fn empty_asset(flavor: &str) -> ClassicAsset {
    ClassicAsset {
        flavor: flavor.to_owned(),
        url: "https://cdn.example/none.m4a".to_owned(),
        file_extension: ".m4a".to_owned(),
        kind: "song".to_owned(),
        ..ClassicAsset::default()
    }
}

fn classic_options<'a>(
    link: &'a StoreLink,
    assets: &'a [ClassicAsset],
    target: &'a Path,
    hls_url: Option<&'a str>,
) -> ClassicRunOptions<'a> {
    ClassicRunOptions {
        link,
        adam_id: "123",
        doc: None,
        classic_assets: assets,
        hls_url,
        quality: "standard",
        video_quality: None,
        target,
        cdn_headers: &EMPTY_HEADERS,
        overwrite: false,
        track_meta: None,
        embed_metadata: false,
        outputs: None,
        artwork_size: 600,
        artwork_format: "jpeg",
        faststart: true,
        concurrency: 4,
        target_resolver: None,
        cover_position: None,
    }
}

static EMPTY_HEADERS: BTreeMap<String, String> = BTreeMap::new();

fn test_link() -> StoreLink {
    StoreLink {
        kind: "songs".to_owned(),
        resource_id: "123".to_owned(),
        storefront: None,
        url: "https://music.apple.com/song/123".to_owned(),
        track_id: None,
    }
}

// ---- bind_classic_subkeybag ----

#[test]
fn bind_guard_paths_return_false() {
    let runtime = test_runtime(ClassicSeedContext::new(), "guard");
    let ctx = run_ctx(SBSYNC_GUID, &format!("{}", SBSYNC_DSID));
    let doc = doc_with_bag(&[1, 2, 3]);

    // 无 sbsync 包 → false。
    assert!(!runtime.bind_classic_subkeybag(&doc, None, &ctx));
    // 文档里没有 subKeyBag → false。
    assert!(!runtime.bind_classic_subkeybag(&doc_without_bag(), Some(&[1, 2, 3]), &ctx));

    // 已有账号材料 → 直接 false（不覆盖既有材料）。
    let mut seeded = ClassicSeedContext::new();
    seeded
        .set_account_fields(&[0xAB; 16], &[0xCD; 384], &[0xEF; 60])
        .unwrap();
    let seeded_runtime = test_runtime(seeded, "guard-seeded");
    assert!(!seeded_runtime.bind_classic_subkeybag(&doc, Some(&[1, 2, 3]), &ctx));
}

#[test]
fn bind_malformed_packet_returns_false() {
    let runtime = test_runtime(ClassicSeedContext::new(), "malformed");
    let ctx = run_ctx(SBSYNC_GUID, &format!("{}", SBSYNC_DSID));
    let doc = doc_with_bag(&[1, 2, 3]);
    // 太短（非 628/708）→ decrypt_sbsync 报错 → 警告 + false。
    assert!(!runtime.bind_classic_subkeybag(&doc, Some(b"short"), &ctx));
}

#[test]
fn bind_invalid_mac_returns_false() {
    let runtime = test_runtime(ClassicSeedContext::new(), "bad-mac");
    // 会话 dsid 与 sbsync 包不匹配 → MAC 校验失败。
    let ctx = run_ctx(SBSYNC_GUID, "1");
    let doc = doc_with_bag(&[9; 32]);
    let packet = crypto_fixture("sbsync_708.bin");
    assert!(!runtime.bind_classic_subkeybag(&doc, Some(&packet), &ctx));
}

#[test]
fn bind_subkeybag_decrypt_failure_returns_false() {
    let runtime = test_runtime(ClassicSeedContext::new(), "bag-fail");
    // dsid/mid18 与包匹配（MAC 通过），但 BAG 是为另一份明文封装的 →
    // decrypt_subkeybag HMAC 失败 → 警告 + false。
    let ctx = run_ctx(SBSYNC_GUID, &format!("{}", SBSYNC_DSID));
    let doc = doc_with_bag(&hexd(BAG));
    let packet = crypto_fixture("sbsync_708.bin");
    assert!(!runtime.bind_classic_subkeybag(&doc, Some(&packet), &ctx));
}

#[test]
fn bind_subkeybag_short_h3_reports_invalid_length() {
    // crypto 层：fixture BAG 的 h3 只有 16 字节（< 42 下限）。
    let mut seed_ctx = ClassicSeedContext::new();
    let err = seed_ctx
        .bind_subkeybag(
            &hexd(BAG),
            &hexd(PLAIN),
            0x1122334455667788,
            &(0u8..18).collect::<Vec<u8>>(),
            "0123456789abcdef",
            &[0u8; 60],
        )
        .unwrap_err();
    assert!(
        err.to_string().contains("invalid sids length"),
        "{err}"
    );
}

// ---- try_execute_classic_assets / execute_classic_track ----

#[test]
fn empty_assets_return_none() {
    let runtime = test_runtime(ClassicSeedContext::new(), "empty");
    let mut ctx = run_ctx(SBSYNC_GUID, "123");
    let dir = temp_dir("empty-out");
    let target = dir.join("track.m4a");
    let link = test_link();
    let options = classic_options(&link, &[], &target, Some("https://cdn.example/master.m3u8"));
    let result = runtime
        .try_execute_classic_assets(&mut ctx, &options)
        .unwrap();
    assert!(result.is_none());
}

#[test]
fn key_derivation_failure_falls_back_to_hls() {
    let runtime = test_runtime(ClassicSeedContext::new(), "fallback");
    let mut ctx = run_ctx(SBSYNC_GUID, "123");
    let dir = temp_dir("fallback-out");
    let target = dir.join("track.m4a");
    // 空 sinf2 → 密钥派生失败。
    let assets = [empty_asset("classic")];
    let link = test_link();
    let options = classic_options(&link, &assets, &target, Some("https://cdn.example/master.m3u8"));
    let result = runtime
        .try_execute_classic_assets(&mut ctx, &options)
        .unwrap();
    assert!(result.is_none(), "HLS fallback swallows the error");
}

#[test]
fn key_derivation_failure_without_hls_propagates() {
    let runtime = test_runtime(ClassicSeedContext::new(), "propagate");
    let mut ctx = run_ctx(SBSYNC_GUID, "123");
    let dir = temp_dir("propagate-out");
    let target = dir.join("track.m4a");
    let assets = [empty_asset("classic")];
    let link = test_link();
    let options = classic_options(&link, &assets, &target, None);
    let err = runtime
        .try_execute_classic_assets(&mut ctx, &options)
        .unwrap_err();
    assert!(
        err.to_string().contains("no sinf2 entries"),
        "{err}"
    );
}

#[test]
fn execute_classic_track_without_asset_selects_one() {
    let runtime = test_runtime(ClassicSeedContext::new(), "select");
    let mut ctx = run_ctx(SBSYNC_GUID, "123");
    let dir = temp_dir("select-out");
    let target = dir.join("track.m4a");
    let assets = [empty_asset("classic")];
    let link = test_link();
    let options = classic_options(&link, &assets, &target, None);
    // asset=None → 内部 select_classic_asset；空 sinf2 → 派生失败。
    let err = runtime
        .execute_classic_track(&mut ctx, &options, None)
        .unwrap_err();
    assert!(err.to_string().contains("no sinf2 entries"), "{err}");
}

#[test]
fn unused_target_resolver_type_check() {
    // 仅验证 TargetResolver 类型可用（编译期检查的运行时占位）。
    let resolver: &TargetResolver = &|_codec: &str, _quality: &str, _track| {
        Ok(PathBuf::from("x.m4a"))
    };
    assert!(resolver("c", "q", None).is_ok());
}
