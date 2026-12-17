//! SPC plaintext TLLV stream: tag constants, block serializer/parser, stream builder.

use std::collections::{HashMap, HashSet};

use rand::RngCore;

use crate::bail;
use crate::error::Result;

// ---------------------------------------------------------------------------
// Semantic tags (64-bit big-endian), in client emission order
// ---------------------------------------------------------------------------

pub const TAG_SECURITY_LEVEL_REPORT: u64 = 0xB18E_E16E_A50F_6C02;
pub const TAG_ANTI_REPLAY_SEED: u64 = 0x89C9_0F12_2041_06B2;
pub const TAG_ASSET_ID: u64 = 0x1BF7_F53F_5D5D_5A1F;
pub const TAG_TRANSACTION_ID: u64 = 0x47AA_7AD3_4405_77DE;
pub const TAG_PROTOCOL_VERSION_USED: u64 = 0x5D81_BCBC_C7F6_1703;
pub const TAG_PROTOCOL_VERSIONS_SUPPORTED: u64 = 0x67B8_FB79_ECCE_1A13;
pub const TAG_EXT_CLIENT_VERSION: u64 = 0x90AC_153D_ACFF_0416;
pub const TAG_EXT_DEVICE_AUTH_BLOCK: u64 = 0x82C2_A59E_989C_D817;
pub const TAG_RETURN_REQUEST: u64 = 0x19F9_D4E5_AB76_09CB;
pub const TAG_STREAMING_INDICATOR: u64 = 0xABB0_256A_3184_3974;
pub const TAG_EXT_BUILD_CAPABILITY: u64 = 0xA8F4_7E43_AF7E_84E8;
pub const TAG_MEDIA_PLAYBACK_STATE: u64 = 0xEB8E_FDF2_B25A_B3A0;
pub const TAG_EXT_SESSION_NONCE: u64 = 0xC392_EC58_91EF_A7D0;
pub const TAG_OFFLINE_SYNC: u64 = 0x7796_6DE1_DC10_83AD;
pub const TAG_CLIENT_CAPABILITIES: u64 = 0x9C02_AF32_53C0_7FB2;
pub const TAG_DEVICE_INFO: u64 = 0xD43F_C6AB_C596_AAE7;
pub const TAG_SESSION_KEY_R1_INTEGRITY: u64 = 0xB349_D480_9E91_0687;
pub const TAG_SESSION_KEY_R1: u64 = 0x3D1A_10B8_BFFA_C2EC;
pub const TAG_R2: u64 = 0x71B5_595A_C152_1133;

pub const TAG_SUPPORTED_KEY_FORMATS: u64 = 0x8D8E_84FA_6CC3_5EB7;
pub const TAG_KEXT_DENY_LIST: u64 = 0x70EC_A657_3388_E329;
pub const TAG_DEVICE_IDENTITY: u64 = 0x94C1_7CD6_76C6_9B59;
pub const TAG_SKR1_V3: u64 = 0x697A_F621_3858_562F;
pub const TAG_R2_V3: u64 = 0xDB30_B89D_CB58_34B3;
pub const TAG_WINDOWS_EXT_CONTEXT: u64 = 0xC7C6_7FDB_AF10_FB7E;
pub const TAG_WINDOWS_EXT_FLAGS: u64 = 0xCDE1_413E_B749_A58C;
pub const TAG_MACOS_PLATFORM_EXT: u64 = 0x44D4_A37A_8E2A_749E;
pub const TAG_APPLE_SILICON_ATTESTATION: u64 = 0x43EF_AE04_6D54_49A5;
pub const TAG_APPLE_SILICON_CHIP_ID: u64 = 0x7564_40E2_4049_9F70;

pub const EXTENDED_TAGS: [u64; 10] = [
    TAG_SUPPORTED_KEY_FORMATS,
    TAG_KEXT_DENY_LIST,
    TAG_DEVICE_IDENTITY,
    TAG_SKR1_V3,
    TAG_R2_V3,
    TAG_WINDOWS_EXT_CONTEXT,
    TAG_WINDOWS_EXT_FLAGS,
    TAG_MACOS_PLATFORM_EXT,
    TAG_APPLE_SILICON_ATTESTATION,
    TAG_APPLE_SILICON_CHIP_ID,
];

