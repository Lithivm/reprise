//! High-level orchestration: build one complete, self-verified SPC v2/v3 message
//! (Kotone `generator.py` port, MIT).

use std::time::{SystemTime, UNIX_EPOCH};

use rand::rngs::OsRng;
use rand::{CryptoRng, RngCore};

use crate::aescrypto::aes128_cbc_decrypt_nopad;
use crate::bail;
use crate::container::{self, ParseSpcOptions};
use crate::device_auth;
use crate::error::Result;
use crate::fields;
use crate::movieid;
use crate::options::{self, SpcTllvOptions};
use crate::pyrandom::PyRandom;
use crate::session_key::{self, SessionKeyParts};
use crate::tllv::{self, TllvStreamOptions};

pub const SEED_TLLV: u64 = 0x544C_4C56;
pub const SEED_EXT: u64 = 0x4558_5441;
pub const SEED_R1: u64 = 0x5231_4446;
pub const SEED_SPCK: u64 = 0x5350_434B;
pub const SEED_IV: u64 = 0x4441_5441;
pub const SEED_TLLV_OPTIONS: u64 = 0x1357_2468;

#[derive(Debug, Clone)]
enum AnyRng {
    Py(PyRandom),
    Os,
}

impl AnyRng {
    fn py(seed: u64) -> Self {
        AnyRng::Py(PyRandom::new(seed))
    }

    fn randbytes(&mut self, n: usize) -> Vec<u8> {
        match self {
            AnyRng::Py(p) => p.randbytes(n),
            AnyRng::Os => {
                let mut out = vec![0u8; n];
                OsRng.fill_bytes(&mut out);
                out
            }
        }
    }
}

impl RngCore for AnyRng {
    fn next_u32(&mut self) -> u32 {
        match self {
            AnyRng::Py(p) => p.next_u32(),
            AnyRng::Os => OsRng.next_u32(),
        }
    }

    fn next_u64(&mut self) -> u64 {
        match self {
            AnyRng::Py(p) => p.next_u64(),
            AnyRng::Os => OsRng.next_u64(),
        }
    }

    fn fill_bytes(&mut self, dest: &mut [u8]) {
        match self {
            AnyRng::Py(p) => p.fill_bytes(dest),
            AnyRng::Os => OsRng.fill_bytes(dest),
        }
    }

    fn try_fill_bytes(&mut self, dest: &mut [u8]) -> std::result::Result<(), rand::Error> {
        self.fill_bytes(dest);
        Ok(())
    }
}

/// Every input needed to build one SPC v2 message.
///
/// Only `cert_der` and `key_uri` are mandatory. Fields left as `None` are derived
/// from `seed` (deterministically, matching kotone's seeding contract) or from the OS.
#[derive(Debug, Clone)]
pub struct SpcRequest {
    pub cert_der: Vec<u8>,
    pub key_uri: String,
    pub adam_id: u64,
    pub movie_id: Option<u64>,
    pub now: Option<u32>,
    pub seed: Option<u64>,
    pub spck: Option<Vec<u8>>,
    pub data_iv: Option<Vec<u8>>,

    pub r2: Option<Vec<u8>>,
    pub session_key_r1: Option<Vec<u8>>,
    pub session_key_r1_integrity: Option<Vec<u8>>,
    pub sk: Option<Vec<u8>>,
    pub hu: Option<Vec<u8>>,
    pub r1: Option<Vec<u8>>,
    pub r1_iv: Option<Vec<u8>>,
    pub config: Option<String>,

    pub ext_device_auth_body: Option<Vec<u8>>,
    pub ext_nonce16: Option<Vec<u8>>,
    pub ext_tail32: Option<Vec<u8>>,
}

