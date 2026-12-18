//! Port of the IC-Info.sids / h3 account-field decoder.

use crate::aescrypto::{
    aes128_cbc_decrypt_nopad, aes128_cbc_encrypt_nopad, aes128_ecb_encrypt,
};
use crate::error::{Error, Result};
use crate::md5::md5;
use crate::sbsync::{constant_time_eq, hmac_sha1};

const M32: u32 = 0xFFFF_FFFF;
const HDR_XOR: u64 = 0xA06D_8D50_D482_50F2;
const HDR_MUL: u64 = 0xB071_41D9_DCE0_65A1;
const HDR_ADD: u64 = 0x1EAE_DF5E_EEF9_BFD7u64.wrapping_add(0x7359_D66D_EF3D_F332);

const PREFIX: &[u8; 16] = &[
    0xce, 0xb5, 0xc3, 0xef, 0x68, 0xba, 0x61, 0x17, 0xdd, 0xc2, 0x8f, 0xac, 0xbe, 0xca, 0x14, 0x69,
];

const SUFFIX: &[u8; 16] = &[
    0x48, 0xa3, 0x29, 0xd5, 0x17, 0x02, 0x40, 0xa2, 0xc7, 0x3b, 0xa0, 0x8c, 0x3f, 0x6f, 0x58, 0xab,
];

const PRE_CIPHER_XOR: &[u8; 16] = &[
    0x38, 0xae, 0xd3, 0x1e, 0x11, 0xf8, 0x65, 0xef, 0x73, 0x3e, 0x4a, 0xed, 0x44, 0x2d, 0xee, 0x1c,
];

const PRE_POST_XOR: &[u8; 16] = &[
    0xc7, 0xa4, 0xbb, 0xc6, 0x67, 0xb7, 0x5c, 0xdb, 0x52, 0xca, 0x29, 0x70, 0x35, 0x8d, 0xdc, 0x1d,
];

const S1_RSI1: &[u8] = &[
    0x7e, 0x43, 0xd4, 0x58, 0x52, 0xcf, 0x75, 0x1b, 0x2c, 0x43, 0x1a, 0x45, 0xc3, 0xcd, 0xff, 0xdf,
    0x84, 0x8e, 0x25, 0xd4, 0x86, 0x9b, 0xa3, 0x35, 0xb3, 0xf8, 0x38, 0x6a, 0x38, 0xa8, 0xc2, 0x89,
    0x5b, 0xc2, 0x00, 0xe2, 0x2b, 0x39, 0x32, 0x86, 0x33, 0x54, 0x79, 0x4b, 0xcc, 0x8e, 0x96, 0xa9,
    0x34, 0xda, 0x6c, 0xe2, 0xcc, 0x31, 0xed, 0x86, 0x80, 0x4d, 0x61, 0x5c, 0x02, 0xa8, 0xdb, 0x50,
];

const S1_R9_1: &[u8] = &[
    0xca, 0xae, 0x80, 0xe9, 0x91, 0x5a, 0x7f, 0xa6, 0x27, 0x59, 0xc4, 0xcd, 0x2e, 0x34, 0xfe, 0x6c,
    0x29, 0xed, 0x0c, 0xe0, 0xd4, 0x25, 0x28, 0x0a, 0x79, 0xfc, 0x5c, 0x29, 0x2d, 0xa4, 0x6a, 0xdb,
    0xba, 0x2f, 0xa6, 0x5d, 0x02, 0x80, 0xe9, 0xec, 0x19, 0xf1, 0x0c, 0x1f, 0xeb, 0x6c, 0x7d, 0xfa,
    0xaf, 0xec, 0x98, 0x87, 0xcf, 0x09, 0xaa, 0xd3, 0xa7, 0xe2, 0x04, 0xf3, 0x68, 0x29, 0x81, 0x0a,
];

const S1_T60_DEC: &[u8] = &[
    0xfe, 0x01, 0xf4, 0x67, 0xab, 0xcc, 0xb3, 0xa5, 0xce, 0xb4, 0x17, 0xd5, 0x36, 0x6f, 0x48, 0xc4,
    0xe6, 0xbd, 0x45, 0xfc, 0xe8, 0x24, 0x0f, 0xb5, 0xfa, 0xfb, 0x50, 0x71, 0x82, 0x7e, 0x29, 0x69,
    0x33, 0x16, 0x8b, 0x48, 0x8c, 0xac, 0x85, 0x4a, 0x9d, 0x85, 0x77, 0x93, 0xb9, 0x5a, 0x4c, 0x52,
    0xe2, 0x49, 0xdf, 0x5d, 0x40, 0xf5, 0xb7, 0x7c, 0xc5, 0x4e, 0xc8, 0xbc, 0xc4, 0xb7, 0x25, 0x12,
    0x68, 0xf7, 0x35, 0xaa, 0x5e, 0xc1, 0x03, 0x9c, 0x82, 0x1d, 0xdf, 0x40, 0xb4, 0x2b, 0xe9, 0x76,
    0x38, 0xa7, 0x65, 0xfa, 0x0e, 0x91, 0x53, 0xcc, 0xd2, 0x4d, 0x8f, 0x10, 0xe4, 0x7b, 0xb9, 0x26,
];

const S1_RSI2_DEC: &[u8] = &[
    0x54, 0x56, 0x4e, 0xbb, 0x91, 0xa9, 0x29, 0x1d, 0xa2, 0xbf, 0x31, 0x80, 0x89, 0x70, 0xf1, 0x44,
    0x5d, 0xa2, 0x42, 0x1a, 0x98, 0xe4, 0x5b, 0x8b, 0xe5, 0xf3, 0x49, 0x5d, 0xab, 0x74, 0x91, 0x2d,
    0x07, 0x19, 0x92, 0x78, 0xae, 0xaf, 0x4a, 0x97, 0x8a, 0x21, 0x07, 0xc9, 0xd6, 0x80, 0xfd, 0x75,
    0x33, 0x3d, 0x48, 0x03, 0xae, 0xe8, 0xa8, 0xbe, 0xe6, 0x4c, 0x18, 0xa4, 0xa3, 0xba, 0x4a, 0x86,
];

const S1_R9_2_DEC: &[u8] = &[
    0xf0, 0x2e, 0x65, 0x61, 0xd4, 0x68, 0x8c, 0x72, 0xf9, 0x73, 0x90, 0x68, 0x6c, 0x13, 0x60, 0x49,
    0x96, 0xb5, 0x40, 0xa1, 0x3c, 0x09, 0xe6, 0x7d, 0x96, 0x4e, 0x3e, 0xfb, 0xb8, 0xd7, 0x1f, 0x62,
    0x24, 0x78, 0x81, 0x86, 0x66, 0xa3, 0x92, 0xd9, 0xc6, 0xfc, 0xa2, 0xde, 0xd1, 0x14, 0xf5, 0xbe,
    0xd2, 0xbf, 0xdb, 0x02, 0xea, 0x1a, 0x69, 0xde, 0xa2, 0x03, 0x32, 0x97, 0xa9, 0xdd, 0xf6, 0x21,
];

const S1_T64_DEC: &[u8] = &[
    0x1b, 0xe4, 0xc2, 0x81, 0x17, 0x6e, 0xa0, 0xd6, 0x1a, 0xd4, 0x7c, 0x89, 0x3a, 0x6d, 0xc2, 0xd7,
    0xe3, 0xff, 0x25, 0xe0, 0x7d, 0x13, 0x3a, 0x40, 0x37, 0xa2, 0x06, 0x78, 0xa3, 0x98, 0x5e, 0xea,
    0x8e, 0xf0, 0xff, 0x7e, 0x33, 0xaa, 0x9c, 0xa8, 0x6f, 0x8c, 0xfc, 0x25, 0xed, 0xae, 0x22, 0xa0,
    0xcb, 0xcf, 0xf6, 0x39, 0xcb, 0x3c, 0x99, 0xd3, 0xbd, 0x52, 0x11, 0x38, 0x6f, 0x77, 0xae, 0xb7,
];

const S2_M_BASE: &[u8] = &[
    0x37, 0x94, 0x00, 0x3e, 0x28, 0x20, 0x5e, 0xad, 0x74, 0x94, 0x62, 0xc7, 0x15, 0xac, 0x5e, 0x88,
    0x54, 0xd4, 0x74, 0x5f, 0x69, 0x2e, 0x9c, 0x18, 0x5b, 0x69, 0xd4, 0xb2, 0x4a, 0x0d, 0xf8, 0x9e,
    0x7b, 0xb0, 0x71, 0xd9, 0x80, 0x01, 0xcd, 0xb1, 0xcd, 0x5f, 0xdd, 0x4b, 0x2b, 0x38, 0x6b, 0x5c,
    0xc5, 0x13, 0x0c, 0x35, 0xf8, 0x2a, 0x24, 0xfa, 0x8f, 0x60, 0x5b, 0x4d, 0x30, 0xcc, 0x69, 0x1f,
    0xbd, 0x55, 0x02, 0x0c, 0x5c, 0x05, 0xb6, 0x21, 0x4f, 0x44, 0x4f, 0x93, 0x33, 0x91, 0xb8, 0x20,
    0xab, 0xc6, 0x51, 0x63, 0xbe, 0xc0, 0x8a, 0x7c, 0xf8, 0x27, 0x2d, 0xd3, 0x15, 0x3e, 0x22, 0x00,
    0xc1, 0x89, 0x0e, 0xfc, 0x5c, 0x83, 0xdf, 0x31, 0x9e, 0xeb, 0xab, 0xf9, 0xfd, 0x01, 0xfe, 0x4d,
    0x21, 0x36, 0x5c, 0x21, 0xc6, 0x7a, 0x3f, 0x7e, 0x3a, 0x8b, 0x3c, 0xa5, 0x3d, 0x57, 0xcd, 0x8a,
    0x86, 0x99, 0x30, 0x08, 0x73, 0x42, 0x65, 0x15, 0xc0, 0xc1, 0x56, 0xb8, 0xbf, 0xa0, 0x76, 0xff,
    0x6b, 0x6c, 0xee, 0xc4, 0xfc, 0x7f, 0x47, 0x52, 0xa6, 0x25, 0xcc, 0xc1, 0x33, 0x99, 0x4b, 0x8f,
    0xee, 0xbc, 0x07, 0x2a, 0xfa, 0x56, 0xe9, 0x96, 0x86, 0x96, 0xa2, 0x0e, 0x06, 0xc8, 0xaf, 0x53,
    0xd5, 0xa9, 0x26, 0x32, 0x38, 0x2f, 0xda, 0xad, 0xae, 0x84, 0x38, 0xd4, 0x77, 0x8a, 0xb4, 0x33,
    0xc1, 0x58, 0x7f, 0x88, 0x9c, 0x0b, 0x43, 0x6a, 0x72, 0x05, 0xe6, 0x94, 0xbe, 0xff, 0xc1, 0x5b,
    0x49, 0x6f, 0x8c, 0x8a, 0x97, 0x63, 0x1a, 0xde, 0x31, 0x15, 0x40, 0xd7, 0x8c, 0xf2, 0xbf, 0xe7,
    0x5d, 0x51, 0x4f, 0x94, 0x4e, 0x51, 0x85, 0x6c, 0xe7, 0x75, 0xc1, 0x77, 0x28, 0xf1, 0xb4, 0xd5,
    0x8f, 0x68, 0x19, 0x2a, 0x2e, 0x59, 0x23, 0x5d, 0x38, 0xde, 0x78, 0x2e, 0xa9, 0x5c, 0x54,
];

const S2_RSI_INIT: &[u8] = &[
    0xaf, 0x20, 0xa3, 0x03, 0x84, 0xd1, 0x2d, 0xa7, 0xb4, 0x59, 0x96, 0xca, 0x24, 0x13, 0x06, 0xc4,
    0x9e, 0x6a, 0xd4, 0x54, 0x72, 0xaa, 0xa3, 0xd2, 0x79, 0x36, 0x03, 0x1f, 0x0b, 0x87, 0x42, 0xf3,
    0xfe, 0x64, 0xb4, 0xe3, 0x0d, 0xc7, 0x65, 0x65, 0x4a, 0x5e, 0xe3, 0x4f, 0x0c, 0xc8, 0xfc, 0xe3,
    0x0e, 0xbe, 0xf2, 0x9c, 0x85, 0x3d, 0x29, 0x29, 0x93, 0x17, 0xc3, 0xfc, 0x07, 0xcd, 0x12, 0x1e,
];

const S2_R9_INIT: &[u8] = &[
    0xb5, 0x0f, 0x23, 0x62, 0x75, 0xb2, 0xb8, 0x16, 0x52, 0x0c, 0xd5, 0x22, 0xd8, 0xd9, 0x4e, 0x99,
    0x60, 0x2c, 0xe7, 0xac, 0xc8, 0x56, 0x12, 0x65, 0x5e, 0x54, 0xf3, 0x2e, 0x56, 0xcd, 0x5a, 0x95,
    0xa1, 0x35, 0x48, 0x5a, 0x1c, 0x7e, 0xb8, 0x89, 0x75, 0xe7, 0xda, 0x54, 0x0a, 0xf4, 0xe5, 0xda,
    0x79, 0xc7, 0x32, 0x81, 0x05, 0xef, 0xac, 0x65, 0x56, 0x74, 0x24, 0x2c, 0x6f, 0xca, 0x44, 0x01,
];

const S2_T64_DEC: &[u8] = &[
    0x46, 0xf4, 0xf4, 0xe9, 0x8c, 0xb6, 0x30, 0x98, 0x78, 0x06, 0x84, 0x39, 0x8b, 0x75, 0xd2, 0x37,
    0x07, 0x3b, 0xfc, 0x64, 0x4e, 0x3b, 0xba, 0x80, 0x32, 0xec, 0xb0, 0xeb, 0xf5, 0x6f, 0x71, 0xcc,
    0xb1, 0xa2, 0x94, 0x1b, 0x7b, 0x3c, 0x9e, 0xcd, 0x11, 0x6a, 0x89, 0x84, 0x4f, 0x9c, 0x72, 0xbc,
    0x3d, 0x3f, 0xc7, 0x95, 0x6d, 0x13, 0x30, 0x39, 0x8e, 0xeb, 0x93, 0x49, 0xb0, 0x1b, 0xd6, 0xfb,
];

const S3_K_ENC1: &[u8; 16] = &[
    0x49, 0xbc, 0xd5, 0xb0, 0x39, 0x26, 0x63, 0x4d, 0x6b, 0x96, 0x3b, 0x0e, 0x5b, 0x61, 0xbc, 0x3c,
];

const S3_CBC_IV: &[u8; 16] = &[
    0x0c, 0x40, 0xc7, 0x96, 0x18, 0x64, 0x1c, 0xbb, 0xe9, 0x14, 0x2c, 0x29, 0x53, 0x44, 0x8c, 0xe9,
];

const AFFINE_INV: &[u8] = &[
    1, 171, 205, 183, 57, 163, 197, 239, 241, 27, 61, 167, 41, 19, 53, 223,
    225, 139, 173, 151, 25, 131, 165, 207, 209, 251, 29, 135, 9, 243, 21, 191,
    193, 107, 141, 119, 249, 99, 133, 175, 177, 219, 253, 103, 233, 211, 245, 159,
    161, 75, 109, 87, 217, 67, 101, 143, 145, 187, 221, 71, 201, 179, 213, 127,
    129, 43, 77, 55, 185, 35, 69, 111, 113, 155, 189, 39, 169, 147, 181, 95,
    97, 11, 45, 23, 153, 3, 37, 79, 81, 123, 157, 7, 137, 115, 149, 63,
    65, 235, 13, 247, 121, 227, 5, 47, 49, 91, 125, 231, 105, 83, 117, 31,
    33, 203, 237, 215, 89, 195, 229, 15, 17, 59, 93, 199, 73, 51, 85, 255,
];

