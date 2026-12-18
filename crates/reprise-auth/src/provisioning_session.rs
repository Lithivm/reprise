//! Store provisioning session state machine, challenge verification, and parameter parsing.
//!
//! Rust port of hiro/auth/provisioning_session.py (AGPL-3.0, reimplemented).

use reprise_crypto::{Error, Result};
use sha1::{Digest, Sha1};
use sha2::Sha256;

use crate::adi_core::aes_block_encrypt;
use crate::adi_state::{StateBody, PROFILE_GRANDSLAM, PROFILE_STORE};
use crate::parameters::Reader;
use crate::provisioning::{
    decode_response_key, decode_spim_material, decrypt_authenticated_end_packet,
    transform_end_digest, verify_end_packet, EndPacketParameters, EndParameters, MatrixCodec,
    MatrixColumn, ResponseKeyParameters, SpimParameters,
};
use crate::provisioning_hardware::make_provisioning_hardware_digest;
use crate::provisioning_messages::{
    decrypt_digest_parameter, encrypt_input, make_body, BodyEntropy, CipherParameters,
};
use crate::tables::{ADI_PARAMETERS_CPP_END_DATA, ADI_PARAMETERS_CPP_REQUEST_DATA};

pub const STORE_PACKET_LEN: usize = 260;
pub const CHALLENGE_MIN: usize = 324;
pub const GSA_PACKET_LEN: usize = 276;
pub const PLATFORM_MAC: u32 = 1;
pub const PLATFORM_WINDOWS: u32 = 2;
pub const PLATFORM_ANDROID: u32 = 4;
pub const SUPPORTED_GSA_PLATFORMS: [u32; 3] = [PLATFORM_MAC, PLATFORM_WINDOWS, PLATFORM_ANDROID];

fn to_array<const N: usize>(data: Vec<u8>) -> Result<[u8; N]> {
    data.try_into()
        .map_err(|_| Error::new("unexpected parameter field length"))
}

fn read_matrix_codec(reader: &mut Reader) -> Result<MatrixCodec> {
    let offset = reader.byte()?;
    let basis_offset = to_array(reader.read(8)?)?;
    let mut columns = [0u8; 8].map(|_| MatrixColumn {
        source_byte: 0,
        row_mask: 0,
        column_map: [0u8; 8],
    });
    for column in columns.iter_mut() {
        column.source_byte = reader.byte()?;
        column.row_mask = reader.byte()?;
        column.column_map = to_array(reader.read(8)?)?;
    }
    Ok(MatrixCodec {
        offset,
        basis_offset,
        columns,
    })
}

fn read_response_key(reader: &mut Reader) -> Result<ResponseKeyParameters> {
    let mut codecs = [0u8; 4].map(|_| MatrixCodec {
        offset: 0,
        basis_offset: [0u8; 8],
        columns: [0u8; 8].map(|_| MatrixColumn {
            source_byte: 0,
            row_mask: 0,
            column_map: [0u8; 8],
        }),
    });
    for codec in codecs.iter_mut() {
        *codec = read_matrix_codec(reader)?;
    }
    let mut encoded_key_maps = [[0u8; 8]; 4];
    for map in encoded_key_maps.iter_mut() {
        *map = to_array(reader.read(8)?)?;
    }
    let mut decoded_key_maps = [[0u8; 8]; 4];
    for map in decoded_key_maps.iter_mut() {
        *map = to_array(reader.read(8)?)?;
    }
    let round_key_masks = to_array(reader.read(176)?)?;
    Ok(ResponseKeyParameters {
        input_matrix_codecs: codecs,
        encoded_key_maps,
        decoded_key_maps,
        round_key_masks,
    })
}

/// AES-CBC key, IV, and input mask for provisioning selector encryption.
#[derive(Debug, Clone)]
pub struct SelectorParameters {
    pub key: [u8; 16],
    pub iv: [u8; 16],
    pub input_mask: [u8; 16],
}

/// Decoded provisioning start-request parameters.
#[derive(Debug, Clone)]
pub struct StartParameters {
    pub selector: SelectorParameters,
    pub hardware: [u8; 272],
    pub spim: SpimParameters,
    pub response_key: ResponseKeyParameters,
    pub hash_suffix: [u8; 24],
    pub digest_key: [u8; 16],
}

