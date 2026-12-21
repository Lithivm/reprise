# 本地高保真播放调研记录

> 目的：为 reprise 的本地播放器（远期工程，用户为 hifi 爱好者、日常 foobar2000）确定「最纯粹的高保真播放」内核、开源参照与依赖选型。
> 范围：不做 DSP、可视化、上采样（upsampling）、交叉淡入淡出、实时响度处理；只做 bit-perfect 直通播放所需的最小集合。
> 状态：调研结论已整理；技术验证（P0）与排期待定。进度与阶段见 `TODO.md` 的「后续可选」。
> 原则：以下项目仅作公开设计与行为参照，不复制源码；若后续借鉴代码，需逐一核对许可证与 AGPL-3.0 的兼容性。

## 结论摘要

最纯粹的播放 = **解码 → 缓冲/时钟 → 输出设备 → 播放状态机 → 基础 UI**，并非“引入一个音频后端”就够：

- **输出端**：`WASAPI 独占` 优先 + `WASAPI 共享` 兜底；`ASIO` 可选、首期不做（ASIO SDK 为 Steinberg 专有许可，不能随 AGPL 仓库分发）。
- **共享模式兜底必须有重采样（SRC）**：WASAPI 共享要求应用输出与系统 mix format 一致；独占模式按源采样率/位深重开设备、bit-perfect，不需要 SRC。
- **解码层必须自选库**：`lofty` 只管标签/封面，不能解码；用 `symphonia`（MPL-2.0，与 AGPL 兼容）覆盖 FLAC/MP3/AAC/ALAC/WAV/Vorbis/Opus；APE/WavPack/DSD 不在其内（待决策）。
- **音频线程/缓冲/状态机要自己写**：解码线程与实时回调线程解耦、无锁环形缓冲、欠载/过载、暂停/seek/切歌、设备占用/热插拔/默认设备切换与独占失败回退。
- **bit-perfect 语义要明确**：独占模式下应用内数字音量会破坏 bit-perfect，需产品决策（固定满幅/只能硬件音量，或显式允许数字衰减并标注“已处理”）。
- **不做**：DSP（EQ/响度/交叉喂）、可视化、上采样、交叉淡变、实时响度归一化。

## 一、开源参照

### 1. 成熟老牌（架构/行为参照）

| 项目 | 语言 / 许可 | 可借鉴点 | 注意 |
| --- | --- | --- | --- |
| **DeaDBeeF** | C / GPLv2+ | 最接近 foobar2000 的开源实现：核心 + 插件（解码/输出/DSP/UI/播放列表解耦）、极轻、CUE、大资料库 | 只作行为参照，不抄代码 |
| **Strawberry**（Clementine 分支） | C++/Qt / GPLv2+ | hifi 功能面（WASAPI 输出、设备选项、CUE、ReplayGain、gapless、资料库）；其库模型已在 `LIBRARY_RESEARCH.md` 调研 | 解码走 GStreamer，不是直通轻架构 |
| **mpv**（`ao_wasapi`） | C / GPLv2+ | 开源里成熟的 WASAPI 输出：事件驱动、独占格式协商、设备热插拔、**独占失败自动回退共享**、`--audio-exclusive` | 输出后端照行为重写 |
| **MusicPlayer2** | C++/MFC / 许可以仓库为准 | 中文 hifi 向产品功能面：歌词/卡拉OK/桌面歌词、任务栏缩略图、资料库、封面自动匹配、CUE | 内核是闭源 BASS，不借鉴；MFC 老架构 |
| **Squeezelite** | C / 许可以仓库为准 | 最小“解码 → 直通输出”结构；Windows 版支持 WASAPI 独占 | 参考最小内核实务组织 |
| **foobar2000**（闭源） | — | 设计理念：输入/输出/播放列表/UI 插件解耦、WASAPI push 独占、ASIO 可选、CUE、ReplayGain 只写标签不实时处理、极轻 | 只作理念参照 |

