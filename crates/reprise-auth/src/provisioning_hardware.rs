//! Hardware-hash seed expansion, mixing, and digest derivation for provisioning.
//!
//! Rust port of hiro/auth/provisioning_hardware.py (AGPL-3.0, reimplemented).

use reprise_crypto::{Error, Result};
use sha1::{Digest, Sha1};

use crate::provisioning_adjust::{adjust_hardware_mixer, adjust_hardware_seed};

const STATE_SIZE: usize = 384;

fn rotl8(value: u8, count: u32) -> u8 {
    value.rotate_left(count & 7)
}

fn mix_state(state: &mut [u8; STATE_SIZE], distance_forward: bool) {
    for index in 0..1536usize {
        let (first, second, third) = if distance_forward {
            (
                state[(index + STATE_SIZE - 13 % STATE_SIZE) % STATE_SIZE],
                state[(index + STATE_SIZE - 57 % STATE_SIZE) % STATE_SIZE],
                state[(index + STATE_SIZE - 155 % STATE_SIZE) % STATE_SIZE],
            )
        } else {
            (
                state[(((index as u32).wrapping_sub(13)) as usize) % STATE_SIZE],
                state[(((index as u32).wrapping_sub(57)) as usize) % STATE_SIZE],
                state[(((index as u32).wrapping_sub(155)) as usize) % STATE_SIZE],
            )
        };
        let slot = index % STATE_SIZE;
        let value = state[slot] as i32;
        let mixed = ((value ^ rotl8(first, 3) as i32) as i32)
            .wrapping_add(rotl8(second, 5) as i32)
            .wrapping_sub(rotl8(third, 7) as i32);
        state[slot] = (mixed & 0xFF) as u8;
    }
}

/// Expand a 20-byte `hardware_hash` into an intermediate provisioning hardware seed.
pub fn make_provisioning_hardware_seed(
    hardware_hash: &[u8; 20],
    parameters: &[u8; 128],
) -> Vec<u8> {
    let mut length_sum = 43usize;
    for index in 0..146usize {
        length_sum = (length_sum + 14 * (hardware_hash[index % 20] as usize % 177)) % 177;
    }
    let mut output = vec![0xE5u8; 80 + length_sum];
    let mut state = [0u8; STATE_SIZE];
    for index in 0..STATE_SIZE {
        state[index] = hardware_hash[index % 20];
    }
    mix_state(&mut state, true);
    let state = adjust_hardware_seed(&state, &mut output, parameters);
    let size = output.len();
    for index in 0..STATE_SIZE {
        output[index % size] ^= state[index];
    }
    for index in 0..256usize {
        let first = output[(index + size - 7 % size) % size];
        let second = output[(index + size - 37 % size) % size];
        let third = output[(index + size - 177 % size) % size];
        output[index % size] ^= rotl8(first, 1) ^ rotl8(second, 6) ^ rotl8(third, 5);
    }
    for value in output.iter_mut() {
        *value = value.wrapping_sub(0x92);
    }
    output
}

/// Mix an intermediate hardware seed buffer using the second 128-byte parameter block.
pub fn mix_provisioning_hardware_seed(data: &[u8], parameters: &[u8; 128]) -> Result<Vec<u8>> {
    let size_input = data.len();
    if !(80..=256).contains(&size_input) {
        return Err(Error::new(
            "expected 80..256 input bytes and 128 parameters",
        ));
    }
    let mut length_sum = 11usize;
    for index in 0..size_input + 172 {
        let decoded = data[index % size_input].wrapping_add(0x92);
        length_sum = (length_sum + 34 * (decoded as usize % 41)) % 41;
    }
    let mut output = vec![0x87u8; 20 + length_sum];
    let mut state = [0u8; STATE_SIZE];
    for index in 0..STATE_SIZE {
        state[index] = data[index % size_input].wrapping_add(0x92);
    }
    mix_state(&mut state, false);
    let state = adjust_hardware_mixer(&state, &mut output, parameters);
    let size = output.len();
    for index in 0..STATE_SIZE {
        output[index % size] ^= state[index];
    }
    for index in 0..256usize {
        let first = output[((((index as u32).wrapping_sub(7)) as usize)) % size];
        let second = output[((((index as u32).wrapping_sub(37)) as usize)) % size];
        let third = output[((((index as u32).wrapping_sub(177)) as usize)) % size];
        output[index % size] ^= rotl8(first, 1) ^ rotl8(second, 6) ^ rotl8(third, 5);
    }
    Ok(output)
}

/// Derive the 20-byte provisioning hardware digest from `hardware_hash` and 256 parameters.
pub fn make_provisioning_hardware_digest(
    hardware_hash: &[u8; 20],
    parameters: &[u8; 256],
) -> Result<[u8; 20]> {
    let seed = make_provisioning_hardware_seed(hardware_hash, parameters[..128].try_into().unwrap());
    let mixed = mix_provisioning_hardware_seed(
        &seed,
        parameters[128..].try_into().unwrap(),
    )?;
    Ok(Sha1::digest(mixed).into())
}
