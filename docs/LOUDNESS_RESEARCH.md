# 响度（ReplayGain / EBU R128）调研与 L3 设计评估

> 目的：为资料库 L3「响度测量与写入」确定行为基准、解码/测量选型、标签约定、设置与轻量性评估。
> 范围：离线扫描并写回标签 + 未来播放器读取并应用增益；不做实时响度处理、不做 DSP。
> 状态：已按本文方案 A 实施 L3（`reprise-runtime/src/library/loudness.rs` + GUI 结果弹窗）；进度见 `../TODO.md`；播放器内核见 `PLAYER_RESEARCH.md`。

## 1. 行为基准：foobar2000

foobar2000 是闭源软件，仅做行为对照，不复制代码。

### 扫描器（Preferences → Tools → ReplayGain Scanner）
- **分析模式**：`EBU R128`（1.1.6 起默认，ITU-R BS.1770 响度估计）与 `Classic ReplayGain`（早期等响曲线实现）二选一。
- **True Peak**：1.3.9 起内置，默认不启用；用户可在高级偏好里指定**过采样倍数**（业界按 ITU-R BS.1770 推荐 4x；更高倍数更慢且收益有限）。
- **Downsample high-definition content**（可选）：>48 kHz 内容先降采样再测，避免听不见的高频影响结果。
- **Quiet mode**：跳过扫描前后的提示，直接写标签。
- **结果直接写进元数据**，不维护独立数据库（tag 即事实来源）。
- 扫描对象：按曲目 / 按专辑（可批量选中多个专辑；专辑增益需要整专辑一起分析）。

### 播放端（Preferences → Playback → ReplayGain）
- **是否应用增益** + **来源**：track gain / album gain（专辑播放时按专辑增益，随机/单曲按 track gain）。
- **Preamp（dB）**：全局可编辑的增益偏移。
- **Prevent clipping according to peak**：按标签里的 peak 预判，若应用增益后峰值会超过满幅则自动减小增益；关闭时可能数字削波。
- 增益在**解码后、输出前**的数字域应用。

### 标签约定（ReplayGain 2.0 / EBU R128）
- 核心标签（foobar2000、MusicBee、Strawberry、rsgain/loudgain 等通用）：
  - `REPLAYGAIN_TRACK_GAIN`：dB 字符串（如 `+3.21 dB` / `-4.56 dB`），目标参考响度 **-18 LUFS**（ReplayGain 89 dB 基准）。
  - `REPLAYGAIN_TRACK_PEAK`：线性满幅峰值（如 `0.985432`）。
  - `REPLAYGAIN_ALBUM_GAIN`、`REPLAYGAIN_ALBUM_PEAK`：整专辑聚合值。
  - `REPLAYGAIN_REFERENCE_LOUDNESS`：`89.0 dB`（可选，写明参考基准）；rsgain 另写 `REPLAYGAIN_TRACK/ALBUM_RANGE`（LRA）。
- R128 标签（Opus 规范；rsgain 等也会给 FLAC 写）：
  - `R128_TRACK_GAIN` / `R128_ALBUM_GAIN`：相对 -23 LUFS 的增益，**Q7.8 定点整数**（1/256 dB），部分播放器对 FLAC 也接受 dB 字符串——需按容器核对，先只把 ReplayGain 标签作为必写项，R128 作为可选兼容项。
- 容器映射：lofty 0.26 已内置 `ItemKey::ReplayGainTrackGain/Peak`、`ReplayGainAlbumGain/Peak`、`R128TrackGain/R128AlbumGain`，自动映射到 ID3v2（TXXX）、VorbisComments、MP4 freeform（`----:com.apple.iTunes:replaygain_*`）、APE 等，无需自定义标签读取。
- **专辑增益**：整专辑曲目合并做门限积分响度（不是简单平均）；专辑 peak 取全专辑最大峰值（或对整专辑做 true peak 取最大）。

