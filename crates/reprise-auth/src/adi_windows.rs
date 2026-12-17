//! Windows GrandSlam (208-byte) opaque state decoding, GSA hash, and OTP generation.
//!
//! Rust port of hiro/auth/adi_windows.py (AGPL-3.0, reimplemented).

use reprise_crypto::{Error, Result};

use crate::adi_core::{
    aes_block_decrypt, compute_otp_mac, expand_arithmetic_digest, store_counter_message, MASK32,
};
use crate::backend::recover_aes128_key;
use crate::parameters::state as state_parameters;

pub const WINDOWS_GSA_MIX_POSITIONS: [u32; 192] = [
    159, 50, 19, 192, 58, 95, 24, 84, 99, 185, 34, 77, 173, 174, 154, 75, 172, 187, 165, 88, 125,
    11, 160, 92, 83, 54, 26, 143, 82, 55, 146, 149, 162, 76, 33, 194, 93, 196, 135, 190, 0, 89,
    141, 129, 87, 14, 102, 120, 126, 204, 111, 49, 72, 189, 97, 43, 79, 96, 30, 177, 153, 63, 73,
    107, 195, 104, 27, 35, 170, 148, 37, 113, 80, 116, 51, 62, 48, 181, 142, 21, 70, 98, 4, 41,
    144, 6, 186, 108, 2, 67, 25, 46, 65, 85, 115, 179, 47, 138, 94, 118, 64, 68, 106, 201, 182,
    86, 203, 140, 22, 158, 71, 91, 193, 105, 127, 74, 117, 133, 197, 42, 121, 52, 61, 119, 166,
    151, 17, 101, 13, 110, 23, 12, 205, 59, 169, 112, 109, 200, 152, 103, 16, 191, 175, 156, 5,
    56, 3, 180, 100, 32, 163, 199, 157, 18, 176, 1, 28, 130, 188, 161, 122, 124, 206, 137, 171,
    36, 39, 40, 132, 136, 167, 38, 15, 57, 20, 69, 198, 183, 155, 9, 178, 184, 66, 7, 10, 168, 90,
    202, 53, 150, 164, 44,
];

pub const WINDOWS_GSA_HASH_INITIAL_STATE: [u32; 8] = [
    3481272343, 3862591541, 2115189746, 1788536285, 3494272004, 2717007399, 2494983586, 3877164374,
];

pub const WINDOWS_GSA_HASH_ROUND_CONSTANTS: [u32; 64] = [
    2239154206, 1202861797, 609672876, 4002092304, 3276384831, 2225363295, 1873695851, 1290230411,
    1318321799, 435187848, 3772605670, 513012047, 359808331, 469477922, 783322323, 1440512286,
    1870578328, 1482873088, 2648675629, 204221773, 2424116381, 1943955722, 3871887849, 256904300,
    1139377672, 1085305857, 1162934361, 3022254776, 387910562, 2922002383, 958232290, 4084927945,
    1799217563, 567090877, 272824026, 1558655147, 2075973333, 2068725395, 365010466, 3163829114,
    3922629528, 2743807160, 3865223669, 4039135872, 1568601535, 3657809638, 2753852019, 961691207,
    1012611323, 775325757, 1327416987, 2850187304, 3497845678, 4259701451, 1163971385, 4171534492,
    1504161601, 1847534870, 401952675, 1120492996, 1860325140, 1586561675, 2500722008, 3214278570,
];

fn rotr32(value: u32, shift: u32) -> u32 {
    value.rotate_right(shift)
}

/// Decrypt a 208-byte Windows GrandSlam secondary state block.
pub fn decode_windows_secondary(ciphertext: &[u8]) -> Result<Vec<u8>> {
    if ciphertext.len() != 208 {
        return Err(Error::new("expected a 208-byte windows secondary state"));
    }
    let params = &state_parameters().secondary_cipher;
    let mut previous = params.iv;
    let mut out = vec![0u8; ciphertext.len()];
    for offset in (0..ciphertext.len()).step_by(16) {
        let block = &ciphertext[offset..offset + 16];
        let plaintext = aes_block_decrypt(&params.key, block)?;
        for index in 0..16 {
            let value = plaintext[index] ^ previous[index] ^ params.whitening[index];
            out[offset + index] = params.output_maps[index % 4].apply(value);
        }
        previous.copy_from_slice(block);
    }
    Ok(out)
}

