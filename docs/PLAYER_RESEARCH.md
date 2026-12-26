# 本地高保真播放调研记录

> 目的：为 reprise 的本地播放器（远期工程，用户为 hifi 爱好者、日常 foobar2000）确定「最纯粹的高保真播放」内核、开源参照与依赖选型。
> 范围：**P0/P1** 只做 bit-perfect 直通播放所需的最小集合，不做 DSP、可视化、上采样（upsampling）、交叉淡入淡出、实时响度处理；后续阶段（数字音量、ReplayGain、EQ、淡入淡出、重采样、DSD/ASIO/升频）的分期见「三、明确不做（本期）」下的协调说明。
> 状态：调研结论已整理（含专业音频软件参考与 P0 验收清单）；**播放部分的规范性要求见 `PLAYER_SPEC.md`**（冲突时以 spec 为准）。技术验证（P0）与排期待定。进度与阶段见 `../TODO.md` 的「后续可选」。
> 原则：以下项目仅作公开设计与行为参照，不复制源码；若后续借鉴代码，需逐一核对许可证与 AGPL-3.0 的兼容性。

## 结论摘要

最纯粹的播放 = **解码 → 缓冲/时钟 → 输出设备 → 播放状态机 → 基础 UI**，并非“引入一个音频后端”就够：

- **输出端**：`WASAPI 独占` 优先 + `WASAPI 共享` 兜底；`ASIO` 可选、首期不做（ASIO SDK 自 2025-10 起双许可：Steinberg 专有协议 **或 GPLv3**；GPLv3 选项与 AGPL-3.0 兼容，可随仓库分发，但构建需 LLVM/Clang + C++ 工具链、且需真 ASIO 驱动验证，故后置）。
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
| ASIO | `asio-sys` / `cpal asio` | 绑定 MIT/Apache；SDK 双许可（Steinberg 专有 或 GPLv3） | SDK 自 2025-10 起提供 GPLv3 选项，可与 AGPL-3.0 组合（GPLv3 §13）；专有选项须签协议且禁再分发 SDK。`asio-sys` 构建时自动下载 SDK（或 `CPAL_ASIO_DIR`），需 LLVM/Clang + C++ 编译 → **首期不做，留可选 feature（现排期见 TODO.md ASIO A1–A4）** |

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

> 协调说明：以上是 **P0/P1 本期**范围。后续已确认方向（仅在基础链路稳定后推进）：先立住「源 PCM → 可选处理链 → 输出格式」的结构与 bit-perfect 标志，再做数字音量 / ReplayGain → EQ / 淡入淡出 / 重采样 → 播放 UI（歌词滚动）→ DSD / ASIO / 升频。**任何处理启用时必须刷新信号路径状态并取消 bit-perfect 标注**，共享模式兜底与 SRC 不能被包装成 bit-perfect。

## 四、已定决策（规范性条款见 `PLAYER_SPEC.md`）

1. **格式覆盖**：P0/P1 覆盖 symphonia 的 FLAC/ALAC/WAV/MP3/AAC(M4A)/Vorbis/Opus；32-bit 整数作为一等格式；APE/WavPack/DSD 后置。
2. **独占模式音量**：默认满幅（unity）；应用内数字音量全局持久化，独占下 != 满幅即标记处理并取消 bit-perfect；共享模式允许数字音量。
3. **ASIO**：首期不做，后续可选（已排期：TODO.md ASIO A1–A4）；SDK 按双许可（GPLv3 选项）处理，ASIO 配置页使用官方原样 logo（遵守 Usage Guidelines，不用于产品名）。
4. **SMTC**：后置，不进首期。
5. **播放来源**：本地文件/队列起步（资料库 L4 已完成，后续接入）；P0 先做内核纯逻辑。
6. **bit-perfect 口径**：独占 + 无损整数 PCM（或原样 f32）+ 采样率/样本类型/有效位深/声道布局完全一致 + 无任何处理；16-bit 源上 24/32-bit 输出不算；有损源与共享模式永不 bit-perfect。由信号路径状态推导，不手设。
7. **失焦/暂停/关闭释放**：播放中失焦永不释放；暂停必须释放设备（恢复时重新申请）；停止/播完/关闭必须释放；设备丢失转暂停并显式报错，不自动改投设备。
8. **设备选择**：显式选择并持久化，不跟随 Windows 默认输出设备切换（首次运行可用默认设备作初始值）；选中设备不可用时报错，不静默替换。
9. **回环验证**：硬件数字回环作为 spec 的硬件验收项（`SP-ACC-HW-07`），软件层自检与 Mock 验收在公司完成。

