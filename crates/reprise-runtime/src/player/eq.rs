//! 参数 EQ（SP-EXT-01 增强链第二阶段）。
//!
//! 标准依据：
//! - 频点：**ISO 266:1997《Acoustics — Preferred frequencies》** 的 1/3 倍频程
//!   优先频率序列（R10，1 kHz 基准）。默认 16 段取该序列在 20 Hz–20 kHz 的
//!   半倍频程间隔子集；频点可调时 dropdown 仍提供 ISO 序列值。
//! - 滤波器形状：RBJ Audio EQ Cookbook（Peaking / LowShelf / HighShelf），
//!   业界事实标准（Web Audio API、Equalizer APO、foobar2000 等同源）。
//! - 带宽定义参考 IEC 61260:2018 / ANSI S1.11（倍频程与分数倍频程滤波器）：
//!   频点与带宽语义对齐该标准；默认 Q 取段间距（半倍频程）下相邻段平滑衔接的
//!   经验值（1.1），每段 Q 可调。
//!
//! 结构：每段一个双二阶（Biquad，Direct Form II Transposed，f64 系数——低频段
//! f32 尾数不足，CamillaDSP 同款精度设计）。链顺序：ReplayGain → EQ → 淡入淡出。

/// 段类型（RBJ Cookbook）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EqBandKind {
    LowShelf,
    Peaking,
    HighShelf,
}

impl EqBandKind {
    /// dropdown 用稳定键（持久化/序列化用，非 UI 文案）。
    pub fn key(self) -> &'static str {
        match self {
            EqBandKind::LowShelf => "low_shelf",
            EqBandKind::Peaking => "peaking",
            EqBandKind::HighShelf => "high_shelf",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "low_shelf" => Some(EqBandKind::LowShelf),
            "peaking" => Some(EqBandKind::Peaking),
            "high_shelf" => Some(EqBandKind::HighShelf),
            _ => None,
        }
    }
}

/// 单段参数。`freq` 为 ISO 266 优先频率（Hz），`gain_db` ∈ [-12, 12]，`q` > 0。
#[derive(Clone, Debug, PartialEq)]
pub struct EqBand {
    pub enabled: bool,
    pub kind: EqBandKind,
    pub freq: f64,
    pub gain_db: f64,
    pub q: f64,
}

/// EQ 配置：preamp + 段列表。`preamp_db` 用于防削波的负偏移（或整体提升）。
#[derive(Clone, Debug, PartialEq, Default)]
pub struct EqConfig {
    pub enabled: bool,
    pub preamp_db: f64,
    pub bands: Vec<EqBand>,
}

impl EqConfig {
    /// 默认 16 段：ISO 266 1/3 倍频程优先频率序列的半倍频程间隔子集
    /// （20 Hz–20 kHz），首段 LowShelf、末段 HighShelf、其余 Peaking，
    /// 全部默认平坦（0 dB）、禁用。
    pub fn flat_16() -> Self {
        // ISO 266 R10 序列标称值（Hz）。
        const DEFAULT_FREQS: [f64; 16] = [
            20.0, 31.5, 50.0, 80.0, 125.0, 200.0, 315.0, 500.0, 800.0, 1250.0, 2000.0, 3150.0,
            5000.0, 8000.0, 12500.0, 20000.0,
        ];
        let len = DEFAULT_FREQS.len();
        let bands = DEFAULT_FREQS
            .iter()
            .enumerate()
            .map(|(i, &freq)| EqBand {
                enabled: false,
                kind: if i == 0 {
                    EqBandKind::LowShelf
                } else if i == len - 1 {
                    EqBandKind::HighShelf
                } else {
                    EqBandKind::Peaking
                },
                freq,
                gain_db: 0.0,
                q: 1.1,
            })
            .collect();
        Self {
            enabled: false,
            preamp_db: 0.0,
            bands,
        }
    }
}

/// 双二阶系数（按 a0 归一化）。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BiquadCoeffs {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
}

impl BiquadCoeffs {
    pub fn identity() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
        }
    }
}