### 其他专业/常用实现对照
- **MusicBee / Strawberry / JRiver**：同样是 track + album 两套值、扫描后写入标签；播放设置提供 track/album 模式、preamp、防削波（按 peak 压增益）；部分支持 EBU R128 模式。
- **rsgain / loudgain**：ReplayGain 2.0 CLI 基准实现；默认参考 -18 LUFS，可测 true peak，写 `REPLAYGAIN_*`（+ 可选 `R128_*`）、支持 LRA。
- **mp3gain**：老式逐帧分析 + 可选直接改波形增益（不是写标签），仅作概念对照，不采用。

## 2. 解码与测量选型（轻量优先）

硬约束：纯 Rust、不引入 ffmpeg/外部进程、与 AGPL-3.0 兼容、只覆盖资料库支持的 5 种格式（ALAC/M4A、FLAC、MP3、AAC、WAV）、增量二进制体积尽量小。

| 方案 | 组成 | 许可 | 轻量性/体积 | 风险 |
| --- | --- | --- | --- | --- |
| **A（推荐）** | `symphonia`（按需 feature）+ `ebur128` | MPL-2.0 + MIT | 都是纯 Rust；`ebur128` crate 约 98 KB 源码、~6.7k 行，无 C 构建；`symphonia` 可关闭默认 feature 只开 flac/mp3/aac/isomp4/alac/wav/pcm，预计增 1–2 MB 可执行体积（实测后确认） | symphonia 的 ALAC/M4A 解码成熟度需用真实《The Bends》样本验证；true peak 过采样倍数由 `ebur128` 内部固定（libebur128 为 4x） |
| B | `symphonia` + 自实现 R128 | MPL-2.0 / 自研 | 少一个依赖；R128 核心（K 加权滤波 + 400 ms 块/75% 重叠 + -70 LUFS 绝对门限 + -10 LU 相对门限 + true-peak 过采样 FIR）约 300–500 行 | 门限/true-peak 细节易有偏差，需要大量 EBU 参考向量对照；不划算 |
| C | `symphonia` + `libebur128`（C/FFI） | MIT + 需 cc | 运行时增加 C 静态库与 cc 构建链（windows-gnu 下多一个编译依赖） | 与"纯 Rust、轻量"卖点冲突，且 ebur128 crate 已是同一实现的 Rust 移植 |
| D | `ffmpeg` 滤镜 | — | 运行时依赖巨大 | 明确排除 |

**推荐 A**，先做一个很小的验证 spike（不落业务代码）：
1. 用 `symphonia`（仅所需 feature）解码真实 M4A/ALAC 样本，确认输出 PCM 正确、无 panic；
2. 用 `ebur128` 测同一批样本的 integrated LUFS / LRA / true peak，数值合理且两次一致；
3. 记录 release 可执行体积增量、扫描 12 首 355 MB 的耗时（预期数秒内）；
4. 确认 `ebur128` 设置：`Mode::I | Mode::LRA | Mode::TruePeak`（或 crate 对应 API），采样率原生处理（不默认降采样 >48k；如加，作为选项）。

并行：`measure_album` 按曲并行（`std::thread::available_parallelism()`，线程数≤曲目数），专辑聚合在最后串行完成（本机 4 线程实测 x4 从 45.7s 降至 15.7s）。

测量口径：
- **Track**：单曲 integrated loudness（LUFS）、LRA、true peak（dBFS）。
- **Album**：把专辑内全部曲目按序喂给同一测量器得到整专辑积分响度（门限按整专辑统计），peak 取全专辑最大值；`album_gain_dB = -18 - album_lufs`。
- **Gain 写入**：`track_gain = -18 - track_lufs`；`peak` 写线性值（10^(dBFS/20)）；dB 保留两位小数、peak 保留 6 位。
- 削波提示：若 `peak * 10^(gain/20) > 1.0`，UI 提示"应用增益可能削波"（播放端开启防削波时自动衰减）。

## 3. 数据存储（DB 与标签）