const KS_SBOX: &[u8] = &[
    0x8e, 0xa8, 0xca, 0xaa, 0x54, 0x85, 0x4d, 0xa3, 0x9f, 0xe2, 0x7c, 0x31, 0xca, 0xae, 0x34, 0xa0,
    0x28, 0x3e, 0x81, 0x45, 0x71, 0xa9, 0x8f, 0x0f, 0x08, 0x93, 0xaf, 0x63, 0x4c, 0x71, 0x9d, 0x97,
    0x3f, 0x4d, 0xa9, 0x57, 0xad, 0xe4, 0xa1, 0xa4, 0x83, 0xf9, 0x6e, 0x00, 0x8c, 0xf0, 0x1d, 0xb1,
    0xc8, 0xdc, 0xb7, 0x5a, 0x0f, 0x4c, 0x4c, 0xac, 0x9f, 0x97, 0xd1, 0xea, 0x07, 0x1d, 0x8e, 0x03,
    0x35, 0x93, 0x2b, 0x96, 0xe6, 0x53, 0x15, 0x9b, 0x2e, 0x35, 0xf4, 0xc8, 0xad, 0x31, 0x46, 0xaa,
    0xd7, 0x8d, 0x73, 0xd8, 0x12, 0x8e, 0x56, 0xe2, 0x85, 0x3b, 0x84, 0x3b, 0x8e, 0x9b, 0x6e, 0xb3,
    0xcb, 0x14, 0x6a, 0xce, 0x5f, 0x9a, 0x81, 0x36, 0xa8, 0xdc, 0x87, 0xf1, 0x39, 0x2b, 0x47, 0xc1,
    0x4f, 0x69, 0x1a, 0xa5, 0xc7, 0x28, 0xfc, 0xac, 0xde, 0xf7, 0x6e, 0xf5, 0xa4, 0x01, 0x06, 0x70,
    0xc5, 0xc9, 0x9f, 0x2a, 0x19, 0x36, 0x75, 0x52, 0x9c, 0xf4, 0x89, 0xf6, 0xe8, 0xe4, 0xb5, 0xe3,
    0x4d, 0xc3, 0xa7, 0x20, 0xb0, 0xef, 0xc4, 0xc7, 0x8e, 0xcf, 0x72, 0x62, 0x1b, 0x6a, 0xdf, 0x3d,
    0x2b, 0xd8, 0x83, 0x42, 0x14, 0xb6, 0x0a, 0x00, 0x5c, 0xa3, 0x68, 0xf8, 0xb4, 0x06, 0x62, 0x42,
    0xb6, 0xff, 0x14, 0xf1, 0x92, 0x9c, 0x8b, 0xe6, 0x7a, 0xa2, 0x78, 0x82, 0x1b, 0xe0, 0x4f, 0x5f,
    0xc4, 0xb2, 0x17, 0x23, 0xbd, 0x5f, 0x0f, 0xa9, 0x18, 0x38, 0x78, 0x86, 0x7f, 0x94, 0xe2, 0xa5,
    0xb9, 0x8c, 0x5d, 0x8f, 0xa6, 0x10, 0x01, 0xb3, 0xe4, 0x93, 0x25, 0xf7, 0xff, 0xc6, 0x6c, 0x63,
    0x08, 0x17, 0x32, 0x74, 0x33, 0x51, 0xfc, 0xb3, 0xc9, 0xb7, 0xa0, 0x0f, 0x85, 0x6d, 0x32, 0x78,
    0x12, 0x3d, 0xe2, 0x48, 0x86, 0x63, 0x6a, 0x1d, 0x26, 0xa7, 0xa6, 0xc2, 0x30, 0x5e, 0xa3, 0x36,
];

const KS_KEY: &[u8; 16] = &[
    0xf4, 0xcf, 0x9c, 0x2b, 0xdb, 0xe3, 0x91, 0x5a, 0x71, 0x62, 0x98, 0x0d, 0x19, 0x66, 0x4b, 0xe3,
];

const KS_IV: &[u8; 16] = &[
    0x17, 0x3e, 0xe5, 0x06, 0x0a, 0x01, 0x7c, 0x73, 0x44, 0xb4, 0xfa, 0x8c, 0x54, 0xa4, 0x19, 0x37,
];

const KS_INIT_4B0: &[u8] = &[
    0x75, 0x45, 0xf6, 0xc9, 0x4c, 0x9f, 0x48, 0x7a, 0x97, 0xa8, 0x29, 0x45, 0xe8, 0x35, 0xb4, 0xb1,
];

const KS_INIT_ED0: &[u8] = &[
    0xdd, 0xcf, 0x07, 0x5b, 0x8f, 0x7a, 0x8a, 0x2d, 0x32, 0xda, 0xb8, 0xfd, 0x28, 0x2c, 0xdc, 0xf5,
];

const KS_CONST_630: &[u8] = &[
    0x20, 0x77, 0xe0, 0x3d, 0x37, 0x29, 0xa5, 0x1f, 0x85, 0x0c, 0xea, 0x97, 0xf9, 0x92, 0xbd, 0xd1,
];

fn rol8(x: u8, n: u32) -> u8 {
    let n = n & 7;
    if n == 0 {
        x
    } else {
        ((x as u32) << n | (x as u32) >> (8 - n)) as u8
    }
}

fn ror8(x: u8, n: u32) -> u8 {
    let n = n & 7;
    if n == 0 {
        x
    } else {
        ((x as u32) >> n | (x as u32) << (8 - n)) as u8
    }
}

fn rol8_i64(x: i64, n: i64) -> i64 {
    rol8(x as u8, n as u32) as i64
}

fn ror8_i64(x: i64, n: i64) -> i64 {
    ror8(x as u8, n as u32) as i64
}

fn rol8z_i64(x: i64, r: i64) -> i64 {
    let r = r & 7;
    if r == 0 {
        0
    } else {
        ((((x as u8) as u32) << r | ((x as u8) as u32) >> (8 - r)) & 0xFF) as i64
    }
}

fn ror8z_i64(x: i64, r: i64) -> i64 {
    let r = r & 7;
    if r == 0 {
        0
    } else {
        ((((x as u8) as u32) >> r | ((x as u8) as u32) << (8 - r)) & 0xFF) as i64
    }
}

fn ipow_i64(base: i64, exp: i64) -> i64 {
    let mut result = 1i64;
    for _ in 0..exp {
        result = result.wrapping_mul(base);
    }
    result
}

fn pow_mod_i64(base: i64, exp: i64, modulus: i64) -> i64 {
    let m = modulus;
    let mut result = 1i64;
    let mut b = base.rem_euclid(m);
    let mut e = exp;
    while e > 0 {
        if e & 1 == 1 {
            result = (result * b).rem_euclid(m);
        }
        b = (b * b).rem_euclid(m);
        e >>= 1;
    }
    result
}

fn mix_ring_328(seed: &[u8]) -> Vec<u8> {
    let p = seed.len();
    let mut ring: Vec<u8> = (0..328).map(|i| seed[i % p]).collect();
    for i in 0..1312 {
        let j = i % 328;
        let v = (ring[j] as i64 ^ rol8(ring[(j + 328 - 13) % 328], 3) as i64)
            + ror8(ring[(j + 328 - 57) % 328], 3) as i64
            - ror8(ring[(j + 328 - 155) % 328], 1) as i64;
        ring[j] = (v & 0xFF) as u8;
    }
    ring
}

fn mod_sub(a: usize, b: usize, m: usize) -> usize {
    (a + m - (b % m)) % m
}

fn device_source(android_id: &str) -> Result<Vec<u8>> {
    let data = android_id.as_bytes();
    if !(data.len() == 16 || data.len() == 40)
        || !data.iter().all(|c| c.is_ascii_hexdigit())
    {
        return Err(Error::new(
            "android_id must contain 16 or 40 hexadecimal ASCII characters",
        ));
    }
    let sum: i64 = (0..(355 + data.len()))
        .map(|i| data[i % data.len()] as i64)
        .sum();
    let l1 = 80 + ((5 - sum).rem_euclid(121)) as usize;

    let mut ring1 = mix_ring_328(data);
    let mut rsi1 = S1_RSI1.to_vec();
    let mut r9_1 = S1_R9_1.to_vec();
    let mut dst1 = vec![0x35u8; l1];
    s1_mba1(&mut ring1, &mut rsi1, &mut r9_1, &mut dst1);
    for i in 0..64 {
        dst1[i % l1] ^= rsi1[i];
    }
    for i in 0..64 {
        dst1[i % l1] ^= r9_1[i];
    }
    for i in 0..328 {
        dst1[i % l1] ^= ring1[i];
    }
    for i in 0..256 {
        let j = i % l1;
        dst1[j] = (dst1[j] as i64
            ^ rol8(dst1[mod_sub(j, 7, l1)], 1) as i64
            ^ ror8(dst1[mod_sub(j, 37, l1)], 2) as i64
            ^ ror8(dst1[mod_sub(j, 177, l1)], 3) as i64)
            as u8;
    }

    let mut ring2 = mix_ring_328(&dst1);
    let mut rsi2 = S1_RSI2_DEC.to_vec();
    let mut r9_2 = S1_R9_2_DEC.to_vec();
    let mut dst2 = vec![0xC5u8; 20];
    s1_mba2(&mut ring2, &mut rsi2, &mut r9_2, &mut dst2);
    for i in 0..64 {
        dst2[i % 20] ^= rsi2[i] ^ r9_2[i];
    }
    for i in 0..328 {
        dst2[i % 20] ^= ring2[i];
    }
    for i in 0..256 {
        let j = i % 20;
        let idx7 = ((i as u32).wrapping_add(20).wrapping_sub(7) as usize) % 20;
        let idx37 = ((i as u32).wrapping_add(20).wrapping_sub(37) as usize) % 20;
        let idx177 = ((i as u32).wrapping_add(20).wrapping_sub(177) as usize) % 20;
        dst2[j] = (dst2[j] as i64
            ^ rol8(dst2[idx7], 1) as i64
            ^ ror8(dst2[idx37], 2) as i64
            ^ ror8(dst2[idx177], 3) as i64)
            as u8;
    }
    Ok(dst2[..18].to_vec())
}

fn compute_h1(salt: &[u8], src18: &[u8]) -> [u8; 16] {
    let n = (salt.len() + 1) as u8;
    let mut md5_in = S2_M_BASE.to_vec();
    for i in 0..18 {
        md5_in[i] ^= src18[i];
    }
    md5_in[18] ^= n;
    for (i, &b) in salt.iter().enumerate() {
        md5_in[19 + i] ^= b;
    }
    let period = 27 + salt.len();
    let mut ring: Vec<u8> = (0..319).map(|i| md5_in[i % period]).collect();
    for i in 0..1276usize {
        let j = i % 319;
        let a = ring[j];
        let b = ring[((i as u32).wrapping_sub(13) as usize) % 319];
        let c = ring[((i as u32).wrapping_sub(57) as usize) % 319];
        let d = ring[((i as u32).wrapping_sub(155) as usize) % 319];
        let v = (a as i64 ^ rol8(b, 3) as i64)
            + ror8(c, 3) as i64
            - ror8(d, 1) as i64;
        ring[j] = (v & 0xFF) as u8;
    }
    let mut rsi = S2_RSI_INIT.to_vec();
    let mut r9 = S2_R9_INIT.to_vec();
    let mut dst = s2_mba(&mut ring, &mut rsi, &mut r9);
    for i in 0..64 {
        dst[i & 15] ^= rsi[i];
    }
    for i in 0..64 {
        dst[i & 15] ^= r9[i];
    }
    for i in 0..319 {
        dst[i & 15] ^= ring[i];
    }
    for i in 0..256usize {
        let j = i & 15;
        let a = dst[j];
        let b = dst[i.wrapping_sub(7) & 15];
        let c = dst[i.wrapping_sub(37) & 15];
        let d = dst[i.wrapping_sub(177) & 15];
        dst[j] = (a as i64
            ^ rol8(b, 1) as i64
            ^ ror8(c, 2) as i64
            ^ ror8(d, 3) as i64) as u8;
    }
    md5_in[0..16].copy_from_slice(&dst);
    md5(&md5_in)
}

fn derive_hmac_key_from_h1(h1: &[u8; 16]) -> [u8; 16] {
    let mut mid = [0u8; 16];
    for i in 0..16 {
        mid[i] = h1[i] ^ PRE_POST_XOR[i];
    }
    let mut buf = Vec::with_capacity(48);
    buf.extend_from_slice(PREFIX);
    buf.extend_from_slice(&mid);
    buf.extend_from_slice(SUFFIX);
    md5(&buf)
}

fn decrypt_sids_plaintext(ciphertext: &[u8], h1: &[u8; 16]) -> Result<Vec<u8>> {
    let mut h1_pre = [0u8; 16];
    for i in 0..16 {
        h1_pre[i] = h1[i] ^ PRE_CIPHER_XOR[i];
    }
    let key: [u8; 16] = *S3_K_ENC1;
    let k_aes = aes128_ecb_encrypt(&key, &h1_pre)?;
    aes128_cbc_decrypt_nopad(&k_aes, S3_CBC_IV, ciphertext)
}

fn derive_parser_keystream(src18: &[u8], salt: &[u8], stride: usize) -> Result<Vec<u8>> {
    let mut hdr_salt = Vec::with_capacity(salt.len() + 1);
    hdr_salt.push((salt.len() + 1) as u8);
    hdr_salt.extend_from_slice(salt);
    let mut b4 = KS_INIT_4B0.to_vec();
    let mut be = KS_INIT_ED0.to_vec();
    let sbox = KS_SBOX;
    for i in 0..246usize {
        let edx_loop = 0xEBB20E39u32.wrapping_add(0x93ABu32.wrapping_mul(i as u32));
        let choice = ((((sbox[i] as u32 ^ 1).wrapping_mul(edx_loop).wrapping_add(0xA0295871)) & M32)
            % 5) as usize;
        let j = (9 * i + 15) & 0xF;
        if choice == 0 {
            let a = src18[(8 + 5 * i) % 18] as u64;
            let b = be[j] as u64;
            let poly = ((((11 * a * a * a * b * b + a * a + 0x75 * b * b) * b + 0xE7 * a * a) * b)
                + (a % (b | 1)))
                & 0xFFFF_FFFF;
            be[j] = sbox[((129 * (poly % 0x31D) + 0xC9) & 0xFF) as usize] ^ 1;
        } else if choice == 1 {
            let x = ((be[j] as u32) << 8) | be[(j + 3) & 0xF] as u32;
            let y = ((src18[(j + 5) % 18] as u32) << 8) | be[(j + 9) & 0xF] as u32;
            let esi = 0xF707u32
                .wrapping_mul(y.wrapping_pow(5))
                .wrapping_mul(x);
            let edi = 0xA14Bu32
                .wrapping_mul(x.wrapping_pow(5))
                .wrapping_mul(y);
            be[j] = (((edi.wrapping_add(esi).wrapping_add(0x7E0D)) & M32) % 0xF6EB) as u8 & 0xFF;
        } else {
            if choice == 2 {
                let c = (((-3i64 * (sbox[be[j] as usize] as i64 ^ 1) + 0x1D) & 0xFF) as u8)
                    ^ src18[(i + j + 11) % 18];
                be[j] = c;
                b4[j] = c.wrapping_add(1);
            }
            if choice == 2 || choice == 3 {
                b4[j] = b4[j].wrapping_add(1);
            }
            let u32v = ((be[j] as u32) << 24)
                | ((src18[(j + 17) % 18] as u32) << 16)
                | ((be[(2 * j) & 0xF] as u32) << 8)
                | (be[(j * j + 1) & 0xF] as u32);
            let base = u32v.wrapping_add(0x5B94D2DD).wrapping_mul(0xED120A);
            let sb = hdr_salt[((base.wrapping_add(0xC79C4148)) % (hdr_salt[0] as u32)) as usize];
            let z = base.wrapping_add(sb as u32).wrapping_add(0x479C4148);
            let u0 = (z & 0xFF) as i64;
            let u1 = ((z >> 8) & 0xFF) as i64;
            let u2 = ((z >> 16) & 0xFF) as i64;
            be[j] = ((pow_mod_i64(u0, 3, 256)
                + pow_mod_i64(u1, 5, 256)
                + pow_mod_i64(u2, 7, 256)
                + u2)
                & 0xFF) as u8;
        }
    }
    let mut in48 = Vec::with_capacity(48);
    in48.extend_from_slice(&b4);
    in48.extend_from_slice(&be);
    in48.extend_from_slice(KS_CONST_630);
    let out48 = aes128_cbc_encrypt_nopad(KS_KEY, KS_IV, &in48)?;
    let ks_len = 662 + 10 * stride * stride;
    let mut ks = vec![0u8; ks_len];
    ks[..48].copy_from_slice(&out48);
    for i in 48..ks_len {
        ks[i] = ks[i - 28]
            ^ ((((ks[i - 48] as u32) + 1).wrapping_mul(i as u32).wrapping_add(1)) & 0xFF) as u8;
    }
    Ok(ks)
}

