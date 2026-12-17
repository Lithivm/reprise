//! CPython `random.Random` compatible MT19937 with `randbytes` / `RngCore`.
//!
//! Used so that seed-derived material matches the kotone deterministic seeding
//! contract bit-for-bit.

use rand::RngCore;

const N: usize = 624;
const M: usize = 397;
const MATRIX_A: u32 = 0x9908_B0DF;
const UPPER_MASK: u32 = 0x8000_0000;
const LOWER_MASK: u32 = 0x7FFF_FFFF;

#[derive(Debug, Clone)]
pub struct PyRandom {
    mt: [u32; N],
    mti: usize,
}

impl PyRandom {
    /// Equivalent to `random.Random(seed)` for an integer seed.
    pub fn new(seed: u64) -> Self {
        let mut n = seed;
        let mut key: Vec<u32> = Vec::new();
        while n > 0 {
            key.push(n as u32);
            n >>= 32;
        }
        if key.is_empty() {
            key.push(0);
        }
        let mut rng = Self {
            mt: [0u32; N],
            mti: N,
        };
        rng.init_genrand(19_650_218);
        rng.init_by_array(&key);
        rng
    }

    fn init_genrand(&mut self, seed: u32) {
        self.mt[0] = seed;
        for i in 1..N {
            let prev = self.mt[i - 1];
            self.mt[i] = 1_812_433_253u32
                .wrapping_mul(prev ^ (prev >> 30))
                .wrapping_add(i as u32);
        }
        self.mti = N;
    }

    fn init_by_array(&mut self, key: &[u32]) {
        let mut i = 1usize;
        let mut j = 0usize;
        let mut k = N.max(key.len());
        while k > 0 {
            let prev = self.mt[i - 1];
            self.mt[i] = (self.mt[i] ^ ((prev ^ (prev >> 30)).wrapping_mul(1_664_525)))
                .wrapping_add(key[j])
                .wrapping_add(j as u32);
            i += 1;
            j += 1;
            if i >= N {
                self.mt[0] = self.mt[N - 1];
                i = 1;
            }
            if j >= key.len() {
                j = 0;
            }
            k -= 1;
        }
        for _ in 0..(N - 1) {
            let prev = self.mt[i - 1];
            self.mt[i] = (self.mt[i] ^ ((prev ^ (prev >> 30)).wrapping_mul(1_566_083_941)))
                .wrapping_sub(i as u32);
            i += 1;
            if i >= N {
                self.mt[0] = self.mt[N - 1];
                i = 1;
            }
        }
        self.mt[0] = 0x8000_0000;
    }

    fn genrand_uint32(&mut self) -> u32 {
        if self.mti >= N {
            for kk in 0..(N - M) {
                let y = (self.mt[kk] & UPPER_MASK) | (self.mt[kk + 1] & LOWER_MASK);
                self.mt[kk] = self.mt[kk + M] ^ (y >> 1) ^ if y & 1 != 0 { MATRIX_A } else { 0 };
            }
            for kk in (N - M)..(N - 1) {
                let y = (self.mt[kk] & UPPER_MASK) | (self.mt[kk + 1] & LOWER_MASK);
                self.mt[kk] = self.mt[kk - (N - M)] ^ (y >> 1) ^ if y & 1 != 0 { MATRIX_A } else { 0 };
            }
            let y = (self.mt[N - 1] & UPPER_MASK) | (self.mt[0] & LOWER_MASK);
            self.mt[N - 1] = self.mt[M - 1] ^ (y >> 1) ^ if y & 1 != 0 { MATRIX_A } else { 0 };
            self.mti = 0;
        }
        let mut y = self.mt[self.mti];
        self.mti += 1;
        y ^= y >> 11;
        y ^= (y << 7) & 0x9D2C_5680;
        y ^= (y << 15) & 0xEFC6_0000;
        y ^= y >> 18;
        y
    }

    /// Equivalent to `random.Random.randbytes(n)` (a.k.a. `getrandbits(n*8).to_bytes(n, "little")`).
    pub fn randbytes(&mut self, n: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(n + 3);
        let mut rem_bits = n * 8;
        while rem_bits > 0 {
            let take = rem_bits.min(32);
            let mut w = self.genrand_uint32();
            if take < 32 {
                w >>= 32 - take;
            }
            out.extend_from_slice(&w.to_le_bytes());
            rem_bits -= take;
        }
        out.truncate(n);
        out
    }

    /// Equivalent to `random.Random.getrandbits(k)` for k <= 64.
    pub fn getrandbits(&mut self, k: u32) -> u64 {
        let n = ((k as usize) + 7) / 8;
        let bytes = self.randbytes(n);
        let mut v = 0u64;
        for (i, b) in bytes.iter().enumerate() {
            v |= (*b as u64) << (8 * i);
        }
        if k % 8 != 0 {
            v &= (1u64 << k) - 1;
        }
        v
    }

    pub fn randbelow(&mut self, n: usize) -> usize {
        if n == 0 {
            return 0;
        }
        let k = (usize::BITS - (n - 1).leading_zeros()) as u32;
        loop {
            let r = self.getrandbits(k);
            if r < n as u64 {
                return r as usize;
            }
        }
    }

    pub fn randrange(&mut self, start: usize, stop: usize) -> usize {
        start + self.randbelow(stop - start)
    }

    /// Equivalent to `random.Random.randint(a, b)`.
    pub fn randint(&mut self, a: usize, b: usize) -> usize {
        self.randrange(a, b + 1)
    }
}

impl RngCore for PyRandom {
    fn next_u32(&mut self) -> u32 {
        self.genrand_uint32()
    }

    fn next_u64(&mut self) -> u64 {
        let lo = self.genrand_uint32() as u64;
        let hi = self.genrand_uint32() as u64;
        lo | (hi << 32)
    }

    fn fill_bytes(&mut self, dest: &mut [u8]) {
        let bytes = self.randbytes(dest.len());
        dest.copy_from_slice(&bytes);
    }

    fn try_fill_bytes(&mut self, dest: &mut [u8]) -> Result<(), rand::Error> {
        self.fill_bytes(dest);
        Ok(())
    }
}