/// Decoded provisioning end-packet parameters including authentication key.
#[derive(Debug, Clone)]
pub struct EndPacketParametersFull {
    pub spim: SpimParameters,
    pub response_key: ResponseKeyParameters,
    pub key_derivation_key: [u8; 16],
    pub authentication_key: [u8; 16],
}

impl EndPacketParametersFull {
    pub fn packet_parameters(&self) -> EndPacketParameters {
        EndPacketParameters {
            payload: EndParameters {
                spim: self.spim.clone(),
                response_key: self.response_key.clone(),
                key_derivation_key: self.key_derivation_key,
            },
            authentication_key: self.authentication_key,
        }
    }
}

/// Parse `StartParameters` from the static provisioning request parameter table.
pub fn parse_start_parameters() -> Result<StartParameters> {
    let mut reader = Reader::new(&ADI_PARAMETERS_CPP_REQUEST_DATA);
    let selector = SelectorParameters {
        key: to_array(reader.read(16)?)?,
        iv: to_array(reader.read(16)?)?,
        input_mask: to_array(reader.read(16)?)?,
    };
    let hardware = to_array(reader.read(272)?)?;
    let spim = SpimParameters {
        key: to_array(reader.read(16)?)?,
        iv: to_array(reader.read(16)?)?,
    };
    let response_key = read_response_key(&mut reader)?;
    let hash_suffix = to_array(reader.read(24)?)?;
    let digest_key = to_array(reader.read(16)?)?;
    if reader.cursor() != 988 {
        return Err(Error::new(
            "request parameters do not match the documented layout",
        ));
    }
    Ok(StartParameters {
        selector,
        hardware,
        spim,
        response_key,
        hash_suffix,
        digest_key,
    })
}

/// Return the `(source_key, source_iv)` pair from the request parameter table.
pub fn parse_selector_source() -> Result<([u8; 16], [u8; 16])> {
    if ADI_PARAMETERS_CPP_REQUEST_DATA.len() != 1020 {
        return Err(Error::new("request_data must be 1020 bytes"));
    }
    Ok((
        ADI_PARAMETERS_CPP_REQUEST_DATA[988..1004]
            .try_into()
            .unwrap(),
        ADI_PARAMETERS_CPP_REQUEST_DATA[1004..1020]
            .try_into()
            .unwrap(),
    ))
}

/// Parse `EndPacketParametersFull` from the static provisioning end parameter table.
pub fn parse_end_parameters() -> Result<EndPacketParametersFull> {
    let mut reader = Reader::new(&ADI_PARAMETERS_CPP_END_DATA);
    let spim = SpimParameters {
        key: to_array(reader.read(16)?)?,
        iv: to_array(reader.read(16)?)?,
    };
    let response_key = read_response_key(&mut reader)?;
    let key_derivation_key = to_array(reader.read(16)?)?;
    let authentication_key = to_array(reader.read(16)?)?;
    if reader.cursor() != reader.len() {
        return Err(Error::new("end parameters have unread bytes"));
    }
    Ok(EndPacketParametersFull {
        spim,
        response_key,
        key_derivation_key,
        authentication_key,
    })
}

/// Slices extracted from a server SPIM provisioning challenge.
#[derive(Debug, Clone)]
pub struct ChallengeFields {
    pub encrypted_material: Vec<u8>,
    pub encrypted_digest_parameter: Vec<u8>,
    pub echoed_server_field: Vec<u8>,
}

/// Validate and slice a server SPIM challenge into `ChallengeFields`.
pub fn read_challenge_fields(spim: &[u8]) -> Result<ChallengeFields> {
    if spim.len() < CHALLENGE_MIN {
        return Err(Error::new("provisioning challenge is truncated"));
    }
    let word = |offset: usize| u32::from_be_bytes(spim[offset..offset + 4].try_into().unwrap());
    if word(0) != 4 || word(4) != 240 || word(264) != 52 || word(268) != 4 {
        return Err(Error::new("unsupported provisioning challenge field layout"));
    }
    Ok(ChallengeFields {
        encrypted_material: spim[8..248].to_vec(),
        encrypted_digest_parameter: spim[248..264].to_vec(),
        echoed_server_field: spim[264..324].to_vec(),
    })
}