## 五、推进阶段（建议，待排期）

1. **P0 技术验证**：symphonia 解码矩阵（FLAC/ALAC/MP3/AAC/M4A）；windows-gnu 工具链下 `wasapi` crate 最小原型（枚举设备、独占/共享播放、44.1/48/96k 切换、独占失败回退共享、独占格式探测）；gapless/seek 验证；估算 `windows`/`wasapi` 引入后的二进制与构建影响。
2. **P1 最小播放器**：文件/队列播放；WASAPI 独占优先 + 共享兜底（含 SRC）；暂停/seek/切歌；音量策略；错误回退与状态展示（信号路径/bit-perfect 标注）；基础播放 UI（进度/封面/歌词）。
3. **P2 体验扩展**：gapless、设备热插拔/切换/默认设备跟随、SMTC 媒体键；APE/WavPack/DSD 评估；ASIO 可选 feature。

## 六、专业音频软件参考

> 专业 DAW 几乎全闭源，且目标是“低延迟录混 + 插件 + 内部延迟补偿”，**不追求 bit-perfect**；我们只借鉴它们的**工程可靠性**：实时线程模型、缓冲/时钟、设备生命周期、错误恢复与诊断。开源实现只照行为重写，不复制源码。

### 1. 闭源 DAW / 专业软件（行为与设计理念）

| 软件 | 值得借鉴 | 不照搬 |
| --- | --- | --- |
| **REAPER** | 以声卡回调驱动的处理循环；按轨道并行处理、anticipative FX（提前预渲染不依赖实时输入的部分）、PDC（插件延迟补偿）；公开的 Internals 文档把线程/回调/缓冲语义讲得清楚 | 插件图、预读调度、多轨；我们无插件、无输入 |
| **Ableton Live** | 端到端设置模型清晰：Windows 上 buffer 由 ASIO 控制面板设定、建议 2 的幂（32–2048）；官方故障排查围绕 buffer/dropout/驱动 | ASIO 中心 + 实时录音监听 |
| **Bitwig Studio** | 应用、音频引擎、插件分线程/可分进程隔离；引擎崩溃可重载而不拖垮应用；项目后台加载 | 插件沙箱、进程池规模 |
| **Cubase / Nuendo** | Audio Performance Monitor 区分**实时路径**与**预取路径**（ASIO-Guard）负载，单独显示 Peak；过载指示器在“负载 >100% 或内部检测到处理延迟过高而重启引擎”时亮起；Dropout 列表定位到曲目并给处置建议 | 双缓冲预取（录混场景）；我们只有单路播放，不需要 |
| **Studio One** | Dropout Protection 与动态延迟补偿；高保护档位会让电平/频谱等仪表刷新变慢，但音频时序不受影响——**延迟/诊断语义要显式区分** | DAW 级延迟补偿、低延迟监听路径 |
| **Pro Tools** | "Playback Engine" + "H/W Buffer Size" 是显式产品概念；启动时按住 N 可先选引擎再开项目——设备/引擎/缓冲配置是一等公民 | 专有硬件/HDX 生态 |

### 2. 可读源码 / 官方语义（可直接对照）