fn decode_affine_bytes(data: &[u8]) -> Vec<u8> {
    data.iter()
        .enumerate()
        .map(|(i, &b)| {
            (((b as i64) - (i as i64)) * (AFFINE_INV[i & 127] as i64) & 0xFF) as u8
        })
        .collect()
}

fn inv_mod_u32_odd(a: u32) -> u32 {
    let mut x = a;
    for _ in 0..6 {
        x = x.wrapping_mul(2u32.wrapping_sub(a.wrapping_mul(x)));
    }
    x
}

fn read_be_u32(data: &[u8], off: usize) -> u32 {
    u32::from_be_bytes(data[off..off + 4].try_into().expect("4 bytes"))
}

fn read_be_u64(data: &[u8], off: usize) -> u64 {
    u64::from_be_bytes(data[off..off + 8].try_into().expect("8 bytes"))
}

fn decode_sids_records(
    sids: &[u8],
    android_id: &str,
) -> Result<Vec<Vec<(Vec<u8>, Vec<u8>)>>> {
    if sids.len() < 42 || sids.len() > 0x100000 {
        return Err(Error::new("invalid sids length"));
    }
    if &sids[..4] != b"\x00\x0a\x00\x02" {
        return Err(Error::new("unsupported sids format; expected 0x000a0002"));
    }
    let n = sids[4] as usize;
    if !(1..=16).contains(&n) {
        return Err(Error::new("sids header length must be between 1 and 16"));
    }
    let cipher_length =
        sids.len() as i64 - 20 - (4 + n as i64) - 1;
    let pad_byte = sids[sids.len() - 21];
    if cipher_length <= 0
        || cipher_length % 16 != 0
        || !(1..=16).contains(&pad_byte)
    {
        return Err(Error::new("invalid sids ciphertext framing"));
    }
    let cipher_len = cipher_length as usize;

    let source = device_source(android_id)?;
    let salt = &sids[5..4 + n];
    let h1 = compute_h1(salt, &source);
    let key = derive_hmac_key_from_h1(&h1);
    let mac = hmac_sha1(&key, &sids[..sids.len() - 20]);
    if !constant_time_eq(&mac, &sids[sids.len() - 20..]) {
        return Err(Error::new(
            "sids authentication failed: wrong Android ID or modified snapshot",
        ));
    }

    let ciphertext = &sids[4 + n..4 + n + cipher_len];
    let raw_pt = decrypt_sids_plaintext(ciphertext, &h1)?;
    let pt_end_i = raw_pt.len() as i64 - pad_byte as i64;
    if pt_end_i < 12 {
        return Err(Error::new("authenticated sids record decoding failed"));
    }
    let pt_end = pt_end_i as usize;

    let hdr_x = read_be_u64(&raw_pt, 0);
    let hdr_h = (hdr_x ^ HDR_XOR)
        .wrapping_mul(HDR_MUL)
        .wrapping_add(HDR_ADD);
    let version = (((hdr_h >> 48) & 0xFF) << 8) | ((hdr_h >> 24) & 0xFF);
    if !(0x0201..=0x0206).contains(&version) {
        return Err(Error::new("authenticated sids record decoding failed"));
    }

    let v_raw = read_be_u32(&raw_pt, 8);
    let shift = 0u32.wrapping_sub(v_raw >> 27) & 31;
    let stride = (v_raw.wrapping_shl(shift) & M32) >> shift;
    if 48u64 * (8 + 10 * stride as u64 * stride as u64) > 0x100000 {
        return Err(Error::new(
            "decoded allocation exceeds the supported format bound",
        ));
    }
    let stride = stride as usize;

    let ks = derive_parser_keystream(&source, salt, stride)?;
    let ks_len = ks.len();
    let div_ks = ks_len - 5;

    let ks_u32 = |offset: usize| -> u32 {
        let pos = offset % div_ks;
        read_be_u32(&ks, pos)
    };

    let inv_mul_len = inv_mod_u32_odd(ks_u32(0x14) | 1);
    let add_len = ks_u32(0x226);
    let xor_len = ks_u32(0x1BBC);

    let inv_mul_c384 = inv_mod_u32_odd(ks_u32(0x0C) | 1);
    let add_c384 = ks_u32(0x14A);
    let xor_c384 = ks_u32(0x9FC);

    let inv_mul_id = inv_mod_u32_odd(ks_u32(0x11E3) | 1);
    let add_id_base = ks_u32(0x2746);
    let xor_id = ks_u32(0x193D);

    let mut perm = [0usize, 1, 2, 3, 4, 5, 6, 7];
    for k in (0..16usize).rev() {
        let a = (ks[(k + 17) % ks_len] & 7) as usize;
        let b = (ks[(2 * k + 15) % ks_len] & 7) as usize;
        if a != b {
            perm.swap(a, b);
        }
    }

    let pt_base = 4 + n;

    let read_tlv = |off: usize, limit: usize| -> Result<(Option<usize>, usize, usize)> {
        let pos = pt_base + off;
        let tag_len = 4 + (ks[pos % ks_len] % 5) as usize;
        let pad2 = (ks[(0x137 * pos) % ks_len] % 13) as usize;
        let pad3 = ((ks[(0xD3 * pos) % ks_len] ^ 0x77) % 13) as usize;
        let hdr_off = off + tag_len + pad2;
        let hdr_size = tag_len + pad2 + 8 + pad3;
        if hdr_off + 8 > limit {
            return Err(Error::new("authenticated sids record decoding failed"));
        }
        let hdr_src = &raw_pt[hdr_off..hdr_off + 8];
        let mut hdr_unshuf = [0u8; 8];
        for (i, &p) in perm.iter().enumerate() {
            hdr_unshuf[i] = hdr_src[p];
        }
        let raw_len = read_be_u32(&hdr_unshuf, 4);
        let body_len = raw_len
            .wrapping_sub(add_len)
            .wrapping_mul(inv_mul_len)
            ^ xor_len;
        let total = hdr_size + body_len as usize;
        if total == 0 || off + total > limit || stride == 0 {
            return Err(Error::new("authenticated sids record decoding failed"));
        }
        let tag_bytes = &raw_pt[off..off + tag_len];
        let row = stride * (pos % (10 * stride));
        let mut tid: Option<usize> = None;
        for cand in 0..17usize {
            let toff = cand + row;
            if toff + tag_len <= ks_len && &ks[toff..toff + tag_len] == tag_bytes {
                tid = Some(cand);
                break;
            }
        }
        Ok((tid, off + hdr_size, off + total))
    };

    let decode_rec_id = |body_off: usize| -> u64 {
        let pos_body = pt_base + body_off;
        let add_id = add_id_base.wrapping_mul(
            ((2u64.wrapping_mul(pos_body as u64).wrapping_add(1)) & 0xFFFF_FFFF) as u32,
        );
        let hi_in = read_be_u32(&raw_pt, body_off);
        let lo_in = read_be_u32(&raw_pt, body_off + 4);
        let lo = lo_in.wrapping_sub(add_id).wrapping_mul(inv_mul_id) ^ xor_id;
        let hi = hi_in.wrapping_sub(xor_id).wrapping_mul(inv_mul_id) ^ add_id;
        ((hi as u64) << 32) | lo as u64
    };

    let default_x16 = encode(&[0u8; 16]);
    let mut off = 12 + (ks[0] % 35) as usize;
    let mut records: Vec<Vec<(Vec<u8>, Vec<u8>)>> = Vec::new();
    let mut seen_rec_ids = std::collections::HashSet::new();
    while off < pt_end {
        let (tid, bs, be) = read_tlv(off, pt_end)?;
        if tid == Some(0) {
            let mut rec_id = 0u64;
            let mut fields: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
            let mut r_off = bs;
            while r_off < be {
                let (rtid, rbs, rbe) = read_tlv(r_off, be)?;
                if rtid == Some(1) {
                    if rbe - rbs < 8 {
                        return Err(Error::new(
                            "authenticated sids record decoding failed",
                        ));
                    }
                    rec_id = decode_rec_id(rbs);
                } else if rtid == Some(2) {
                    let mut x16 = default_x16.clone();
                    let mut c384: Option<Vec<u8>> = None;
                    let mut d_off = rbs;
                    while d_off < rbe {
                        let (dtid, dbs, dbe) = read_tlv(d_off, rbe)?;
                        if dtid == Some(12) {
                            if dbe - dbs < 4 {
                                return Err(Error::new(
                                    "authenticated sids record decoding failed",
                                ));
                            }
                            let raw_clen = read_be_u32(&raw_pt, dbs);
                            let clen = raw_clen
                                .wrapping_sub(add_c384)
                                .wrapping_mul(inv_mul_c384)
                                ^ xor_c384;
                            if clen as usize + 4 > dbe - dbs {
                                return Err(Error::new(
                                    "authenticated sids record decoding failed",
                                ));
                            }
                            if clen != 384 {
                                return Err(Error::new("expect 384 context bytes"));
                            }
                            c384 = Some(decode_affine_bytes(
                                &raw_pt[dbs + 4..dbs + 4 + clen as usize],
                            ));
                        } else if dtid == Some(13) {
                            if dbe - dbs < 16 {
                                return Err(Error::new(
                                    "authenticated sids record decoding failed",
                                ));
                            }
                            x16 = encode(&decode_affine_bytes(&raw_pt[dbs..dbs + 16]));
                        }
                        d_off = dbe;
                    }
                    if c384.is_none() {
                        return Err(Error::new(
                            "authenticated sids record decoding failed",
                        ));
                    }
                    fields.insert(0, (x16, c384.expect("checked")));
                }
                r_off = rbe;
            }
            if seen_rec_ids.insert(rec_id) {
                records.insert(0, fields);
            }
        }
        off = be;
    }
    Ok(records)
}

pub fn decode(data: &[u8]) -> Vec<u8> {
    data.iter().map(|&v| (167u16.wrapping_mul(v as u16) + 18) as u8).collect()
}

pub fn encode(data: &[u8]) -> Vec<u8> {
    data.iter().map(|&v| (23u16.wrapping_mul(v as u16) + 98) as u8).collect()
}

pub fn derive_account_records(
    ic_info_sids: &[u8],
    android_id: &str,
) -> Result<Vec<Vec<(Vec<u8>, Vec<u8>)>>> {
    decode_sids_records(ic_info_sids, android_id)
}

pub fn derive_h3_account_fields(
    h3: &[u8],
    android_id: &str,
) -> Result<Option<(Vec<u8>, Vec<u8>)>> {
    let records = decode_sids_records(h3, android_id)?;
    let selected: &[(Vec<u8>, Vec<u8>)] = if records.len() < 2 {
        match records.first() {
            Some(r) => r,
            None => &[],
        }
    } else {
        &records[1]
    };
    if selected.is_empty() {
        return Ok(None);
    }
    if selected.len() != 1 {
        return Err(Error::new(format!(
            "expected one field set in h3 record2, found {}",
            selected.len()
        )));
    }
    Ok(Some(selected[0].clone()))
}

pub fn derive_account_fields(
    ic_info_sids: &[u8],
    android_id: &str,
) -> Result<(Vec<u8>, Vec<u8>)> {
    let records = decode_sids_records(ic_info_sids, android_id)?;
    let mut results: std::collections::HashSet<(Vec<u8>, Vec<u8>)> =
        std::collections::HashSet::new();
    for record in &records {
        for field in record {
            results.insert(field.clone());
        }
    }
    if results.len() != 1 {
        return Err(Error::new(format!(
            "expected one account field set, found {}",
            results.len()
        )));
    }
    Ok(results.into_iter().next().expect("one element"))
}

pub fn derive_x16(
    ic_info_sids: &[u8],
    _adi_pb: &[u8],
    android_id: &str,
) -> Result<Vec<u8>> {
    let (x16, _context384) = derive_account_fields(ic_info_sids, android_id)?;
    Ok(x16)
}