impl SpcRequest {
    pub fn new(cert_der: Vec<u8>, key_uri: impl Into<String>) -> Self {
        Self {
            cert_der,
            key_uri: key_uri.into(),
            adam_id: 0,
            movie_id: None,
            now: None,
            seed: None,
            spck: None,
            data_iv: None,
            r2: None,
            session_key_r1: None,
            session_key_r1_integrity: None,
            sk: None,
            hu: None,
            r1: None,
            r1_iv: None,
            config: None,
            ext_device_auth_body: None,
            ext_nonce16: None,
            ext_tail32: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SpcSummary {
    pub total_len: usize,
    pub header_len: usize,
    pub version: u32,
    pub reserved: u32,
    pub data_iv: [u8; 16],
    pub cert_hash: [u8; 20],
    pub leaf_cert_index: usize,
    pub leaf_cert_offset: usize,
    pub leaf_cert_len: usize,
    pub payload_len: u32,
    pub payload_blocks_16b: usize,
    pub tllv_total_blocks: usize,
    pub tllv_semantic_blocks: usize,
    pub tllv_padding_blocks: usize,
    pub movie_id: u64,
    pub movie_id_valid: bool,
    pub adam_id: u64,
    pub key_uri: String,
    pub now: u32,
    pub seed: Option<u64>,
    pub self_check_valid: bool,
    pub r2: [u8; 21],
    pub dask: [u8; 16],
    pub r1_integrity: [u8; 16],
}

/// Cryptographic session materials extracted from a generated SPC payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpcMaterials {
    pub spck: [u8; 16],
    pub data_iv: [u8; 16],
    pub anti_replay_seed: Vec<u8>,
    pub r2: [u8; 21],
    pub dask: [u8; 16],
    pub sk: [u8; 16],
    pub hu: [u8; 20],
    pub r1: [u8; 44],
    pub r1_integrity: [u8; 16],
    pub asset_id: String,
    pub media_playback_hex: String,
}

#[derive(Debug, Clone)]
pub struct SpcResult {
    pub data: Vec<u8>,
    pub tllv: Vec<u8>,
    pub summary: SpcSummary,
    pub materials: SpcMaterials,
}

fn require_len<'a>(value: &'a [u8], n: usize, name: &str) -> Result<&'a [u8]> {
    if value.len() != n {
        bail!("{name} must be {n} bytes, got {}", value.len());
    }
    Ok(value)
}

fn to_arr<const N: usize>(value: &[u8], name: &str) -> Result<[u8; N]> {
    if value.len() != N {
        bail!("{name} must be {N} bytes, got {}", value.len());
    }
    let mut out = [0u8; N];
    out.copy_from_slice(value);
    Ok(out)
}

fn unix_now() -> u32 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as u32)
        .unwrap_or(0)
}

struct SessionBlock {
    r2: [u8; 21],
    r1_blob: [u8; 112],
    r1_integrity: [u8; 16],
    dask: [u8; 16],
    sk: [u8; 16],
    hu: [u8; 20],
    r1: [u8; 44],
}

fn build_session_block(request: &SpcRequest, r1_rng: &mut AnyRng) -> Result<SessionBlock> {
    let r2: [u8; 21] = match &request.r2 {
        Some(v) => to_arr(require_len(v, 21, "r2")?, "r2")?,
        None => to_arr(&r1_rng.randbytes(21), "r2")?,
    };

    let (r1_blob, r1_integrity): ([u8; 112], [u8; 16]) = if let Some(blob) = &request.session_key_r1 {
        let blob: [u8; 112] = to_arr(require_len(blob, 112, "session_key_r1")?, "session_key_r1")?;
        let integrity = match &request.session_key_r1_integrity {
            Some(v) => to_arr(require_len(v, 16, "session_key_r1_integrity")?, "session_key_r1_integrity")?,
            None => {
                let dask = session_key::dfunc(&r2)?;
                let pt96 = aes128_cbc_decrypt_nopad(&dask, &blob[..16], &blob[16..])?;
                to_arr(&pt96[80..96], "integrity")?
            }
        };
        (blob, integrity)
    } else {
        let hu: Option<[u8; 20]> = match (&request.hu, &request.config) {
            (Some(v), _) => Some(to_arr(require_len(v, 20, "hu")?, "hu")?),
            (None, Some(config)) => Some(session_key::derive_hu_from_config(Some(config))),
            (None, None) => None,
        };
        let parts = SessionKeyParts {
            sk: match &request.sk {
                Some(v) => Some(to_arr(require_len(v, 16, "sk")?, "sk")?),
                None => None,
            },
            hu,
            r1: match &request.r1 {
                Some(v) => Some(to_arr(require_len(v, 44, "r1")?, "r1")?),
                None => None,
            },
            iv: match &request.r1_iv {
                Some(v) => Some(to_arr(require_len(v, 16, "r1_iv")?, "r1_iv")?),
                None => None,
            },
            integrity: match &request.session_key_r1_integrity {
                Some(v) => Some(to_arr(require_len(v, 16, "session_key_r1_integrity")?, "session_key_r1_integrity")?),
                None => None,
            },
        };
        session_key::build_session_key_r1(&r2, parts, r1_rng)?
    };

    let check = session_key::verify_session_key_r1(&r2, &r1_blob, &r1_integrity)?;
    if !check.valid {
        bail!("SessionKeyR1 failed the D(R2) AES-128-CBC integrity self-check");
    }
    Ok(SessionBlock {
        r2,
        r1_blob,
        r1_integrity,
        dask: check.dask,
        sk: check.sk,
        hu: check.hu,
        r1: check.r1,
    })
}

