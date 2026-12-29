# 音效增强（DSP / EQ）调研与选型素材

> 目的：为非 HiFi 增强的**独立「音效增强」设置页/卡片**与**纯 Rust 最小增强链**提供行为基准、算法与实现约束；本文只列事实与备选项，**不做选型决定**。
> 范围：便捷向 EQ / crossfeed / 响度补偿；不覆盖上采样、可视化、卷积房间校正、多声道 DSP。
> 状态：已完成调研与首轮选型（16 段、自研纯 Rust biquad、图形/参数双视图共存），仍未进入实施；落到 `../TODO.md` 的实施项；规范性约束仍以 `PLAYER_SPEC.md`（SP-EXT-01、SP-SIG-02/03/04、SP-GOAL-02）为准。
> 原则：下列商业/开源软件仅作公开设计与行为参照，不复制源码；若后续借鉴代码，逐一核对许可证与 AGPL-3.0 兼容性。

## 1. 播放器界面与 bit-perfect 共存口径（一手资料对照）

| 软件 | 页面组织与开关 | 链路可观测 | 与 bit-perfect 的共存口径 |
| --- | --- | --- | --- |
| **JRiver DSP Studio**（已核对） | 独立 DSP 页面，各块独立 checkbox、可拖拽排序；`Output Format` 用 "no change" 直通 | `Audio Path` 挂在 DSP 按钮显示实际链路，无处理称 Direct | DSP 页面空/全关即 Direct |
| **foobar2000** | `Preferences → Playback → DSP Manager`：两栏（Active / All）勾选与排序，支持预设存取；`foo_dsp_eq`（随安装包，基于 SuperEQ，LGPL v2.1）提供图形/参数 EQ；另有 `foo_dsp_xfeed`、`foo_loudness_compensation_dsp` 等 | 无内建链路图，靠 DSP 栈列表体现 | 官方 bit-perfect 配置要求：WASAPI `[exclusive]` + **DSP Manager 留空** + 关闭 ReplayGain 处理；「独占模式本身不等于 bit-perfect」。DSP 栈是每输出一套，与输出设置分离 |
| **Roon（MUSE）** | 每 Zone 独立 DSP Engine，左侧为按顺序施加的滤镜列表（Headroom Management、Sample Rate Conversion、Parametric EQ、Crossfeed 等）；Parametric EQ 默认带一组，"Add Filter" 可加多组；社区长期反馈"只想要简单图形 EQ"，Roon 以 Parametric EQ 回应 | Signal Path 逐项显示处理（Volume Leveling、DSP Engine 等） | 文档明确「DSP 增强会影响听到的内容，less is often more」，Signal Path 是判断依据；DSP 关闭即直通 |
| **Audirvāna** | `Audio settings → Processing` 先全局启用 Processing，再进入 Convolution / Crossfeed / Balance / 10 段 Parametric EQ；EQ 预设按输出设备保存；播放中调 EQ 需另开 "Realtime control (not for DSD playback)" | 处理设置集中在 Processing 区 | 官方帮助：「默认 bit-perfect」；Volume Leveling、上采样、软件音量、VST/AU 插件、DSD→PCM 都会破坏 bit-perfect。内置 EQ 明确**仅 PCM、不支持 DSD** |
| **Volumio** | 原生有图形 EQ 设置页（可调各段、可 disable effect、Reset all Eq）；完整 DSP 通过 `FusionDSP` 插件（CamillaDSP 前端）：15/2×15 段图形 EQ 或最多 50 段参数 EQ、按声道作用域（L/R/L+R） | FusionDSP 界面展示 pipeline | EQ 是独立插件/页面，默认未启用；启用插件即进入 CamillaDSP 处理链 |
| **moOde** | `Equalizers` 区：CamillaDSP Off / Parametric EQ / Graphic EQ **互斥**，选其一后 "EDIT EQ curve"；曲线支持 `Preamp` + `LSC/PK/HSC` 段（等同 REW 导出格式） | 页面顶部显示当前 DSP operations（Resampling、Parametric EQ On、CamillaDSP Off 等） | CamillaDSP Off 即信号处理关闭；EQ 仅对 MPD/AirPlay/Spotify/Bluetooth 等入站 renderer 生效 |

**跨软件共性（对 reprise 的直接启示）**