- **标签是结果事实来源**（与 foobar 一致）；DB 另外缓存测量结果，便于列表展示/筛选，可删重建：
  - `tracks`: `rg_track_gain_db REAL`, `rg_track_peak REAL`, `rg_track_lufs REAL`, `rg_track_lra REAL`, `rg_track_true_peak_db REAL`, `rg_scanned_at INTEGER`
  - `albums`（或 album 级缓存）：`rg_album_gain_db REAL`, `rg_album_peak REAL`, `rg_album_lufs REAL`, `rg_album_lra REAL`, `rg_album_true_peak_db REAL`
  - schema 版本递增（当前 v3 → v4），旧缓存自动重建。
- 写标签复用 L2 的原子替换（临时副本 → 写标签 → rename）；单文件失败隔离，不因一首失败中断整专辑；只改响度标签，保留其它标签/封面。
- 读取已有标签（其它软件写入的）优先展示，但「重新扫描」覆盖。

## 4. 设置（`reprise.toml`）

扫描/写回（`[gui]` 段，GUI 私有；未来 CLI `scan` 若需要再提升为 `[defaults]`）：
- `replaygain_scan_mode`: `ebu_r128`（默认）| `classic`? 首期仅 EBU R128，classic 可后置。
- `replaygain_true_peak`: 开关 + `replaygain_true_peak_oversample`（若 ebur128 crate 不支持可变倍数，则固定 4x 并在 UI 标注；foobar 可编辑倍数，我们评估后定）。
- `replaygain_reference_lufs`: 默认 `-18.0`（可编辑，写标签时按此计算 gain）。
- 写回格式：`replaygain_write_r128`（可选，默认关；已实现，仅 FLAC/Ogg/Opus 写 Q7.8 整数）。

播放端（未来播放器接入；先落设置项/暂不生效）：
- `replaygain_mode`: `off` | `track` | `album`（默认 `off`，避免无意改变 bit-perfect 输出）。
- `replaygain_preamp_db`: 可编辑（默认 0.0）。
- `replaygain_prevent_clipping`: 默认开（按 peak 自动衰减）。
- **bit-perfect 冲突提示**：WASAPI 独占 bit-perfect 下任何数字增益/衰减都会破坏 bit-perfect；播放器实现时需在信号路径面板标注"已处理（ReplayGain）"，或独占模式强制直通、仅共享模式应用增益——届时在 `PLAYER_RESEARCH.md` 决策。

## 5. UI 与进度

- 入口：专辑 `...` 菜单加「增益扫描」（此前已预留位置）；单曲是否单独扫描可在任务里确认。
- 扫描进度：逐曲进度、当前曲目、完成/失败计数、可取消（复用扫描器进度/取消模式）；单文件失败隔离。
- 展示：曲目展开的元数据里加 LUFS / LRA / true peak / gain（track/album）；专辑详情头部显示专辑增益与峰值；削波风险提示。

## 6. 测试策略

- EBU Tech 3341 / 3342 测试向量（离线生成 WAV）：如 1 kHz 正弦 -23 dBFS 立体声 → -23.0 LUFS；不同电平/门限场景验证 ±0.1 LU 容差；true peak 用带域间峰值的测试波验证。
- 测量器单测（流式分块喂入 = 一次性喂入）；专辑聚合单测（多曲合成）。
- 标签写回往返测试：WAV 最小文件（已支持）；FLAC/MP3/AAC/M4A 需要小 fixture（可用真实下载样本人工验证 + 后续提交最小合法 fixture；生成不依赖 ffmpeg）。
- 只读保证：响度扫描不修改音频数据，仅改标签；写回失败原文件不变。

## 7. 待确认决策

1. 采用方案 A（`symphonia` 按需 feature + `ebur128`）？是否先跑解码/体积/耗时验证 spike？
2. 标签只写 ReplayGain 四件套（+参考响度）为首期默认，R128 标签作为可选设置？
3. 默认参考响度 `-18 LUFS`（可编辑）；true peak 首期固定 4x 或跟随 foobar 可编辑倍数（1/2/4/8x）？
4. 播放端设置项范围：`off/track/album` + preamp + 防削波；独占 bit-perfect 模式下是否允许应用增益（需在播放器阶段决策）。
5. 扫描入口：先做专辑级「增益扫描」，单曲级后置？
6. 是否需要"仅显示测量值不写回"的预览模式，或扫描即写回（foobar 模式）？