/// Build one SPC v2 message and run the full self-verification chain.
///
/// OAEP randomness for the SPCK wrapping comes from `crypto_rng`.
pub fn generate_with_crypto_rng(
    request: &SpcRequest,
    crypto_rng: &mut (impl RngCore + CryptoRng),
) -> Result<SpcResult> {
    if request.key_uri.is_empty() {
        bail!("key_uri must not be empty");
    }
    if request.cert_der.is_empty() {
        bail!("cert_der must be non-empty bytes");
    }
    let cert_der = request.cert_der.as_slice();
    let leaf = container::select_leaf_cert(cert_der)?;

    let (mut tllv_rng, mut ext_rng, mut r1_rng) = match request.seed {
        Some(seed) => (
            AnyRng::py(seed ^ SEED_TLLV),
            AnyRng::py(seed ^ SEED_EXT),
            AnyRng::py(seed ^ SEED_R1),
        ),
        None => (AnyRng::Os, AnyRng::Os, AnyRng::Os),
    };

    let session = build_session_block(request, &mut r1_rng)?;

    let seed = request.seed;
    let spck: [u8; 16] = match &request.spck {
        Some(v) => to_arr(require_len(v, 16, "spck")?, "spck")?,
        None => match seed {
            Some(s) => to_arr(&PyRandom::new(s ^ SEED_SPCK).randbytes(16), "spck")?,
            None => {
                let mut b = [0u8; 16];
                OsRng.fill_bytes(&mut b);
                b
            }
        },
    };
    let data_iv: [u8; 16] = match &request.data_iv {
        Some(v) => to_arr(require_len(v, 16, "data_iv")?, "data_iv")?,
        None => match seed {
            Some(s) => to_arr(&PyRandom::new(s ^ SEED_IV).randbytes(16), "data_iv")?,
            None => {
                let mut b = [0u8; 16];
                OsRng.fill_bytes(&mut b);
                b
            }
        },
    };
    let movie_id: u64 = match request.movie_id {
        Some(v) => v,
        None => match seed {
            Some(s) => movieid::generate_movie_id(s as u32),
            None => movieid::MovieIdGenerator::new_random().next_movie_id(),
        },
    };
    let now_ts: u32 = request.now.unwrap_or_else(unix_now);

    let ext80: [u8; 80] = match &request.ext_device_auth_body {
        Some(v) => to_arr(require_len(v, 80, "ext_device_auth_body")?, "ext_device_auth_body")?,
        None => fields::build_ext_device_auth_body(
            cert_der,
            request.ext_nonce16.as_deref(),
            request.ext_tail32.as_deref(),
            &mut ext_rng,
        )?,
    };
    let ext_check = fields::decrypt_ext_device_auth_body(&ext80, Some(cert_der))?;
    if !ext_check.valid {
        bail!(
            "ExtDeviceAuthBlock body failed the K_EXT/IV_EXT self-check: const8_ok={}, tail_len_ok={}, cert_hash_ok={:?}",
            ext_check.const8_ok,
            ext_check.tail_len_ok,
            ext_check.cert_hash_ok
        );
    }

    let layout = fields::sample_default_layout(request.key_uri.len(), &mut tllv_rng);
    let tllv_bytes = tllv::build_tllv_stream(
        &request.key_uri,
        request.adam_id,
        movie_id,
        now_ts,
        &mut tllv_rng,
        &TllvStreamOptions {
            layout: Some(layout),
            ext_device_auth_body: Some(ext80),
            session_key_r1_integrity: Some(session.r1_integrity),
            session_key_r1: Some(session.r1_blob),
            r2: Some(session.r2),
            ..Default::default()
        },
    )?;

    let spc_bytes = container::build_spc(
        &tllv_bytes,
        cert_der,
        Some(spck),
        Some(data_iv),
        crypto_rng,
    )?;
    let parsed = container::parse_spc(
        &spc_bytes,
        ParseSpcOptions {
            expected_cert_der: Some(cert_der),
            spck: Some(spck),
            ..Default::default()
        },
    )?;
    if !parsed.valid {
        bail!("Generated SPC failed the container self-check: {:?}", parsed.checks);
    }
    if parsed.plaintext_tllv.as_deref() != Some(tllv_bytes.as_slice()) {
        bail!("Generated SPC failed the AES-128-CBC round-trip verification");
    }

    let blocks = tllv::parse_tllv_stream(parsed.plaintext_tllv.as_deref().unwrap_or(&[]))?;
    let sem_count = blocks.iter().filter(|b| b.is_semantic()).count();

    let summary = SpcSummary {
        total_len: parsed.total_len,
        header_len: container::SPC_V2_HEADER_LEN,
        version: parsed.version,
        reserved: parsed.reserved,
        data_iv: parsed.data_iv,
        cert_hash: parsed.cert_hash,
        leaf_cert_index: leaf.index,
        leaf_cert_offset: leaf.offset,
        leaf_cert_len: leaf.der.len(),
        payload_len: parsed.payload_len,
        payload_blocks_16b: parsed.payload_len as usize / 16,
        tllv_total_blocks: blocks.len(),
        tllv_semantic_blocks: sem_count,
        tllv_padding_blocks: blocks.len() - sem_count,
        movie_id,
        movie_id_valid: movieid::is_valid_movie_id(movie_id),
        adam_id: request.adam_id,
        key_uri: request.key_uri.clone(),
        now: now_ts,
        seed,
        self_check_valid: true,
        r2: session.r2,
        dask: session.dask,
        r1_integrity: session.r1_integrity,
    };

    let semantic_value = |tag: u64| -> Vec<u8> {
        blocks
            .iter()
            .find(|block| block.tag == tag && block.is_semantic())
            .map(|block| block.value.clone())
            .unwrap_or_default()
    };
    let anti_replay_seed = semantic_value(tllv::TAG_ANTI_REPLAY_SEED);
    if anti_replay_seed.is_empty() {
        bail!("Generated SPC is missing AntiReplaySeed");
    }
    let asset_value = semantic_value(tllv::TAG_ASSET_ID);
    let media_value = semantic_value(tllv::TAG_MEDIA_PLAYBACK_STATE);
    let mut media_playback_hex = String::with_capacity(media_value.len() * 2);
    for byte in &media_value {
        media_playback_hex.push_str(&format!("{byte:02x}"));
    }
    let materials = SpcMaterials {
        spck,
        data_iv,
        anti_replay_seed,
        r2: session.r2,
        dask: session.dask,
        sk: session.sk,
        hu: session.hu,
        r1: session.r1,
        r1_integrity: session.r1_integrity,
        asset_id: String::from_utf8_lossy(&asset_value).into_owned(),
        media_playback_hex,
    };

    Ok(SpcResult {
        data: spc_bytes,
        tllv: tllv_bytes,
        summary,
        materials,
    })
}