/// RBJ Audio EQ Cookbook 双二阶系数（f64，采样率 fs ≥ freq）。
///
/// Peaking：中心频率 `freq` 处增益 `gain_db`，品质因数 `q`。
/// LowShelf/HighShelf：采用 cookbook 的 S=1 形式（转折频率处增益为 G/2）。
pub fn rbj_coefficients(
    kind: EqBandKind,
    sample_rate: f64,
    freq: f64,
    gain_db: f64,
    q: f64,
) -> BiquadCoeffs {
    let a = 10f64.powf(gain_db / 40.0); // 振幅比（±dB/2）
    let w0 = 2.0 * std::f64::consts::PI * freq.min(sample_rate / 2.0 * 0.99) / sample_rate;
    let cos_w0 = w0.cos();
    let sin_w0 = w0.sin();

    // alpha 与归一化分母因类型而异；沿用 cookbook 记号。
    let alpha = sin_w0 / (2.0 * q);

    let (b0, b1, b2, a0, a1, a2) = match kind {
        EqBandKind::Peaking => (
            1.0 + alpha * a,
            -2.0 * cos_w0,
            1.0 - alpha * a,
            1.0 + alpha / a,
            -2.0 * cos_w0,
            1.0 - alpha / a,
        ),
        EqBandKind::LowShelf => {
            // RBJ Cookbook lowShelf：分子用 −(A−1)·cos，分母用 +(A−1)·cos；
            // S=1 时 2√A·α = sin(w0)*sqrt(2*A)。
            let t = sin_w0 * (2.0 * a).sqrt();
            (
                a * ((a + 1.0) - (a - 1.0) * cos_w0 + t),
                2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w0),
                a * ((a + 1.0) - (a - 1.0) * cos_w0 - t),
                (a + 1.0) + (a - 1.0) * cos_w0 + t,
                -2.0 * ((a - 1.0) + (a + 1.0) * cos_w0),
                (a + 1.0) + (a - 1.0) * cos_w0 - t,
            )
        }
        EqBandKind::HighShelf => {
            // RBJ Cookbook highShelf：与 lowShelf 的 cos 符号互换。
            let t = sin_w0 * (2.0 * a).sqrt();
            (
                a * ((a + 1.0) + (a - 1.0) * cos_w0 + t),
                -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0),
                a * ((a + 1.0) + (a - 1.0) * cos_w0 - t),
                (a + 1.0) - (a - 1.0) * cos_w0 + t,
                2.0 * ((a - 1.0) - (a + 1.0) * cos_w0),
                (a + 1.0) - (a - 1.0) * cos_w0 - t,
            )
        }
    };
    BiquadCoeffs {
        b0: b0 / a0,
        b1: b1 / a0,
        b2: b2 / a0,
        a1: a1 / a0,
        a2: a2 / a0,
    }
}

/// 单段滤波器状态（Direct Form II Transposed）。
#[derive(Clone, Debug, Default)]
pub struct Biquad {
    coeffs: BiquadCoeffs,
    z1: f64,
    z2: f64,
}

impl Biquad {
    pub fn new(coeffs: BiquadCoeffs) -> Self {
        Self {
            coeffs,
            z1: 0.0,
            z2: 0.0,
        }
    }

    /// 仅测试/检查用：返回当前系数。运行时路径不读取。
    #[allow(dead_code)]
    pub fn coeffs(&self) -> &BiquadCoeffs {
        &self.coeffs
    }

    #[inline]
    pub fn process(&mut self, x: f64) -> f64 {
        // DF-II 转置：y = b0*x + z1
        let y = self.coeffs.b0 * x + self.z1;
        self.z1 = self.coeffs.b1 * x - self.coeffs.a1 * y + self.z2;
        self.z2 = self.coeffs.b2 * x - self.coeffs.a2 * y;
        y
    }

    pub fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }
}

/// 单声道 EQ 链状态：依次级联各启用段。
#[derive(Clone, Debug, Default)]
pub struct EqChain {
    filters: Vec<Biquad>,
    preamp: f64,
}

