//! 多声道 PCM → 单/双声道下混（Lo/Ro）。
//!
//! 行为基准：**ATSC A/52（AC-3/E-AC-3）§7.8.2 Downmixing into Two Channels** 的 Lo/Ro 矩阵：
//! `Lo = 1.0*L + clev*C + slev*Ls`，`Ro = 1.0*R + clev*C + slev*Rs`，
//! 默认 `clev = slev = 1/sqrt(2) ≈ 0.7071`，**LFE 不混入**（标准允许的取值，也避免
//! 与独立低音炮重复叠加）。6.1/7.1 按「直接下混与逐级下混等价」的 Dolby/WAK 表
//! 逐级折叠（0.7071 × 0.7071 = 0.5），不自创系数、不做额外归一化或限幅器，
//! 只在整数量化时饱和钳位以防环绕。

use symphonia::core::audio::Channels;

pub const MAX_CHANNELS: usize = 8;

const CLEV: f64 = std::f64::consts::FRAC_1_SQRT_2; // 0.7071067811865476
const CASCADED: f64 = CLEV * CLEV; // 0.5，逐级下混 6.1/7.1 → 5.1 → 2.0

/// 按 `symphonia::core::audio::Channels` 位掩码生成 Lo / Ro 的线性混合系数。
/// 声道在缓冲区中按掩码位升序排列（`ChannelsIter` 顺序，与 WAVEFORMATEXTENSIBLE 一致）。
pub fn lo_ro_coefficients(mask: u32) -> ([f64; MAX_CHANNELS], [f64; MAX_CHANNELS]) {
    let mut lo = [0.0f64; MAX_CHANNELS];
    let mut ro = [0.0f64; MAX_CHANNELS];
    let has_rear = mask & (Channels::REAR_LEFT.bits() | Channels::REAR_RIGHT.bits()) != 0;
    let has_centre_rear = mask & Channels::REAR_CENTRE.bits() != 0;
    let mut index = 0;
    let bits = mask;
    for bit in 0..32 {
        let flag = 1u32 << bit;
        if bits & flag == 0 {
            continue;
        }
        // 7.1（0x63F）中 BL/BR 为 5.1 环绕（Ls/Rs，系数 0.7071），
        // 额外 SL/SR 为后环绕（Lrs/Rrs，先 0.7071 折入 Ls/Rs 再下混 → 0.5）。
        let (l, r) = match flag {
            x if x == Channels::FRONT_LEFT.bits() => (1.0, 0.0),
            x if x == Channels::FRONT_RIGHT.bits() => (0.0, 1.0),
            x if x == Channels::FRONT_CENTRE.bits() => (CLEV, CLEV),
            x if x == Channels::FRONT_LEFT_CENTRE.bits() => (1.0, 0.0),
            x if x == Channels::FRONT_RIGHT_CENTRE.bits() => (0.0, 1.0),
            x if x == Channels::LFE1.bits() => (0.0, 0.0),
            x if x == Channels::REAR_LEFT.bits() => (CLEV, 0.0),
            x if x == Channels::REAR_RIGHT.bits() => (0.0, CLEV),
            x if x == Channels::SIDE_LEFT.bits() => {
                (if has_rear { CASCADED } else { CLEV }, 0.0)
            }
            x if x == Channels::SIDE_RIGHT.bits() => {
                (0.0, if has_rear { CASCADED } else { CLEV })
            }
            x if x == Channels::REAR_CENTRE.bits() => {
                let c = if has_centre_rear { CASCADED } else { CLEV };
                (c, c)
            }
            _ => (0.0, 0.0),
        };
        if index < MAX_CHANNELS {
            lo[index] = l;
            ro[index] = r;
        }
        index += 1;
    }
    (lo, ro)
}