### 2. 2026 年新出现的 bit-perfect 项目（产品/交互参考）

> 这些项目都很新、Stars 少、多为单作者，**不作成熟依赖**；亮点是功能面与“信号路径显示”交互。

| 项目 | 语言 / 许可 | 要点 |
| --- | --- | --- |
| **CamelPlayer** | C++20 WinUI3 + Rust / MPL-2.0 | WASAPI exclusive/ASIO/KS + shared 兜底、native DSD/DoP、**信号路径面板**（bit-perfect/是否重采样/是否 dither）、资料库健康检查、重复检测；功能面最贴近 |
| **Arietta** | Win/Linux / 许可以仓库为准 | 0.5.0 早期项目；bit-perfect（PipeWire/WASAPI/ASIO）+ 显示声音到 DAC 前的每一步 |
| **HyperFidel** | Win/Linux/macOS / Apache-2.0 | 本地 hifi 播放器 + 资料库；WASAPI/ASIO/ALSA、DSD、gapless、MCP server |
| **hifiplayer / AulumicNS / purist** | 多语言 / GPLv3 | 小型 bit-perfect Windows 播放器（ASIO、WASAPI exclusive、DSD/DoP、gapless）；仅参考实现思路 |
| **aura-engine** | Rust / “Other”（待核对） | HQPlayer 替代，含 FIR 上采样（我们不做）；其 Rust 侧 WASAPI/ASIO 集成可看 |

### 3. 底层库选型（Rust，可直接依赖）

| 用途 | 选择 | 许可 | 说明 |
| --- | --- | --- | --- |
| 解码 | `symphonia` | MPL-2.0（与 AGPL 兼容） | FLAC/MP3/AAC/ALAC/WAV/Vorbis/Opus；M4A 解复用；**不支持 APE/WavPack/DSD** |
| WASAPI | `wasapi` crate（HEnquist，v0.28，MSRV 1.85） | MIT | CamillaDSP 作者的 WASAPI 绑定：共享+独占、事件/轮询、独占格式探测、设备热插拔通知、默认设备跟随、命名音频会话；底层 `windows` 0.62 |
| 跨平台抽象（备选） | `cpal` | Apache-2.0 | Windows 默认 WASAPI；**当前 WASAPI host 未暴露独占模式**（源码未见 `AUDCLNT_SHAREMODE_EXCLUSIVE`），做独占更推荐 `wasapi` crate；ASIO feature 需 ASIO SDK + LLVM/Clang，实验 `asio-new` 要求 Rust 1.100 |
| 共享兜底重采样 | `rubato` | MIT | 仅在共享模式与源采样率不一致时使用；独占不做 SRC |
| 环形缓冲 | `ringbuf` 或自写无锁环 | MIT/Apache | 解码线程 → 音频回调线程 |
| 标签/封面/歌词 | 现有 `lofty` + 现有 LRC 解析 | — | 已有 |
| ASIO | `asio-sys` / `cpal asio` | 绑定 MIT/Apache，SDK 专有 | 需要 ASIO SDK，不能随 AGPL 仓库分发 → **首期不做，留可选 feature** |

## 二、技术要点

### 输出与 bit-perfect
- **WASAPI 独占**：`AUDCLNT_SHAREMODE_EXCLUSIVE` + 事件驱动，按曲目源采样率/位深（及设备支持格式）打开设备；先探测设备支持的格式，不支持则降级并**在 UI 标注“已处理”**。
- **WASAPI 共享兜底**：必须匹配系统 mix format；采样率/声道/位深不同时做 SRC/声道映射/dither，并显式标注（不偷偷处理）。
- **音量语义**：独占 bit-perfect 下不做应用内数字音量（或明确提示“已破坏 bit-perfect”）；音量交给设备/系统硬件音量。
- **格式/信号路径状态**：把“源格式 → 是否重采样/位深转换/声道映射 → 输出格式 → 是否 bit-perfect”做成状态数据（UI 可展示），这是新项目（Arietta/CamelPlayer）最有价值的交互点。
- **回退与设备事件**：独占失败 → 共享；设备被占用/拔出/默认设备切换 → 暂停并重建流；热插拔通知用 `wasapi` crate 自带能力。
- **延迟/时钟**：低速缓冲、解码线程与回调解耦、无锁环；回调线程用 Win32 MMCSS（Pro Audio）提优先级；欠载时静音补零并计数，不阻塞回调。

