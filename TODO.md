# reprise 待办（TODO）

> 进度与范围的唯一未完成清单；已完成阶段、模块、测试数量与验收细节见 `DONE.md`。
> 推进方式：按阶段推进，做完一项勾一项，验证通过后移入 `DONE.md` 并单独提交。
> 最终形态：CLI（agent 友好）+ GPUI 桌面应用，两者共用同一套业务库。

已定技术决策：
- 预取并发：`std::thread::scope` + `mpsc`（零新依赖，精确控制 concurrency）；
- CLI：`clap`（derive 风格）；
- `device_admin.py`：先盘点与 reprise-auth 的重叠，只移植差量；
- radio（`radio.py`/`run_radio`/双轨 mux）：降为后续可选，不进当前排期（见「远期可选」）。

## 本地播放器

- [ ] **P1 播放器剩余验收矩阵**：完成其余验收矩阵，含实际设备失效及恢复、96 kHz/32 位 DAC 指示、系统提示音与失焦行为、硬件数字回环。逐项结果见 `docs/PLAYER_SPEC.md`；已落地部分见 `DONE.md`。
- P2 体验扩展（ReplayGain 播放接入/设置页 UI/侧栏监控）已完成，见 `DONE.md`；其他处理与后端按 SP-EXT 单独评估。

### DSD 直通（SP-DSD，不做软解；D1–D4 已完成，见 DONE.md）

- [x] **D4 native DSD**：随 ASIO 输出后端（ASIO 2.2 DSD extension）实施完成，见下方 A3 与 `DONE.md`。
- 本机 `YULONG Audio DSD DAC` 已验收真实 DoP/native DSD 播放与 seek（见下方 A4）；DAC 面板 DSD 指示灯与设备失效恢复仍待补验（SP-DSD-08）。

### ASIO 输出后端（SP-EXT-02；含 D4 native DSD；A1–A4 软件部分已完成，见 DONE.md）

- [x] **A1 SDK 与构建**：vendored `third_party/asio-sdk`（GPLv3，与 AGPL-3.0 兼容）+ 自研最小 FFI（`asio_ffi.rs` + C++ shim，`cc` 编译，不引 bindgen/LLVM）；`asio` 为默认关闭的可选 feature，GUI/CLI 默认开启；不自动下载 SDK。
- [x] **A2 后端驱动**：`player/asio.rs` 与 WASAPI 并列的 `RenderStream` 实现：驱动枚举/加载、采样率/缓冲协商、bufferSwitch 回调/时钟、欠载计数、设备失效；全局单驱动租约。
- [x] **A3 D4 native DSD**：`kAsioSetIoFormat(kASIODSDFormat)` 接入 DSF/DFF 1=+1 直通（`dsd/native.rs`）；`dsd_mode = native` 开放；失败报错不回退；DoP 可走 WASAPI 独占或 ASIO（均判 bit-perfect）。
- [x] **A4 设置页**：GUI 端点下拉合并 ASIO 设备（`asio:<id>`）+ 官方 logo（原样、不用于产品名）+ ASIO 控制面板入口（先停播放）；DSD 模式 native/native 切换（无 ASIO 时置灰）。
- [x] **A4 硬件验收**：本机 `YULONG Audio DSD DAC` 真机已验收 PCM/DoP/native DSD 播放与多位置 seek（`underruns=0`、`error=None`，用户确认破音消失）；`DSD 转码器 (DoP/Native)` 同样通过播放/seek 探针；`player_p0::asio_gui_playback_smoke` 两驱动通过。设备失效恢复仍并入 P1 验收矩阵。

### 明日待办（输出链路复审 + 全屏 HiDPI 打磨）

- [x] **输出链路全面复审（绝对高保真）**：已逐项复审解码 → 缓冲/时钟 → 增益/音量 → 输出编码（WASAPI/ASIO、PCM/DoP/native DSD）与错误路径，并修复 DoP 标记二次移位、跨块通道错位、ASIO 原地 seek、DoP-over-ASIO 位精确判定、DoP 能量统计等问题（见 `DONE.md`「ASIO 音质与 DSD seek 修复」）。
- [x] **全屏播放 `□` 改回单击**：已实现（顶部拖拽条 `.right(px(132.0))`，不遮挡标题栏按钮）。
- [x] **全屏播放 HiDPI（4K）布局打磨**（已实现，待 1080p/4K 视觉复验）：
  - 字体随视口高度缩放（`ui = (viewport_height / 1080).clamp(1.0, 3.0)`），行高/封面/边距/控件同步缩放；
  - 进度条长度与专辑封面宽度一致；
  - 封面最大显示尺寸已增大；左侧 45% / 右侧 55% 分栏、10 层前缀羽化过渡。
  - **设计参考（视觉复验时对照）**：真正的 Apple Music（用户有账号与订阅）在 **4K 与 1080p**（本机两块显示器，最常见的两种 DPI）下的**正常窗口**与**全屏**截图，作为版式/字号/比例基准。

### 暂不做（已记录，待后续排期）