fn decode_sample(bytes: &[u8], valid_bits: u32, float: bool) -> f64 {
    if float {
        f64::from(f32::from_le_bytes(bytes[..4].try_into().unwrap()))
    } else if valid_bits == 16 {
        f64::from(i16::from_le_bytes(bytes[..2].try_into().unwrap())) / 32768.0
    } else {
        // 24/32-bit 在内部规范帧中均为左对齐 Q31。
        f64::from(i32::from_le_bytes(bytes[..4].try_into().unwrap())) / 2147483648.0
    }
}

fn encode_sample(value: f64, valid_bits: u32, float: bool, out: &mut [u8]) {
    let v = value.clamp(-1.0, 1.0);
    if float {
        out[..4].copy_from_slice(&(v as f32).to_le_bytes());
    } else if valid_bits == 16 {
        let scaled = (v * 32768.0).round() as i64;
        let sample = scaled.clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i16;
        out[..2].copy_from_slice(&sample.to_le_bytes());
    } else {
        let scaled = (v * 2147483648.0).round() as i128;
        let sample = scaled.clamp(-2147483648i128, 2147483647i128) as i32;
        out[..4].copy_from_slice(&sample.to_le_bytes());
    }
}

/// 把一个源帧 `src` 下混到 `dst_channels`（1 或 2）并写入 `dst`。
/// `src_mask` 为源声道位掩码；`src_bytes` / `dst_bytes` 为每声道字节数。
pub fn downmix_frame(
    src: &[u8],
    src_mask: u32,
    src_bytes: usize,
    src_bits: u32,
    src_float: bool,
    dst_channels: usize,
    dst_bytes: usize,
    dst_bits: u32,
    dst_float: bool,
    dst: &mut [u8],
) {
    let channels = src_mask.count_ones() as usize;
    let (lo, ro) = lo_ro_coefficients(src_mask);
    let mut sums = [0.0f64; 2];
    for ch in 0..channels.min(MAX_CHANNELS) {
        let sample = decode_sample(&src[ch * src_bytes..], src_bits, src_float);
        sums[0] += lo[ch] * sample;
        sums[1] += ro[ch] * sample;
    }
    let out: [f64; 2] = if dst_channels == 1 {
        [(sums[0] + sums[1]) * 0.5, 0.0]
    } else {
        sums
    };
    for (ch, value) in out.iter().enumerate().take(dst_channels.min(2)) {
        encode_sample(*value, dst_bits, dst_float, &mut dst[ch * dst_bytes..]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MASK_30: u32 = 0x7;
    const MASK_QUAD: u32 = 0x33;
    const MASK_50: u32 = 0x37;
    const MASK_51: u32 = 0x3F;
    const MASK_61: u32 = 0x13F;
    const MASK_71: u32 = 0x63F;

    fn from_i16(samples: &[i16]) -> Vec<u8> {
        samples.iter().flat_map(|s| s.to_le_bytes()).collect()
    }

    fn to_i16(bytes: &[u8]) -> Vec<i16> {
        bytes
            .chunks_exact(2)
            .map(|b| i16::from_le_bytes(b.try_into().unwrap()))
            .collect()
    }

    #[test]
    fn downmix_51_matches_atsc_lo_ro() {
        // L=1.0, R=0.5, C=0.25, LFE=1.0(忽略), Ls=0.125, Rs=-0.25（满量程按 i16 换算）。
        let full = 32768.0f64;
        let samples = [
            (1.0 * full) as i16,
            (0.5 * full) as i16,
            (0.25 * full) as i16,
            full as i16,
            (0.125 * full) as i16,
            (-0.25 * full) as i16,
        ];
        let src = from_i16(&samples);
        let mut dst = [0u8; 4];
        downmix_frame(&src, MASK_51, 2, 16, false, 2, 2, 16, false, &mut dst);
        let got = to_i16(&dst);
        let lo = 1.0 + CLEV * 0.25 + CLEV * 0.125;
        let ro = 0.5 + CLEV * 0.25 + CLEV * -0.25;
        assert_eq!(got[0], (lo * 32768.0).round() as i16);
        assert_eq!(got[1], (ro * 32768.0).round() as i16);
    }

    #[test]
    fn downmix_coefficients_follow_cascaded_standard() {
        let (lo, ro) = lo_ro_coefficients(MASK_51);
        assert_eq!(&lo[..6], &[1.0, 0.0, CLEV, 0.0, CLEV, 0.0]);
        assert_eq!(&ro[..6], &[0.0, 1.0, CLEV, 0.0, 0.0, CLEV]);

        let (lo, ro) = lo_ro_coefficients(MASK_71);
        assert_eq!(&lo[..8], &[1.0, 0.0, CLEV, 0.0, CLEV, 0.0, CASCADED, 0.0]);
        assert_eq!(&ro[..8], &[0.0, 1.0, CLEV, 0.0, 0.0, CLEV, 0.0, CASCADED]);

        let (lo, ro) = lo_ro_coefficients(MASK_61);
        assert_eq!(&lo[..7], &[1.0, 0.0, CLEV, 0.0, CLEV, 0.0, CASCADED]);
        assert_eq!(&ro[..7], &[0.0, 1.0, CLEV, 0.0, 0.0, CLEV, CASCADED]);

        // 3.0 / Quad / 5.0 的系数为 5.1 子集。
        let (lo, _) = lo_ro_coefficients(MASK_30);
        assert_eq!(&lo[..3], &[1.0, 0.0, CLEV]);
        let (lo, ro) = lo_ro_coefficients(MASK_QUAD);
        assert_eq!(&lo[..4], &[1.0, 0.0, CLEV, 0.0]);
        assert_eq!(&ro[..4], &[0.0, 1.0, 0.0, CLEV]);
        let (lo, ro) = lo_ro_coefficients(MASK_50);
        assert_eq!(&lo[..5], &[1.0, 0.0, CLEV, CLEV, 0.0]);
        assert_eq!(&ro[..5], &[0.0, 1.0, CLEV, 0.0, CLEV]);
    }

    #[test]
    fn downmix_71_to_51_to_stereo_is_associative() {
        let src = from_i16(&[
            i16::MAX / 2,
            i16::MIN / 2,
            i16::MAX / 4,
            0,
            i16::MAX / 8,
            i16::MIN / 8,
            i16::MAX / 16,
            i16::MIN / 16,
        ]);
        let mut direct = [0u8; 4];
        downmix_frame(&src, MASK_71, 2, 16, false, 2, 2, 16, false, &mut direct);

        // 7.1 → 5.1（后环绕折入环绕，系数 0.7071）
        let mut src51 = [0i16; 6];
        let v = to_i16(&src);
        src51[..4].copy_from_slice(&v[..4]);
        src51[4] = (f64::from(v[4]) + CLEV * f64::from(v[6])).round() as i16;
        src51[5] = (f64::from(v[5]) + CLEV * f64::from(v[7])).round() as i16;
        let mut cascaded = [0u8; 4];
        downmix_frame(
            &from_i16(&src51),
            MASK_51,
            2,
            16,
            false,
            2,
            2,
            16,
            false,
            &mut cascaded,
        );
        let d = to_i16(&direct);
        let c = to_i16(&cascaded);
        assert!((i32::from(d[0]) - i32::from(c[0])).abs() <= 2);
        assert!((i32::from(d[1]) - i32::from(c[1])).abs() <= 2);
    }

    #[test]
    fn downmix_clamps_without_wrapping() {
        let src = from_i16(&[i16::MAX, i16::MAX, i16::MAX, 0, i16::MAX, i16::MAX]);
        let mut dst = [0u8; 4];
        downmix_frame(&src, MASK_51, 2, 16, false, 2, 2, 16, false, &mut dst);
        assert_eq!(to_i16(&dst), [i16::MAX, i16::MAX]);
    }
}