#[allow(unused_variables, unused_assignments, unused_parens)]
fn s1_mba1(ring: &mut [u8], rsi: &mut [u8], r9: &mut [u8], dst: &mut [u8]) {
    let t60 = S1_T60_DEC;
    let v0: i64 = ((r9[(42i64) as usize]) as i64);
    let v1: i64 = ((r9[(3i64) as usize]) as i64);
    let v2: i64 = ((r9[(32i64) as usize]) as i64);
    let v3: i64 = ((ring[(106i64) as usize]) as i64);
    let v4: i64 = ((ring[(63i64) as usize]) as i64);
    let v5: i64 = ((rsi[(((v4) & (63i64))) as usize]) as i64);
    let v6: i64 = ((r9[(54i64) as usize]) as i64);
    let v7: i64 = ((rsi[(28i64) as usize]) as i64);
    ring[(69i64) as usize] = (((((((3i64) * (((v7) & (89i64))))) + (108i64))) & (255i64))) as u8;
    let v8: i64 = ((ring[(92i64) as usize]) as i64);
    let v9: i64 = ((ring[(114i64) as usize]) as i64);
    let v10: i64 = ((r9[(((v9) & (63i64))) as usize]) as i64);
    rsi[(58i64) as usize] = (((((((3i64) * (v10))) & (255i64))) ^ (((((v8) >> ((1i64) as u32))) ^ (97i64))))) as u8;
    let v12: i64 = ((ring[(247i64) as usize]) as i64);
    let v13: i64 = ((rsi[(((v12) & (63i64))) as usize]) as i64);
    let v14: i64 = ((r9[(40i64) as usize]) as i64);
    let v15: i64 = ((r9[(30i64) as usize]) as i64);
    r9[(30i64) as usize] = (((((((((((pow_mod_i64(v13, 3i64, 256i64)) * (v14))) & (255i64))) ^ (110i64))) ^ (((v15) ^ (84i64))))) ^ (58i64))) as u8;
    let v17: i64 = ((r9[(3i64) as usize]) as i64);
    let v18: i64 = ((r9[(6i64) as usize]) as i64);
    let v19: i64 = ((ring[(17i64) as usize]) as i64);
    let v20: i64 = ((t60[(((v19) & (63i64))) as usize]) as i64);
    let v21: i64 = ((r9[(34i64) as usize]) as i64);
    let v22: i64 = ((rsi[(5i64) as usize]) as i64);
    let v23: i64 = ((rsi[(34i64) as usize]) as i64);
    let v24: i64 = ((ring[(235i64) as usize]) as i64);
    let v25: i64 = ((t60[(((v24) & (63i64))) as usize]) as i64);
    let v26: i64 = ((rsi[(50i64) as usize]) as i64);
    let v27: i64 = ((r9[(20i64) as usize]) as i64);
    let v28: i64 = ((r9[(4i64) as usize]) as i64);
    let v29: i64 = ((((((((((v22) ^ (255i64))) & (v23))) | (((v21) & (v22))))) * (((((((v22) ^ (255i64))) & (v23))) | (((v21) & (v22))))))) & (255i64));
    let v33: i64 = ((((((v27).div_euclid(3i64))) & (((((v29) + (201i64))) & (255i64))))) | (((((54i64) - (v29))) & (172i64))));
    r9[(4i64) as usize] = (((((v28) + (v33))) & (255i64))) as u8;
    let v35: i64 = ((r9[(17i64) as usize]) as i64);
    let v38: i64 = ((((((((v20) & (3i64))) ^ (12i64))) & (((v18) ^ (108i64))))) | (((((((((v20) & (3i64))) ^ (12i64))) | (((v18) ^ (108i64))))) & (v17))));
    let v40: i64 = ((((((v25).div_euclid(5i64))) + (((((v38) + (78i64))) & (255i64))))) & (255i64));
    let v41: i64 = ((rsi[(((((v40) + (50i64))) & (63i64))) as usize]) as i64);
    let v42: i64 = ((ring[(78i64) as usize]) as i64);
    let v43: i64 = ((rsi[(((v42) & (63i64))) as usize]) as i64);
    let v45: i64 = ((((((((v1) & (179i64))) ^ (4i64))) & (ror8_i64(v3, 2i64)))) | (((((((((v1) & (179i64))) ^ (4i64))) & (v0))) | (((v0) & (ror8_i64(v3, 2i64)))))));
    let v48: i64 = ((((((23i64) - (v45))) & (63i64))) ^ (1i64));
    let v55: i64 = ((t60[(((v48) ^ (33i64))) as usize]) as i64);
    let v56: i64 = ((ring[(147i64) as usize]) as i64);
    let v57: i64 = ((r9[(((v56) & (63i64))) as usize]) as i64);
    let v58: i64 = ((ring[(138i64) as usize]) as i64);
    let v59: i64 = ((t60[(((v58) & (63i64))) as usize]) as i64);
    r9[(21i64) as usize] = (((((((v57) & (66i64))) + (((((103i64) * (v59))) & (177i64))))) & (255i64))) as u8;
    let v64: i64 = ((ring[(92i64) as usize]) as i64);
    let v65: i64 = ((rsi[(((v64) & (63i64))) as usize]) as i64);
    let v66: i64 = ((ring[(208i64) as usize]) as i64);
    let v67: i64 = ((t60[(((v66) & (63i64))) as usize]) as i64);
    let v68: i64 = ((rsi[(60i64) as usize]) as i64);
    rsi[(60i64) as usize] = (((v68) ^ (rol8z_i64(ror8z_i64(206i64, v65), v67)))) as u8;
    let v83: i64 = ((r9[(43i64) as usize]) as i64);
    let v84: i64 = ((ring[(43i64) as usize]) as i64);
    let v85: i64 = ((r9[(((v84) & (63i64))) as usize]) as i64);
    let v86: i64 = ((rsi[(17i64) as usize]) as i64);
    let v87: i64 = ((ring[(59i64) as usize]) as i64);
    let v88: i64 = ((rsi[(((v87) & (63i64))) as usize]) as i64);
    let v89: i64 = ((ring[(176i64) as usize]) as i64);
    let v90: i64 = ((t60[(((v89) & (63i64))) as usize]) as i64);
    let v91: i64 = ((rsi[(2i64) as usize]) as i64);
    let v92: i64 = ((rsi[(26i64) as usize]) as i64);
    let v93: i64 = ((((((v86) ^ (255i64))) & (v90))) | (((v88) & (v86))));
    let v94: i64 = ((((66i64) ^ (((v83) & (66i64))))) ^ (((v83) & (v85))));
    let v95: i64 = ((((v93) & (v94))) | (((((v93) | (v94))) & (v91))));
    rsi[(26i64) as usize] = (((((v92) - (v95))) & (255i64))) as u8;
    let v97: i64 = ((ring[(44i64) as usize]) as i64);
    let v98: i64 = ((ring[(105i64) as usize]) as i64);
    let v99: i64 = ((rsi[(55i64) as usize]) as i64);
    let v101: i64 = ((((((v97) & (11i64))) + (((((v99) >> ((1i64) as u32))) & (116i64))))) & (255i64));
    ring[(105i64) as usize] = (((((v98) - (v101))) & (255i64))) as u8;
    let v103: i64 = ((ring[(109i64) as usize]) as i64);
    let v104: i64 = ((ring[(160i64) as usize]) as i64);
    ring[(109i64) as usize] = (((((v103) - (v104))) & (255i64))) as u8;
    rsi[(48i64) as usize] = (0i64) as u8;
    let v105: i64 = ((ring[(119i64) as usize]) as i64);
    let v106: i64 = ((ring[(223i64) as usize]) as i64);
    let v107: i64 = ((ring[(247i64) as usize]) as i64);
    let v108: i64 = ((r9[(((v107) & (63i64))) as usize]) as i64);
    let v109: i64 = ((v106) | (v108));
    ring[(119i64) as usize] = (((((v105) + (pow_mod_i64(v109, 3i64, 256i64)))) & (255i64))) as u8;
    let v112: i64 = ((ring[(219i64) as usize]) as i64);
    let v113: i64 = ((r9[(((v112) & (63i64))) as usize]) as i64);
    let v114: i64 = ((t60[(((v113) & (23i64))) as usize]) as i64);
    let v115: i64 = ((rsi[(21i64) as usize]) as i64);
    rsi[(21i64) as usize] = (((v114) ^ (v115))) as u8;
    let v116: i64 = ((ring[(176i64) as usize]) as i64);
    let v118: i64 = ((r9[(((v48) ^ (33i64))) as usize]) as i64);
    rsi[(25i64) as usize] = (((((((v116) & (244i64))) + (((((2i64) - (v118))) & (255i64))))) & (255i64))) as u8;
    let v120: i64 = ((rsi[(57i64) as usize]) as i64);
    let v121: i64 = ((rsi[(62i64) as usize]) as i64);
    ring[(248i64) as usize] = (((((((v120) & (40i64))) ^ (((v121) & (40i64))))) ^ (((v120) & (v121))))) as u8;
    let v122: i64 = ((((((v29) + (41i64))) & (63i64))) ^ (2i64));
    let v123: i64 = ((t60[(((v122) ^ (29i64))) as usize]) as i64);
    let v124: i64 = ((ring[(149i64) as usize]) as i64);
    ring[(149i64) as usize] = (((((v123) + (((((v124) + (1i64))) & (255i64))))) & (255i64))) as u8;
    let v127: i64 = ((r9[(21i64) as usize]) as i64);
    let v128: i64 = ((ring[(158i64) as usize]) as i64);
    let v129: i64 = ((t60[(((v128) & (63i64))) as usize]) as i64);
    let v132: i64 = ((v129) & (((v127) >> ((1i64) as u32))));
    let v135: i64 = ((v129) | (((v127) >> ((1i64) as u32))));
    rsi[(18i64) as usize] = (((v132) | (((((((183i64) - (v45))) & (255i64))) & (v135))))) as u8;
    let v137: i64 = ((ring[(120i64) as usize]) as i64);
    let v138: i64 = ((r9[(((v137) & (63i64))) as usize]) as i64);
    let v139: i64 = ((r9[(43i64) as usize]) as i64);
    let v140: i64 = ((ring[(184i64) as usize]) as i64);
    let v141: i64 = ((ring[(108i64) as usize]) as i64);
    let v142: i64 = ((((v139) & (38i64))) ^ (((((v138) & (v139))) & (217i64))));
    ring[(108i64) as usize] = (((((((v141) ^ (84i64))) ^ (((((v142) >> ((7i64) as u32))) | (((((((2i64) * (((((v138) & (38i64))) | (v142))))) + (0i64))) & (255i64))))))) ^ (84i64))) as u8;
    let v144: i64 = ((ring[(168i64) as usize]) as i64);
    let v145: i64 = ((rsi[(((v144) & (63i64))) as usize]) as i64);
    let v146: i64 = ((rsi[(((((((((((v26) & (241i64))) ^ (130i64))) + (179i64))) & (51i64))) ^ (50i64))) as usize]) as i64);
    let v147: i64 = ((rsi[(12i64) as usize]) as i64);
    let v148: i64 = ((rsi[(((v48) ^ (33i64))) as usize]) as i64);
    let v149: i64 = ((r9[(((v140) & (63i64))) as usize]) as i64);
    let v150: i64 = ((ring[(180i64) as usize]) as i64);
    let v151: i64 = ((((((v148) >> ((1i64) as u32))) & (((((v45) + (72i64))) & (255i64))))) | (((((((v147) & (116i64))) | (((v146) & (139i64))))) & (((((183i64) - (v45))) & (255i64))))));
    ring[(180i64) as usize] = (((((v150) - (v151))) & (255i64))) as u8;
    let v153: i64 = ((ring[(32i64) as usize]) as i64);
    let v154: i64 = ((t60[(((v153) & (63i64))) as usize]) as i64);
    let v155: i64 = ((r9[(45i64) as usize]) as i64);
    let v156: i64 = ((rsi[(44i64) as usize]) as i64);
    r9[(45i64) as usize] = (((v154) ^ (v155))) as u8;
    let v157: i64 = ((rsi[(36i64) as usize]) as i64);
    let v158: i64 = ((ring[(187i64) as usize]) as i64);
    let v159: i64 = ((t60[(((((v157) & (v158))) & (63i64))) as usize]) as i64);
    ring[(222i64) as usize] = (v159) as u8;
    let v160: i64 = ((ring[(105i64) as usize]) as i64);
    let v161: i64 = ((rsi[(20i64) as usize]) as i64);
    let v162: i64 = ((rsi[(63i64) as usize]) as i64);
    rsi[(63i64) as usize] = (((((v161) + (v162))) & (255i64))) as u8;
    let v163: i64 = ((r9[(55i64) as usize]) as i64);
    let v164: i64 = ((ring[(63i64) as usize]) as i64);
    let v165: i64 = ((t60[(((v164) & (63i64))) as usize]) as i64);
    let v166: i64 = ((r9[(10i64) as usize]) as i64);
    let v169: i64 = ((((((v2) ^ (255i64))) & (((((v6) & (v5))) | (((((v6) | (v5))) & (184i64))))))) | (((v2) & (114i64))));
    let v180p: i64 = ((((98i64) - (((ipow_i64(((((188i64) - (v169))) & (255i64)), 3)) >> ((1i64) as u32))))) & (255i64));
    r9[(10i64) as usize] = (((((v166) - (((v180p) ^ (((((v123) & (196i64))) | (((v165) & (59i64))))))))) & (255i64))) as u8;
    let v183: i64 = ((ring[(130i64) as usize]) as i64);
    let v184: i64 = ((rsi[(((v183) & (63i64))) as usize]) as i64);
    ring[(177i64) as usize] = (v184) as u8;
    let v185: i64 = ((((v43) * (v55))) & (255i64));
    let v186: i64 = ((((((((v41) & (142i64))) ^ (17i64))) & (v185))) | (((((((((v41) & (142i64))) ^ (17i64))) & (v35))) | (((v35) & (v185))))));
    let v187: i64 = ((t60[(((((((63i64) - (v186))) & (63i64))) ^ (10i64))) as usize]) as i64);
    r9[(36i64) as usize] = (((v187) ^ (255i64))) as u8;
    let v188: i64 = ((ring[(73i64) as usize]) as i64);
    let v189: i64 = ((t60[(((v188) & (63i64))) as usize]) as i64);
    let v190: i64 = ((ring[(147i64) as usize]) as i64);
    let v191: i64 = ((r9[(((v190) & (63i64))) as usize]) as i64);
    let v192: i64 = ((rsi[(53i64) as usize]) as i64);
    let v196: i64 = ((((((v189) & (51i64))) + (((((v191).div_euclid(5i64))) & (12i64))))) & (255i64));
    rsi[(53i64) as usize] = (((((v192) + (v196))) & (255i64))) as u8;
    let v198: i64 = ((rsi[(9i64) as usize]) as i64);
    let v199: i64 = ((ring[(241i64) as usize]) as i64);
    let v200: i64 = ((r9[(((v199) & (63i64))) as usize]) as i64);
    let v202: i64 = ((t60[(((((((v200) & (((((188i64) - (v169))) & (255i64))))) | (((((v200) | (((((188i64) - (v169))) & (255i64))))) & (v198))))) & (63i64))) as usize]) as i64);
    let v203: i64 = ((r9[(56i64) as usize]) as i64);
    let v204: i64 = ((r9[(0i64) as usize]) as i64);
    r9[(0i64) as usize] = (((((((((((((v55) & (55i64))) ^ (48i64))) | (((v203) & (200i64))))) ^ (76i64))) ^ (((v204) ^ (84i64))))) ^ (40i64))) as u8;
    r9[(62i64) as usize] = (v187) as u8;
    let v206: i64 = ((ring[(109i64) as usize]) as i64);
    let v207: i64 = ((ring[(149i64) as usize]) as i64);
    let v208: i64 = ((r9[(20i64) as usize]) as i64);
    r9[(20i64) as usize] = (((v206) ^ (v208))) as u8;
    let v209: i64 = ((ring[(94i64) as usize]) as i64);
    let v210: i64 = ((r9[(((v209) & (63i64))) as usize]) as i64);
    ring[(238i64) as usize] = (pow_mod_i64(ror8_i64(v210, 2i64), 3i64, 256i64)) as u8;
    let v219: i64 = ((r9[(55i64) as usize]) as i64);
    let v220: i64 = ((ring[(192i64) as usize]) as i64);
    let v221: i64 = ((r9[(((v220) & (63i64))) as usize]) as i64);
    let v222: i64 = ((r9[(27i64) as usize]) as i64);
    let v223: i64 = ((r9[(57i64) as usize]) as i64);
    let v224: i64 = ((rsi[(((v122) ^ (29i64))) as usize]) as i64);
    let v225: i64 = ((rsi[(21i64) as usize]) as i64);
    let v229: i64 = ((((v224) & (v207))) | (((((v224) | (v207))) & (v223))));
    rsi[(21i64) as usize] = (((((v225) + (v229))) & (255i64))) as u8;
    let v231: i64 = ((ring[(46i64) as usize]) as i64);
    let v232: i64 = ((rsi[(((v231) & (63i64))) as usize]) as i64);
    let v233: i64 = ((ring[(234i64) as usize]) as i64);
    let v234: i64 = ((((((((2i64) * (((v221) & (33i64))))) + (0i64))) & (255i64))) | (((v219) & (((((((((v221) << ((1i64) as u32))) & (188i64))) ^ (33i64))) ^ (99i64))))));
    r9[(27i64) as usize] = (((((v222) + (v234))) & (255i64))) as u8;
    ring[(234i64) as usize] = (((v232) ^ (v233))) as u8;
    let v236: i64 = ((rsi[(37i64) as usize]) as i64);
    let v237: i64 = ((ring[(58i64) as usize]) as i64);
    let v239: i64 = ((r9[(((((v149) & (63i64))) ^ (13i64))) as usize]) as i64);
    let v240: i64 = ((ring[(221i64) as usize]) as i64);
    let v241: i64 = ((rsi[(((v240) & (63i64))) as usize]) as i64);
    let v242: i64 = ((ring[(224i64) as usize]) as i64);
    let v243: i64 = ((r9[(((v242) & (63i64))) as usize]) as i64);
    let v244: i64 = ((r9[(63i64) as usize]) as i64);
    let v245: i64 = ((ring[(104i64) as usize]) as i64);
    let v246: i64 = ((t60[(((v245) & (63i64))) as usize]) as i64);
    let v247: i64 = ((ring[(41i64) as usize]) as i64);
    let v248: i64 = ((ring[(113i64) as usize]) as i64);
    let v249: i64 = ((t60[(((v248) & (63i64))) as usize]) as i64);
    let v250: i64 = ((ring[(103i64) as usize]) as i64);
    let v251: i64 = ((ring[(171i64) as usize]) as i64);
    let v252: i64 = ((rsi[(31i64) as usize]) as i64);
    let v253: i64 = ((v249) ^ (((((54i64) - (v29))) & (255i64))));
    rsi[(31i64) as usize] = (((((((((((rol8_i64(v253, ((((((((v250) & (3i64))) ^ (3i64))) + (1i64))) & (7i64)))) ^ (255i64))) + (v252))) & (255i64))) + (1i64))) & (255i64))) as u8;
    let v256: i64 = ((ring[(12i64) as usize]) as i64);
    let v257: i64 = ((t60[(((v256) & (63i64))) as usize]) as i64);
    let v258: i64 = ((r9[(7i64) as usize]) as i64);
    let v259: i64 = ((ring[(33i64) as usize]) as i64);
    let v260: i64 = ((r9[(((v259) & (63i64))) as usize]) as i64);
    let v261: i64 = ((rsi[(44i64) as usize]) as i64);
    let v262: i64 = ((r9[(31i64) as usize]) as i64);
    let v263: i64 = ((ring[(162i64) as usize]) as i64);
    let v264: i64 = ((t60[(((v263) & (63i64))) as usize]) as i64);
    let v265: i64 = ((r9[(((((v149) & (63i64))) ^ (13i64))) as usize]) as i64);
    let v266: i64 = ((((v156) + (((v257) ^ (128i64))))) & (255i64));
    let v269: i64 = ((((((((((((v266) & (112i64))) ^ (64i64))) | (((((((((((v266) + (64i64))) & (255i64))) & (143i64))) ^ (112i64))) & (((((v40) + (178i64))) & (255i64))))))) ^ (80i64))) + (1i64))) & (255i64));
    let v272: i64 = ((((v262) + (((((v269) + (126i64))) & (255i64))))) & (255i64));
    r9[(31i64) as usize] = (((((v272) + (130i64))) & (255i64))) as u8;
    let v273: i64 = ((r9[(60i64) as usize]) as i64);
    ring[(115i64) as usize] = (((((v273) & (200i64))) ^ (23i64))) as u8;
    let v274: i64 = ((ring[(238i64) as usize]) as i64);
    let v275: i64 = ((r9[(16i64) as usize]) as i64);
    let v276: i64 = ((ring[(171i64) as usize]) as i64);
    let v277: i64 = ((r9[(((v276) & (63i64))) as usize]) as i64);
    let v278: i64 = ((rsi[(24i64) as usize]) as i64);
    r9[(26i64) as usize] = (((((((((4i64) * (ipow_i64(v272, 2)))) + (((16i64) * (v272))))) + (16i64))) & (255i64))) as u8;
    let v279: i64 = ((r9[(((((v149) & (63i64))) ^ (13i64))) as usize]) as i64);
    let v280: i64 = ((ring[(23i64) as usize]) as i64);
    let v281: i64 = ((r9[(((v280) & (63i64))) as usize]) as i64);
    let v282: i64 = ((r9[(17i64) as usize]) as i64);
    let v283: i64 = ((ring[(200i64) as usize]) as i64);
    ring[(200i64) as usize] = (((((((((v282) ^ (255i64))) & (((((v281) * (v281))) & (255i64))))) | (((v282) & (((((121i64) * (v279))) & (255i64))))))) ^ (v283))) as u8;
    let v285: i64 = ((ring[(81i64) as usize]) as i64);
    let v286: i64 = ((r9[(5i64) as usize]) as i64);
    r9[(5i64) as usize] = (((((v285) + (v286))) & (255i64))) as u8;
    dst[(0i64) as usize] = (((((((dst[(0i64) as usize]) as i64)) + (131i64))) & (255i64))) as u8;
    dst[(1i64) as usize] = (((((v266) + (((((((dst[(1i64) as usize]) as i64)) + (64i64))) & (255i64))))) & (255i64))) as u8;
    dst[(2i64) as usize] = (((((((dst[(2i64) as usize]) as i64)) + (55i64))) & (255i64))) as u8;
    dst[(3i64) as usize] = (((((((dst[(3i64) as usize]) as i64)) + (20i64))) & (255i64))) as u8;
    dst[(4i64) as usize] = (((((((((((v149) ^ (13i64))) + (243i64))) & (255i64))) + (((((((dst[(4i64) as usize]) as i64)) + (13i64))) & (255i64))))) & (255i64))) as u8;
    dst[(5i64) as usize] = (((((((((((dst[(5i64) as usize]) as i64)) + (54i64))) & (255i64))) - (v29))) & (255i64))) as u8;
    dst[(6i64) as usize] = (((((v265) + (((dst[(6i64) as usize]) as i64)))) & (255i64))) as u8;
    dst[(7i64) as usize] = (((((((dst[(7i64) as usize]) as i64)) + (((((v40) + (178i64))) & (255i64))))) & (255i64))) as u8;
    let v296: i64 = ((dst[(8i64) as usize]) as i64);
    let v298: i64 = ((((((((v274) & (24i64))) | (((((v274) | (24i64))) & (v275))))) * (((v278) & (v277))))) & (255i64));
    dst[(8i64) as usize] = (((((v296) + (v298))) & (255i64))) as u8;
    dst[(9i64) as usize] = (((((((dst[(9i64) as usize]) as i64)) + (v180p))) & (255i64))) as u8;
    dst[(10i64) as usize] = (((((((dst[(10i64) as usize]) as i64)) + (108i64))) & (255i64))) as u8;
    dst[(11i64) as usize] = (((((((dst[(11i64) as usize]) as i64)) + (184i64))) & (255i64))) as u8;
    dst[(12i64) as usize] = (((((((((7i64) - (((v202) ^ (7i64))))) & (255i64))) + (((((((dst[(12i64) as usize]) as i64)) + (120i64))) & (255i64))))) & (255i64))) as u8;
    dst[(13i64) as usize] = (((((((dst[(13i64) as usize]) as i64)) + (168i64))) & (255i64))) as u8;
    dst[(14i64) as usize] = (((((((dst[(14i64) as usize]) as i64)) + (133i64))) & (255i64))) as u8;
    dst[(15i64) as usize] = (((((((v163).div_euclid(15i64))) + (((dst[(15i64) as usize]) as i64)))) & (255i64))) as u8;
    dst[(16i64) as usize] = (((((((dst[(16i64) as usize]) as i64)) + (34i64))) & (255i64))) as u8;
    dst[(17i64) as usize] = (((((((dst[(17i64) as usize]) as i64)) + (228i64))) & (255i64))) as u8;
    dst[(18i64) as usize] = (((((((((((((dst[(18i64) as usize]) as i64)) + (((127i64) * (ipow_i64(v145, 3)))))) + (((125i64) * (ipow_i64(v145, 2)))))) + (((253i64) * (v145))))) + (184i64))) & (255i64))) as u8;
    let v323: i64 = ((dst[(19i64) as usize]) as i64);
    let v326: i64 = ((((((v160) ^ (((((188i64) - (v169))) & (255i64))))) + (22i64))) & (255i64));
    let v330: i64 = ((((((v236) ^ (255i64))) & (((((v243) & (v241))) | (((((v243) | (v241))) & (v223))))))) | (((((((v239) & (66i64))) | (((v237) & (189i64))))) & (v236))));
    dst[(19i64) as usize] = (((((((v323) + (v326))) - (v330))) & (255i64))) as u8;
    let v332: i64 = ((dst[(20i64) as usize]) as i64);
    let v333: i64 = ((((((v261) ^ (255i64))) & (((((v264) * (v262))) & (255i64))))) | (((v261) & (((((((v258) ^ (255i64))) & (v260))) | (((v258) & (250i64))))))));
    dst[(20i64) as usize] = (((((v332) + (v333))) & (255i64))) as u8;
    dst[(21i64) as usize] = (((((((((((dst[(21i64) as usize]) as i64)) + (188i64))) & (255i64))) - (v169))) & (255i64))) as u8;
    dst[(22i64) as usize] = (((((((dst[(22i64) as usize]) as i64)) + (31i64))) & (255i64))) as u8;
    dst[(23i64) as usize] = (((((((((((((v26) & (241i64))) + (49i64))) & (255i64))) ^ (242i64))) + (((dst[(23i64) as usize]) as i64)))) & (255i64))) as u8;
    dst[(24i64) as usize] = (((((((dst[(24i64) as usize]) as i64)) + (113i64))) & (255i64))) as u8;
    let v339: i64 = ((dst[(25i64) as usize]) as i64);
    let v340: i64 = ((((((v45) + (200i64))) & (255i64))) ^ (49i64));
    dst[(25i64) as usize] = (((((v339) + (((v340) ^ (78i64))))) & (255i64))) as u8;
    dst[(26i64) as usize] = (((((((dst[(26i64) as usize]) as i64)) + (254i64))) & (255i64))) as u8;
    dst[(27i64) as usize] = (((((((dst[(27i64) as usize]) as i64)) + (24i64))) & (255i64))) as u8;
    dst[(28i64) as usize] = (((((((dst[(28i64) as usize]) as i64)) + (208i64))) & (255i64))) as u8;
    dst[(29i64) as usize] = (((((((v251) >> ((1i64) as u32))) + (((((((dst[(29i64) as usize]) as i64)) + (21i64))) & (255i64))))) & (255i64))) as u8;
    let v347: i64 = ((dst[(30i64) as usize]) as i64);
    let v348: i64 = ((((((v244) ^ (255i64))) & (((v149) ^ (13i64))))) | (((v244) & (((((v247) + (v246))) & (255i64))))));
    dst[(30i64) as usize] = (((((v347) + (((((134i64) - (v348))) & (255i64))))) & (255i64))) as u8;
    dst[(31i64) as usize] = (((((((((10i64) - (((v186) ^ (10i64))))) & (255i64))) + (((((((dst[(31i64) as usize]) as i64)) + (117i64))) & (255i64))))) & (255i64))) as u8;
}