/// Verify the length, layout markers, and MAC tag of a 347-byte SPIM challenge.
pub fn verify_challenge(spim: &[u8], authentication_key: &[u8; 16]) -> bool {
    if spim.len() != 347 {
        return false;
    }
    let word = |offset: usize| u32::from_be_bytes(spim[offset..offset + 4].try_into().unwrap());
    if word(0) != 4
        || word(4) != 240
        || word(264) != 52
        || word(268) != 4
        || word(320) != 0xED9281D8
    {
        return false;
    }
    let digest: [u8; 20] = Sha1::digest(&spim[4..324]).into();
    let tag = match transform_end_digest(&digest, authentication_key) {
        Ok(value) => value,
        Err(_) => return false,
    };
    let mut differences = 0u8;
    for (index, value) in tag.iter().enumerate() {
        if 324 + index >= spim.len() {
            return false;
        }
        differences |= value ^ spim[324 + index];
    }
    differences == 0
}

/// Collect the first 32 nonzero bytes from `random_bytes` for selector seeding.
pub fn take_selector_entropy(random_bytes: &[u8]) -> Result<[u8; 32]> {
    let mut accepted = [0u8; 32];
    let mut length = 0;
    for &value in random_bytes {
        if value != 0 {
            accepted[length] = value;
            length += 1;
            if length == 32 {
                return Ok(accepted);
            }
        }
    }
    Err(Error::new(
        "provisioning selector needs 32 nonzero random bytes",
    ))
}

/// Encrypt and mask 32 nonzero random bytes into a provisioning selector input.
pub fn make_selector_input(
    random_bytes: &[u8],
    source_key: &[u8],
    source_iv: &[u8],
    input_mask: &[u8],
) -> Result<Vec<u8>> {
    let parameters = CipherParameters {
        key: source_key.to_vec(),
        iv: source_iv.to_vec(),
        input_mask: vec![0u8; 16],
    };
    let mut output = encrypt_input(random_bytes, &parameters)?;
    for index in 0..output.len() {
        output[index] ^= input_mask[index % 16];
    }
    Ok(output)
}

/// Compute the 20-byte encrypted hardware binding tag from `hardware_hash`.
pub fn hardware_tag(hardware_hash: &[u8; 20], parameters: &[u8; 272]) -> Result<[u8; 20]> {
    let digest = make_provisioning_hardware_digest(
        hardware_hash,
        parameters[..256].try_into().unwrap(),
    )?;
    let encrypted = aes_block_encrypt(&parameters[256..272], &digest[..16])?;
    let mut output = digest;
    output[..16].copy_from_slice(&encrypted);
    Ok(output)
}

/// Build the 160-byte provisioning start body with encrypted selector and hardware tag.
#[allow(clippy::too_many_arguments)]
pub fn make_start_body(
    selector_input: &[u8],
    hardware_hash: &[u8; 20],
    entropy: &BodyEntropy,
    dsid: i64,
    seconds: u64,
    parameters: &StartParameters,
    platform: u32,
) -> Result<Vec<u8>> {
    let encrypted = encrypt_input(
        selector_input,
        &CipherParameters {
            key: parameters.selector.key.to_vec(),
            iv: parameters.selector.iv.to_vec(),
            input_mask: parameters.selector.input_mask.to_vec(),
        },
    )?;
    let tag = hardware_tag(hardware_hash, &parameters.hardware)?;
    make_body(
        &encrypted,
        &tag,
        entropy,
        dsid as u64,
        seconds,
        platform,
    )
}

fn encrypt_cbc(data: &[u8], key: &[u8], nonce: &[u8]) -> Result<Vec<u8>> {
    let mut previous: [u8; 16] = nonce.try_into().unwrap();
    let mut output = vec![0u8; data.len()];
    for offset in (0..data.len()).step_by(16) {
        let mut block = [0u8; 16];
        for index in 0..16 {
            block[index] = data[offset + index] ^ previous[index];
        }
        previous = aes_block_encrypt(key, &block)?;
        output[offset..offset + 16].copy_from_slice(&previous);
    }
    Ok(output)
}

fn response_tag(cipher: &[u8], parameter: &[u8], suffix: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(cipher);
    hasher.update(parameter);
    hasher.update(suffix);
    hasher.finalize().into()
}

