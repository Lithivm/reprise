//! Configurable SPC TLLV options, client presets, and TLLV stream alignment
//! (Kotone `options.py` port, MIT).

use std::collections::{HashMap, HashSet};

use rand::RngCore;

use crate::bail;
use crate::device_auth;
use crate::error::Result;
use crate::tllv;

pub const SKR1_V3_VERSION_UUID: [u8; 16] = [
    0x6d, 0xe8, 0x4b, 0x4d, 0xcb, 0xe4, 0x28, 0xb1, 0xc3, 0xd5, 0xa6, 0xcc, 0x0d, 0xcf, 0xaa, 0x34,
];
pub const SKR1_V3_MAX_LEN: usize = 256;
pub const SKR1_V3_STD_LEN: usize = 96;
pub const R2_V3_MAX_LEN: usize = 64;
pub const R2_V3_STD_LEN: usize = 21;

pub const MACOS_PROTOCOL_VERSIONS_SUPPORTED: [u32; 3] = [1, 2, 4];
pub const MACOS_DEVICE_IDENTITY_LEN: usize = device_auth::MACOS_DEVICE_IDENTITY_LEN;
pub const MACOS_PLATFORM_EXT_LEN: usize = 8;
pub const APPLE_SILICON_CHIP_ID_LEN: usize = 28;

pub const SECURITY_LEVEL_AUDIO: u64 = 0x17D9_9D57_4EED_567D;
pub const SECURITY_LEVEL_BASELINE: u64 = 0x32F0_0049_66A5_C4F8;
pub const SECURITY_LEVEL_MAIN: u64 = 0x4E7F_D924_21D5_88B4;

pub const CAPABILITIES_BASELINE: u64 = 0x5F;
pub const CAPABILITIES_MAIN: u64 = 0x7F;

pub const DEVICE_TYPE_ANDROID: u64 = 0x61F5_68A4_799C_EF9B;
pub const DEVICE_TYPE_MAC: u64 = 0x358C_41B1_EC78_F599;
pub const DEVICE_TYPE_IOS: u64 = 0x8551_FD5E_31F4_79B3;
pub const DEVICE_TYPE_TV: u64 = 0xC150_0767_C86C_1FAE;
pub const DEVICE_TYPE_WINDOWS: u64 = 0xFFFF_FFFF_F183_2AC9;

pub const KEY_FORMAT_V1_ENCRYPTED_CK: u64 = 0x58B3_8165_AF0E_3D5A;
pub const KEY_FORMAT_EXTENDED_ALT: u64 = 0xC548_FE97_476B_5220;
pub const KEY_FORMAT_VIDEO_EXTENDED: u64 = 0x657F_8B8D_A628_EF83;
pub const DEFAULT_SUPPORTED_KEY_FORMATS: [u64; 3] = [
    KEY_FORMAT_V1_ENCRYPTED_CK,
    KEY_FORMAT_EXTENDED_ALT,
    KEY_FORMAT_VIDEO_EXTENDED,
];
pub const MACOS_SUPPORTED_KEY_FORMATS: [u64; 3] = DEFAULT_SUPPORTED_KEY_FORMATS;

pub const KEY_FORMAT_V1_ENCRYPTED_CK_WINDOWS: u64 = 0xFFFF_FFFF_AF0E_3D5A;
pub const KEY_FORMAT_EXTENDED_ALT_WINDOWS: u64 = 0x0000_0000_476B_5220;
pub const KEY_FORMAT_VIDEO_EXTENDED_WINDOWS: u64 = 0xFFFF_FFFF_A628_EF83;
pub const WINDOWS_SUPPORTED_KEY_FORMATS: [u64; 3] = [
    KEY_FORMAT_V1_ENCRYPTED_CK_WINDOWS,
    KEY_FORMAT_EXTENDED_ALT_WINDOWS,
    KEY_FORMAT_VIDEO_EXTENDED_WINDOWS,
];
pub const WINDOWS_PROTOCOL_VERSIONS_SUPPORTED: [u32; 3] = [1, 2, 4];