#[allow(unused_variables, unused_assignments, unused_parens)]
fn s1_mba2(ring: &mut [u8], rsi: &mut [u8], r9: &mut [u8], dst: &mut [u8]) {
    let t64 = S1_T64_DEC;
    let v0: i64 = ((r9[(49i64) as usize]) as i64);
    let v1: i64 = ((ring[(250i64) as usize]) as i64);
    let v2: i64 = ((t64[(((v1) & (63i64))) as usize]) as i64);
    let v3: i64 = ((t64[(((v2) & (63i64))) as usize]) as i64);
    let v4: i64 = ((r9[(0i64) as usize]) as i64);
    let v5: i64 = ((ring[(233i64) as usize]) as i64);
    let v6: i64 = ((ring[(249i64) as usize]) as i64);
    let v7: i64 = ((((((v0) ^ (255i64))) & (((((((v4) & (81i64))) ^ (81i64))) | (((v6) & (v4))))))) | (((v3) & (v0))));
    ring[(233i64) as usize] = (((((v5) + (v7))) & (255i64))) as u8;
    let v9: i64 = ((ring[(168i64) as usize]) as i64);
    let v10: i64 = ((t64[(((v9) & (63i64))) as usize]) as i64);
    let v11: i64 = ((ring[(38i64) as usize]) as i64);
    let v12: i64 = ((t64[(((v11) & (63i64))) as usize]) as i64);
    let v13: i64 = ((ring[(103i64) as usize]) as i64);
    ring[(103i64) as usize] = (((((((((((((v10) >> ((1i64) as u32))) + (((v12) ^ (255i64))))) & (255i64))) ^ (63i64))) ^ (((v13) ^ (71i64))))) ^ (120i64))) as u8;
    let v15: i64 = ((r9[(58i64) as usize]) as i64);
    r9[(58i64) as usize] = (((((v15) + (153i64))) & (255i64))) as u8;
    let v17: i64 = ((ring[(46i64) as usize]) as i64);
    let v18: i64 = ((r9[(((v17) & (63i64))) as usize]) as i64);
    let v19: i64 = ((rsi[(19i64) as usize]) as i64);
    let v20: i64 = ((rsi[(51i64) as usize]) as i64);
    let v21: i64 = ((ring[(153i64) as usize]) as i64);
    let v22: i64 = ((rsi[(((v21) & (63i64))) as usize]) as i64);
    let v23: i64 = ((ring[(151i64) as usize]) as i64);
    let v24: i64 = ((t64[(((v23) & (63i64))) as usize]) as i64);
    let v25: i64 = ((ring[(251i64) as usize]) as i64);
    let v26: i64 = ((t64[(((((63i64) - (v25))) & (63i64))) as usize]) as i64);
    let v27: i64 = ((ring[(154i64) as usize]) as i64);
    ring[(154i64) as usize] = (((v26) ^ (v27))) as u8;
    let v28: i64 = ((ring[(114i64) as usize]) as i64);
    let v29: i64 = ((rsi[(((v28) & (63i64))) as usize]) as i64);
    ring[(34i64) as usize] = (v29) as u8;
    let v30: i64 = ((rsi[(18i64) as usize]) as i64);
    let v31: i64 = ((r9[(8i64) as usize]) as i64);
    r9[(8i64) as usize] = (((v30) ^ (v31))) as u8;
    let v32: i64 = ((rsi[(46i64) as usize]) as i64);
    let v33: i64 = ((rsi[(37i64) as usize]) as i64);
    let v34: i64 = ((r9[(28i64) as usize]) as i64);
    let v35: i64 = ((r9[(34i64) as usize]) as i64);
    let v36: i64 = ((rsi[(((v29) & (63i64))) as usize]) as i64);
    let v37: i64 = ((ring[(108i64) as usize]) as i64);
    let v38: i64 = ((t64[(((v37) & (63i64))) as usize]) as i64);
    let v41: i64 = ((((v38) & (v36))) | (((((v38) | (v36))) & (v35))));
    let v42: i64 = ((((((v33) & (191i64))) ^ (((v41) & (191i64))))) ^ (((v33) & (v41))));
    r9[(28i64) as usize] = (((((v34) + (v42))) & (255i64))) as u8;
    let v44: i64 = ((r9[(23i64) as usize]) as i64);
    let v45: i64 = ((r9[(61i64) as usize]) as i64);
    r9[(61i64) as usize] = (((v44) ^ (v45))) as u8;
    let v46: i64 = ((ring[(124i64) as usize]) as i64);
    let v47: i64 = ((rsi[(49i64) as usize]) as i64);
    let v50: i64 = ((((((v24) & (v22))) | (((((v24) | (v22))) & (v20))))) | (((((v19) & (204i64))) ^ (230i64))));
    let v52: i64 = ((((v46) & (246i64))) ^ (((v46) & (v50))));
    rsi[(49i64) as usize] = (((((v47) - (v52))) & (255i64))) as u8;
    let v54: i64 = ((rsi[(48i64) as usize]) as i64);
    let v55: i64 = ((r9[(31i64) as usize]) as i64);
    let v56: i64 = ((ring[(61i64) as usize]) as i64);
    let v57: i64 = ((t64[(((v56) & (63i64))) as usize]) as i64);
    let v58: i64 = ((ring[(3i64) as usize]) as i64);
    let v59: i64 = ((((213i64) * (v57))) & (255i64));
    let v60: i64 = ((((((v55) & (189i64))) & (v59))) | (((((((v55) & (189i64))) & (v54))) | (((v54) & (v59))))));
    ring[(3i64) as usize] = (((((v58) - (v60))) & (255i64))) as u8;
    let v62: i64 = ((ring[(164i64) as usize]) as i64);
    let v63: i64 = ((r9[(((v62) & (63i64))) as usize]) as i64);
    let v64: i64 = ((ring[(71i64) as usize]) as i64);
    let v65: i64 = ((ring[(107i64) as usize]) as i64);
    let v66: i64 = ((((((v55) ^ (255i64))) & (v64))) | (((v63) & (v55))));
    ring[(107i64) as usize] = (((((v65) + (((((192i64) - (((v66) & (47i64))))) & (255i64))))) & (255i64))) as u8;
    let v68: i64 = ((rsi[(8i64) as usize]) as i64);
    let v69: i64 = ((ring[(111i64) as usize]) as i64);
    let v70: i64 = ((ring[(214i64) as usize]) as i64);
    ring[(214i64) as usize] = (((((((((((((v68) ^ (255i64))) & (v69))) | (((v68) & (242i64))))) ^ (55i64))) ^ (((v70) ^ (71i64))))) ^ (112i64))) as u8;
    let v72: i64 = ((t64[(((((((63i64) - (v50))) & (63i64))) ^ (9i64))) as usize]) as i64);
    let v73: i64 = ((r9[(16i64) as usize]) as i64);
    r9[(16i64) as usize] = (((((v72) + (v73))) & (255i64))) as u8;
    let v74: i64 = ((ring[(75i64) as usize]) as i64);
    let v75: i64 = ((ring[(70i64) as usize]) as i64);
    let v76: i64 = ((rsi[(((v75) & (63i64))) as usize]) as i64);
    let v77: i64 = ((ring[(7i64) as usize]) as i64);
    let v78: i64 = ((rsi[(((v77) & (63i64))) as usize]) as i64);
    let v79: i64 = ((rsi[(6i64) as usize]) as i64);
    let v80: i64 = ((t64[(((v74) & (63i64))) as usize]) as i64);
    r9[(4i64) as usize] = (v80) as u8;
    let v81: i64 = ((r9[(40i64) as usize]) as i64);
    let v83: i64 = ((((((v78) & (2i64))) ^ (((v79) & (2i64))))) ^ (((((v78) & (v79))) & (7i64))));
    r9[(40i64) as usize] = (((((v81) + (ror8z_i64(((((v76) & (173i64))) ^ (66i64)), v83)))) & (255i64))) as u8;
    let v86: i64 = ((rsi[(23i64) as usize]) as i64);
    let v87: i64 = ((ring[(111i64) as usize]) as i64);
    let v88: i64 = ((t64[(((v87) & (63i64))) as usize]) as i64);
    let v89: i64 = ((r9[(35i64) as usize]) as i64);
    r9[(35i64) as usize] = (((((((((v89) - (((((v88) & (224i64))) | (((((v88) | (224i64))) & (v86))))))) & (255i64))) ^ (71i64))) ^ (71i64))) as u8;
    let v91: i64 = ((r9[(54i64) as usize]) as i64);
    let v92: i64 = ((r9[(11i64) as usize]) as i64);
    let v93: i64 = ((r9[(39i64) as usize]) as i64);
    let v94: i64 = ((ring[(202i64) as usize]) as i64);
    let v95: i64 = ((rsi[(((v94) & (63i64))) as usize]) as i64);
    let v96: i64 = ((((((v91) & (42i64))) ^ (42i64))) | (((((((((v93) & (77i64))) ^ (77i64))) | (((v95) & (v93))))) & (v91))));
    r9[(11i64) as usize] = (((((v92) - (v96))) & (255i64))) as u8;
    let v98: i64 = ((ring[(131i64) as usize]) as i64);
    let v99: i64 = ((rsi[(3i64) as usize]) as i64);
    let v100: i64 = ((ring[(101i64) as usize]) as i64);
    let v101: i64 = ((rsi[(((v100) & (63i64))) as usize]) as i64);
    let v102: i64 = ((ring[(164i64) as usize]) as i64);
    let v103: i64 = ((r9[(((v102) & (63i64))) as usize]) as i64);
    let v104: i64 = ((ring[(102i64) as usize]) as i64);
    r9[(21i64) as usize] = (v104) as u8;
    let v105: i64 = ((ring[(226i64) as usize]) as i64);
    let v106: i64 = ((ring[(83i64) as usize]) as i64);
    let v107: i64 = ((r9[(((v106) & (63i64))) as usize]) as i64);
    let v108: i64 = ((rsi[(51i64) as usize]) as i64);
    rsi[(51i64) as usize] = (((((((((0i64) - (((v107) & (85i64))))) & (255i64))) + (((((v108) + (86i64))) & (255i64))))) & (255i64))) as u8;
    let v110: i64 = ((ring[(188i64) as usize]) as i64);
    let v111: i64 = ((rsi[(((v110) & (63i64))) as usize]) as i64);
    let v112: i64 = ((r9[(12i64) as usize]) as i64);
    r9[(12i64) as usize] = (((((v111) + (v112))) & (255i64))) as u8;
    let v113: i64 = ((ring[(17i64) as usize]) as i64);
    let v114: i64 = ((ring[(148i64) as usize]) as i64);
    ring[(17i64) as usize] = (((((v113) + (v114))) & (255i64))) as u8;
    let v115: i64 = ((r9[(42i64) as usize]) as i64);
    let v116: i64 = ((ring[(243i64) as usize]) as i64);
    let v117: i64 = ((r9[(((v116) & (63i64))) as usize]) as i64);
    let v125: i64 = pow_mod_i64(v115, 3i64, 256i64);
    let v129: i64 = ((((((v117).div_euclid(3i64))) & (7i64))) ^ (28i64));
    rsi[(6i64) as usize] = (rol8z_i64(v125, ((v129) ^ (28i64)))) as u8;
    let v133: i64 = ((rsi[(18i64) as usize]) as i64);
    let v134: i64 = ((rsi[(46i64) as usize]) as i64);
    let v135: i64 = ((ring[(142i64) as usize]) as i64);
    ring[(142i64) as usize] = (((v135) ^ (rol8z_i64(v134, v133)))) as u8;
    let v139: i64 = ((ring[(23i64) as usize]) as i64);
    let v140: i64 = ((r9[(((v139) & (63i64))) as usize]) as i64);
    let v141: i64 = ((ring[(176i64) as usize]) as i64);
    ring[(176i64) as usize] = (((((((((0i64) - (((v140) & (40i64))))) & (255i64))) + (((((v141) + (172i64))) & (255i64))))) & (255i64))) as u8;
    let v143: i64 = ((rsi[(58i64) as usize]) as i64);
    ring[(147i64) as usize] = (v143) as u8;
    let v146: i64 = ((v103) & (((v101) >> ((1i64) as u32))));
    let v148: i64 = ((v103) | (((v101) >> ((1i64) as u32))));
    let v151: i64 = ((t64[(((((((((((((v146) | (((v148) & (v99))))) ^ (31i64))) + (226i64))) & (255i64))) + (20i64))) & (63i64))) as usize]) as i64);
    let v152: i64 = ((r9[(59i64) as usize]) as i64);
    let v153: i64 = ((rsi[(31i64) as usize]) as i64);
    let v154: i64 = ((ring[(103i64) as usize]) as i64);
    let v155: i64 = ((ring[(115i64) as usize]) as i64);
    ring[(242i64) as usize] = (v153) as u8;
    let v156: i64 = ((t64[(((v154) & (63i64))) as usize]) as i64);
    let v159: i64 = ((((((((146i64) * (v151))) + (126i64))) & (255i64))) ^ (62i64));
    r9[(59i64) as usize] = (((((v152) + (((v159) | (97i64))))) & (255i64))) as u8;
    let v161: i64 = ((r9[(57i64) as usize]) as i64);
    let v165: i64 = ((ror8z_i64(v156, v155)) ^ (180i64));
    let v167: i64 = ((((v153) | (130i64))) >> ((((((v165) & (7i64))) ^ (4i64))) as u32));
    let v169: i64 = ((((((((((v153) | (130i64))) << ((((((((((((v165) ^ (75i64))) + (1i64))) & (4294967295i64))) & (7i64))) & (63i64))) as u32))) & (255i64))) ^ (36i64))) ^ (((v167) ^ (77i64))));
    r9[(57i64) as usize] = (((((v161) + (((v169) ^ (105i64))))) & (255i64))) as u8;
    let v171: i64 = ((ring[(151i64) as usize]) as i64);
    let v172: i64 = ((rsi[(((v171) & (63i64))) as usize]) as i64);
    let v173: i64 = ((rsi[(15i64) as usize]) as i64);
    rsi[(15i64) as usize] = (((v172) ^ (v173))) as u8;
    let v174: i64 = ((rsi[(31i64) as usize]) as i64);
    let v175: i64 = ((r9[(17i64) as usize]) as i64);
    r9[(17i64) as usize] = (((((v175) - (v174))) & (255i64))) as u8;
    let v177: i64 = ((ring[(173i64) as usize]) as i64);
    let v178: i64 = ((r9[(15i64) as usize]) as i64);
    r9[(15i64) as usize] = ((((((((-(((v177) * (v177))))) & (255i64))) + (v178))) & (255i64))) as u8;
    let v180: i64 = ((ring[(67i64) as usize]) as i64);
    let v181: i64 = ((rsi[(((v180) & (63i64))) as usize]) as i64);
    let v182: i64 = ((r9[(42i64) as usize]) as i64);
    let v183: i64 = ((ring[(0i64) as usize]) as i64);
    let v184: i64 = ((t64[(((v183) & (63i64))) as usize]) as i64);
    let v185: i64 = ((ring[(119i64) as usize]) as i64);
    ring[(119i64) as usize] = (((v184) ^ (v185))) as u8;
    let v186: i64 = ((r9[(54i64) as usize]) as i64);
    let v187: i64 = ((ring[(125i64) as usize]) as i64);
    let v188: i64 = ((r9[(46i64) as usize]) as i64);
    r9[(46i64) as usize] = (((((((((((((v187) & (198i64))) | (((((v187) | (206i64))) & (v186))))) ^ (2i64))) ^ (((v188) ^ (71i64))))) ^ (2i64))) ^ (71i64))) as u8;
    let v190: i64 = ((r9[(57i64) as usize]) as i64);
    r9[(57i64) as usize] = (((((v190) + (16i64))) & (255i64))) as u8;
    ring[(171i64) as usize] = (162i64) as u8;
    let v192: i64 = ((((((((2i64) * (((v181) & (69i64))))) & (255i64))) + (((((((2i64) * (((v182) & (58i64))))) + (59i64))) & (255i64))))) & (255i64));
    let v193: i64 = ((t64[(((((v192) + (23i64))) & (62i64))) as usize]) as i64);
    let v194: i64 = ((r9[(40i64) as usize]) as i64);
    r9[(40i64) as usize] = (((v193) ^ (v194))) as u8;
    let v197: i64 = ((r9[(((((((((((((v98) & (132i64))) ^ (213i64))) + (((((((((v98) >> ((1i64) as u32))) & (98i64))) ^ (10i64))) ^ (63i64))))) & (255i64))) + (58i64))) & (38i64))) as usize]) as i64);
    let v198: i64 = ((r9[(29i64) as usize]) as i64);
    r9[(29i64) as usize] = (((((((((2i64) * (v197))) & (255i64))) + (v198))) & (255i64))) as u8;
    let v200: i64 = ((ring[(61i64) as usize]) as i64);
    let v201: i64 = ((ring[(51i64) as usize]) as i64);
    let v202: i64 = ((t64[(((v201) & (63i64))) as usize]) as i64);
    let v203: i64 = ((ring[(108i64) as usize]) as i64);
    let v204: i64 = ((t64[(((v203) & (63i64))) as usize]) as i64);
    let v205: i64 = ((r9[(15i64) as usize]) as i64);
    let v206: i64 = ((((v204).div_euclid(3i64))) & (((((v202) & (230i64))) | (((v200) & (25i64))))));
    r9[(15i64) as usize] = (((((v205) + (v206))) & (255i64))) as u8;
    let v208: i64 = ((r9[(23i64) as usize]) as i64);
    let v209: i64 = ((r9[(41i64) as usize]) as i64);
    r9[(41i64) as usize] = (((((v209) - (v208))) & (255i64))) as u8;
    let v211: i64 = ((ring[(45i64) as usize]) as i64);
    let v212: i64 = ((r9[(((v211) & (63i64))) as usize]) as i64);
    let v213: i64 = ((ring[(46i64) as usize]) as i64);
    let v214: i64 = ((r9[(((v213) & (63i64))) as usize]) as i64);
    r9[(5i64) as usize] = (((((((((((((v212) + (231i64))) & (255i64))) * (((v214) >> ((1i64) as u32))))) & (255i64))) ^ (71i64))) ^ (71i64))) as u8;
    let v216: i64 = ((r9[(6i64) as usize]) as i64);
    let v217: i64 = ((r9[(31i64) as usize]) as i64);
    let v218: i64 = ((r9[(40i64) as usize]) as i64);
    let v219: i64 = ((rsi[(33i64) as usize]) as i64);
    let v220: i64 = ((ring[(193i64) as usize]) as i64);
    let v221: i64 = ((r9[(((v220) & (63i64))) as usize]) as i64);
    let v222: i64 = ((rsi[(46i64) as usize]) as i64);
    let v224: i64 = ((((v219) - (v221))) & (255i64));
    let v225: i64 = ((((((v216) & (249i64))) + (((v218) & (6i64))))) & (255i64));
    let v226: i64 = ((((((v224) & (246i64))) ^ (((v225) & (246i64))))) ^ (((v224) & (v225))));
    r9[(36i64) as usize] = (((((((((((((v222) & (132i64))) | (((((v217) & (3i64))) ^ (89i64))))) ^ (89i64))) | (((((v226) & (120i64))) ^ (80i64))))) ^ (71i64))) ^ (71i64))) as u8;
    let v228: i64 = ((ring[(97i64) as usize]) as i64);
    let v229: i64 = ((rsi[(((v228) & (63i64))) as usize]) as i64);
    ring[(73i64) as usize] = (((((252i64) * (((v229).div_euclid(3i64))))) & (255i64))) as u8;
    let v233: i64 = ((ring[(32i64) as usize]) as i64);
    rsi[(59i64) as usize] = (v233) as u8;
    let v234: i64 = ((ring[(29i64) as usize]) as i64);
    let v235: i64 = ((ring[(248i64) as usize]) as i64);
    let v236: i64 = ((ring[(100i64) as usize]) as i64);
    let v237: i64 = ((t64[(((v236) & (63i64))) as usize]) as i64);
    let v238: i64 = ((rsi[(50i64) as usize]) as i64);
    let v242: i64 = ((((((v235) & (1i64))) ^ (104i64))) & (ror8z_i64(v234, v237)));
    rsi[(50i64) as usize] = (((((v238) + (((((122i64) - (((v242) & (121i64))))) & (255i64))))) & (255i64))) as u8;
    let v244: i64 = ((ring[(229i64) as usize]) as i64);
    let v245: i64 = ((t64[(((v244) & (63i64))) as usize]) as i64);
    let v246: i64 = ((r9[(39i64) as usize]) as i64);
    r9[(39i64) as usize] = (((v245) ^ (v246))) as u8;
    let v247: i64 = ((ring[(237i64) as usize]) as i64);
    let v248: i64 = ((rsi[(((v247) & (63i64))) as usize]) as i64);
    let v249: i64 = ((ring[(35i64) as usize]) as i64);
    let v250: i64 = ((rsi[(((v249) & (63i64))) as usize]) as i64);
    let v251: i64 = ((ring[(61i64) as usize]) as i64);
    ring[(61i64) as usize] = (((((((((((((96i64) ^ (((v248) & (30i64))))) ^ (((v250) & (24i64))))) ^ (((((v248) & (v250))) & (153i64))))) ^ (68i64))) ^ (((v251) ^ (71i64))))) ^ (3i64))) as u8;
    let v253: i64 = ((ring[(248i64) as usize]) as i64);
    let v254: i64 = ((rsi[(16i64) as usize]) as i64);
    let v255: i64 = ((rsi[(18i64) as usize]) as i64);
    let v256: i64 = ((rsi[(8i64) as usize]) as i64);
    rsi[(8i64) as usize] = (((v256) ^ (200i64))) as u8;
    let v257: i64 = ((r9[(6i64) as usize]) as i64);
    let v261: i64 = ((ror8z_i64(169i64, ((v18).div_euclid(5i64)))) ^ (14i64));
    let v262: i64 = ((((((238i64) - (v254))) * (((((v261) & (82i64))) ^ (253i64))))) & (255i64));
    r9[(6i64) as usize] = (((((v257) + (v262))) & (255i64))) as u8;
    let v265: i64 = ((((((v254) & (203i64))) ^ (((v255) & (203i64))))) ^ (((v254) & (v255))));
    let v266: i64 = ((((((130i64) ^ (((v253) & (24i64))))) ^ (((v265) & (56i64))))) ^ (((((v253) & (v265))) & (93i64))));
    let v267: i64 = ((rsi[(((v266) & (63i64))) as usize]) as i64);
    let v268: i64 = ((ring[(63i64) as usize]) as i64);
    let v269: i64 = ((ring[(88i64) as usize]) as i64);
    let v270: i64 = ((r9[(23i64) as usize]) as i64);
    let v271: i64 = ((r9[(33i64) as usize]) as i64);
    let v272: i64 = ((ring[(120i64) as usize]) as i64);
    let v273: i64 = ((t64[(((v272) & (63i64))) as usize]) as i64);
    let v274: i64 = ((rsi[(52i64) as usize]) as i64);
    let v277: i64 = ((((((v270) ^ (255i64))) & (((((((v271) ^ (255i64))) & (v268))) | (((v273) & (v271))))))) | (((v270) & (((((v267) - (v269))) & (255i64))))));
    rsi[(52i64) as usize] = (((((v274) - (v277))) & (255i64))) as u8;
    let v279: i64 = ((ring[(27i64) as usize]) as i64);
    r9[(43i64) as usize] = (((((v279) & (16i64))) ^ (192i64))) as u8;
    let v280: i64 = ((ring[(6i64) as usize]) as i64);
    let v281: i64 = ((dst[(0i64) as usize]) as i64);
    let v290: i64 = pow_mod_i64(((((v261) ^ (212i64))) - (v280)), 3i64, 256i64);
    dst[(0i64) as usize] = (((((((((v281) + (((v32) & (25i64))))) + (v290))) + (243i64))) & (255i64))) as u8;
    dst[(1i64) as usize] = (((((((dst[(1i64) as usize]) as i64)) + (194i64))) & (255i64))) as u8;
    dst[(2i64) as usize] = (((((((dst[(2i64) as usize]) as i64)) + (((v261) ^ (212i64))))) & (255i64))) as u8;
    dst[(3i64) as usize] = (((((((dst[(3i64) as usize]) as i64)) + (208i64))) & (255i64))) as u8;
    dst[(4i64) as usize] = (((((((dst[(4i64) as usize]) as i64)) + (20i64))) & (255i64))) as u8;
    dst[(5i64) as usize] = (((((((dst[(5i64) as usize]) as i64)) + (48i64))) & (255i64))) as u8;
    dst[(6i64) as usize] = (((((((dst[(6i64) as usize]) as i64)) + (162i64))) & (255i64))) as u8;
    dst[(7i64) as usize] = (((((((dst[(7i64) as usize]) as i64)) + (139i64))) & (255i64))) as u8;
    dst[(8i64) as usize] = (((((((((((dst[(8i64) as usize]) as i64)) + (((((v98) & (132i64))) ^ (213i64))))) + (((((((v98) >> ((1i64) as u32))) & (98i64))) ^ (53i64))))) + (122i64))) & (255i64))) as u8;
    dst[(9i64) as usize] = (((((v192) + (((((((dst[(9i64) as usize]) as i64)) + (215i64))) & (255i64))))) & (255i64))) as u8;
    dst[(10i64) as usize] = (((((((dst[(10i64) as usize]) as i64)) + (186i64))) & (255i64))) as u8;
    dst[(11i64) as usize] = (((((((dst[(11i64) as usize]) as i64)) + (((v50) ^ (246i64))))) & (255i64))) as u8;
    dst[(12i64) as usize] = (((((((dst[(12i64) as usize]) as i64)) + (211i64))) & (255i64))) as u8;
    dst[(13i64) as usize] = (((((((dst[(13i64) as usize]) as i64)) + (25i64))) & (255i64))) as u8;
    dst[(14i64) as usize] = (((((((dst[(14i64) as usize]) as i64)) + (249i64))) & (255i64))) as u8;
    dst[(15i64) as usize] = (((((((dst[(15i64) as usize]) as i64)) + (148i64))) & (255i64))) as u8;
    dst[(16i64) as usize] = (((((((dst[(16i64) as usize]) as i64)) + (252i64))) & (255i64))) as u8;
    dst[(17i64) as usize] = (((((((dst[(17i64) as usize]) as i64)) + (67i64))) & (255i64))) as u8;
    dst[(18i64) as usize] = (((((((dst[(18i64) as usize]) as i64)) + (244i64))) & (255i64))) as u8;
    dst[(19i64) as usize] = (((((((dst[(19i64) as usize]) as i64)) + (95i64))) & (255i64))) as u8;
    dst[(0i64) as usize] = (((((((dst[(0i64) as usize]) as i64)) + (134i64))) & (255i64))) as u8;
    dst[(1i64) as usize] = (((((((dst[(1i64) as usize]) as i64)) + (89i64))) & (255i64))) as u8;
    dst[(2i64) as usize] = (((((((dst[(2i64) as usize]) as i64)) + (110i64))) & (255i64))) as u8;
    dst[(3i64) as usize] = (((((((dst[(3i64) as usize]) as i64)) + (170i64))) & (255i64))) as u8;
    dst[(4i64) as usize] = (((((((dst[(4i64) as usize]) as i64)) + (238i64))) & (255i64))) as u8;
    dst[(5i64) as usize] = (((((v266) + (((dst[(5i64) as usize]) as i64)))) & (255i64))) as u8;
    dst[(6i64) as usize] = (((((((dst[(6i64) as usize]) as i64)) + (111i64))) & (255i64))) as u8;
    dst[(7i64) as usize] = (((((((dst[(7i64) as usize]) as i64)) + (97i64))) & (255i64))) as u8;
    dst[(8i64) as usize] = (((((((((0i64) - (((v105) & (27i64))))) & (255i64))) + (((((((dst[(8i64) as usize]) as i64)) + (218i64))) & (255i64))))) & (255i64))) as u8;
    dst[(9i64) as usize] = (((((((dst[(9i64) as usize]) as i64)) + (42i64))) & (255i64))) as u8;
    dst[(10i64) as usize] = (((((((((40i64) - (((v226) ^ (40i64))))) & (255i64))) + (((((((dst[(10i64) as usize]) as i64)) + (215i64))) & (255i64))))) & (255i64))) as u8;
    dst[(11i64) as usize] = (((((((dst[(11i64) as usize]) as i64)) + (104i64))) & (255i64))) as u8;
}