pub const SEGMENT1_TAGS: [u64; 16] = [
    TAG_SECURITY_LEVEL_REPORT,
    TAG_ANTI_REPLAY_SEED,
    TAG_ASSET_ID,
    TAG_TRANSACTION_ID,
    TAG_PROTOCOL_VERSION_USED,
    TAG_PROTOCOL_VERSIONS_SUPPORTED,
    TAG_EXT_CLIENT_VERSION,
    TAG_EXT_DEVICE_AUTH_BLOCK,
    TAG_RETURN_REQUEST,
    TAG_STREAMING_INDICATOR,
    TAG_EXT_BUILD_CAPABILITY,
    TAG_MEDIA_PLAYBACK_STATE,
    TAG_EXT_SESSION_NONCE,
    TAG_OFFLINE_SYNC,
    TAG_CLIENT_CAPABILITIES,
    TAG_DEVICE_INFO,
];

pub const SEGMENT2_TAGS: [u64; 3] = [
    TAG_SESSION_KEY_R1_INTEGRITY,
    TAG_SESSION_KEY_R1,
    TAG_R2,
];

pub const ALL_SEMANTIC_TAGS: [u64; 19] = [
    TAG_SECURITY_LEVEL_REPORT,
    TAG_ANTI_REPLAY_SEED,
    TAG_ASSET_ID,
    TAG_TRANSACTION_ID,
    TAG_PROTOCOL_VERSION_USED,
    TAG_PROTOCOL_VERSIONS_SUPPORTED,
    TAG_EXT_CLIENT_VERSION,
    TAG_EXT_DEVICE_AUTH_BLOCK,
    TAG_RETURN_REQUEST,
    TAG_STREAMING_INDICATOR,
    TAG_EXT_BUILD_CAPABILITY,
    TAG_MEDIA_PLAYBACK_STATE,
    TAG_EXT_SESSION_NONCE,
    TAG_OFFLINE_SYNC,
    TAG_CLIENT_CAPABILITIES,
    TAG_DEVICE_INFO,
    TAG_SESSION_KEY_R1_INTEGRITY,
    TAG_SESSION_KEY_R1,
    TAG_R2,
];

pub fn tag_name(tag: u64) -> Option<&'static str> {
    match tag {
        TAG_SECURITY_LEVEL_REPORT => Some("SecurityLevelReport"),
        TAG_ANTI_REPLAY_SEED => Some("AntiReplaySeed"),
        TAG_ASSET_ID => Some("AssetID"),
        TAG_TRANSACTION_ID => Some("TransactionID"),
        TAG_PROTOCOL_VERSION_USED => Some("ProtocolVersionUsed"),
        TAG_PROTOCOL_VERSIONS_SUPPORTED => Some("ProtocolVersionsSupported"),
        TAG_EXT_CLIENT_VERSION => Some("ExtClientVersion"),
        TAG_EXT_DEVICE_AUTH_BLOCK => Some("ExtDeviceAuthBlock"),
        TAG_RETURN_REQUEST => Some("ReturnRequest"),
        TAG_STREAMING_INDICATOR => Some("StreamingIndicator"),
        TAG_EXT_BUILD_CAPABILITY => Some("ExtBuildCapability"),
        TAG_MEDIA_PLAYBACK_STATE => Some("MediaPlaybackState"),
        TAG_EXT_SESSION_NONCE => Some("ExtSessionNonce"),
        TAG_OFFLINE_SYNC => Some("OfflineSync"),
        TAG_CLIENT_CAPABILITIES => Some("ClientCapabilities"),
        TAG_DEVICE_INFO => Some("DeviceInfo"),
        TAG_SESSION_KEY_R1_INTEGRITY => Some("SessionKeyR1Integrity"),
        TAG_SESSION_KEY_R1 => Some("SessionKeyR1"),
        TAG_R2 => Some("R2"),
        TAG_SUPPORTED_KEY_FORMATS => Some("SupportedKeyFormats"),
        TAG_KEXT_DENY_LIST => Some("KextDenyList"),
        TAG_DEVICE_IDENTITY => Some("DeviceIdentity"),
        TAG_SKR1_V3 => Some("SessionKeyR1V3"),
        TAG_R2_V3 => Some("R2V3"),
        TAG_WINDOWS_EXT_CONTEXT => Some("WindowsExtContext"),
        TAG_WINDOWS_EXT_FLAGS => Some("WindowsExtFlags"),
        TAG_MACOS_PLATFORM_EXT => Some("MacosPlatformExt"),
        TAG_APPLE_SILICON_ATTESTATION => Some("AppleSiliconAttestation"),
        TAG_APPLE_SILICON_CHIP_ID => Some("AppleSiliconChipId"),
        _ => None,
    }
}