impl EqChain {
    /// 按配置构建链（禁用段跳过）。`sample_rate` 为源采样率。
    pub fn build(config: &EqConfig, sample_rate: u32) -> Self {
        let filters = config
            .bands
            .iter()
            .filter(|band| band.enabled && band.gain_db != 0.0)
            .map(|band| {
                Biquad::new(rbj_coefficients(
                    band.kind,
                    f64::from(sample_rate),
                    band.freq,
                    band.gain_db,
                    band.q,
                ))
            })
            .collect();
        Self {
            filters,
            preamp: 10f64.powf(config.preamp_db / 20.0),
        }
    }

    pub fn is_bypass(&self) -> bool {
        self.filters.is_empty() && self.preamp == 1.0
    }

    #[inline]
    pub fn process(&mut self, x: f64) -> f64 {
        let mut x = x * self.preamp;
        for filter in &mut self.filters {
            x = filter.process(x);
        }
        x
    }

    pub fn reset(&mut self) {
        for filter in &mut self.filters {
            filter.reset();
        }
    }
}

/// EQ 运行时（decode 线程）：当前链 + 配置切换时的双链交叉淡变。
///
/// 系数切换直接换链会在状态不连续处产生咔哒声，故用 ~30ms 等功率交叉
/// 淡变：旧链增益 cos(θ)、新链增益 sin(θ)，θ 从 0 → π/2。
pub struct EqRuntime {
    chain: EqChain,
    /// (新链，已混合帧数)；Some 即处于交叉淡变中。
    pending: Option<(EqChain, u32)>,
    crossfade_len: u32,
}

impl EqRuntime {
    pub fn new(config: &EqConfig, sample_rate: u32, crossfade_ms: u32) -> Self {
        Self {
            chain: EqChain::build(config, sample_rate),
            pending: None,
            crossfade_len: (u64::from(crossfade_ms) * u64::from(sample_rate) / 1000) as u32,
        }
    }

    /// 配置变更时调用：构建新链并进入交叉淡变（双方均旁路则直接替换）。
    pub fn begin_transition(&mut self, config: &EqConfig, sample_rate: u32) {
        let new_chain = EqChain::build(config, sample_rate);
        if new_chain.is_bypass() && self.chain.is_bypass() {
            self.pending = None;
            return;
        }
        if self.crossfade_len == 0 {
            self.chain = new_chain;
            self.pending = None;
            return;
        }
        self.pending = Some((new_chain, 0));
    }

    /// 逐样本处理（线性相位无关，ReplayGain 因子请在调用前乘入输入）。
    #[inline]
    pub fn process(&mut self, x: f64) -> f64 {
        if let Some((new_chain, pos)) = self.pending.as_mut() {
            let theta = (*pos as f64 / self.crossfade_len as f64)
                .clamp(0.0, 1.0)
                * (std::f64::consts::PI / 2.0);
            let y = self.chain.process(x) * theta.cos() + new_chain.process(x) * theta.sin();
            *pos += 1;
            if *pos >= self.crossfade_len {
                self.chain = new_chain.clone();
                self.pending = None;
            }
            y
        } else {
            self.chain.process(x)
        }
    }

    /// 本流是否实际施加了 EQ（含交叉淡变进行中）。
    pub fn is_active(&self) -> bool {
        !self.chain.is_bypass() || self.pending.is_some()
    }