/// Unmix the 208-byte decoded Windows GrandSlam state before key recovery.
pub fn mix_windows_key_state(state: &[u8]) -> Result<Vec<u8>> {
    if state.len() != 208 {
        return Err(Error::new("expected a 208-byte windows state"));
    }
    let mut value: Vec<u8> = state.iter().map(|b| b ^ 5).collect();
    let mut feedback = ((value[207] as u32 + value[147] as u32 + value[8] as u32 + value[123] as u32)
        & 0xFF) as u8;
    value[31] = value[31].wrapping_sub(feedback);
    for &destination in WINDOWS_GSA_MIX_POSITIONS.iter() {
        let destination = destination as usize;
        let mut current = value[destination];
        match feedback & 7 {
            3 => current = current.wrapping_sub(feedback),
            5 => current = current.wrapping_add(feedback),
            6 | 7 => current ^= feedback,
            _ => {}
        }
        value[destination] = current;
        feedback = (feedback ^ current).wrapping_add(0x6E);
    }
    for byte in &mut value {
        *byte ^= 5;
    }
    Ok(value)
}

/// Extract the 16-byte final AES round key from a mixed 208-byte Windows state.
pub fn decode_windows_final_round_key(mixed_state: &[u8]) -> Result<[u8; 16]> {
    if mixed_state.len() != 208 {
        return Err(Error::new("expected a 208-byte mixed windows state"));
    }
    let mixed_key = &state_parameters().mixed_key;
    let mut round_key = [0u8; 16];
    for index in 0..16 {
        let sources = mixed_key.sources[index];
        if sources.iter().any(|source| *source as usize >= 208) {
            return Err(Error::new(
                "windows key source exceeds the 208-byte state",
            ));
        }
        let mapped = mixed_state[sources[1] as usize] ^ mixed_state[sources[2] as usize];
        round_key[index] = mixed_key.offsets[index]
            ^ mixed_state[sources[0] as usize]
            ^ mixed_key.mapped_sources.apply(mapped);
    }
    Ok(round_key)
}

/// Recover the 16-byte AES-128 OTP device key from a 208-byte Windows secondary block.
pub fn decode_windows_device_key(opaque_state: &[u8]) -> Result<[u8; 16]> {
    let decoded = decode_windows_secondary(opaque_state)?;
    let mixed = mix_windows_key_state(&decoded)?;
    recover_aes128_key(&decode_windows_final_round_key(&mixed)?)
}

/// Run one compression round of the Windows GrandSlam custom 256-bit hash.
pub fn windows_gsa_hash_round(state: &[u32; 8], message: u32, constant: u32) -> [u32; 8] {
    let [a, b, c, d, e, f, g, h] = *state;
    let sigma_a = rotr32(a, 2)
        .wrapping_add(rotr32(a, 13))
        .wrapping_sub(rotr32(a, 22));
    let mixed_abc = (a ^ b)
        .wrapping_sub(a ^ c)
        .wrapping_sub(b)
        .wrapping_sub(c);
    let sigma_e = rotr32(e, 6).wrapping_sub(rotr32(e, 11)) ^ rotr32(e, 25);
    let mixed_efg = ((f.wrapping_add(e) ^ e ^ g)).wrapping_add(g);
    let first = h
        .wrapping_add(sigma_e)
        .wrapping_sub(mixed_efg)
        .wrapping_add(constant)
        ^ message;
    let second = sigma_a ^ mixed_abc;
    [
        first.wrapping_add(second) & MASK32,
        a,
        b,
        c,
        d.wrapping_add(first) & MASK32,
        e,
        f,
        g,
    ]
}

/// Compute one message-schedule word for the Windows GrandSlam custom hash.
pub fn windows_gsa_hash_schedule_word(
    oldest: u32,
    previous_fifteen: u32,
    previous_seven: u32,
    previous_two: u32,
) -> u32 {
    let first = rotr32(previous_fifteen, 7)
        .wrapping_sub(rotr32(previous_fifteen, 18))
        .wrapping_sub(previous_fifteen >> 3);
    let second = (rotr32(previous_two, 17) ^ rotr32(previous_two, 19))
        .wrapping_add(previous_two >> 10);
    (first.wrapping_sub(second).wrapping_sub(previous_seven)) ^ oldest
}