1. **处理与输出设置分离，独立页面/卡片**：JRiver、foobar2000、Roon、Audirvāna、Volumio、moOde 都把 DSP/EQ 放在专门区域，不在播放栏插开关；这与已定「独立音效增强页/卡片，现有播放栏/侧栏不动」一致。
2. **全局启用 + 分项独立开关**：Audirvāna 的 Processing 全局开关、JRiver/Roon 的逐块 checkbox 是两段式；适合「总开关旁路全部增强阶段 + 分项开关」。
3. **bit-perfect 由链路决定，不靠猜测**：foobar2000「独占 ≠ bit-perfect」、Roon Signal Path、moOde DSP operations 都说明可观测快照必须是事实来源，与 `SP-GOAL-02` / `SP-SIG-04` 一致。
4. **DSD 与 EQ 天然互斥**：Audirvāna 明确 EQ 仅 PCM；reprise 的 SP-DSD 坚持不做软解，增强链应直接旁路 DoP/native DSD 位流。
5. **EQ 形态**：成熟软件普遍以**参数 EQ**（few-band peaking / low-shelf / high-shelf + preamp）为主，图形 EQ 多为固定频点参数 EQ 的 UI 包装；moOde 曲线格式（Preamp + LSC/PK/HSC）可作最小数据模型参照。

## 2. 算法调研

### 2.1 双二阶（biquad）与 RBJ Cookbook