    /// 每轨开头 / seek 后重置滤波器状态（避免上一轨残留能量拖尾）。
    pub fn reset(&mut self) {
        self.chain.reset();
        if let Some((new_chain, _)) = self.pending.as_mut() {
            new_chain.reset();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Goertzel 单频稳态幅度（跳过前 `skip` 个样本避瞬态），返回相对输入的 dB。
    fn steady_gain_db(chain: &mut EqChain, freq: f64, sample_rate: f64, n: usize) -> f64 {
        let skip = sample_rate as usize; // 1 s 瞬态收敛余量
        let mut cos_acc = 0.0f64;
        let mut sin_acc = 0.0f64;
        let omega = 2.0 * std::f64::consts::PI * freq / sample_rate;
        for i in 0..skip + n {
            let t = (i as f64) / sample_rate;
            let x = (2.0 * std::f64::consts::PI * freq * t).sin();
            let y = chain.process(x);
            if i >= skip {
                let c = (omega * i as f64).cos();
                let s = (omega * i as f64).sin();
                cos_acc += y * c;
                sin_acc += y * s;
            }
        }
        let amplitude = 2.0 * (cos_acc * cos_acc + sin_acc * sin_acc).sqrt() / n as f64;
        20.0 * amplitude.log10()
    }

    #[test]
    fn peaking_gain_at_center_matches_request() {
        for gain in [-12.0, -6.0, 6.0, 12.0] {
            let mut chain = EqChain::build(
                &EqConfig {
                    enabled: true,
                    preamp_db: 0.0,
                    bands: vec![EqBand {
                        enabled: true,
                        kind: EqBandKind::Peaking,
                        freq: 1000.0,
                        gain_db: gain,
                        q: 1.1,
                    }],
                },
                44_100,
            );
            let measured = steady_gain_db(&mut chain, 1000.0, 44_100.0, 8192);
            assert!(
                (measured - gain).abs() < 0.1,
                "1 kHz Peaking {gain} dB 实测 {measured:.3} dB"
            );
        }
    }

    #[test]
    fn peaking_out_of_band_is_near_unity() {
        let mut chain = EqChain::build(
            &EqConfig {
                enabled: true,
                preamp_db: 0.0,
                bands: vec![EqBand {
                    enabled: true,
                    kind: EqBandKind::Peaking,
                    freq: 100.0,
                    gain_db: 12.0,
                    q: 1.1,
                }],
            },
            44_100,
        );
        let high = steady_gain_db(&mut chain, 10_000.0, 44_100.0, 8192);
        assert!(high.abs() < 0.1, "带外 10 kHz 实测 {high:.3} dB，应近 0 dB");
    }

    #[test]
    fn shelf_gains_differ_across_corner() {
        // LowShelf +6 dB：低频 ~+6 dB，高频 ~0 dB；HighShelf 反之。
        let low = EqConfig {
            enabled: true,
            preamp_db: 0.0,
            bands: vec![EqBand {
                enabled: true,
                kind: EqBandKind::LowShelf,
                freq: 200.0,
                gain_db: 6.0,
                q: 0.7,
            }],
        };
        let mut chain = EqChain::build(&low, 44_100);
        let at_low = steady_gain_db(&mut chain, 50.0, 44_100.0, 8192);
        let at_high = steady_gain_db(&mut chain, 8_000.0, 44_100.0, 8192);
        assert!((at_low - 6.0).abs() < 0.2, "LowShelf 低频 {at_low:.3} dB");
        assert!(at_high.abs() < 0.2, "LowShelf 高频 {at_high:.3} dB");
    }

    #[test]
    fn dc_passes_peaking_unchanged() {
        let config = EqConfig {
            enabled: true,
            preamp_db: 0.0,
            bands: vec![EqBand {
                enabled: true,
                kind: EqBandKind::Peaking,
                freq: 100.0,
                gain_db: 12.0,
                q: 1.1,
            }],
        };
        let mut chain = EqChain::build(&config, 44_100);
        // Peaking 对 DC 的增益由解析式给出：H(1) = (b0+b1+b2)/(1+a1+a2)。
        let c = *chain.filters[0].coeffs();
        let expected = (c.b0 + c.b1 + c.b2) / (1.0 + c.a1 + c.a2);
        chain.process(1.0);
        // 极点贴近单位圆，瞬态衰减慢：5 万次迭代足够收敛到解析值。
        let y = (0..50_000).fold(0.0, |_, _| chain.process(1.0));
        assert!((y - expected).abs() < 1e-9, "DC 稳态 {y} ≠ 解析值 {expected}");
    }

    #[test]
    fn reset_clears_state() {
        let mut chain = EqChain::build(
            &EqConfig {
                enabled: true,
                preamp_db: 0.0,
                bands: vec![EqBand {
                    enabled: true,
                    kind: EqBandKind::Peaking,
                    freq: 100.0,
                    gain_db: 12.0,
                    q: 1.1,
                }],
            },
            44_100,
        );
        for i in 0..4096 {
            chain.process((i as f64 * 0.1).sin());
        }
        chain.reset();
        let coeffs = *chain.filters[0].coeffs();
        // 冲激响应应从零开始：第一个样本 = b0。
        let y = chain.process(1.0);
        assert!((y - coeffs.b0).abs() < 1e-12, "reset 后首样本 {y} ≠ b0");
    }

    #[test]
    fn disabled_and_flat_bands_bypass() {
        let config = EqConfig::flat_16();
        let chain = EqChain::build(&config, 44_100);
        assert!(chain.is_bypass(), "全平坦禁用应旁路");
        let mut enabled = EqConfig::flat_16();
        enabled.bands[5].enabled = true;
        enabled.bands[5].gain_db = 0.0; // 启用但平坦：零增益段不进链
        assert!(EqChain::build(&enabled, 44_100).is_bypass());
        let mut real = EqConfig::flat_16();
        real.bands[5].enabled = true;
        real.bands[5].gain_db = 3.0;
        assert!(!EqChain::build(&real, 44_100).is_bypass());
    }

    #[test]
    fn preamp_scales_output() {
        let mut chain = EqChain::build(
            &EqConfig {
                enabled: true,
                preamp_db: -6.0,
                bands: vec![],
            },
            44_100,
        );
        let y = chain.process(1.0);
        let expected = 10f64.powf(-6.0 / 20.0);
        assert!((y - expected).abs() < 1e-9, "preamp -6 dB 应为 {expected}，实测 {y}");
    }

    #[test]
    fn default_bands_follow_iso_266() {
        let config = EqConfig::flat_16();
        assert_eq!(config.bands.len(), 16);
        // 首/末段为 shelf，其余 peaking；频点严格取 ISO 266 标称序列。
        assert_eq!(config.bands[0].kind, EqBandKind::LowShelf);
        assert_eq!(config.bands[15].kind, EqBandKind::HighShelf);
        for (i, freq) in [
            20.0, 31.5, 50.0, 80.0, 125.0, 200.0, 315.0, 500.0, 800.0, 1250.0, 2000.0, 3150.0,
            5000.0, 8000.0, 12500.0, 20000.0,
        ]
        .iter()
        .enumerate()
        {
            assert_eq!(config.bands[i].freq, *freq);
            assert_eq!(config.bands[i].gain_db, 0.0);
            assert!(!config.bands[i].enabled);
        }
    }

    #[test]
    fn rbj_keys_round_trip() {
        for key in ["low_shelf", "peaking", "high_shelf"] {
            assert_eq!(EqBandKind::from_key(key).unwrap().key(), key);
        }
        assert!(EqBandKind::from_key("bogus").is_none());
    }

    /// 对照 scripts/gen_eq.py 生成的参考向量（RBJ 公式独立实现）。
    #[test]
    fn coefficients_match_generated_reference() {
        let text = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/eq/rbj_reference.json"
        ))
        .expect("参考向量 fixture 缺失：运行 scripts/gen_eq.py 生成");
        let doc: serde_json::Value = serde_json::from_str(&text).expect("fixture 应为合法 JSON");
        for case in doc.as_array().expect("fixture 顶层数组") {
            let kind = EqBandKind::from_key(case["kind"].as_str().unwrap()).unwrap();
            let rate = case["rate"].as_f64().unwrap();
            let freq = case["freq"].as_f64().unwrap();
            let gain = case["gain_db"].as_f64().unwrap();
            let q = case["q"].as_f64().unwrap();
            let expected = case["coeffs"].as_array().unwrap();
            let actual = rbj_coefficients(kind, rate, freq, gain, q);
            let got = [actual.b0, actual.b1, actual.b2, actual.a1, actual.a2];
            for (i, (e, a)) in expected.iter().zip(got.iter()).enumerate() {
                let e = e.as_f64().unwrap();
                assert!(
                    (e - a).abs() < 1e-12,
                    "case {i} ({kind:?} {rate}Hz {freq}Hz {gain}dB q{q}): 系数 {a} ≠ 参考 {e}"
                );
            }
        }
    }
}