/// Single store provisioning exchange: SPIM challenge in, CPIM out, PTM finish in.
#[derive(Debug, Clone)]
pub struct StoreProvisioningSession {
    challenge: Vec<u8>,
    start_body: Vec<u8>,
    packet: Vec<u8>,
}

impl StoreProvisioningSession {
    pub fn new(
        challenge: &[u8],
        selector_random: &[u8],
        hardware_hash: &[u8; 20],
        entropy: &BodyEntropy,
        nonce: &[u8],
        seconds: u64,
    ) -> Result<Self> {
        if nonce.len() != 16 {
            return Err(Error::new("nonce must be 16 bytes"));
        }
        let start = parse_start_parameters()?;
        let (source_key, source_iv) = parse_selector_source()?;
        let selected = take_selector_entropy(selector_random)?;
        let selector_input =
            make_selector_input(&selected, &source_key, &source_iv, &start.selector.input_mask)?;
        let start_body = make_start_body(
            &selector_input,
            hardware_hash,
            entropy,
            -1,
            seconds,
            &start,
            PLATFORM_WINDOWS,
        )?;
        let fields = read_challenge_fields(challenge)?;
        let material = decode_spim_material(&fields.encrypted_material, &start.spim)?;
        let response_key = decode_response_key(&material, &start.response_key)?;
        let cipher = encrypt_cbc(&start_body[..144], &response_key, nonce)?;
        let parameter = decrypt_digest_parameter(
            &fields.encrypted_digest_parameter,
            &start.digest_key,
        )?;
        let tag = response_tag(&cipher, &parameter, &start.hash_suffix);
        let mut packet = vec![0u8; STORE_PACKET_LEN];
        packet[3] = 4;
        packet[4..20].copy_from_slice(nonce);
        packet[23] = 144;
        packet[24..168].copy_from_slice(&cipher);
        packet[168..200].copy_from_slice(&tag);
        packet[200..260].copy_from_slice(&fields.echoed_server_field);
        Ok(Self {
            challenge: challenge.to_vec(),
            start_body,
            packet,
        })
    }

    /// Return the 260-byte provisioning packet to submit in `finish-provisioning`.
    pub fn request(&self) -> &[u8] {
        &self.packet
    }

    /// Verify the PTM response and return the resulting store `StateBody`.
    pub fn finish(&self, ptm: &[u8], trust_key: &[u8]) -> Result<StateBody> {
        let end = parse_end_parameters()?;
        if !verify_end_packet(ptm, &end.authentication_key) {
            return Err(Error::new(
                "PTM packet framing or authentication is invalid",
            ));
        }
        let payload = decrypt_authenticated_end_packet(
            &self.challenge[8..248],
            ptm,
            trust_key,
            &end.packet_parameters(),
        )?;
        if payload.len() != 320 {
            return Err(Error::new(
                "unsupported store provisioning payload length",
            ));
        }
        if u32::from_be_bytes(payload[0..4].try_into().unwrap()) != 272
            || u32::from_be_bytes(payload[276..280].try_into().unwrap()) != 32
        {
            return Err(Error::new(
                "unsupported store provisioning payload fields",
            ));
        }
        let mut difference = 0u8;
        for index in 0..32 {
            difference |= self.start_body[40 + index] ^ payload[280 + index];
        }
        if difference != 0 {
            return Err(Error::new(
                "store response belongs to a different start session",
            ));
        }
        Ok(StateBody {
            profile: PROFILE_STORE,
            profile_data: self.start_body[72..132].to_vec(),
            secondary: payload[4..276].to_vec(),
            encrypted_seed: self.start_body[4..36].to_vec(),
            extra_data: vec![0u8; 8],
            option: None,
        })
    }
}

/// Stateful GrandSlam (Mac/Windows/Android) ADI provisioning session (276-byte CPIM).
#[derive(Debug, Clone)]
pub struct GrandSlamProvisioningSession {
    challenge: Vec<u8>,
    start_body: Vec<u8>,
    packet: Vec<u8>,
    platform: u32,
}