fn windows_gsa_hash_compress(initial: &[u32; 8], block: &[u8]) -> Result<[u32; 8]> {
    if block.len() != 64 {
        return Err(Error::new("windows GSA hash block must be 64 bytes"));
    }
    let mut words = [0u32; 64];
    for index in 0..16 {
        words[index] = u32::from_be_bytes(block[index * 4..index * 4 + 4].try_into().unwrap());
    }
    for index in 16..64 {
        words[index] = windows_gsa_hash_schedule_word(
            words[index - 16],
            words[index - 15],
            words[index - 7],
            words[index - 2],
        );
    }
    let init = *initial;
    let mut state = init;
    for index in 0..64 {
        state = windows_gsa_hash_round(
            &state,
            words[index],
            WINDOWS_GSA_HASH_ROUND_CONSTANTS[index],
        );
    }
    Ok([
        state[0].wrapping_sub(init[0]) & MASK32,
        state[1].wrapping_add(init[1]) & MASK32,
        state[2] ^ init[2],
        state[3] ^ init[3],
        state[4].wrapping_sub(init[4]) & MASK32,
        state[5].wrapping_sub(init[5]) & MASK32,
        state[6].wrapping_sub(init[6]) & MASK32,
        state[7].wrapping_add(init[7]) & MASK32,
    ])
}

/// Compute the 32-byte Windows GrandSlam custom digest over `message`.
pub fn windows_gsa_hash(message: &[u8]) -> [u8; 32] {
    let mut state = WINDOWS_GSA_HASH_INITIAL_STATE;
    let complete = message.len() - message.len() % 64;
    for offset in (0..complete).step_by(64) {
        state = windows_gsa_hash_compress(&state, &message[offset..offset + 64]).unwrap();
    }
    let remaining = message.len() - complete;
    let padded_size = if remaining < 56 { 64 } else { 128 };
    let mut tail = [0u8; 128];
    tail[..remaining].copy_from_slice(&message[complete..]);
    tail[remaining] = 0x80;
    let bit_length = (message.len() as u64).wrapping_mul(8);
    tail[padded_size - 8..padded_size].copy_from_slice(&bit_length.to_be_bytes());
    for offset in (0..padded_size).step_by(64) {
        state = windows_gsa_hash_compress(&state, &tail[offset..offset + 64]).unwrap();
    }
    let mut out = [0u8; 32];
    for (index, word) in state.iter().enumerate() {
        out[index * 4..index * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// Derive the three Windows GrandSlam OTP hash inputs from `seed` and `counter`.
pub fn derive_windows_hash_material(seed: &[u8], counter: u64) -> [[u8; 32]; 3] {
    let seed_hash = windows_gsa_hash(seed);
    let expanded = windows_gsa_hash(&expand_arithmetic_digest(&seed_hash));
    let counter_hash = windows_gsa_hash(&store_counter_message(seed, counter));
    [seed_hash, expanded, counter_hash]
}

/// Compute the 16-byte Windows GrandSlam OTP MAC.
pub fn generate_windows_otp(seed: &[u8], counter: u64, device_key: &[u8]) -> Result<[u8; 16]> {
    compute_otp_mac(&derive_windows_hash_material(seed, counter), device_key)
}

/// Generate a 7-segment uppercase hex Windows machine GUID matching AuthKitWin layout.
pub fn windows_machine_guid(seed: Option<&[u8]>) -> String {
    let raw: Vec<u8> = match seed {
        Some(seed) => {
            use sha2::{Digest, Sha256};
            let digest = Sha256::digest(seed);
            digest[..28].to_vec()
        }
        None => {
            use rand::RngCore;
            let mut buffer = [0u8; 28];
            rand::rngs::OsRng.fill_bytes(&mut buffer);
            buffer.to_vec()
        }
    };
    let segments: Vec<String> = (0..7)
        .map(|idx| {
            let segment = &raw[idx * 4..idx * 4 + 4];
            segment.iter().map(|b| format!("{b:02X}")).collect()
        })
        .collect();
    segments.join(".")
}