pub const STREAMING_INDICATOR_DEFAULT: u64 = 0xABB0_256A_3184_3974;
pub const STREAMING_INDICATOR_ALT: u64 = 0xB25E_8ADB_EE01_F4D5;
pub const STREAMING_INDICATOR_AIRPLAY: u64 = STREAMING_INDICATOR_DEFAULT;
pub const STREAMING_INDICATOR_AV_ADAPTER: u64 = STREAMING_INDICATOR_ALT;
pub const WINDOWS_EXT_CONTEXT_MAGIC: u32 = 0x87E5_AC08;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpcTllvOptions {
    pub security_level: u64,
    pub security_level_kdl: u64,
    pub capabilities_low: u64,
    pub capabilities_high: u64,
    pub protocol_version_used: u32,
    pub protocol_versions_supported: Vec<u32>,
    pub supported_key_formats: Option<Vec<u64>>,
    pub device_type: Option<u64>,
    pub device_os_version: u32,
    pub device_class: u32,
    pub kext_deny_list_version: Option<u32>,
    pub streaming_indicator: Option<u64>,
    pub windows_ext_flags: Option<u32>,
    pub windows_ext_context: Option<Vec<u8>>,
    pub ext_device_auth: Option<Vec<u8>>,
    pub device_identity: Option<Vec<u8>>,
    pub r2_v3: Option<Vec<u8>>,
    pub sk_r1_v3: Option<Vec<u8>>,
    pub macos_platform_ext: Option<[u8; MACOS_PLATFORM_EXT_LEN]>,
    pub apple_silicon_attestation: Option<Vec<u8>>,
    pub apple_silicon_chip_id: Option<[u8; APPLE_SILICON_CHIP_ID_LEN]>,
}

impl Default for SpcTllvOptions {
    fn default() -> Self {
        Self {
            security_level: SECURITY_LEVEL_MAIN,
            security_level_kdl: 0,
            capabilities_low: CAPABILITIES_MAIN,
            capabilities_high: 0,
            protocol_version_used: 1,
            protocol_versions_supported: vec![1, 2],
            supported_key_formats: Some(DEFAULT_SUPPORTED_KEY_FORMATS.to_vec()),
            device_type: None,
            device_os_version: 0x000F_0000,
            device_class: 1,
            kext_deny_list_version: None,
            streaming_indicator: None,
            windows_ext_flags: None,
            windows_ext_context: None,
            ext_device_auth: None,
            device_identity: None,
            r2_v3: None,
            sk_r1_v3: None,
            macos_platform_ext: None,
            apple_silicon_attestation: None,
            apple_silicon_chip_id: None,
        }
    }
}

impl SpcTllvOptions {
    /// Default options aligned with the reference macOS/Main client profile.
    pub fn reference_client() -> Self {
        Self {
            device_type: Some(DEVICE_TYPE_MAC),
            protocol_versions_supported: vec![1, 2],
            supported_key_formats: Some(DEFAULT_SUPPORTED_KEY_FORMATS.to_vec()),
            ..Self::default()
        }
    }

    /// Options aligned with the Windows desktop client SPC TLLV profile.
    pub fn windows_client() -> Self {
        Self {
            security_level: SECURITY_LEVEL_MAIN,
            security_level_kdl: 0,
            capabilities_low: CAPABILITIES_MAIN,
            capabilities_high: 0,
            protocol_version_used: 1,
            protocol_versions_supported: WINDOWS_PROTOCOL_VERSIONS_SUPPORTED.to_vec(),
            supported_key_formats: Some(WINDOWS_SUPPORTED_KEY_FORMATS.to_vec()),
            device_type: Some(DEVICE_TYPE_WINDOWS),
            device_os_version: 0,
            device_class: 1,
            streaming_indicator: None,
            windows_ext_flags: Some(0),
            ..Self::default()
        }
    }