impl GrandSlamProvisioningSession {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        challenge: &[u8],
        selector_random: &[u8],
        hardware_hash: &[u8; 20],
        entropy: &BodyEntropy,
        nonce: &[u8],
        seconds: u64,
        platform: u32,
    ) -> Result<Self> {
        if !SUPPORTED_GSA_PLATFORMS.contains(&platform) {
            return Err(Error::new("unsupported GrandSlam provisioning platform"));
        }
        if nonce.len() != 16 {
            return Err(Error::new("nonce must be 16 bytes"));
        }
        let end = parse_end_parameters()?;
        if !verify_challenge(challenge, &end.authentication_key) {
            return Err(Error::new(
                "SPIM challenge framing or authentication is invalid",
            ));
        }
        let start = parse_start_parameters()?;
        let (source_key, source_iv) = parse_selector_source()?;
        let selected = take_selector_entropy(selector_random)?;
        let selector_input =
            make_selector_input(&selected, &source_key, &source_iv, &start.selector.input_mask)?;
        let start_body = make_start_body(
            &selector_input,
            hardware_hash,
            entropy,
            -2,
            seconds,
            &start,
            platform,
        )?;
        let fields = read_challenge_fields(challenge)?;
        let material = decode_spim_material(&fields.encrypted_material, &start.spim)?;
        let response_key = decode_response_key(&material, &start.response_key)?;
        let cipher = encrypt_cbc(&start_body, &response_key, nonce)?;
        let parameter = decrypt_digest_parameter(
            &fields.encrypted_digest_parameter,
            &start.digest_key,
        )?;
        let tag = response_tag(&cipher, &parameter, &start.hash_suffix);
        let mut packet = vec![0u8; GSA_PACKET_LEN];
        packet[3] = 5;
        packet[4..20].copy_from_slice(nonce);
        packet[23] = 160;
        packet[24..184].copy_from_slice(&cipher);
        packet[184..216].copy_from_slice(&tag);
        packet[216..276].copy_from_slice(&fields.echoed_server_field);
        Ok(Self {
            challenge: challenge.to_vec(),
            start_body,
            packet,
            platform,
        })
    }

    /// Return the 276-byte CPIM provisioning packet for `midFinishProvisioning`.
    pub fn request(&self) -> &[u8] {
        &self.packet
    }

    pub fn platform(&self) -> u32 {
        self.platform
    }

    /// Verify the PTM response and return the resulting GrandSlam `StateBody`.
    pub fn finish(&self, ptm: &[u8], trust_key: &[u8]) -> Result<StateBody> {
        let end = parse_end_parameters()?;
        if !verify_end_packet(ptm, &end.authentication_key) {
            return Err(Error::new(
                "PTM packet framing or authentication is invalid",
            ));
        }
        let payload = decrypt_authenticated_end_packet(
            &self.challenge[8..248],
            ptm,
            trust_key,
            &end.packet_parameters(),
        )?;
        let platform = u32::from_be_bytes(self.start_body[144..148].try_into().unwrap());
        let secondary_size = match platform {
            PLATFORM_MAC => 400usize,
            PLATFORM_WINDOWS => 208usize,
            PLATFORM_ANDROID => 384usize,
            _ => return Err(Error::new("unsupported GrandSlam provisioning platform")),
        };
        if payload.len() != secondary_size + 48 {
            return Err(Error::new(
                "unsupported GrandSlam provisioning payload length",
            ));
        }
        if u32::from_be_bytes(payload[0..4].try_into().unwrap()) != secondary_size as u32
            || u32::from_be_bytes(
                payload[secondary_size + 4..secondary_size + 8]
                    .try_into()
                    .unwrap(),
            ) != 32
        {
            return Err(Error::new(
                "unsupported GrandSlam provisioning payload fields",
            ));
        }
        let mut difference = 0u8;
        for index in 0..32 {
            difference |= self.start_body[40 + index] ^ payload[secondary_size + 8 + index];
        }
        if difference != 0 {
            return Err(Error::new(
                "GrandSlam response belongs to a different start session",
            ));
        }
        Ok(StateBody {
            profile: PROFILE_GRANDSLAM,
            profile_data: self.start_body[72..132].to_vec(),
            secondary: payload[4..4 + secondary_size].to_vec(),
            encrypted_seed: self.start_body[4..36].to_vec(),
            extra_data: vec![0u8; 8],
            option: None,
        })
    }
}