- [ ] **SP-SIG-05 标签口径待定**：`docs/PLAYER_SPEC.md` 的 SP-SIG-02(5) / SP-SIG-05(2) 要求「整数源容器比特宽度必须等于有效位深」，即 16-bit 源装进 24/32-bit ASIO 容器一律标 `BitDepthConverted`、不算 bit-perfect；但物理上左对齐零扩展数值无损。当前 `OutputPath::bit_perfect()` 未按容器位宽判定（不做 bit-perfect UI 显示）；ASIO 侧已补齐 `output_valid_bits` / `bound_channels` / `device_channels` 与 `ReplayGainApplied` 原因（真正丢精度仍报 `BitDepthConverted`，而 `pcm_type_supported` 已在开流时拒绝源位深 > 驱动有效位）。待定口径：A 严格按规格 / B 按物理零改动放宽并修订 SPEC / C 双层口径（bit-perfect 严格 + 独立「数值无损」指示）。
- [ ] **输出起始通道偏移 UI**（SP-EXT-02）：部分 ASIO 驱动按通道块输出（如仅 1/2 声道设备起始通道为 2/3 / 3/4），需要可配置起始通道；当前按驱动报告的前 N 个通道绑定。
- [ ] **Atmos / 高度与对象声道**：E-AC-3 JOC、Dolby MAT、5.1.4 / 7.1.4 及以上布局暂不支持；当前只做 1–8 声道标准平面布局 PCM（`0x73F` mask 子集）与 ATSC Lo/Ro 自动下混，见 `DONE.md` 最新条目。
- [ ] **DSD 多声道下混**：需 DSD→PCM 软解与 ΔΣ 重调制，与 SP-DSD「不做软解、纯直通」冲突，暂不实施。
- [ ] **硬件数字回环验收（HW-07）**：用户已决定不做（数字输出按「肯定没问题」处理，且本机无数字输入捕捉设备）；P1 其余项（设备失效恢复、DAC DSD 指示灯、96 kHz/32 位指示、系统提示音与失焦行为）仍待补验。

## 文档与发版

- [x] 中/en README（`README.md` / `README.en.md`）：顶部横版带字 logo + 一句话定位 + 徽章、上游解码库与 GD Studio 致谢、三核心功能与格式支持表、截图画廊（首页/资料库分中英版、全屏播放共用）、快速开始、许可与第三方声明；截图统一存放 `docs/screenshots/`。
- [x] 发版 v0.3.0：`scripts/release.ps1` 打包 `dist/reprise-windows-x64.zip`（SHA-256 `a0947ec21d399da19f9925f1ec3ddb1eae7e969790823aab847493077059cf5e`），已 push main / tag 并创建 GitHub Release。

## 本地资料库

- [ ] 暂缓/低价值：`REPLAYGAIN_REFERENCE_LOUDNESS` 标签（lofty 不支持自定义键）、显式专辑分组键（同上）、歌词编辑、冲突检测/备份/局部刷新（已确认全局增量重扫足够）、歌词正文检索（只做元数据；歌词展示/全屏歌词已完成，见 `DONE.md`）。
- [ ] 暂缓：重复检测（仅能抓字节完全相同副本，标签改动/换格式抓不到，价值低）。
- 已完成 L1–L4、6 条设计决策与多格式样本验证等见 `DONE.md`。

## 全屏播放与歌词

### 歌词后续（非阻塞，待评估/排期）
- [x] 翻译/音译多行换行（已按可用宽度预拆行，见 `DONE.md`）
- [x] 动态行高过渡（按每行 focus 平滑插值行高并重算滚动目标/点击命中，见 `DONE.md`）
- [ ] Ruby / 注音排版（主文字与注音分离定位；需自行处理换行/缩放）
- [ ] 逐词/逐字辉光近似、非焦点行景深模糊近似（GPUI 无 shader/blur；仅低性价比近似，暂缓）
- [x] Qobuz 歌词请求接入（`/track/get?extra=lyrics`，写 `.lrc`，见 `DONE.md`）

### 背景 B3：性能与可选增强（后续，B1+B2 已完成，见 `DONE.md`）
- [x] 全屏背景按 AMLL IsolationRenderer 着色器 CPU 移植（lightWave + 音频能量律动；已移除自定义噪点/色斑，见 `DONE.md`）
- [ ] 若需要 AMLL 默认 MeshGradientRenderer 的 GPU 网格变形质感：独立评估 wgpu/D3D11 子渲染层或修改 GPUI 渲染器（高成本，非首期目标）
- [ ] 相关设置：背景动效开关/强度（低优先，等效果稳定后再加）

## 远期可选（不进当前排期）

- [ ] **Apple Music 正式目录 API 搜索（远期）**：把 Apple 搜索主路径从 iTunes Search API 迁到 `amp-api.music.apple.com/v1/catalog/{storefront}/search`（MusicKit/Apple Music API，需 developer token，可选 media-user-token），补齐 storefront/语言、token 刷新与匿名 fallback，评估替换现有 iTunes `entity=song` 反推专辑补丁。
- [ ] **radio 功能**：`radio.py`（2243 行：station info/next tracks/play asset/cert/license）、`runtime.run_radio`（录制时长/track limit/变体列表/dry-run）、双轨 mux 录制路径。不阻塞 CLI 主路径；CLI 的 `radio` 子命令可后补。
- [ ] **高性能本地播放器（远期工程；评估见 `docs/PLAYER_RESEARCH.md`，规范见 `docs/PLAYER_SPEC.md`）**：用户是 hifi 爱好者（日常用 foobar2000，闭源）。定位：要做就做得性能比肩 foobar2000/JRiver 等闭源成熟软件——追求**性能 + 轻**（而非「随便做个 WASAPI + 系统声音」的播放器），**不需要生态**。范围收窄为最纯粹的高保真播放：不做 DSP/可视化/上采样；内核=解码（symphonia）→ 缓冲/时钟 → 输出（WASAPI 独占优先 + 共享兜底，ASIO 可选后置）+ 播放状态机 + 基础 UI。工作量巨大，仍未排期；规范性要求（决策/引擎不变量/验收矩阵）以 `docs/PLAYER_SPEC.md` 为准。