- **Ardour**（GPLv2+）：三线程模型——UI 线程、JACK 实时回调线程、butler（磁盘 I/O 与非实时 transport 工作）。UI 的 `Session::request_*` 进 immediate event list，实时回调**在开头**取事件只做最小实时部分，其余记 `post_transport_work` bitset 交 butler；xrun 有专门处理路径；延迟校准用 `jack_delay` 类方法实测。→ 对映我们的“UI 命令 → 音频线程最小处理 → 非实时工作下沉”。
- **JUCE**（`AudioDeviceManager`/`AudioIODevice`）：`open()` 返回错误字符串、`getLastError()`、运行时 `audioDeviceError()` 回调、设备列表变更监听、失败可回退默认设备；`isOpen()/isPlaying()` 明确提示“设备可能自行关闭/停止”，要求调用方防御；`CallbackMaxSizeEnforcer` 防御回调块长超出预期。→ 设备生命周期 API 与失败回退的直接参照；其回调内用锁的做法**不要照抄**。
- **CamillaDSP**（GPL-3.0，与 AGPL-3.0 兼容，但只照行为重写）——作者即 `wasapi` crate 作者，`wasapi_backend/device.rs` 是最贴近我们技术栈的行为样本：
  - 事件/轮询 × 共享/独占 四种 `StreamMode`；独占事件周期用 `calculate_aligned_period_near(def_time, 128)` 向设备周期对齐；共享用 `8 × def_time` 缓冲。
  - 按微软推荐的顺序：**先预填首个缓冲，再 `start_stream`**；随后每轮都先等事件（或轮询 sleep）再写。
  - 独占事件模式下 `get_available_space_in_frames` 恒为整块——**不等事件就写会覆盖硬件正在读的缓冲**（源码注释明确指出）。
  - 欠载不是错误：补零、计数、转告警；数据恢复时插入 `target_level` 帧静音再继续，状态标记 running/starting/started。
  - 会话断开回调按原因分类（`FormatChanged` → 需重新协商，其它 → Error）并上报给外层重建。
  - 回调线程尝试提实时优先级，失败只告警并降级继续。
- **mpv `ao_wasapi`**（GPLv2+）：
  - 独占探测：`IsFormatSupported(EXCLUSIVE)` 逐个尝试（含 PCM 采样格式/声道搜索）；非 PCM（直通）/DoP 强制独占，**DoP 必须按请求采样率位精确播放，不做回退**。
  - 共享探测：`GetMixFormat` → `IsFormatSupported(SHARED)`；`S_FALSE` 用 closest match，失败最终回退 mix format。
  - `IMMNotificationClient`：热插拔/设备移除/禁用 → `ao_request_reload`；默认设备变化仅在用户未固定设备时跟随；`PKEY_AudioEngine_DeviceFormat` 变化也触发 reload。
  - 已知教训：设备消失后回归不自动恢复（issue #18823）；reload 到 null 每次丢约 0.2s 缓冲、多次 reload 造成音画失步（#8096 设备失效后选中错误设备/`AUDCLNT_E_DEVICE_INVALIDATED`）→ **恢复必须是一等状态机，不能只靠无脑 reload**。
- **WASAPI 官方语义**（Microsoft Learn，实现与验收须逐条核对）：
  - 独占事件模式：`hnsPeriodicity == hnsBufferDuration != 0`，分配**两个**缓冲乒乓切换；每次事件必须写入**整个**缓冲（`GetBuffer` 请求的包长必须等于缓冲大小），无需查 `GetCurrentPadding`。
  - 共享事件模式：`hnsPeriodicity = hnsBufferDuration = 0`，仍按 `GetCurrentPadding` 决定写入量。
  - `IsFormatSupported(EXCLUSIVE)` 只返回 `S_OK` 或 `AUDCLNT_E_UNSUPPORTED_FORMAT`，`ppClosestMatch` 必须为 `NULL`；共享模式返回 `S_FALSE` 时给出 closest match。
  - 单/双声道 PCM 要分别用独立 `WAVEFORMATEX` 和 `WAVEFORMATEXTENSIBLE` 各测一次（部分驱动只认其一）；24-bit 通常以 32-bit 容器 + 24 valid bits 描述。
  - 独占端点会**独占设备并静音系统声音**；用户可在设备属性禁用独占；微软要求提供可见的共享回退，并建议不在前台/不流式时释放设备。
  - 关键错误码：`AUDCLNT_E_DEVICE_IN_USE`、`AUDCLNT_E_UNSUPPORTED_FORMAT`、`AUDCLNT_E_DEVICE_INVALIDATED`、`AUDCLNT_E_SERVICE_NOT_RUNNING`、`AUDCLNT_E_RESOURCES_INVALIDATED`。
