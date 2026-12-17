//! KDGenMovieId PRNG: a per-word-twisted MT19937 variant producing 64-bit movie IDs.

use std::time::{SystemTime, UNIX_EPOCH};

use rand::rngs::OsRng;
use rand::RngCore;

pub const MT_N: usize = 624;
pub const MT_M: usize = 397;
pub const MT_MATRIX_A: u32 = 0x9908_B0DF;
pub const MT_UPPER_MASK: u32 = 0x8000_0000;
pub const MT_LOWER_MASK: u32 = 0x7FFF_FFFF;
pub const MT_INIT_MULT: u32 = 0x6C07_8965;
pub const MOVIE_ID_XOR: u8 = 0x47;

/// Initialize a 624-word MT19937 state array from a 32-bit seed.
pub fn mt_init_state(seed: u32) -> [u32; MT_N] {
    let mut mt = [0u32; MT_N];
    mt[0] = seed;
    for i in 1..MT_N {
        let prev = mt[i - 1];
        mt[i] = MT_INIT_MULT
            .wrapping_mul(prev ^ (prev >> 30))
            .wrapping_add(i as u32);
    }
    mt
}

/// In-place standard 624-word MT19937 state twist.
pub fn mt_twist(mt: &mut [u32; MT_N]) {
    for kk in 0..(MT_N - MT_M) {
        let y = (mt[kk] & MT_UPPER_MASK) | (mt[kk + 1] & MT_LOWER_MASK);
        mt[kk] = mt[kk + MT_M] ^ (y >> 1) ^ if y & 1 != 0 { MT_MATRIX_A } else { 0 };
    }
    for kk in (MT_N - MT_M)..(MT_N - 1) {
        let y = (mt[kk] & MT_UPPER_MASK) | (mt[kk + 1] & MT_LOWER_MASK);
        mt[kk] = mt[kk - (MT_N - MT_M)] ^ (y >> 1) ^ if y & 1 != 0 { MT_MATRIX_A } else { 0 };
    }
    let y = (mt[MT_N - 1] & MT_UPPER_MASK) | (mt[0] & MT_LOWER_MASK);
    mt[MT_N - 1] = mt[MT_M - 1] ^ (y >> 1) ^ if y & 1 != 0 { MT_MATRIX_A } else { 0 };
}

/// Standard MT19937 32-bit tempering transform.
pub fn mt_temper(mut y: u32) -> u32 {
    y ^= y >> 11;
    y ^= (y << 7) & 0x9D2C_5680;
    y ^= (y << 15) & 0xEFC6_0000;
    y ^= y >> 18;
    y
}

/// Mix (arc4random x3 + gettimeofday x2) entropy tuples into a 32-bit seed.
pub fn mix_entropy_seed(arc4_words: [u32; 3], gtod_pairs: [(u64, u64); 2]) -> u32 {
    let mut words = Vec::with_capacity(9);
    words.extend_from_slice(&arc4_words);
    for (sec, usec) in gtod_pairs {
        words.push(sec as u32);
        words.push((sec >> 32) as u32);
        words.push(usec as u32);
    }
    let mut acc: u32 = 0x811C_9DC5;
    for (idx, w) in words.iter().enumerate() {
        acc ^= w.wrapping_add((idx as u32).wrapping_mul(0x9E37_79B9));
        acc = acc.wrapping_mul(MT_INIT_MULT).wrapping_add(1);
    }
    acc
}

/// Collect 3x 32-bit random words (from `rng`) and 2x (tv_sec, tv_usec) timestamps.
pub fn collect_system_entropy(rng: &mut impl RngCore) -> ([u32; 3], [(u64, u64); 2]) {
    let mut bytes = [0u8; 12];
    rng.fill_bytes(&mut bytes);
    let arc4 = [
        u32::from_le_bytes(bytes[0..4].try_into().expect("4 bytes")),
        u32::from_le_bytes(bytes[4..8].try_into().expect("4 bytes")),
        u32::from_le_bytes(bytes[8..12].try_into().expect("4 bytes")),
    ];
    let now0 = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let now1 = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let pairs = [
        (now0.as_secs(), now0.subsec_micros() as u64),
        (now1.as_secs(), now1.subsec_micros() as u64),
    ];
    (arc4, pairs)
}

/// Return true iff the 8 big-endian bytes of `movie_id` contain no 0x00.
pub fn is_valid_movie_id(movie_id: u64) -> bool {
    movie_id.to_be_bytes().iter().all(|&byte| byte != 0)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovieIdTrace {
    pub movie_id: u64,
    pub twists: u32,
    pub words: u32,
    pub rejected_zero_bytes: u32,
    pub mti_after: usize,
}

/// Stateful generator implementing the per-word-twist MT19937 movieId PRNG.
#[derive(Debug, Clone)]
pub struct MovieIdGenerator {
    mt: [u32; MT_N],
    mti: usize,
    pub initial_seed: Option<u32>,
}

impl MovieIdGenerator {
    pub fn from_seed(seed: u32) -> Self {
        Self {
            mt: mt_init_state(seed),
            mti: 0,
            initial_seed: Some(seed),
        }
    }

    pub fn from_state(mt: [u32; MT_N], mti: usize) -> Self {
        Self {
            mt,
            mti,
            initial_seed: None,
        }
    }

    pub fn from_entropy(arc4_words: [u32; 3], gtod_pairs: [(u64, u64); 2]) -> Self {
        let seed = mix_entropy_seed(arc4_words, gtod_pairs);
        Self::from_seed(seed)
    }

    pub fn new_random() -> Self {
        let mut os = OsRng;
        let (arc4, pairs) = collect_system_entropy(&mut os);
        Self::from_entropy(arc4, pairs)
    }

    /// Generate the next 64-bit movieId and return step-level telemetry.
    pub fn next_movie_id_with_trace(&mut self) -> MovieIdTrace {
        let mut out = [0u8; 8];
        let mut pos: isize = 7;
        let mut twists: u32 = 0;
        let mut words: u32 = 0;
        let mut rejected: u32 = 0;

        while pos >= 0 {
            mt_twist(&mut self.mt);
            twists += 1;
            if self.mti >= MT_N {
                self.mti = 0;
            }
            let w = mt_temper(self.mt[self.mti]);
            self.mti += 1;
            words += 1;
            for shift in [0u32, 8, 16, 24] {
                let b = ((w >> shift) & 0xFF) as u8 ^ MOVIE_ID_XOR;
                if b == 0 {
                    rejected += 1;
                    continue;
                }
                out[pos as usize] = b;
                pos -= 1;
                if pos < 0 {
                    break;
                }
            }
        }

        MovieIdTrace {
            movie_id: u64::from_be_bytes(out),
            twists,
            words,
            rejected_zero_bytes: rejected,
            mti_after: self.mti,
        }
    }

    /// Generate the next 64-bit movieId (8 big-endian non-zero bytes).
    pub fn next_movie_id(&mut self) -> u64 {
        self.next_movie_id_with_trace().movie_id
    }

    pub fn mti(&self) -> usize {
        self.mti
    }
}

/// Convenience one-shot movieId generator from a 32-bit seed.
pub fn generate_movie_id(seed: u32) -> u64 {
    MovieIdGenerator::from_seed(seed).next_movie_id()
}