/// True iff `tag` is one of the 19 semantic tags emitted by the baseline generator.
pub fn is_known_tag(tag: u64) -> bool {
    ALL_SEMANTIC_TAGS.contains(&tag)
}

// ---------------------------------------------------------------------------
// Verified constant payloads
// ---------------------------------------------------------------------------

pub fn const_security_level_report() -> [u8; 20] {
    let mut out = [0u8; 20];
    out[0..4].copy_from_slice(&1u32.to_be_bytes());
    out[4..8].copy_from_slice(&0u32.to_be_bytes());
    out[8..16].copy_from_slice(&0x32F0_0049_66A5_C4F8u64.to_be_bytes());
    out[16..20].copy_from_slice(&0u32.to_be_bytes());
    out
}

pub const CONST_EXT_CLIENT_VERSION: [u8; 16] = [
    0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 10,
];
pub const CONST_EXT_DEVICE_AUTH_HEADER: [u8; 8] = [0, 0, 0, 2, 0, 0, 0, 0x50];
pub const CONST_EXT_BUILD_CAPABILITY: [u8; 8] = [0, 0, 0, 1, 0x8A, 0x44, 0x7B, 0x20];
pub const CONST_PLAYBACK_STATE_READY_TO_START: u32 = 0xF4DE_E5A2;
pub const CONST_PLAYBACK_STATE_UNREGISTERED: u32 = 0x5991_BF20;
pub const CONST_OFFLINE_SYNC_VERSION: [u8; 4] = [0, 0, 0, 0];
pub const CONST_CLIENT_CAPABILITIES: [u8; 16] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x5F,
];
pub const CONST_DEVICE_INFO: [u8; 16] = [
    0x61, 0xF5, 0x68, 0xA4, 0x79, 0x9C, 0xEF, 0x9B, 0, 0, 0, 0, 0, 0, 0, 1,
];

// ---------------------------------------------------------------------------
// Block packing / stream parsing
// ---------------------------------------------------------------------------

pub fn align16_min(vlen: u32) -> u32 {
    if vlen == 0 {
        16
    } else {
        (vlen + 15) & !15
    }
}

/// Pack one 16-byte-aligned TLLV block with random tail padding of length `total - value.len()`.
pub fn pack_tllv_block(
    tag: u64,
    value: &[u8],
    total: u32,
    rng: &mut impl RngCore,
) -> Result<Vec<u8>> {
    let vlen = value.len() as u32;
    if total % 16 != 0 {
        bail!("TLLV 0x{tag:016x}: total={total} is not a multiple of 16");
    }
    if total < vlen {
        bail!("TLLV 0x{tag:016x}: total={total} < vlen={vlen}");
    }
    let pad_len = (total - vlen) as usize;
    let mut out = Vec::with_capacity(16 + total as usize);
    out.extend_from_slice(&tag.to_be_bytes());
    out.extend_from_slice(&total.to_be_bytes());
    out.extend_from_slice(&vlen.to_be_bytes());
    out.extend_from_slice(value);
    if pad_len > 0 {
        let mut pad = vec![0u8; pad_len];
        rng.fill_bytes(&mut pad);
        out.extend_from_slice(&pad);
    }
    Ok(out)
}