- **MMCSS**：音频回调线程用 `AvSetMmThreadCharacteristics("Pro Audio")`（High 类优先级 23–26），停止时 `AvRevert...`；失败降级但不阻塞播放。WASAPI 自身也会对驱动传输线程注册 MMCSS（设备周期 <10ms 用 "Pro Audio"，≥10ms 用 "Audio"）。
- **无锁/实时安全共识**（Ardour、JUCE 警告、REAPER、Bitwig、CamillaDSP 及若干开源音频架构文档）：消息进音频线程走无锁 SPSC 环或有界队列；音频线程零分配、零锁、零 I/O、零格式化日志；参数/图切换用不可变快照；transport 是唯一时间源；实时线程绝不等待非实时线程。

### 3. 引擎不变量（提炼，按重要性）

1. **实时回调只搬 PCM**：解码在独立线程；回调内不做分配/锁/文件/标签解析/日志格式化/UI 唤醒以外的阻塞操作。
2. **单一时钟与单向控制流**：播放位置只在音频侧推进；UI 只发命令、收状态快照；实时回调不反向调用业务代码。
3. **有界无锁缓冲 + 显式水位**：解码线程维护目标水位；低水位预取下一曲（gapless）；seek/切歌用 generation/epoch 原子失效旧数据，不靠“清空时加锁”。
4. **欠载可观测且不致命**：欠载补静音、计数、发诊断事件；独占事件模式每次写满整块；恢复后按目标水位重新填充（可插静音对齐）。
5. **固定启停顺序**：预填首块 → `start_stream` → 等事件；停止时先 `stop_stream`，在回调外释放资源；设备对象的关闭不与回调并发。
6. **设备生命周期显式状态机**：`Closed → Opening → Playing → Paused → Stopping → Error → Recovering`；所有错误有分类（不可用/被占用/格式不支持/设备失效/服务停止）和确定的下一步；不在回调里重建设备。
7. **格式协商是显式状态**：独占先按源采样率/位深/声道探测；失败按预定义降级链（位深 → 采样率 → 共享+Src）并**在信号路径中标注 processed 及原因**，不静默处理。
8. **设备事件走队列**：热插拔/移除/禁用/默认设备变化/端点格式变化只投递事件，由控制线程处理；用户固定设备时不跟随默认设备；设备回归必须能自动恢复（吸取 mpv #18823/#8096 教训）。
9. **bit-perfect 由状态推导**：输出模式（独占）+ 采样率与位深匹配 + 无任何处理/淡变/归一化 + 未回退共享，全部满足才亮；有损源、>24-bit、多声道、lossy 解码后 PCM 的展示口径由决策 6 定。
10. **实时优先级尽最大努力**：回调线程注册 MMCSS "Pro Audio"；失败降级；优先级不替代“回调里不干重活”。
11. **诊断可复现**：启动与每次重建记录端点、格式、共享/独占、周期/缓冲、回退原因；暴露欠载/重开计数，供日志与后续 UI 诊断面板使用。

## 七、P0 验收清单（可验证）

> 目标：P0 技术验证以“能跑 + 能证明”为标准；硬件回环项单独记录。下列每条都应有对应测试或运行日志证据。

**A. 构建与依赖**
- [ ] `wasapi` crate + `symphonia` 在 `stable-x86_64-pc-windows-gnu` 下可编译；最小原型可运行。
- [ ] 记录引入后二进制体积与构建时间增量。

**B. 解码矩阵**
- [ ] symphonia 解码 FLAC / ALAC / MP3 / AAC / M4A / WAV，校验样本数与时长。
- [ ] 有损源（MP3/AAC）明确走“解码后 PCM → 输出”，在状态中标注源为有损。