/// Build one SPC v2 message using OS randomness for OAEP.
pub fn generate(request: &SpcRequest) -> Result<SpcResult> {
    generate_with_crypto_rng(request, &mut OsRng)
}

/// Apply `SpcTllvOptions` to a base SPC v2 message and repackage as SPC v2 or v3.
pub fn apply_tllv_options(
    spc_bytes: &[u8],
    cert_der: &[u8],
    spck: &[u8; 16],
    options: &SpcTllvOptions,
    seed: Option<u64>,
    container_version: u32,
    crypto_rng: &mut (impl RngCore + CryptoRng),
) -> Result<(Vec<u8>, Vec<u8>)> {
    let parsed = container::parse_spc(
        spc_bytes,
        ParseSpcOptions {
            spck: Some(*spck),
            ..Default::default()
        },
    )?;
    if !parsed.valid || parsed.plaintext_tllv.is_none() {
        bail!("base SPC failed validation before TLLV alignment");
    }
    let plain = parsed.plaintext_tllv.as_deref().unwrap_or(&[]);
    let mut align_rng = match seed {
        Some(s) => AnyRng::py(s ^ SEED_TLLV_OPTIONS),
        None => AnyRng::Os,
    };
    let aligned_plain = options::transform_tllv_stream(plain, options, &mut align_rng)?;

    if container_version == container::SPC_V3_VERSION {
        let (rebuilt_v3, _, _) = container::build_spc_v3_container(
            &aligned_plain,
            cert_der,
            Some(*spck),
            None,
            crypto_rng,
        )?;
        let verify_v3 = container::parse_spc_v3_container(
            &rebuilt_v3,
            Some(cert_der),
            Some(*spck),
            None,
        )?;
        if !verify_v3.valid {
            bail!(
                "aligned SPC v3 failed container validation: {:?}",
                verify_v3.checks
            );
        }
        return Ok((rebuilt_v3, aligned_plain));
    }
    if container_version != container::SPC_V2_VERSION {
        bail!("unsupported SPC container version: {container_version}");
    }
    let rebuilt = container::build_spc(
        &aligned_plain,
        cert_der,
        Some(*spck),
        Some(parsed.data_iv),
        crypto_rng,
    )?;
    let verify = container::parse_spc(
        &rebuilt,
        ParseSpcOptions {
            expected_cert_der: Some(cert_der),
            spck: Some(*spck),
            ..Default::default()
        },
    )?;
    if !verify.valid {
        bail!("aligned SPC failed container validation: {:?}", verify.checks);
    }
    Ok((rebuilt, aligned_plain))
}