/// Pack one 16-byte-aligned TLLV block, growing `total` to at least `min_total`.
pub fn pack_tllv_block_min(
    tag: u64,
    value: &[u8],
    rng: &mut impl RngCore,
    min_total: u32,
) -> Result<Vec<u8>> {
    let vlen = value.len() as u32;
    let base_total = align16_min(vlen);
    let mut total = base_total.max(min_total);
    if total % 16 != 0 {
        total = ((total + 15) / 16) * 16;
    }
    pack_tllv_block(tag, value, total, rng)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TllvBlock {
    pub index: usize,
    pub offset: usize,
    pub tag: u64,
    pub total: u32,
    pub vlen: u32,
    pub value: Vec<u8>,
    pub pad: Vec<u8>,
}

impl TllvBlock {
    pub fn is_semantic(&self) -> bool {
        is_known_tag(self.tag)
    }
}

/// Parse a complete (non-sparse) plaintext TLLV stream into blocks.
pub fn parse_tllv_stream(data: &[u8]) -> Result<Vec<TllvBlock>> {
    let mut off = 0usize;
    let mut blocks = Vec::new();
    let mut idx = 0usize;
    while off < data.len() {
        if off + 16 > data.len() {
            bail!("Truncated TLLV header at offset {off}");
        }
        let tag = u64::from_be_bytes(data[off..off + 8].try_into().expect("8 bytes"));
        let total = u32::from_be_bytes(data[off + 8..off + 12].try_into().expect("4 bytes"));
        let vlen = u32::from_be_bytes(data[off + 12..off + 16].try_into().expect("4 bytes"));
        if total % 16 != 0 || total < vlen || off + 16 + total as usize > data.len() {
            bail!(
                "Invalid TLLV at offset {off}: tag=0x{tag:016x}, total={total}, vlen={vlen}, len={}",
                data.len()
            );
        }
        let val_start = off + 16;
        let val_end = val_start + vlen as usize;
        let block_end = val_start + total as usize;
        blocks.push(TllvBlock {
            index: idx,
            offset: off,
            tag,
            total,
            vlen,
            value: data[val_start..val_end].to_vec(),
            pad: data[val_end..block_end].to_vec(),
        });
        off = block_end;
        idx += 1;
    }
    Ok(blocks)
}

// ---------------------------------------------------------------------------
// Layout model + stream builder
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaddingBlockSpec {
    pub total: u32,
    pub vlen: u32,
    pub tag: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Gap {
    Blocks(Vec<PaddingBlockSpec>),
    Raw(usize),
}

impl Default for Gap {
    fn default() -> Self {
        Gap::Blocks(Vec::new())
    }
}

#[derive(Debug, Clone)]
pub struct StreamLayout {
    pub semantic_totals: HashMap<u64, u32>,
    pub gaps_before: Vec<Gap>,
    pub tail_gap: Gap,
    pub return_request_decoy_count: usize,
    pub include_segment2: bool,
    pub truncate_to_bytes: Option<usize>,
    pub raw_gap_fill_byte: Option<u8>,
}

impl Default for StreamLayout {
    fn default() -> Self {
        Self {
            semantic_totals: HashMap::new(),
            gaps_before: Vec::new(),
            tail_gap: Gap::default(),
            return_request_decoy_count: 5,
            include_segment2: true,
            truncate_to_bytes: None,
            raw_gap_fill_byte: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct TllvStreamOptions {
    pub layout: Option<StreamLayout>,
    pub return_request_decoy_count: usize,
    pub ext_device_auth_body: Option<[u8; 80]>,
    pub session_key_r1_integrity: Option<[u8; 16]>,
    pub session_key_r1: Option<[u8; 112]>,
    pub r2: Option<[u8; 21]>,
    pub playback_state: u32,
    pub include_segment2: bool,
}

impl Default for TllvStreamOptions {
    fn default() -> Self {
        Self {
            layout: None,
            return_request_decoy_count: 5,
            ext_device_auth_body: None,
            session_key_r1_integrity: None,
            session_key_r1: None,
            r2: None,
            playback_state: CONST_PLAYBACK_STATE_READY_TO_START,
            include_segment2: true,
        }
    }
}

fn rand_bytes(rng: &mut impl RngCore, n: usize) -> Vec<u8> {
    if n == 0 {
        return Vec::new();
    }
    let mut out = vec![0u8; n];
    rng.fill_bytes(&mut out);
    out
}

fn rand_array<const N: usize>(rng: &mut impl RngCore) -> [u8; N] {
    let mut out = [0u8; N];
    rng.fill_bytes(&mut out);
    out
}

fn rand_u32(rng: &mut impl RngCore) -> u32 {
    u32::from_be_bytes(rand_array::<4>(rng))
}

fn rand_int(rng: &mut impl RngCore, lo: usize, hi: usize) -> usize {
    let span = hi - lo + 1;
    if span <= 1 {
        return lo;
    }
    lo + (rand_u32(rng) as usize % span)
}

fn rand_decoy_tag(rng: &mut impl RngCore, used: &mut HashSet<u64>) -> u64 {
    for attempt in 0..16u64 {
        let mut t = u64::from_be_bytes(rand_array::<8>(rng));
        if attempt > 0 {
            t ^= attempt.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        }
        if t != 0 && !is_known_tag(t) && !used.contains(&t) {
            used.insert(t);
            return t;
        }
    }
    let mut t = 0x5A5A_5A5A_5A5A_5A5Au64 ^ used.len() as u64;
    while t == 0 || is_known_tag(t) || used.contains(&t) {
        t = t.wrapping_add(1);
    }
    used.insert(t);
    t
}

fn generate_default_layout(
    rng: &mut impl RngCore,
    emitted_tags: &[u64],
    return_request_decoy_count: usize,
) -> StreamLayout {
    let mut gaps_before: Vec<Gap> = Vec::with_capacity(emitted_tags.len());
    for (i, _tag) in emitted_tags.iter().enumerate() {
        if i == 0 {
            gaps_before.push(Gap::Blocks(Vec::new()));
            continue;
        }
        let n_dec = if i <= 8 {
            rand_int(rng, 1, 3)
        } else {
            rand_int(rng, 0, 3)
        };
        let mut specs = Vec::with_capacity(n_dec);
        for _ in 0..n_dec {
            let vlen = rand_int(rng, 0, 80) as u32;
            let extra = rand_int(rng, 0, 6) as u32 * 16;
            let total = align16_min(vlen) + extra;
            specs.push(PaddingBlockSpec {
                total,
                vlen,
                tag: None,
            });
        }
        gaps_before.push(Gap::Blocks(specs));
    }

    if let Some(rr_idx) = emitted_tags.iter().position(|&t| t == TAG_RETURN_REQUEST) {
        if rr_idx > 0 {
            let mut preceding: usize = gaps_before[..=rr_idx]
                .iter()
                .map(|gap| match gap {
                    Gap::Blocks(specs) => specs.len(),
                    Gap::Raw(_) => 0,
                })
                .sum();
            while preceding < return_request_decoy_count {
                let vlen = rand_int(rng, 4, 48) as u32;
                let spec = PaddingBlockSpec {
                    total: align16_min(vlen) + 16,
                    vlen,
                    tag: None,
                };
                if let Some(Gap::Blocks(specs)) = gaps_before.get_mut(1) {
                    specs.push(spec);
                }
                preceding += 1;
            }
        }
    }

    let n_tail = rand_int(rng, 1, 3);
    let mut tail_specs = Vec::with_capacity(n_tail);
    for _ in 0..n_tail {
        let vlen = rand_int(rng, 0, 64) as u32;
        let extra = rand_int(rng, 0, 4) as u32 * 16;
        tail_specs.push(PaddingBlockSpec {
            total: align16_min(vlen) + extra,
            vlen,
            tag: None,
        });
    }

    StreamLayout {
        semantic_totals: HashMap::new(),
        gaps_before,
        tail_gap: Gap::Blocks(tail_specs),
        return_request_decoy_count,
        include_segment2: true,
        truncate_to_bytes: None,
        raw_gap_fill_byte: None,
    }
}

/// Build an SPC plaintext TLLV stream.
pub fn build_tllv_stream(
    key_uri: &str,
    _adam_id: u64,
    movie_id: u64,
    now: u32,
    rng: &mut impl RngCore,
    opts: &TllvStreamOptions,
) -> Result<Vec<u8>> {
    let use_seg2 = opts
        .layout
        .as_ref()
        .map(|l| l.include_segment2)
        .unwrap_or(opts.include_segment2);
    let emitted_tags: Vec<u64> = if use_seg2 {
        ALL_SEMANTIC_TAGS.to_vec()
    } else {
        SEGMENT1_TAGS.to_vec()
    };
    let rr_decoy_cnt = opts
        .layout
        .as_ref()
        .map(|l| l.return_request_decoy_count)
        .unwrap_or(opts.return_request_decoy_count);

    let default_layout;
    let layout: &StreamLayout = match &opts.layout {
        Some(layout) => layout,
        None => {
            default_layout = generate_default_layout(rng, &emitted_tags, rr_decoy_cnt);
            &default_layout
        }
    };

    let key_uri_bytes = key_uri.as_bytes();
    let rr_pos = emitted_tags
        .iter()
        .position(|&t| t == TAG_RETURN_REQUEST)
        .unwrap_or(emitted_tags.len());

    let mut used_tags: HashSet<u64> = ALL_SEMANTIC_TAGS.iter().copied().collect();
    let mut rendered_gaps: Vec<Vec<u8>> = Vec::with_capacity(emitted_tags.len());
    let mut decoy_tags_before_rr: Vec<u64> = Vec::new();

    for i in 0..emitted_tags.len() {
        let mut buf: Vec<u8> = Vec::new();
        match layout.gaps_before.get(i) {
            Some(Gap::Raw(n)) if *n > 0 => match layout.raw_gap_fill_byte {
                Some(b) => buf.extend(std::iter::repeat(b).take(*n)),
                None => buf.extend_from_slice(&rand_bytes(rng, *n)),
            },
            Some(Gap::Blocks(specs)) => {
                for spec in specs {
                    let dtag = match spec.tag {
                        Some(tag) => tag,
                        None => rand_decoy_tag(rng, &mut used_tags),
                    };
                    used_tags.insert(dtag);
                    if i <= rr_pos {
                        decoy_tags_before_rr.push(dtag);
                    }
                    let dval = rand_bytes(rng, spec.vlen as usize);
                    buf.extend_from_slice(&pack_tllv_block(dtag, &dval, spec.total, rng)?);
                }
            }
            _ => {}
        }
        rendered_gaps.push(buf);
    }

    let mut rr_decoys: Vec<u64> = Vec::new();
    let mut pool = decoy_tags_before_rr;
    while rr_decoys.len() < rr_decoy_cnt && !pool.is_empty() {
        let pick = rand_int(rng, 0, pool.len() - 1);
        rr_decoys.push(pool.remove(pick));
    }
    while rr_decoys.len() < rr_decoy_cnt {
        rr_decoys.push(rand_decoy_tag(rng, &mut used_tags));
    }

    let ext88_body: [u8; 80] = match opts.ext_device_auth_body {
        Some(body) => body,
        None => rand_array(rng),
    };
    let r1_int_val: [u8; 16] = match opts.session_key_r1_integrity {
        Some(value) => value,
        None => rand_array(rng),
    };
    let r1_val: [u8; 112] = match opts.session_key_r1 {
        Some(value) => value,
        None => rand_array(rng),
    };
    let r2_val: [u8; 21] = match opts.r2 {
        Some(value) => value,
        None => rand_array(rng),
    };

    let mut semantic: HashMap<u64, Vec<u8>> = HashMap::new();
    let anti_replay_seed = rand_bytes(rng, 16);
    let transaction_id = rand_bytes(rng, 8);
    let streaming_indicator = rand_bytes(rng, 8);
    let ext_session_nonce = rand_bytes(rng, 8);
    let mut offline_sync = Vec::with_capacity(40);
    offline_sync.extend_from_slice(&CONST_OFFLINE_SYNC_VERSION);
    offline_sync.extend_from_slice(&rand_bytes(rng, 36));

    let mut ext_client_version = Vec::with_capacity(16);
    ext_client_version.extend_from_slice(&1u64.to_be_bytes());
    ext_client_version.extend_from_slice(&10u64.to_be_bytes());

    let mut ext_device_auth = Vec::with_capacity(88);
    ext_device_auth.extend_from_slice(&CONST_EXT_DEVICE_AUTH_HEADER);
    ext_device_auth.extend_from_slice(&ext88_body);

    let mut return_request = Vec::with_capacity(24 + rr_decoys.len() * 8);
    return_request.extend_from_slice(&TAG_ASSET_ID.to_be_bytes());
    return_request.extend_from_slice(&TAG_TRANSACTION_ID.to_be_bytes());
    return_request.extend_from_slice(&TAG_EXT_SESSION_NONCE.to_be_bytes());
    for decoy in &rr_decoys {
        return_request.extend_from_slice(&decoy.to_be_bytes());
    }

    let mut media_playback_state = Vec::with_capacity(16);
    media_playback_state.extend_from_slice(&now.to_be_bytes());
    media_playback_state.extend_from_slice(&opts.playback_state.to_be_bytes());
    media_playback_state.extend_from_slice(&movie_id.to_be_bytes());

    let mut client_capabilities = Vec::with_capacity(16);
    client_capabilities.extend_from_slice(&0u64.to_be_bytes());
    client_capabilities.extend_from_slice(&0x5Fu64.to_be_bytes());

    semantic.insert(TAG_SECURITY_LEVEL_REPORT, const_security_level_report().to_vec());
    semantic.insert(TAG_ANTI_REPLAY_SEED, anti_replay_seed);
    semantic.insert(TAG_ASSET_ID, key_uri_bytes.to_vec());
    semantic.insert(TAG_TRANSACTION_ID, transaction_id);
    semantic.insert(TAG_PROTOCOL_VERSION_USED, 1u32.to_be_bytes().to_vec());
    semantic.insert(TAG_PROTOCOL_VERSIONS_SUPPORTED, 1u32.to_be_bytes().to_vec());
    semantic.insert(TAG_EXT_CLIENT_VERSION, ext_client_version);
    semantic.insert(TAG_EXT_DEVICE_AUTH_BLOCK, ext_device_auth);
    semantic.insert(TAG_RETURN_REQUEST, return_request);
    semantic.insert(TAG_STREAMING_INDICATOR, streaming_indicator);
    semantic.insert(TAG_EXT_BUILD_CAPABILITY, CONST_EXT_BUILD_CAPABILITY.to_vec());
    semantic.insert(TAG_MEDIA_PLAYBACK_STATE, media_playback_state);
    semantic.insert(TAG_EXT_SESSION_NONCE, ext_session_nonce);
    semantic.insert(TAG_OFFLINE_SYNC, offline_sync);
    semantic.insert(TAG_CLIENT_CAPABILITIES, client_capabilities);
    semantic.insert(TAG_DEVICE_INFO, CONST_DEVICE_INFO.to_vec());
    semantic.insert(TAG_SESSION_KEY_R1_INTEGRITY, r1_int_val.to_vec());
    semantic.insert(TAG_SESSION_KEY_R1, r1_val.to_vec());
    semantic.insert(TAG_R2, r2_val.to_vec());

    let mut out: Vec<u8> = Vec::new();
    for (i, &tag) in emitted_tags.iter().enumerate() {
        out.extend_from_slice(&rendered_gaps[i]);
        let value = semantic
            .get(&tag)
            .ok_or_else(|| crate::error::Error::new(format!("missing semantic value for 0x{tag:016x}")))?;
        let total = match layout.semantic_totals.get(&tag) {
            Some(&total) => total,
            None => {
                let extra_blocks = rand_int(rng, 0, 10) as u32;
                align16_min(value.len() as u32) + extra_blocks * 16
            }
        };
        out.extend_from_slice(&pack_tllv_block(tag, value, total, rng)?);
    }

    match &layout.tail_gap {
        Gap::Raw(n) if *n > 0 => match layout.raw_gap_fill_byte {
            Some(b) => out.extend(std::iter::repeat(b).take(*n)),
            None => out.extend_from_slice(&rand_bytes(rng, *n)),
        },
        Gap::Blocks(specs) => {
            for spec in specs {
                let dtag = match spec.tag {
                    Some(tag) => tag,
                    None => rand_decoy_tag(rng, &mut used_tags),
                };
                used_tags.insert(dtag);
                let dval = rand_bytes(rng, spec.vlen as usize);
                out.extend_from_slice(&pack_tllv_block(dtag, &dval, spec.total, rng)?);
            }
        }
        _ => {}
    }

    if let Some(limit) = layout.truncate_to_bytes {
        if out.len() > limit {
            out.truncate(limit);
        }
    }
    Ok(out)
}