**C. 设备枚举与格式探测**
- [ ] 枚举 render 端点，打印默认设备与用户固定设备。
- [ ] 对 44.1 / 48 / 96kHz × 16-bit / 24-in-32 调 `IsFormatSupported(EXCLUSIVE)`（单/双声道各测 `WAVEFORMATEX` 与 `WAVEFORMATEXTENSIBLE`），产出设备能力矩阵日志。

**D. 独占播放**
- [ ] 44.1k / 48k / 96k 源自动按源采样率重开设备并正常出声；DAC 采样率指示随曲目变化（硬件可见时记录）。
- [ ] 独占事件驱动参数符合官方要求（`hnsPeriodicity == hnsBufferDuration != 0`；共享事件两者为 0）；播放期间系统提示音被静音（证明独占生效）。
- [ ] 独占不支持该格式时不静默降级：按降级链处理并在状态中标明 processed 与原因。

**E. 回退与错误恢复**
- [ ] 设备被占用（`AUDCLNT_E_DEVICE_IN_USE` 或实际抢占）→ 自动回退共享并标注。
- [ ] 用户在设备属性取消“允许独占” → 明确提示并回退共享。
- [ ] 播放中拔出/禁用/启用设备 → 状态机进入可恢复错误并自动恢复播放（不依赖手动切歌）。
- [ ] 回调内无阻塞：人为压测（单核占满）时欠载被计数且不崩溃、不卡死。

**F. 控制与缓冲**
- [ ] 播放中连续切歌 / seek / 暂停恢复 50 次无崩溃、无卡死、无旧数据串播；seek 后时钟与缓冲一致。
- [ ] 独占事件模式下确认每次事件写满整块缓冲（对照 CamillaDSP 注释与微软文档）。

**G. bit-perfect 证明**
- [ ] 软件层：输出前字节流与解码 PCM 逐字节一致（16/24-in-32 补位规则明确）；状态快照能回答“当前是否 bit-perfect、为何不是”。
- [ ] 硬件层（可选/记录）：使用已知图样测试文件（如 S/PDIF 位精确样张、997Hz -6dBFS 测试音）经数字回环录制，对齐后与原文件相减全零；注意 **WASAPI loopback capture API 看不到独占流**，必须用硬件数字回环。

**H. 可观测性**
- [ ] 日志/控制台可打印信号路径：源格式 → 处理 → 输出格式 → 共享/独占 → 是否 bit-perfect；设备重建记录原因。

## P0 格式验证

工作区锁定 Symphonia 0.5.5。样本入库，复跑用 `cargo test -p reprise-runtime --test player_formats --locked`。生成脚本使用 Python 和 FFmpeg 9.0.2，运行 Rust 测试只需仓库中的样本。

| 样本 | 结果 |
| --- | --- |
| 32-bit FLAC（FFmpeg，单声道） | 帧头显式使用 32-bit 码 7。Symphonia 将该码视为保留值，探测到文件末尾后返回 `UnexpectedEof`。 |
| 32-bit ALAC（合成 CAF，单声道） | escape 帧逐样本一致，含正负满幅与最低位。压缩帧及 M4A 容器留待验证。 |
| Ogg Opus | 能识别轨道，默认编解码器注册表没有 Opus 解码器。 |
| MP3（LAME，Xing/LAME 信息） | 启用 `enable_gapless` 后，解码器裁切首尾并产出源音频的全部 5,000 帧。 |
| AAC/M4A（FFmpeg） | 两种 `enable_gapless` 设置均产出 6,144 帧，包的裁切计数均为零，源音频为 5,000 帧。 |

## P0 Windows 验证

用 `cargo run -p reprise-runtime --example wasapi_probe --locked -- --list` 枚举活动播放端点，再将 `--list` 换为 `'<端点 ID>' <采样率> <位深>` 运行测试。Windows GNU 构建需要 PATH 上的 `dlltool.exe`，实测将本机 WinLibs 的 `mingw64\bin` 加入当前 shell 的 PATH 即可。