/// Options for [`build_spc_v3_video`].
#[derive(Debug, Clone, Default)]
pub struct V3VideoRequest {
    pub config: Option<String>,
    pub spck: Option<Vec<u8>>,
    pub seed: Option<u64>,
    pub now: Option<u32>,
    pub tllv_options: Option<SpcTllvOptions>,
    pub protocol_version_used: u32,
    pub r2_v3: Option<Vec<u8>>,
    pub sk_r1_v3: Option<Vec<u8>>,
    pub ext_device_auth: Option<Vec<u8>>,
    pub device_identity: Option<Vec<u8>>,
    pub windows_ext_context: Option<Vec<u8>>,
}

/// Build an SPC v3 video container message aligned with Main/4K client options.
pub fn build_spc_v3_video(
    cert_der: &[u8],
    key_uri: &str,
    adam_id: u64,
    req: &V3VideoRequest,
    crypto_rng: &mut (impl RngCore + CryptoRng),
) -> Result<SpcResult> {
    let protocol_version_used = if req.protocol_version_used == 0 {
        2
    } else {
        req.protocol_version_used
    };
    let opts = match &req.tllv_options {
        None => SpcTllvOptions::windows_v3_video(
            protocol_version_used,
            req.ext_device_auth.clone(),
            req.device_identity.clone(),
            req.r2_v3.clone(),
            req.sk_r1_v3.clone(),
            req.windows_ext_context.clone(),
        ),
        Some(base) => {
            let mut o = base.clone();
            if req.ext_device_auth.is_some() {
                o.ext_device_auth = req.ext_device_auth.clone();
            }
            if req.device_identity.is_some() {
                o.device_identity = req.device_identity.clone();
            }
            if req.r2_v3.is_some() {
                o.r2_v3 = req.r2_v3.clone();
            }
            if req.sk_r1_v3.is_some() {
                o.sk_r1_v3 = req.sk_r1_v3.clone();
            }
            if req.windows_ext_context.is_some() {
                o.windows_ext_context = req.windows_ext_context.clone();
            }
            o
        }
    };

    let spck_bytes: [u8; 16] = match &req.spck {
        Some(v) => to_arr(require_len(v, 16, "spck")?, "spck")?,
        None => match req.seed {
            Some(s) => to_arr(&PyRandom::new(s ^ SEED_SPCK).randbytes(16), "spck")?,
            None => {
                let mut b = [0u8; 16];
                OsRng.fill_bytes(&mut b);
                b
            }
        },
    };

    let mut base_req = SpcRequest::new(cert_der.to_vec(), key_uri);
    base_req.adam_id = adam_id;
    base_req.config = req.config.clone();
    base_req.spck = Some(spck_bytes.to_vec());
    base_req.seed = req.seed;
    base_req.now = req.now;
    let base = generate_with_crypto_rng(&base_req, crypto_rng)?;

    let (v3_bytes, aligned_plain) = apply_tllv_options(
        &base.data,
        cert_der,
        &spck_bytes,
        &opts,
        req.seed,
        container::SPC_V3_VERSION,
        crypto_rng,
    )?;

    let mut summary = base.summary;
    summary.version = container::SPC_V3_VERSION;
    summary.total_len = v3_bytes.len();
    summary.header_len = container::SPC_V3_HEADER_LEN;
    let materials = base.materials;
    Ok(SpcResult {
        data: v3_bytes,
        tllv: aligned_plain,
        summary,
        materials,
    })
}

/// Convenience helper mirroring `kotone.device_auth` exports.
pub fn macos_device_identity_from_uuid(
    io_platform_uuid: &str,
    os_version: u32,
) -> Result<[u8; device_auth::MACOS_DEVICE_IDENTITY_LEN]> {
    device_auth::encode_macos_device_identity_from_uuid(io_platform_uuid, 1, 0, os_version)
}

/// Verify a key URI is present in parsed TLLV blocks (helper for self-checks).
pub fn tllv_asset_id(blocks: &[tllv::TllvBlock]) -> Option<&[u8]> {
    blocks
        .iter()
        .find(|b| b.is_semantic() && b.tag == tllv::TAG_ASSET_ID)
        .map(|b| b.value.as_slice())
}