- 权威公式：[Cookbook formulae for audio EQ biquad filter coefficients](https://webaudio.github.io/Audio-EQ-Cookbook/audio-eq-cookbook.html)（Robert Bristow-Johnson，W3C/WebAudio 托管）。给出 `b0/b1/b2/a0/a1/a2` 的统一闭式：lowpass / highpass / bandpass / notch / allpass / peakingEQ / lowShelf / highShelf，参数 `f0`、`Q`（或 `BW`）、`dBgain`，`A = 10^(dBgain/40)`，`ω0 = 2π f0/Fs`，`α = sin(ω0)/(2Q)`。
- 实现拓扑：Direct Form II Transposed（DF-II T）状态只需 2 个寄存器/声道/段，数值行为优于 DF-I；归一化 `a0` 后每段每采样约 5 乘 4 加。
- 精度要点（CamillaDSP 源码说明）：**系数计算用 f64**（低频段系数接近 f32 尾数极限，f32 会明显偏移），最终系数再转到处理精度；CamillaDSP 默认处理精度 `f64`，可编译期选 `f32`。
- 防削波：正增益峰化/高架 + ReplayGain/音量叠加可能超过 0 dBFS；常见做法为 **Preamp（全局负偏移）+ 软/硬限幅（clamp）**，或按最大正增益自动预留 headroom（moOde 曲线首行 `Preamp`、Roon 有独立 Headroom Management）。整数输出需量化回容器位深，溢出必须 clamp 而非回绕。

### 2.2 Crossfeed（耳机交叉馈送）

- 基准算法：**BS2B（Bauer stereophonic-to-binaural DSP，Boris Mikhaylov，GPLv2+）**，模拟扬声器到对侧耳的头部阴影与传播延迟：对侧信号经过一阶低通 + 短延迟（约 260–280 µs）混入本声道，直接声道保持互补。
- 预设（bs2b 官方 `-d/-c/-m`）：
  - Default：700 Hz / 260 µs / 4.5 dB
  - Chu Moy：700 Hz / 260 µs / 6.0 dB
  - Jan Meier：650 Hz / 280 µs / 9.5 dB
- 工程复杂度：仅需 Bass/Middle 一阶 IIR + 延迟线 + 两路加权，纯 Rust 数十行；**只适用于双声道 PCM**，多声道与 DSD 旁路。

### 2.3 响度补偿（Loudness Compensation）

- 依据 ISO 226:2003 等响曲线：低音量下高低频感知衰减更快，需按当前音量做随动提升。
- 常见轻量实现：低架 + 高架两条 shelving biquad，增益随播放音量下降而增大（例如低音量 +3~+6 dB 低频、+1~+3 dB 高频，满音量归零）；重型方案（自适应等响轮廓、FFT/OLA 如 ALC）与「轻」约束冲突。
- 依赖问题：需要知道**实际输出音量**；reprise 的数字音量在 `playback.rs` 中按 `volume` 缩放，硬件音量（DAC 旋钮）不可观测，故音量随动只能基于应用内音量，需在选型时明确口径。

### 2.4 实时切换无爆音（click-free）

- 直接替换 biquad 系数会产生采样级不连续（zipper noise / click）；NAudio `CrossfadingBiQuadFilter`、Stanford CCRMA `CrossfadedBiquadCascade`、Rust `fluxion_rt::stream::SosStream` 等均采用同一模式：**旧/新两套级联并行运行，在短窗口（典型几十毫秒）内等功率或线性交叉淡变**，窗口结束后丢弃旧状态。
- 另一类做法是对极点/零点或系数插值，但系数插值可能经过不稳定区间，可靠性不如双链交叉淡变。
- 对于「总开关切换」，也可用增强链输出与直通数据做等功率淡变；关键是**不重建输出流**（流重建会引发设备重开与明显中断）。

### 2.5 纯 Rust 依赖候选（仅调研，未引入）

| 候选 | 许可 / 特点 | 与「轻」约束评估 |
| --- | --- | --- |
| 自研 `biquad` 模块（DF-II T + RBJ 公式） | 无新依赖；核心约 100–200 行，可带纯计算单测 | 最符合「纯 Rust 最小实现」；biquad 公式稳定、易对照测试 |
| `biquad` (korken89/biquad-rs) 0.6 | MIT/Apache-2.0，`no_std`，下载量高，依赖 `num-traits` | 许可兼容，但需引入 `num-traits`；仅覆盖 biquad，crossfeed/淡变仍自写 |
| `tpt-dsp-core` / `resonant-filters` / `superduper-dsp-core` | MIT 等，`no_std`、零或极少依赖 |  newer/小众，API 稳定性与维护度需再核；引入整包比自研重 |

## 3. reprise 现状与实现约束（代码事实）

- `reprise-runtime/src/player/output.rs`：`OutputPath` 维护 `mode/source/container_bits/.../downmixed/replaygain_applied`；`bit_perfect()` 与 `reasons()` 是 UI 徽标唯一事实来源；`OutputReason` 目前枚举 8 项，**尚无 `EqApplied` / `Processing` 标志**（`PLAYER_SPEC.md` SP-SIG-03 已列出 `EqApplied` 等待补项）。
- `reprise-runtime/src/player/playback.rs`：音频数据在写入 `stream.write(buffer)` 前是**容器字节切片 `&mut [u8]`**（小端整数或 f32）；`scale_pcm` 与 `downmix::downmix_frame` 直接就地操作字节。意味着：
  - 增强链必须在启用时才做「字节 → f64/f32 样本 → 各阶段 → 字节」转换；**总开关关闭时走原有字节直通路径，零改动**，天然保证现有 bit-perfect 单测与真机结果不变。
  - DSD bitstream（`source.dop` / `SampleKind::Dsd`）不进入 PCM 增强链，直接旁路。
  - 多声道 >2 的增强需逐声道应用，或限制为双声道 PCM（与 crossfeed 一致）。
- `reprise-gui/src/settings.rs` + `view_settings.rs`：`Settings` 序列化到 `reprise.toml`；`i18n.rs` 中/英词条分离；独立「音效增强」页/卡片可沿用既有卡片骨架，不触碰现有设置项与播放栏/侧栏状态显示。
- `SP-EXT-01` 要求处理链各阶段可报告自身 `Processing` 标志，`BitPerfect` 仍按 SP-SIG-02 推导；因此新开关只需在引擎内追加可观测标志与 `OutputReason`（如 `EqApplied`、`CrossfeedApplied`、`LoudnessApplied`），**不改动 `bit_perfect()` 的现有判定逻辑**。

## 4. 选型结论

已定：

1. **EQ 形态与段数**：16 段通用参数 EQ 引擎，图形与参数双视图共存（见 §4.1）；数据模型兼容 moOde/REW `Preamp + LSC/PK/HSC` 曲线文本。
2. **增强链实现**：自研纯 Rust biquad（零新依赖，RBJ Cookbook 系数 + DF-II T），不引入 `biquad` crate；理由不是依赖代价大而只是收益比（该 crate 只省单段系数与滤波，级联/淡变/多声道/字节转换仍需自写）。
3. **首期 DSP 范围**：淡入淡出（Fade，按 SP-EXT-01/SP-SIG-03 报 `FadeApplied`）+ 16 段 EQ + Crossfeed（BS2B）；**响度补偿搁置**。
4. **淡入淡出与 gapless 互斥**：gapless 已在 P1 落地（`decode_queue` 同格式连续 + MP3/AAC 裁切）；两者开关互斥，避免淡出破坏曲目自然衔接的无缝听感。Gapless 属引擎编排、不改样本值、不报 `Processing`；Fade 属 DSP 阶段。

待定：

- **UI 组件库评估**：`gpui-kit` 1.2.0 能否用于美化现有 UI 及非 HiFi 控件；暂不写业务代码，先做评估。
- **防削波与平滑**：Preamp 预留 headroom + clamp；双链交叉淡变是否一次做好？
- **边界**：增强链限 1–2 声道 PCM，多声道与 DSD 旁路，是否可接受？

### 4.1 图形 EQ 与参数 EQ 共存（双视图）

**可以共存，且应共用同一份 16 段数据模型**（`Vec<EqBand>`，每段含 `enabled`、`kind`、`freq`、`gain_db`、`q` + 全局 `preamp_db`）：

- **图形视图（易用入口）**：16 个频点按对数分布，用户只拖增益滑块即可调音，默认 `kind=PeakingEQ`、首尾段固定 `LowShelf`/`HighShelf`、`Q` 取合理默认值。
- **参数视图（精细编辑）**：展开任一段可改 `freq` / `gain_db` / `q` / `kind` / `enabled`，并支持导入/导出 REW、moOde 曲线文本。
- **双向同步**：两视图绑定同一状态，任一修改即时重算 biquad 系数并触发短窗交叉淡变；切换视图不丢配置、不需要「模式转换」。
- **取舍**：因共享同一数组，参数视图改动 `freq` 后，图形视图的频点位置随之移动（「动态频点」而非传统固定频点图形 EQ）；这换来零状态冗余与无损切换，优于维护两套互相转换的配置。
- **参考**：JRiver DSP Studio、Audirvāna Parametric EQ、moOde/FusionDSP 均采用「曲线/图形 + 参数表」双向同步的组织方式。

### 4.2 依赖路线核对（`biquad` 0.6）

MIT/Apache-2.0；唯一非 dev 传递依赖 `num-traits ^0.2.19`（`libm`）；`Coefficients<C>` 泛型支持 f64，`Type` 含 `PeakingEQ`/`LowShelf`/`HighShelf`，提供 DF1（在线重调）与 DF2T（静态更稳）。代价不大、与 AGPL 兼容，但仅覆盖单段系数与滤波；其余机制仍需自写，故首轮选择自研。

## 5. 一手参考链接

- foobar2000 DSP Manager / Equalizer DSP（Hydrogenaudio）：`https://wiki.hydrogenaudio.org/index.php?title=Foobar2000:Preferences:Playback:DSP_Manager`、`...:Equalizer_DSP`
- foobar2000 bit-perfect 设置口径：`https://magazine.bellosatotech.com/en/audio/foobar2000-bit-perfect-windows/`
- Roon MUSE / Parametric EQ / Sound Quality：`https://help.roonlabs.com/portal/en/kb/articles/muse`、`.../dsp-engine-parametric-equalizer`、`.../sound-quality`
- Audirvāna 官方帮助（bit-perfect / EQ / Processing）：`https://help.audirvana.com/en/support/solutions/articles/202000051094-is-audirvāna-bit-perfect-`、`.../202000096012-how-to-use-the-integrated-studio-equalizer-eq-`、`.../202000127379-how-to-use-convolution-crossfeed-and-balance-`
- Volumio 图形 EQ 知识库 / FusionDSP：`https://volumio.atlassian.net/wiki/spaces/VPKB/pages/17662000/How+to+set+graphic+equalizer`、`https://community.volumio.com/t/fusiondsp-the-complete-dsp-center-for-volumio3-and-volumio4/50474`
- moOde Equalizers / Parametric EQ 论坛：`https://moodeaudio.org/forum/showthread.php?tid=6865`、`...tid=6360`
- RBJ Audio EQ Cookbook：`https://webaudio.github.io/Audio-EQ-Cookbook/audio-eq-cookbook.html`
- BS2B：`https://bs2b.sourceforge.net/`、`https://bs2b.sourceforge.net/bs2b_lib.html`
- CamillaDSP 精度设计：`https://docs.rs/camilladsp/latest/camilladsp/`
- 无爆音系数切换：NAudio `CrossfadingBiQuadFilter`、CCRMA `CrossfadedBiquadCascade`、`https://dsp.stackexchange.com/questions/42198/avoiding-clicks-with-changing-biquad-coefficients`