探针使用静音双声道 PCM，按指定格式协商，预填后启动，按事件提交整块，并用 `IAudioClock` 检查设备进度。每次成功启动后都停止并释放流，再对同一端点重做一次。

| 扬声器（High Definition Audio Device） | 实测 |
| --- | --- |
| 44.1 kHz / 16-bit | 两次独占打开均成功，缓冲 416 帧，整块写入与时钟前进通过。 |
| 48 kHz / 24-in-32 | 两次独占打开均成功，缓冲 480 帧，整块写入与时钟前进通过。 |
| 96 kHz / 16、24、32-bit，48 kHz / 32-bit | 格式探测返回 `AUDCLNT_E_UNSUPPORTED_FORMAT`。 |

共享回退、暂停时钟到曲目帧的映射和硬件数字回环由后续播放器验收覆盖。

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
- WASAPI Exclusive-Mode Streams: <https://learn.microsoft.com/en-us/windows/win32/coreaudio/exclusive-mode-streams>
- WASAPI Device Formats: <https://learn.microsoft.com/en-us/windows/win32/coreaudio/device-formats>
- IAudioClient::IsFormatSupported: <https://learn.microsoft.com/en-us/windows/win32/api/audioclient/nf-audioclient-iaudioclient-isformatsupported>
- IAudioClient::Initialize: <https://learn.microsoft.com/en-us/windows/win32/api/audioclient/nf-audioclient-iaudioclient-initialize>
- RenderExclusiveEventDriven 示例: <https://learn.microsoft.com/en-us/windows/win32/coreaudio/renderexclusiveeventdriven>
- MMCSS: <https://learn.microsoft.com/en-us/windows/win32/procthread/multimedia-class-scheduler-service> / <https://learn.microsoft.com/en-us/windows/win32/api/avrt/nf-avrt-avsetmmthreadcharacteristicsw>
- mpv ao_wasapi: <https://github.com/mpv-player/mpv/tree/master/audio/out>（`ao_wasapi_utils.c`、`ao_wasapi_changenotify.c`）；问题 #18823、#8096
- CamillaDSP WASAPI 后端: <https://github.com/HEnquist/camilladsp/blob/master/backend_wasapi.md> / <https://docs.rs/camilladsp/latest/src/camilladsp/wasapi_backend/device.rs.html>
- Ardour: 延迟校准 <https://manual.ardour.org/synchronization/latency-and-latency-compensation/>；源码 `libs/ardour/audioengine.cc`；三线程说明见 Ardour 源码树 `transport_threading` 文档
- JUCE AudioIODevice / AudioDeviceManager: <https://docs.juce.com/master/classjuce_1_1AudioIODevice.html> / <https://github.com/juce-framework/JUCE/blob/master/modules/juce_audio_devices/audio_io/juce_AudioDeviceManager.cpp>
- REAPER Internals（helgoboss/helgobox wiki）
- Cubase Audio Performance Monitor: <https://helpcenter.steinberg.de/hc/en-us/articles/4454943549330-New-Audio-Performance-Monitor-in-Cubase-14-Nuendo-14>
- Studio One Dropout Protection FAQ: <https://support.presonus.com/hc/en-us/articles/29974185073293-Studio-One-Pro-7-Audio-Dropout-Protection-and-Low-Latency-Monitoring-FAQ>
- Bitwig “Modern Foundations” 官方文章（bitwig.com）
- Pro Tools “Playback Engine” 设置（Avid Knowledge Base）
- bit-perfect 测试样张/方法: <https://github.com/jwhitham/spdif-bit-exactness-tools> / <https://trueres.io/bit-perfect-test> / <https://sanchezfauste.com/fauste-player/guide/bit-perfect.html>
- ASIO SDK 开源许可变体（GPLv3 双许可）: <https://www.steinberg.net/developers/asiosdk-open/> / <https://github.com/audiosdk/asio>
- cpal asio-sys 构建方式: <https://github.com/RustAudio/cpal/tree/master/asio-sys>