### 解码与播放控制
- **seek**：依赖解码器 seek；seek 后清空环形缓冲并重置时钟。
- **gapless**：FLAC 无缝、MP3 LAME/Xing 头；队列预读下一曲。
- **状态机**：停止/播放/暂停/切歌/跳转/循环/随机/错误回退；UI 只发命令、收状态。
- **播放来源**：资料库（L1）尚未落地，播放器可先以文件/播放列表起步，后接资料库。
- **系统集成（P2 可选）**：SMTC 媒体键/任务栏缩略图控制、封面/歌词同步滚动。

## 三、明确不做（本期）

- DSP / EQ / 交叉喂 / 房间校正
- 可视化 / 频谱
- 上采样 / 交叉淡入淡出
- 实时响度归一化（L4 的响度只写标签，不实时处理）

## 四、待确认决策

1. **格式覆盖**：首期只做 symphonia 覆盖范围（FLAC/MP3/AAC/ALAC/WAV/Vorbis/Opus），还是必须支持 APE/WavPack/DSD（需额外解码器，DSD 还涉及 DoP/native ASIO 等）？
2. **独占模式音量**：固定满幅（只走硬件音量）还是允许数字音量并提示？
3. **ASIO**：确认首期不做、作为后续可选 feature？
4. **系统媒体控制（SMTC）** 是否进首期？
5. **播放来源**：是否等资料库 L1 完成再动播放器，还是先以文件/播放列表起步？

## 五、推进阶段（建议，待排期）

1. **P0 技术验证**：symphonia 解码矩阵（FLAC/ALAC/MP3/AAC/M4A）；windows-gnu 工具链下 `wasapi` crate 最小原型（枚举设备、独占/共享播放、44.1/48/96k 切换、独占失败回退共享、独占格式探测）；gapless/seek 验证；估算 `windows`/`wasapi` 引入后的二进制与构建影响。
2. **P1 最小播放器**：文件/队列播放；WASAPI 独占优先 + 共享兜底（含 SRC）；暂停/seek/切歌；音量策略；错误回退与状态展示（信号路径/bit-perfect 标注）；基础播放 UI（进度/封面/歌词）。
3. **P2 体验扩展**：gapless、设备热插拔/切换/默认设备跟随、SMTC 媒体键；APE/WavPack/DSD 评估；ASIO 可选 feature。

## 调研来源

- DeaDBeeF: <https://github.com/DeaDBeeF-Player/deadbeef>
- Strawberry: <https://github.com/strawberrymusicplayer/strawberry>
- mpv: <https://github.com/mpv-player/mpv>
- MusicPlayer2: <https://github.com/zhongyang219/MusicPlayer2>
- CamelPlayer: <https://github.com/pcjustin/CamelPlayer>
- Arietta: <https://github.com/ariettaplayer/arietta>
- HyperFidel: <https://github.com/wuuwuu26/HyperFidel>
- hifiplayer: <https://github.com/ashenjay/hifiplayer>
- AulumicNS: <https://github.com/AndyLubke/AulumicNS>
- purist: <https://github.com/billbishere/purist>
- aura-engine: <https://github.com/ToxaDev/aura-engine>
- wasapi crate: <https://github.com/HEnquist/wasapi-rs> / <https://crates.io/crates/wasapi>
- cpal: <https://github.com/RustAudio/cpal>
- symphonia: <https://github.com/pdeljanov/Symphonia>
- rubato: <https://github.com/HEnquist/rubato>