#[allow(unused_variables, unused_assignments, unused_parens)]
fn s2_mba(ring: &mut [u8], rsi: &mut [u8], r9: &mut [u8]) -> Vec<u8> {
    let mut dst = vec![0u8; 16];
    let t64 = S2_T64_DEC;
    let v0: i64 = ((ring[(209i64) as usize]) as i64);
    let v1: i64 = ((ring[(30i64) as usize]) as i64);
    let v2: i64 = ((r9[(((v1) & (63i64))) as usize]) as i64);
    let v3: i64 = ((r9[(54i64) as usize]) as i64);
    let v8: i64 = ((((((v2).div_euclid(5i64))) & (7i64))) ^ (2i64));
    let v10: i64 = ((rol8z_i64(((((2i64) * (v0))) & (255i64)), ((v8) ^ (2i64)))) ^ (129i64));
    r9[(54i64) as usize] = (((((((((1i64) - (((v10) ^ (1i64))))) & (255i64))) + (((((v3) + (127i64))) & (255i64))))) & (255i64))) as u8;
    let v12: i64 = ((ring[(50i64) as usize]) as i64);
    let v13: i64 = ((r9[(((v12) & (63i64))) as usize]) as i64);
    rsi[(27i64) as usize] = (((((((v13) >> ((1i64) as u32))) & (101i64))) ^ (154i64))) as u8;
    let v14: i64 = ((rsi[(30i64) as usize]) as i64);
    let v15: i64 = ((r9[(13i64) as usize]) as i64);
    let v16: i64 = ((t64[(((((((31i64) - (v14))) & (63i64))) ^ (15i64))) as usize]) as i64);
    r9[(13i64) as usize] = (((((v15) + (v16))) & (255i64))) as u8;
    let v17: i64 = ((ring[(206i64) as usize]) as i64);
    let v18: i64 = ((ring[(235i64) as usize]) as i64);
    let v19: i64 = ((rsi[(((v18) & (63i64))) as usize]) as i64);
    let v20: i64 = ((ring[(165i64) as usize]) as i64);
    let v25: i64 = ((((((v17) + (v19))) >> ((1i64) as u32))) ^ (25i64));
    ring[(165i64) as usize] = (((((v20) + (((((0i64) - (((v25) ^ (25i64))))) & (255i64))))) & (255i64))) as u8;
    let v27: i64 = ((ring[(86i64) as usize]) as i64);
    let v28: i64 = ((rsi[(39i64) as usize]) as i64);
    let v29: i64 = ((rsi[(54i64) as usize]) as i64);
    rsi[(39i64) as usize] = (((((v28) - (((((v29) & (57i64))) | (((((v27) + (222i64))) & (198i64))))))) & (255i64))) as u8;
    let v32: i64 = ((ring[(23i64) as usize]) as i64);
    ring[(23i64) as usize] = (((((v32) + (115i64))) & (255i64))) as u8;
    let v33: i64 = ((r9[(62i64) as usize]) as i64);
    r9[(62i64) as usize] = (((((v33) - (v29))) & (255i64))) as u8;
    let v34: i64 = ((ring[(85i64) as usize]) as i64);
    let v35: i64 = ((rsi[(((v34) & (63i64))) as usize]) as i64);
    let v36: i64 = ((ring[(45i64) as usize]) as i64);
    let v37: i64 = ((r9[(((v36) & (63i64))) as usize]) as i64);
    let v38: i64 = ((ring[(200i64) as usize]) as i64);
    ring[(200i64) as usize] = (((((v38) ^ (((((((3i64) << (((((-(v37))) & (7i64))) as u32))) & (40i64))) | (((((v35) & (215i64))) ^ (67i64))))))) ^ (67i64))) as u8;
    let v40: i64 = ((ring[(126i64) as usize]) as i64);
    let v41: i64 = ((rsi[(((v40) & (63i64))) as usize]) as i64);
    let v42: i64 = ((r9[(50i64) as usize]) as i64);
    let v43: i64 = ((rsi[(30i64) as usize]) as i64);
    let v44: i64 = ((ring[(202i64) as usize]) as i64);
    let v45: i64 = ((t64[(((v44) & (63i64))) as usize]) as i64);
    let v46: i64 = ((rsi[(12i64) as usize]) as i64);
    let v48: i64 = ((((((((((v43) ^ (v45))) + (((((((v42) & (v41))) + (253i64))) & (255i64))))) & (255i64))) + (3i64))) & (255i64));
    rsi[(12i64) as usize] = (((((v46) + (v48))) & (255i64))) as u8;
    let v50: i64 = ((ring[(201i64) as usize]) as i64);
    let v51: i64 = ((rsi[(((v50) & (63i64))) as usize]) as i64);
    let v52: i64 = ((ring[(239i64) as usize]) as i64);
    let v53: i64 = ((t64[(((v52) & (63i64))) as usize]) as i64);
    let v54: i64 = ((r9[(45i64) as usize]) as i64);
    r9[(45i64) as usize] = (((((v54) - (v53))) & (255i64))) as u8;
    let v55: i64 = ((ring[(182i64) as usize]) as i64);
    let v56: i64 = ((t64[(((v55) & (63i64))) as usize]) as i64);
    let v57: i64 = ((ring[(225i64) as usize]) as i64);
    let v58: i64 = ((ring[(113i64) as usize]) as i64);
    let v59: i64 = ((r9[(((v58) & (63i64))) as usize]) as i64);
    let v60: i64 = ((r9[(47i64) as usize]) as i64);
    r9[(47i64) as usize] = (((((((((254i64) * (v59))) & (255i64))) + (((((v60) + (254i64))) & (255i64))))) & (255i64))) as u8;
    let v62: i64 = ((ring[(106i64) as usize]) as i64);
    let v63: i64 = ((rsi[(((v62) & (63i64))) as usize]) as i64);
    let v64: i64 = ((r9[(6i64) as usize]) as i64);
    r9[(6i64) as usize] = (((((((v63) >> ((1i64) as u32))) + (v64))) & (255i64))) as u8;
    let v66: i64 = ((rsi[(26i64) as usize]) as i64);
    rsi[(26i64) as usize] = (((v66) ^ (114i64))) as u8;
    let v67: i64 = ((ring[(93i64) as usize]) as i64);
    let v68: i64 = ((t64[(((v67) & (63i64))) as usize]) as i64);
    let v76: i64 = ((((214i64) * (v68))) & (255i64));
    r9[(49i64) as usize] = (((((((pow_mod_i64(v76, 2i64, 256i64)) + (3i64))) & (255i64))) ^ (3i64))) as u8;
    let v78: i64 = ((rsi[(11i64) as usize]) as i64);
    let v79: i64 = ((ring[(54i64) as usize]) as i64);
    let v80: i64 = ((ring[(27i64) as usize]) as i64);
    let v81: i64 = ((t64[(((v80) & (63i64))) as usize]) as i64);
    let v82: i64 = ((r9[(9i64) as usize]) as i64);
    r9[(9i64) as usize] = (((((((((((v81) & (((((v79) & (30i64))) ^ (192i64))))) | (((((((((v79) & (30i64))) ^ (192i64))) | (v81))) & (v78))))) ^ (88i64))) ^ (((v82) ^ (8i64))))) ^ (80i64))) as u8;
    let v86: i64 = ((ring[(130i64) as usize]) as i64);
    let v87: i64 = ((r9[(((v86) & (63i64))) as usize]) as i64);
    let v88: i64 = ((ring[(146i64) as usize]) as i64);
    let v89: i64 = ((t64[(((v88) & (63i64))) as usize]) as i64);
    let v90: i64 = ((ring[(124i64) as usize]) as i64);
    let v92: i64 = ((((((3i64) * (v87))) & (255i64))) ^ (((v89) ^ (10i64))));
    ring[(124i64) as usize] = (((((v90) + (((((((v92) ^ (43i64))) + (1i64))) & (255i64))))) & (255i64))) as u8;
    let v95: i64 = ((ring[(71i64) as usize]) as i64);
    let v96: i64 = ((rsi[(((v95) & (63i64))) as usize]) as i64);
    let v97: i64 = ((ring[(228i64) as usize]) as i64);
    let v101: i64 = ror8z_i64(178i64, v96);
    let v98: i64 = ((((v97) * (v97))) & (255i64));
    ring[(164i64) as usize] = (((((v98) & (v101))) | (((((v98) | (v101))) & (198i64))))) as u8;
    let v102: i64 = ((r9[(17i64) as usize]) as i64);
    let v103: i64 = ((ring[(8i64) as usize]) as i64);
    let v104: i64 = ((r9[(((v103) & (63i64))) as usize]) as i64);
    let v105: i64 = ((r9[(46i64) as usize]) as i64);
    let v111: i64 = ((((((((((65i64) * (ipow_i64(v51, 3)))) + (((22i64) * (ipow_i64(v51, 2)))))) + (((76i64) * (v51))))) + (72i64))) & (255i64));
    let v112: i64 = ((((v104) & (v111))) | (((v102) & (((v104) | (v111))))));
    r9[(46i64) as usize] = (((((v105) + (v112))) & (255i64))) as u8;
    let v114: i64 = ((ring[(57i64) as usize]) as i64);
    let v115: i64 = ((r9[(((v114) & (63i64))) as usize]) as i64);
    let v116: i64 = ((ring[(168i64) as usize]) as i64);
    let v117: i64 = ((rsi[(29i64) as usize]) as i64);
    let v118: i64 = ((rsi[(16i64) as usize]) as i64);
    let v121: i64 = ((((((199i64) * (v56))) & (255i64))) ^ (((((v57) & (93i64))) ^ (249i64))));
    let v122: i64 = ((r9[(((((v121) & (63i64))) ^ (13i64))) as usize]) as i64);
    let v123: i64 = ((rsi[(54i64) as usize]) as i64);
    ring[(169i64) as usize] = (46i64) as u8;
    rsi[(23i64) as usize] = (178i64) as u8;
    let v124: i64 = ((ring[(74i64) as usize]) as i64);
    rsi[(29i64) as usize] = (((((v117) + (((((((((((v124) & (26i64))) ^ (32i64))).div_euclid(5i64))) + (33i64))) & (255i64))))) & (255i64))) as u8;
    let v129: i64 = ((r9[(60i64) as usize]) as i64);
    let v130: i64 = ((rsi[(61i64) as usize]) as i64);
    let v131: i64 = ((r9[(50i64) as usize]) as i64);
    let v132: i64 = ((ring[(121i64) as usize]) as i64);
    let v133: i64 = ((t64[(((v132) & (63i64))) as usize]) as i64);
    let v134: i64 = ((((((v129) ^ (255i64))) & (v133))) | (((v131) & (v129))));
    rsi[(61i64) as usize] = (((((v130) + (((v134) >> ((1i64) as u32))))) & (255i64))) as u8;
    let v136: i64 = ((ring[(193i64) as usize]) as i64);
    ring[(193i64) as usize] = (((v136) ^ (16i64))) as u8;
    let v140: i64 = ((((((((v122) & (v118))) | (((((v122) | (v118))) & (v117))))) * (((((((2i64) * (v123))) + (0i64))) & (255i64))))) & (255i64));
    let v141: i64 = ((rsi[(((((v140) & (62i64))) ^ (50i64))) as usize]) as i64);
    r9[(37i64) as usize] = (v141) as u8;
    let v142: i64 = ((rsi[(20i64) as usize]) as i64);
    let v143: i64 = ((rsi[(30i64) as usize]) as i64);
    let v144: i64 = ((ring[(206i64) as usize]) as i64);
    let v145: i64 = ((r9[(((v144) & (63i64))) as usize]) as i64);
    let v146: i64 = ((ring[(69i64) as usize]) as i64);
    let v147: i64 = ((r9[(50i64) as usize]) as i64);
    let v148: i64 = ((ring[(177i64) as usize]) as i64);
    let v149: i64 = ((t64[(((v148) & (63i64))) as usize]) as i64);
    ring[(92i64) as usize] = (58i64) as u8;
    let v150: i64 = ((rsi[(37i64) as usize]) as i64);
    let v151: i64 = ((rsi[(54i64) as usize]) as i64);
    let v152: i64 = ((ring[(188i64) as usize]) as i64);
    let v153: i64 = ((((v150) + (((((18i64) - (v152))) & (255i64))))) & (255i64));
    rsi[(37i64) as usize] = (((((v153) + (238i64))) & (255i64))) as u8;
    let v155: i64 = ((r9[(43i64) as usize]) as i64);
    let v156: i64 = ((rsi[(3i64) as usize]) as i64);
    rsi[(3i64) as usize] = (((v156) ^ (177i64))) as u8;
    let v157: i64 = ((rsi[(16i64) as usize]) as i64);
    let v158: i64 = ((ring[(150i64) as usize]) as i64);
    let v159: i64 = ((r9[(((v158) & (63i64))) as usize]) as i64);
    let v160: i64 = ((ring[(80i64) as usize]) as i64);
    ring[(80i64) as usize] = (((((((((v160) + (((2i64) * (v159))))) - (((v157) & (145i64))))) + (178i64))) & (255i64))) as u8;
    let v164: i64 = ((ring[(210i64) as usize]) as i64);
    let v165: i64 = ((t64[(((v164) & (63i64))) as usize]) as i64);
    let v166: i64 = ((rsi[(63i64) as usize]) as i64);
    let v168: i64 = ((((v142) * (v149))) & (255i64));
    let v170: i64 = ((((v147) + (((((17i64) - (v168))) & (255i64))))) & (255i64));
    rsi[(63i64) as usize] = (((((v166) + (rol8z_i64(((v165) >> ((1i64) as u32)), ((((v170) + (239i64))) & (5i64)))))) & (255i64))) as u8;
    let v174: i64 = ((r9[(((((v140) & (62i64))) ^ (50i64))) as usize]) as i64);
    r9[(46i64) as usize] = (250i64) as u8;
    let v175: i64 = ((rsi[(50i64) as usize]) as i64);
    let v176: i64 = ((r9[(63i64) as usize]) as i64);
    r9[(63i64) as usize] = (((((((2i64) * (v175))) & (255i64))) ^ (((v176) ^ (188i64))))) as u8;
    let v177: i64 = ((ring[(155i64) as usize]) as i64);
    let v178: i64 = ((rsi[(((v177) & (63i64))) as usize]) as i64);
    let v179: i64 = ((ring[(62i64) as usize]) as i64);
    let v180: i64 = ((ring[(235i64) as usize]) as i64);
    let v181: i64 = ((t64[(((v180) & (63i64))) as usize]) as i64);
    let v182: i64 = ((ring[(226i64) as usize]) as i64);
    let v183: i64 = ((t64[(((v182) & (63i64))) as usize]) as i64);
    let v184: i64 = ((ring[(90i64) as usize]) as i64);
    let v185: i64 = ((rsi[(40i64) as usize]) as i64);
    let v186: i64 = ((ring[(48i64) as usize]) as i64);
    let v187: i64 = ((rsi[(49i64) as usize]) as i64);
    let v189: i64 = ((((((v178) & (121i64))) + (((v179) & (134i64))))) & (255i64));
    let v190: i64 = ((((((((v181) & (v189))) | (((((v189) | (v181))) & (244i64))))) + (119i64))) & (255i64));
    let v191: i64 = ((rsi[(((((11i64) - (v190))) & (63i64))) as usize]) as i64);
    let v192: i64 = ((r9[(41i64) as usize]) as i64);
    let v193: i64 = ((rsi[(41i64) as usize]) as i64);
    let v194: i64 = ((ring[(215i64) as usize]) as i64);
    let v195: i64 = ((rsi[(39i64) as usize]) as i64);
    let v196: i64 = ((r9[(61i64) as usize]) as i64);
    let v197: i64 = ((((v195) & (69i64))) ^ (((((v194) & (v195))) & (186i64))));
    let v198: i64 = ((((v194) & (69i64))) | (v197));
    let v200: i64 = ((((((((((v198) - (((((((2i64) * (((((v197) & (2i64))) ^ (((v198) & (103i64))))))) + (0i64))) & (255i64))))) & (255i64))) + (101i64))) & (255i64))) ^ (101i64));
    let v201: i64 = ((v196) ^ (((pow_mod_i64(v200, 3i64, 256i64)) ^ (96i64))));
    r9[(61i64) as usize] = (((v201) ^ (96i64))) as u8;
    let v202: i64 = ((r9[(39i64) as usize]) as i64);
    let v205: i64 = ((((pow_mod_i64(v146, 3i64, 256i64)) + (126i64))) & (255i64));
    let v209: i64 = ((rol8z_i64(((v145) | (222i64)), ((v205) + (2i64)))) ^ (181i64));
    r9[(39i64) as usize] = (((v202) ^ (((((((3i64) * (((v209) ^ (3i64))))) + (128i64))) & (255i64))))) as u8;
    let v212: i64 = ((r9[(50i64) as usize]) as i64);
    rsi[(36i64) as usize] = (v212) as u8;
    let v213: i64 = ((rsi[(16i64) as usize]) as i64);
    let v214: i64 = ((r9[(33i64) as usize]) as i64);
    let v216: i64 = ((((pow_mod_i64(v213, 3i64, 256i64)) & (222i64))) | (((((v201) ^ (96i64))) & (((((pow_mod_i64(v213, 3i64, 256i64)) & (33i64))) ^ (222i64))))));
    r9[(33i64) as usize] = (((((v214) + (v216))) & (255i64))) as u8;
    let v220: i64 = ((ror8z_i64(((v115) ^ (255i64)), v116)) ^ (112i64));
    let v221: i64 = ((rsi[(((((v220) & (63i64))) ^ (6i64))) as usize]) as i64);
    let v222: i64 = ((r9[(16i64) as usize]) as i64);
    let v223: i64 = ((rsi[(8i64) as usize]) as i64);
    let v225: i64 = ((v221) & (((((v170) + (239i64))) & (255i64))));
    let v226: i64 = ((((((v222) & (235i64))) ^ (((v225) & (235i64))))) ^ (((v222) & (v225))));
    rsi[(8i64) as usize] = (((((v223) + (v226))) & (255i64))) as u8;
    let v228: i64 = ((ring[(131i64) as usize]) as i64);
    rsi[(46i64) as usize] = (186i64) as u8;
    let v229: i64 = ((ring[(21i64) as usize]) as i64);
    let v230: i64 = ((r9[(57i64) as usize]) as i64);
    let v245: i64 = pow_mod_i64(v229, 9i64, 256i64);
    r9[(57i64) as usize] = (((((v230) - (v245))) & (255i64))) as u8;
    let v247: i64 = ((ring[(67i64) as usize]) as i64);
    let v248: i64 = ((r9[(((v247) & (63i64))) as usize]) as i64);
    rsi[(59i64) as usize] = (((ipow_i64(((v248).div_euclid(3i64)), 2)) & (255i64))) as u8;
    let v249: i64 = ((ring[(237i64) as usize]) as i64);
    let v250: i64 = ((r9[(0i64) as usize]) as i64);
    r9[(0i64) as usize] = (((((((((250i64) * (v249))) & (255i64))) + (v250))) & (255i64))) as u8;
    let v252: i64 = ((rsi[(58i64) as usize]) as i64);
    let v253: i64 = ((ring[(254i64) as usize]) as i64);
    rsi[(58i64) as usize] = (((((v252) - (v253))) & (255i64))) as u8;
    let v254: i64 = ((ring[(1i64) as usize]) as i64);
    let v255: i64 = ((t64[(((v254) & (63i64))) as usize]) as i64);
    let v256: i64 = ((t64[(((v228) & (63i64))) as usize]) as i64);
    let v257: i64 = ((rsi[(30i64) as usize]) as i64);
    let v258: i64 = ((ring[(176i64) as usize]) as i64);
    let v259: i64 = ((r9[(((v258) & (63i64))) as usize]) as i64);
    let v260: i64 = ((rsi[(53i64) as usize]) as i64);
    let v261: i64 = ((((((v259) & (79i64))) | (((v257) & (176i64))))) & (((((v255) + (54i64))) & (255i64))));
    rsi[(53i64) as usize] = (((((v260) + (v261))) & (255i64))) as u8;
    let v263: i64 = ((r9[(16i64) as usize]) as i64);
    let v264: i64 = ((ring[(28i64) as usize]) as i64);
    let v265: i64 = ((ring[(218i64) as usize]) as i64);
    let v266: i64 = ((r9[(((((v220) & (63i64))) ^ (6i64))) as usize]) as i64);
    let v270: i64 = ((((((((((((((v155) & (229i64))) ^ (16i64))).div_euclid(5i64))) + (253i64))) & (255i64))) + (((((((193i64) * (v51))) + (61i64))) & (255i64))))) & (255i64));
    let v267: i64 = pow_mod_i64(v266, 3i64, 256i64);
    let v268: i64 = ((((v265) * (v265))) & (255i64));
    r9[(5i64) as usize] = (((((v267) & (v268))) | (((((((v270) + (120i64))) & (255i64))) & (((v267) | (v268))))))) as u8;
    let v271: i64 = ((rsi[(50i64) as usize]) as i64);
    rsi[(15i64) as usize] = (((((248i64) - (v271))) & (255i64))) as u8;
    dst[(0i64) as usize] = (87i64) as u8;
    dst[(1i64) as usize] = (87i64) as u8;
    dst[(2i64) as usize] = (87i64) as u8;
    dst[(3i64) as usize] = (87i64) as u8;
    dst[(4i64) as usize] = (87i64) as u8;
    dst[(5i64) as usize] = (87i64) as u8;
    dst[(6i64) as usize] = (87i64) as u8;
    dst[(7i64) as usize] = (87i64) as u8;
    dst[(8i64) as usize] = (87i64) as u8;
    dst[(9i64) as usize] = (87i64) as u8;
    dst[(10i64) as usize] = (87i64) as u8;
    dst[(11i64) as usize] = (87i64) as u8;
    dst[(12i64) as usize] = (87i64) as u8;
    dst[(13i64) as usize] = (87i64) as u8;
    dst[(14i64) as usize] = (87i64) as u8;
    dst[(15i64) as usize] = (87i64) as u8;
    dst[(0i64) as usize] = (((((((dst[(0i64) as usize]) as i64)) + (178i64))) & (255i64))) as u8;
    dst[(1i64) as usize] = (((((((((((v140) ^ (50i64))) + (206i64))) & (255i64))) + (((((((dst[(1i64) as usize]) as i64)) + (178i64))) & (255i64))))) & (255i64))) as u8;
    let v275: i64 = ((dst[(2i64) as usize]) as i64);
    let v278: i64 = ((((v184) & (v183))) | (((((v184) | (v183))) & (v185))));
    dst[(2i64) as usize] = (((((((v275) + (((v278) * (v278))))) + (178i64))) & (255i64))) as u8;
    dst[(3i64) as usize] = (((((((dst[(3i64) as usize]) as i64)) + (178i64))) & (255i64))) as u8;
    dst[(4i64) as usize] = (((((((dst[(4i64) as usize]) as i64)) + (178i64))) & (255i64))) as u8;
    dst[(5i64) as usize] = (((((((dst[(5i64) as usize]) as i64)) + (178i64))) & (255i64))) as u8;
    dst[(6i64) as usize] = (((((((((dst[(6i64) as usize]) as i64)) + (((((((v147) & (243i64))) ^ (4i64))) * ((((-(2i64))) * (v151))))))) + (178i64))) & (255i64))) as u8;
    dst[(7i64) as usize] = (((((v270) + (((((((dst[(7i64) as usize]) as i64)) + (120i64))) & (255i64))))) & (255i64))) as u8;
    dst[(8i64) as usize] = (((((((((0i64) - (((v256) & (140i64))))) & (255i64))) + (((((((dst[(8i64) as usize]) as i64)) + (238i64))) & (255i64))))) & (255i64))) as u8;
    dst[(9i64) as usize] = (((((((dst[(9i64) as usize]) as i64)) + (80i64))) & (255i64))) as u8;
    dst[(10i64) as usize] = (((((((dst[(10i64) as usize]) as i64)) + (80i64))) & (255i64))) as u8;
    dst[(11i64) as usize] = (((((((((((v193) & (206i64))) ^ (1i64))).div_euclid(5i64))) + (((((((dst[(11i64) as usize]) as i64)) + (3i64))) & (255i64))))) & (255i64))) as u8;
    dst[(12i64) as usize] = (((((((dst[(12i64) as usize]) as i64)) + (114i64))) & (255i64))) as u8;
    dst[(13i64) as usize] = (((((((dst[(13i64) as usize]) as i64)) + (80i64))) & (255i64))) as u8;
    dst[(14i64) as usize] = (((((((dst[(14i64) as usize]) as i64)) + (80i64))) & (255i64))) as u8;
    dst[(15i64) as usize] = (((((((dst[(15i64) as usize]) as i64)) + (80i64))) & (255i64))) as u8;
    dst[(0i64) as usize] = (((((((((((v209) ^ (3i64))) + (253i64))) & (255i64))) + (((((((dst[(0i64) as usize]) as i64)) + (131i64))) & (255i64))))) & (255i64))) as u8;
    dst[(1i64) as usize] = (((((((dst[(1i64) as usize]) as i64)) + (54i64))) & (255i64))) as u8;
    dst[(2i64) as usize] = (((((v170) + (((((((dst[(2i64) as usize]) as i64)) + (239i64))) & (255i64))))) & (255i64))) as u8;
    dst[(3i64) as usize] = (((((((dst[(3i64) as usize]) as i64)) + (54i64))) & (255i64))) as u8;
    dst[(4i64) as usize] = (((((((dst[(4i64) as usize]) as i64)) + (54i64))) & (255i64))) as u8;
    dst[(5i64) as usize] = (((((((((57i64) - (((v220) ^ (57i64))))) & (255i64))) + (((((((dst[(5i64) as usize]) as i64)) + (70i64))) & (255i64))))) & (255i64))) as u8;
    let v305: i64 = ((dst[(6i64) as usize]) as i64);
    let v307: i64 = ((((((v186) & (199i64))) ^ (((v187) & (199i64))))) ^ (((v186) & (v187))));
    dst[(6i64) as usize] = (((((v305) + (((((((v191) & (220i64))) & (v307))) | (((v192) & (((v307) | (((v191) & (220i64))))))))))) & (255i64))) as u8;
    dst[(7i64) as usize] = (((((((((50i64) - (((v121) ^ (50i64))))) & (255i64))) + (((((((dst[(7i64) as usize]) as i64)) + (77i64))) & (255i64))))) & (255i64))) as u8;
    dst[(8i64) as usize] = (((((((dst[(8i64) as usize]) as i64)) + (((((((v153) & (2i64))) | (((((v174) & (((((v153) + (238i64))) & (255i64))))) ^ (124i64))))) ^ (173i64))))) & (255i64))) as u8;
    dst[(9i64) as usize] = (((((((((((dst[(9i64) as usize]) as i64)) + (139i64))) & (255i64))) - (v190))) & (255i64))) as u8;
    dst[(10i64) as usize] = (((((((ipow_i64(((v143) >> ((1i64) as u32)), 2)) & (255i64))) + (((dst[(10i64) as usize]) as i64)))) & (255i64))) as u8;
    dst[(11i64) as usize] = (((((((dst[(11i64) as usize]) as i64)) + (222i64))) & (255i64))) as u8;
    dst[(12i64) as usize] = (((((((dst[(12i64) as usize]) as i64)) + (222i64))) & (255i64))) as u8;
    dst[(13i64) as usize] = (((((((dst[(13i64) as usize]) as i64)) + (222i64))) & (255i64))) as u8;
    dst[(14i64) as usize] = (((((((dst[(14i64) as usize]) as i64)) + (222i64))) & (255i64))) as u8;
    dst[(15i64) as usize] = (((((((((dst[(15i64) as usize]) as i64)) + (222i64))) - (ipow_i64(((v264) | (v263)), 2)))) & (255i64))) as u8;
    return dst;
}