    /// Windows Main/4K options paired with optional SPC v3 video session-key fields.
    pub fn windows_v3_video(
        protocol_version_used: u32,
        ext_device_auth: Option<Vec<u8>>,
        device_identity: Option<Vec<u8>>,
        r2_v3: Option<Vec<u8>>,
        sk_r1_v3: Option<Vec<u8>>,
        windows_ext_context: Option<Vec<u8>>,
    ) -> Self {
        Self {
            protocol_version_used,
            ext_device_auth,
            device_identity,
            r2_v3,
            sk_r1_v3,
            windows_ext_context,
            ..Self::windows_client()
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn macos_client(
        main: bool,
        device_os_version: u32,
        kext_deny_list_version: Option<u32>,
        protocol_version_used: u32,
        ext_device_auth: Option<Vec<u8>>,
        device_identity: Option<Vec<u8>>,
        windows_ext_context: Option<Vec<u8>>,
        macos_platform_ext: Option<[u8; MACOS_PLATFORM_EXT_LEN]>,
        apple_silicon_attestation: Option<Vec<u8>>,
        apple_silicon_chip_id: Option<[u8; APPLE_SILICON_CHIP_ID_LEN]>,
        r2_v3: Option<Vec<u8>>,
        sk_r1_v3: Option<Vec<u8>>,
    ) -> Self {
        Self {
            security_level: if main { SECURITY_LEVEL_MAIN } else { SECURITY_LEVEL_BASELINE },
            security_level_kdl: 0,
            capabilities_low: if main { CAPABILITIES_MAIN } else { CAPABILITIES_BASELINE },
            capabilities_high: 0,
            protocol_version_used,
            protocol_versions_supported: MACOS_PROTOCOL_VERSIONS_SUPPORTED.to_vec(),
            supported_key_formats: Some(MACOS_SUPPORTED_KEY_FORMATS.to_vec()),
            device_type: Some(DEVICE_TYPE_MAC),
            device_os_version,
            device_class: 1,
            kext_deny_list_version,
            streaming_indicator: None,
            windows_ext_flags: None,
            windows_ext_context,
            ext_device_auth,
            device_identity,
            r2_v3,
            sk_r1_v3,
            macos_platform_ext,
            apple_silicon_attestation,
            apple_silicon_chip_id,
        }
    }

    /// Default macOS Main client options (`device_os_version=0x001A0703`, `kext_deny_list_version=Some(0)`).
    pub fn macos_client_default() -> Self {
        Self::macos_client(
            true,
            0x001A_0703,
            Some(0),
            1,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn macos_v3_video(
        main: bool,
        device_os_version: u32,
        kext_deny_list_version: Option<u32>,
        protocol_version_used: u32,
        ext_device_auth: Option<Vec<u8>>,
        device_identity: Option<Vec<u8>>,
        windows_ext_context: Option<Vec<u8>>,
        macos_platform_ext: Option<[u8; MACOS_PLATFORM_EXT_LEN]>,
        apple_silicon_attestation: Option<Vec<u8>>,
        apple_silicon_chip_id: Option<[u8; APPLE_SILICON_CHIP_ID_LEN]>,
        r2_v3: Option<Vec<u8>>,
        sk_r1_v3: Option<Vec<u8>>,
    ) -> Self {
        Self::macos_client(
            main,
            device_os_version,
            kext_deny_list_version,
            protocol_version_used,
            ext_device_auth,
            device_identity,
            windows_ext_context,
            macos_platform_ext,
            apple_silicon_attestation,
            apple_silicon_chip_id,
            r2_v3,
            sk_r1_v3,
        )
    }

    /// Baseline options matching legacy kotone defaults.
    pub fn baseline() -> Self {
        Self {
            security_level: SECURITY_LEVEL_BASELINE,
            capabilities_low: CAPABILITIES_BASELINE,
            protocol_version_used: 1,
            protocol_versions_supported: vec![1],
            supported_key_formats: None,
            device_type: None,
            ..Self::default()
        }
    }

    /// 20-byte SecurityLevelReport value.
    pub fn encode_security_level_report(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(20);
        out.extend_from_slice(&1u32.to_be_bytes());
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(&self.security_level.to_be_bytes());
        out.extend_from_slice(&(self.security_level_kdl as u32).to_be_bytes());
        out
    }

    /// 16-byte Capabilities value.
    pub fn encode_capabilities(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(16);
        out.extend_from_slice(&self.capabilities_high.to_be_bytes());
        out.extend_from_slice(&self.capabilities_low.to_be_bytes());
        out
    }

    /// 4-byte ProtocolVersionUsed value.
    pub fn encode_protocol_version_used(&self) -> Result<Vec<u8>> {
        if self.protocol_version_used == 0 {
            bail!(
                "protocol_version_used must be positive (version={})",
                self.protocol_version_used
            );
        }
        Ok(self.protocol_version_used.to_be_bytes().to_vec())
    }

    /// ProtocolVersionsSupported value (4 bytes per version).
    pub fn encode_protocol_versions_supported(&self) -> Result<Vec<u8>> {
        if self.protocol_versions_supported.is_empty() {
            bail!("protocol_versions_supported must not be empty");
        }
        let mut out = Vec::with_capacity(self.protocol_versions_supported.len() * 4);
        for v in &self.protocol_versions_supported {
            out.extend_from_slice(&v.to_be_bytes());
        }
        Ok(out)
    }

    /// SupportedKeyFormats value, or None if omitted.
    pub fn encode_supported_key_formats(&self) -> Option<Vec<u8>> {
        let formats = self.supported_key_formats.as_ref()?;
        if formats.is_empty() {
            return None;
        }
        let mut out = Vec::with_capacity(12 + formats.len() * 8);
        out.extend_from_slice(&1u32.to_be_bytes());
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(&(formats.len() as u32).to_be_bytes());
        for tag in formats {
            out.extend_from_slice(&tag.to_be_bytes());
        }
        Some(out)
    }

    /// 16-byte DeviceInfo value, or None if `device_type` is not configured.
    pub fn encode_device_info(&self) -> Option<Vec<u8>> {
        let device_type = self.device_type?;
        let mut out = Vec::with_capacity(16);
        out.extend_from_slice(&device_type.to_be_bytes());
        out.extend_from_slice(&self.device_os_version.to_be_bytes());
        out.extend_from_slice(&self.device_class.to_be_bytes());
        Some(out)
    }

    /// 4-byte KextDenyList value if configured.
    pub fn encode_kext_deny_list(&self) -> Option<Vec<u8>> {
        self.kext_deny_list_version.map(|v| v.to_be_bytes().to_vec())
    }

    /// 8-byte StreamingIndicator value if configured.
    pub fn encode_streaming_indicator(&self) -> Option<Vec<u8>> {
        self.streaming_indicator.map(|v| v.to_be_bytes().to_vec())
    }

    /// 4-byte Windows extension flags value if configured.
    pub fn encode_windows_ext_flags(&self) -> Option<Vec<u8>> {
        self.windows_ext_flags.map(|v| v.to_be_bytes().to_vec())
    }

    /// Encode the Windows extension context TLLV value.
    pub fn encode_windows_ext_context_value(
        value_u64: u64,
        magic: u32,
        reserved: u32,
        trailing: &[u8],
    ) -> Vec<u8> {
        let mut out = Vec::with_capacity(20 + trailing.len());
        out.extend_from_slice(&magic.to_be_bytes());
        out.extend_from_slice(&reserved.to_be_bytes());
        out.extend_from_slice(&value_u64.to_be_bytes());
        out.extend_from_slice(&(trailing.len() as u32).to_be_bytes());
        out.extend_from_slice(trailing);
        out
    }

    /// Configured Windows extension context bytes if set.
    pub fn encode_windows_ext_context(&self) -> Result<Option<Vec<u8>>> {
        match &self.windows_ext_context {
            None => Ok(None),
            Some(raw) if raw.is_empty() => bail!("windows_ext_context must not be empty when configured"),
            Some(raw) => Ok(Some(raw.clone())),
        }
    }

    /// Encode an ExtDeviceAuthBlock value (8-byte header + body).
    pub fn encode_ext_device_auth_value(body: &[u8], version: u32) -> Result<Vec<u8>> {
        device_auth::encode_ext_device_auth_value(body, version)
    }

    /// Configured ExtDeviceAuthBlock bytes if set.
    pub fn encode_ext_device_auth(&self) -> Result<Option<Vec<u8>>> {
        match &self.ext_device_auth {
            None => Ok(None),
            Some(raw) if raw.is_empty() => bail!("ext_device_auth must not be empty when configured"),
            Some(raw) => Ok(Some(raw.clone())),
        }
    }

    /// Configured DeviceIdentity bytes if set.
    pub fn encode_device_identity(&self) -> Result<Option<Vec<u8>>> {
        match &self.device_identity {
            None => Ok(None),
            Some(raw) if raw.is_empty() => bail!("device_identity must not be empty when configured"),
            Some(raw) => Ok(Some(raw.clone())),
        }
    }

    /// Encode the 36-byte compact macOS DeviceIdentity value.
    pub fn encode_macos_device_identity_value(
        platform_uuid: &[u8],
        version: u32,
        flags: u32,
        os_version: u32,
    ) -> Result<[u8; MACOS_DEVICE_IDENTITY_LEN]> {
        device_auth::encode_macos_device_identity_value(platform_uuid, version, flags, os_version)
    }

    /// Parse an IOPlatformUUID string and encode the 36-byte macOS DeviceIdentity value.
    pub fn encode_macos_device_identity_from_uuid(
        io_platform_uuid: &str,
        version: u32,
        flags: u32,
        os_version: u32,
    ) -> Result<[u8; MACOS_DEVICE_IDENTITY_LEN]> {
        device_auth::encode_macos_device_identity_from_uuid(io_platform_uuid, version, flags, os_version)
    }

    pub fn decode_macos_device_identity_value(
        raw: &[u8],
    ) -> Result<device_auth::DecodedMacosDeviceIdentity> {
        device_auth::decode_macos_device_identity_value(raw)
    }

    /// Configured 8-byte macOS platform extension if set.
    pub fn encode_macos_platform_ext(&self) -> Option<Vec<u8>> {
        self.macos_platform_ext.map(|v| v.to_vec())
    }

    /// Configured Apple Silicon attestation bytes if set.
    pub fn encode_apple_silicon_attestation(&self) -> Result<Option<Vec<u8>>> {
        match &self.apple_silicon_attestation {
            None => Ok(None),
            Some(raw) if raw.is_empty() => {
                bail!("apple_silicon_attestation must not be empty when configured")
            }
            Some(raw) => Ok(Some(raw.clone())),
        }
    }

    /// Configured 28-byte Apple Silicon chip identity if set.
    pub fn encode_apple_silicon_chip_id(&self) -> Option<Vec<u8>> {
        self.apple_silicon_chip_id.map(|v| v.to_vec())
    }

    /// Configured R2_v3 bytes if set (1..=64 bytes).
    pub fn encode_r2_v3(&self) -> Result<Option<Vec<u8>>> {
        match &self.r2_v3 {
            None => Ok(None),
            Some(raw) => {
                if raw.is_empty() || raw.len() > R2_V3_MAX_LEN {
                    bail!(
                        "r2_v3 length must be between 1 and 64 bytes (length={})",
                        raw.len()
                    );
                }
                Ok(Some(raw.clone()))
            }
        }
    }

    /// Configured SK_R1_v3 bytes if set (1..=256 bytes).
    pub fn encode_sk_r1_v3(&self) -> Result<Option<Vec<u8>>> {
        match &self.sk_r1_v3 {
            None => Ok(None),
            Some(raw) => {
                if raw.is_empty() || raw.len() > SKR1_V3_MAX_LEN {
                    bail!(
                        "sk_r1_v3 length must be between 1 and 256 bytes (length={})",
                        raw.len()
                    );
                }
                Ok(Some(raw.clone()))
            }
        }
    }

    /// Tag-to-value mapping for all configured TLLV overrides (in emission order).
    pub fn to_overrides(&self) -> Result<Vec<(u64, Vec<u8>)>> {
        let mut overrides = vec![
            (tllv::TAG_SECURITY_LEVEL_REPORT, self.encode_security_level_report()),
            (tllv::TAG_CLIENT_CAPABILITIES, self.encode_capabilities()),
            (tllv::TAG_PROTOCOL_VERSION_USED, self.encode_protocol_version_used()?),
            (
                tllv::TAG_PROTOCOL_VERSIONS_SUPPORTED,
                self.encode_protocol_versions_supported()?,
            ),
        ];
        if let Some(dev_info) = self.encode_device_info() {
            overrides.push((tllv::TAG_DEVICE_INFO, dev_info));
        }
        if let Some(streaming) = self.encode_streaming_indicator() {
            overrides.push((tllv::TAG_STREAMING_INDICATOR, streaming));
        }
        if let Some(ext_auth) = self.encode_ext_device_auth()? {
            overrides.push((tllv::TAG_EXT_DEVICE_AUTH_BLOCK, ext_auth));
        }
        Ok(overrides)
    }

    fn push_insertion(
        insertions: &mut Vec<(u64, Vec<(u64, Vec<u8>)>)>,
        anchor: u64,
        tag: u64,
        value: Vec<u8>,
    ) {
        match insertions.iter_mut().find(|(a, _)| *a == anchor) {
            Some((_, entries)) => entries.push((tag, value)),
            None => insertions.push((anchor, vec![(tag, value)])),
        }
    }

    /// Optional TLLV blocks inserted after anchor tags when absent from the base stream.
    pub fn to_insertions(&self) -> Result<Vec<(u64, Vec<(u64, Vec<u8>)>)>> {
        let mut insertions: Vec<(u64, Vec<(u64, Vec<u8>)>)> = Vec::new();
        if let Some(skf) = self.encode_supported_key_formats() {
            Self::push_insertion(
                &mut insertions,
                tllv::TAG_SECURITY_LEVEL_REPORT,
                tllv::TAG_SUPPORTED_KEY_FORMATS,
                skf,
            );
        }
        if let Some(ext_ctx) = self.encode_windows_ext_context()? {
            Self::push_insertion(
                &mut insertions,
                tllv::TAG_OFFLINE_SYNC,
                tllv::TAG_WINDOWS_EXT_CONTEXT,
                ext_ctx,
            );
        }
        if let Some(dev_id) = self.encode_device_identity()? {
            Self::push_insertion(&mut insertions, tllv::TAG_DEVICE_INFO, tllv::TAG_DEVICE_IDENTITY, dev_id);
        }
        if let Some(kdl) = self.encode_kext_deny_list() {
            Self::push_insertion(&mut insertions, tllv::TAG_DEVICE_INFO, tllv::TAG_KEXT_DENY_LIST, kdl);
        }
        if let Some(ext_flags) = self.encode_windows_ext_flags() {
            Self::push_insertion(
                &mut insertions,
                tllv::TAG_DEVICE_INFO,
                tllv::TAG_WINDOWS_EXT_FLAGS,
                ext_flags,
            );
        }
        if let Some(mac_ext) = self.encode_macos_platform_ext() {
            Self::push_insertion(
                &mut insertions,
                tllv::TAG_DEVICE_INFO,
                tllv::TAG_MACOS_PLATFORM_EXT,
                mac_ext,
            );
        }
        if let Some(as_attest) = self.encode_apple_silicon_attestation()? {
            Self::push_insertion(
                &mut insertions,
                tllv::TAG_DEVICE_INFO,
                tllv::TAG_APPLE_SILICON_ATTESTATION,
                as_attest,
            );
        }
        if let Some(as_chip) = self.encode_apple_silicon_chip_id() {
            Self::push_insertion(
                &mut insertions,
                tllv::TAG_DEVICE_INFO,
                tllv::TAG_APPLE_SILICON_CHIP_ID,
                as_chip,
            );
        }
        if let Some(r2_v3) = self.encode_r2_v3()? {
            Self::push_insertion(&mut insertions, tllv::TAG_R2, tllv::TAG_R2_V3, r2_v3);
        }
        if let Some(sk_r1_v3) = self.encode_sk_r1_v3()? {
            Self::push_insertion(&mut insertions, tllv::TAG_R2, tllv::TAG_SKR1_V3, sk_r1_v3);
        }
        Ok(insertions)
    }
}

/// Rewrite a plaintext TLLV stream by applying `options` overrides and insertions.
pub fn transform_tllv_stream(
    plaintext_tllv: &[u8],
    options: &SpcTllvOptions,
    rng: &mut impl RngCore,
) -> Result<Vec<u8>> {
    let blocks = tllv::parse_tllv_stream(plaintext_tllv)?;
    let overrides = options.to_overrides()?;
    let override_map: HashMap<u64, &Vec<u8>> =
        overrides.iter().map(|(tag, value)| (*tag, value)).collect();
    let insertions = options.to_insertions()?;

    let mut out: Vec<u8> = Vec::with_capacity(plaintext_tllv.len());
    let mut seen: HashSet<u64> = HashSet::new();
    for block in &blocks {
        let tag = block.tag;
        seen.insert(tag);
        if let Some(value) = override_map.get(&tag) {
            out.extend_from_slice(&tllv::pack_tllv_block_min(tag, value, rng, block.total)?);
        } else {
            out.extend_from_slice(&tag.to_be_bytes());
            out.extend_from_slice(&block.total.to_be_bytes());
            out.extend_from_slice(&block.vlen.to_be_bytes());
            out.extend_from_slice(&block.value);
            out.extend_from_slice(&block.pad);
        }
        if let Some((_, entries)) = insertions.iter().find(|(anchor, _)| *anchor == tag) {
            for (insert_tag, insert_value) in entries {
                if !seen.contains(insert_tag) {
                    out.extend_from_slice(&tllv::pack_tllv_block_min(*insert_tag, insert_value, rng, 0)?);
                    seen.insert(*insert_tag);
                }
            }
        }
    }
    for (tag, value) in &overrides {
        if !seen.contains(tag) {
            out.extend_from_slice(&tllv::pack_tllv_block_min(*tag, value, rng, 0)?);
            seen.insert(*tag);
        }
    }
    for (_, entries) in &insertions {
        for (insert_tag, insert_value) in entries {
            if !seen.contains(insert_tag) {
                out.extend_from_slice(&tllv::pack_tllv_block_min(*insert_tag, insert_value, rng, 0)?);
                seen.insert(*insert_tag);
            }
        }
    }
    Ok(out)
}
