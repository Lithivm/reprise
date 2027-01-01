# reprise 已完成档案（DONE）

> 已完成的模块、阶段、关键决策与验收记录（保留测试数量与真机结果）；未完成事项见 `TODO.md`，架构与依赖纪律见 `AGENTS.md`。

## 阶段 1–8：Apple Music 源与 GPUI 基础

- **reprise-crypto**：SPC v2/v3、CKC、Classic sinf2/VM、MP4/media/defrag、m3u8、pipeline、movieid/pyrandom、sbsync/kbsync、mux/mp4stream/alac_repair，MP4 freeform 标签原地 upsert；对照 hiro/kotone 向量与 fixture（mux 5、mp4stream 8、alac_repair 14、freeform_tag 7）。
- **阶段 1–2 认证**：ADI 原语与设备身份/GUID/密钥派生（对照 C++ oracle 与 fixture）；SAP canon/version/fra、SignIn/RFP/GrandSlam/Store、A1–A4 会话与设备档案；阶段 2 共 32 passed。
- **阶段 3–4 网络与取流**：`reprise-net` 的 http/pipeline/track/classic/dispatch/error；token/URL 模板与签名、区域路由、隐藏曲目/专辑/播放列表、资产续传与完整性校验；stage3 9 passed、stage4 12 passed、stage4b 8 passed。
- **阶段 5 上层编排**：run 会话、provider/dispatch、cli 模型、下载历史/manifest、m3u8 音频选择/alac 修复/mp4 标记、专辑/播放列表/艺人目录与并发控制、tag/pipeline；17 passed。
- **登录自举与并发**：`reprise login --email` 由用户亲自输密码与 2FA，写 device.json + session；重启登录自举（Emby 会话/设备供应串通），真实专辑 E2E 10/10 下载成功（215 MiB）；下载曲目并发恢复默认 4（panic 崩溃自动串行回退）。
- **阶段 6 CLI 配置**：clap derive 树、TOML 合并保留、i18n/en、设备/admin doctor、多源配置；14 passed。
- **阶段 7 GPUI 前置与桌面**：网络请求收口到 lib 层（16 passed）；GUI 搜索/下载/队列/账户/设备/日志/设置/更新、歌词面板/全屏播放、资料库、Windows 无框标题栏、进程内更新、托盘/标签/品牌资源。
- **阶段 8 集成收尾**：GUI 设置直连业务配置、凭证绑定统一、CLI 能力等价、agent 友好契约（结构化错误/schema/env/批量分页）与 `scripts/release.ps1` 打包脚本。

## 本地资料库（L1–L4）

> 调研见 `docs/LIBRARY_RESEARCH.md`，设计细节见 `docs/DESIGN.md`，剩余项见 `TODO.md`。

**决策**：文件系统为唯一事实来源，SQLite（`state/library.db`）仅作可重建缓存；纯 Rust + `lofty` + `rusqlite`(bundled)，不引 ffmpeg/图片缩放库；逻辑在 `reprise-runtime/src/library/`，CLI 不新增资料库命令。专辑键 `MBID > 规范化(albumartist/artist + album) > 非根父目录名`；封面手动 > 外置 > 内嵌（原图直显、内嵌提取按 hash 去重）；响度参考 foobar2000 行为（-18 LUFS、track+album、True Peak/防削波）。

- **落地口径**：单曲平铺在下载目录根、专辑落 `<下载目录>/<专辑名>/`；分组标签优先、非根子目录兜底；缺失文件只标记隐藏不硬删，区分根离线与文件删除；封面/歌词/响度记录来源与手动覆盖状态，封面优先级 手动 > 外置 > 内嵌；元数据写内嵌标签、封面/歌词写外置 sidecar（原子替换）；L1 单艺术家展示，schema 预留多艺术家/credits。
- **L1a 配置与数据层**：`[library] roots`、db schema（library_roots/albums/tracks、user_version 重建）、8 单测。
- **L1b 元数据与专辑归并**：lofty 字段与 MBID 回退、排序键；9 单测。
- **L1c 扫描器**：递归/白名单/增量跳过/缺失标记/根离线/进度取消/错误隔离；6 单测。
- **L1d 封面与歌词**：外置候选识别、内嵌提取去重、歌词侧车与内嵌歌词；4 单测 + 扫描集成。
- **L1e 查询 API**：专辑列表/详情/跨专辑搜索/统计/根状态；4 单测。
- **L1f–L1g GUI 与验收**：默认首页、根目录管理、专辑墙、搜索/排序/扫描、专辑详情；The Bends 12 首 M4A 实测 1 专辑/12 首/外置封面/无错误，二次全跳过，删库可重建，扫描不修改音乐文件。
- **L2 编辑**：单曲元数据双列编辑与原子替换、单曲/专辑封面替换、专辑菜单（回收站删除/打开位置）、曲目展开；冲突检测/备份/局部刷新/歌词编辑暂缓（见 `TODO.md`）。
- **L3 响度**：`symphonia` + `ebur128` + 自研多相插值 True Peak；ReplayGain 四件套 + 可选 R128（FLAC/Ogg/Opus）、预设响度、按曲并行（The Bends 12 首 ×4 15.7s→10.7s，×8 14.5s→10.9s，数值一致）；GUI 扫描弹窗/进度/结果/应用；播放端配置落 `[gui]`。
- **L4 后续**：`notify` 监听与 800ms 去抖增量刷新（2 单测）、`(file_size, mtime_ns)` 移动/重命名识别、未知专辑散曲汇聚与多选批量编辑、全库元数据检索、播放归一化纯函数（6 单测）。
- **验证**：FLAC/MP3/M4A(ALAC+AAC)/WAV 真实样本扫描、编辑往返、封面/ReplayGain/R128 写回、响度测量全通过；手工三态排序、搜索接入库层元数据检索完成。

## 多源扩展（网易云 + Qobuz）

> 调研见 `docs/MULTI_SOURCE.md` / `docs/ECOSYSTEM.md` / `docs/COMPARISON.md`；剩余项见 `TODO.md`。

**决策**：ureq 自实现（不引 tokio/reqwest），`lofty` 打标；Qobuz 无损账号制，网易云默认官方账号 + 免登录 GD Studio API（未登录默认勾选，CC BY-NC 4.0 非商用标注）；跨源搜索/命名模板/音质回退/完整性校验，不做 FLAC 转码/MCP/多流对冲。

- **M1 源抽象**：`Source` 枚举 + URL 分发 + `SourceTrack` 统一模型（5 单测）。
- **M2 本地缓存解密**：`reprise-crypto/src/chinese.rs`（NCM/KWM/KGM v3/KGE，8 单测 + 2 E2E）、`qmc.rs`（QQ QMC/KGM v5/KGG/MMKV 密钥库）+ `reprise decrypt --ekey/--keys-json/--mmkv`。
- **M3 Qobuz**：MD5 登录/会话、请求签名、搜索/专辑/曲目、getFileUrl + Range 续传 + 27→7→6→5 音质回退、lofty 打标/封面；CLI `qobuz login/search/album/track`；15 集成 + 9 单测 + 5 CLI E2E。
- **M4 网易云**：eapi 编解码、风控 UA/header/cookie/节流、QR/手机/cookie 登录、歌单/专辑/单曲/搜索、AIMD 并发 + Range 续传 + MD5 校验、lofty/LRC；CLI `netease login/search/playlist/album/song/logout`；6 引擎集成 + 4 CLI E2E + 单测。
- **M5 统一能力**：`reprise search` 跨源、`naming.rs` 命名模板、`--quality-priority` 回退、`reprise verify` 离线完整性校验。
- **GD Studio 取流源**：`sources/netease/gd.rs`（限流/退避/360s 缓存）、`ResolveSource`(auto/official/gd)、GUI 互斥选择与设置页下拉、CLI `--source`；mock 单测 + 集成测试。

## 本地播放器（P0–P2）

> 规范见 `docs/PLAYER_SPEC.md`，调研见 `docs/PLAYER_RESEARCH.md`；剩余验收项见 `TODO.md`。

- **P0 验证**：整数 WAV → 原值 PCM → Mock 端点（预填/暂停恢复/seek/尾帧排空）；5 个格式 fixture；WASAPI 探针（端点枚举/独占协商/事件整块写入/端点时钟/设备重开）。
- **P1 已落地**：逐包 PCM 解码与帧级定位（整数 WAV/24-in-32/f32/WAV/MP3 裁切）；单曲 WASAPI 引擎（有界环形缓冲、独占优先同端点共享回退、端点时钟、数字音量、暂停释放/恢复）；资料库入口与顶部播放条；设置页设备/模式选择；专辑顺播队列、添加/移除/重排/乱序/循环；同格式单流切换与不同格式重协商；端点移除/禁用/格式变更监听；AAC/M4A 裁切、32-bit ALAC 逐样本与 24-bit FLAC 定位；44.1k/16 与 48k/24-in-32 独占切换及满核压力；播放设置往返/损坏恢复、50 次定位与切歌流代次检查。
- **P2 体验扩展**：播放端 ReplayGain 逐帧应用（整数按有效位钳制/浮点 ±1、设置原子下发、同流切轨重算、`PlaybackSnapshot` 暴露生效 dB）；设置页 ReplayGain 分组（off/track/album、预增益 ±12 dB、防止削波）；侧栏纯文本状态区（Output/Source/Container/Codec/ReplayGain/Buffer/Underruns/Error + Downloads）；`cargo test -p reprise-runtime --lib playback::` 4/4。

## 全屏播放与歌词

- 播放栏封面悬浮入口进入全屏页；大封面/信息/控制/进度条/采样率与时间、`[`/`]` 微调歌词偏移（±50ms 持久化）。
- 多格式歌词模型（`reprise-runtime/src/lyrics.rs`）：TTML（逐词/翻译/音译/对唱/背景人声）、YRC、增强/普通 LRC、纯文本；侧车优先级 `.ttml→.yrc→.lrc→.txt` + 内嵌；Apple 写 `.ttml`、网易云写 `.yrc`/翻译/音译、Qobuz 写 `.lrc`（CLI `--no-lyrics`）。
- 全屏歌词（GPUI canvas）：左对齐换行/行平衡、逐词边界换行、24→34px 字号过渡与软边扫亮、逐词弹性缩放与长音上浮、非焦点行压暗/景深近似、多行副行与动态行高、弹簧居中滚动、间奏呼吸点、滚轮浏览 3 秒回归、点击行 seek、暂停停帧与布局缓存；真实 `Instant` 时差支持高刷（120Hz 实机未验证）。
- 播放队列浮层（参考 AMLL `NowPlaylistCard`）：50vh 面板、当前行高亮/播放指示、双击播放、悬浮上移/下移/移出、自动滚入可见、按乱序顺序展示。
- 其它：专辑详情批量选择/右键菜单/双击播放、播放控制循环，曲目并发默认 4；最大化 `□` 改单击（顶部拖拽条 `.right(px(132.0))`）；HiDPI 4K 布局按 `ui = (viewport_height/1080).clamp(1.0,3.0)` 缩放、进度条与封面等宽、45%/55% 分栏、10 层前缀羽化；待 1080p/4K 视觉复验（见 `TODO.md`）。

## 全屏背景（AMLL 参考，B1–B3）

> GPUI 0.3 无公开 shader/blur 后处理，采用纯 Rust CPU 实现；参照 AMLL `bg-render/palette`（MIT）。

- **B1 取色与异步**：`cover_visual.rs` 64×64 采样 → k-means/octree auto → 4 色 OkLab palette + 1000ms smoothstep 过渡、`overlay_alpha()` 保证白字对比度 ≥4.5；`CoverVisualCache` LRU 32 + in-flight 去重 + key 校验丢弃过期结果，首帧不阻塞 UI。
- **B2 动态构成**：`bg_isolation.rs` 按 AMLL IsolationEffect 逐像素渲染（4 色 OkLab 渐变 + 域扭曲 flow 噪声 + lightWave 曝光波纹），≤320×180 分条带并行转 BGRA；换歌 1000ms 过渡、无封面降级、暂停停帧。
- **B3 能量律动**：播放线程按输出 PCM RMS（起音 45ms/释放 220ms）写入 `PlaybackSnapshot.output_energy`，驱动渐变旋转/缩放与压暗，暂停平滑衰减。
- 验收：`bg_isolation` / `pcm_energy` 单测通过；换歌无闪跳、浅/深/高饱和封面文字可读、1080p 持续播放不显著掉帧、暂停停帧。

## DSD 直通与 ASIO 输出（D1–D4、A1–A4）

> 规范见 `docs/PLAYER_SPEC.md` SP-DSD / SP-EXT-02；ASIO SDK 2.3 vendored（GPLv3）+ 自研最小 FFI（`asio_ffi.rs` + `asio_shim.cpp`，`cc` 编译，不引 bindgen/LLVM，`asio` feature 默认关闭、GUI/CLI 默认开启、SDK 不自动下载）。

- **D1 容器**：`dsd/container.rs` 零依赖解析 DSF 1.01 / DSDIFF（MSB-first 1=+1、seek、DSD64–1024）与 `dsd/id3.rs`；资料库纳入 `.dsf`/`.dff`，响度扫描跳过 DSD。
- **D2 DoP 1.1**：`dsd/dop.rs` 16-bit DSD 装入 24-bit 左对齐字、marker `0x05/0xFA` 交替且 seek 保相位；DoP 强制独占、失败报 `DopExclusiveRequired`，旁路 ReplayGain/音量；信号路径显示 `DoP DSD64 / 176.4k`。
- **D3 设置卡片**：`dsd_mode`（dop/native）、`dsd_dop_fallback = "error"`、中英双语。
- **A1–A2 ASIO 后端**：`player/asio.rs` 与 WASAPI 并列的 `RenderStream`（驱动枚举/采样率缓冲协商/PCM+DSD 双分支 bufferSwitch/设备失效/欠载计数/全局单驱动租约/SPSC 环）；PCM 按驱动 sample type 位精确编码，native DSD/DoP 走 bitstream；修复两处真机崩溃（回调指针堆分配与生命周期、`Cleanup::drop` 仅未移交时清 `ACTIVE`）。
- **A3 D4 native DSD**：`dsd/native.rs` `NativeDsdDecoder` + `kAsioSetIoFormat(kASIODSDFormat)` 协商 `MSB1/LSB1/NER8`，欠载填 `0x69`，失败报 `NativeDsdUnsupported` 不回退。
- **A4 设置页**：端点下拉合并 `asio:<driver>`、官方 logo + 控制面板入口（先停播放）、native/DoP 切换、信号路径显示 `Native DSD...`。
- 测试与验收：`dsd_container` 9、`dsd_dop` 3、`player_asio` 7、`ffi_layout_matches_sdk` 16 项布局对照；真机 `YULONG Audio DSD DAC` 与 `DSD 转码器 (DoP/Native)` 实测 PCM/DoP/native DSD 播放与多位置 seek（`underruns=0`、`error=None`，破音消失），`player_p0::asio_gui_playback_smoke` 两驱动通过；设备失效恢复仍待补验（SP-DSD-08，见 `TODO.md`）。

## 输出链路复审、格式/音质与资料库打磨

- **输出链路与 seek 修复**：修复 DoP 字二次移位、DSF 跨 4096 字节块通道错位（seek 后破音根因）、ASIO DSD/DoP 原地 seek（停流/清缓冲/解码器定位/重启，不重建驱动）、DoP-over-ASIO 位精确判定、`pcm_energy` 只取 DSD 载荷、欠载填合法 marker/相位连续；设置页改点击即写盘、移除保存横幅。
- **音质档位**：`QUALITIES` 扩至 9 项（Apple `lossless-48`/`hi-res-96`/`hi-res-192` 等），网易云 8 档中文名，GUI `quality_label` 统一本地化；默认 `chain_apple = ["hi-res-192","hi-res-96","lossless-48"]`。
- **多声道下混**：`player/downmix.rs` 按 ATSC A/52 §7.8.2 Lo/Ro 矩阵，支持 1–8 声道平面布局（`0x73F` 子集），拒绝高度/对象声道；开关默认开、标记 `ChannelMapped`/非 bit-perfect，位流不下混；真机 5.1/7.1 WAV 播放 `downmixed=true`、`underruns=0`。
- **输出路径诊断**：`OutputPath` 补 `output_valid_bits`/`bound_channels`/`device_channels`/`replaygain_applied`，`reasons()` 仅在真实精度损失时报 `BitDepthConverted`。
- **资料库体验**：专辑墙排序（字母→中文→数字→符号）、按窗口状态 5/8 列与卡片同比缩放；ASIO 徽标右下角绝对定位与法律文案避让；暂不做事项归档到 `TODO.md`。
- **ASIO 版权徽标最终布局**（`8f927d2` / `ba1105f` / `cae22bc`）：DSD 卡片相对定位，100px ASIO logo 绝对定位到右下角（`.bottom(8).right(12)`），左侧法律文案保持文档流并 `.pr(118)` 避让，1080p/4K 不挤压文案。
- **README 与发版**：中/en README + `docs/screenshots/` 截图入库；v0.3.0 打包 `dist/reprise-windows-x64.zip`（SHA-256 `a0947ec21d399da19f9925f1ec3ddb1eae7e969790823aab847493077059cf5e`），push main/tag 并创建 GitHub Release。

## GUI 视觉统一与播放队列浮层修复

- **间距与弹窗骨架**（`8a12f37`）：`theme.rs::metrics` 4px 网格（4/8/12/16/20/24）与圆角按尺寸分级；`widgets::modal_base/header/body/footer` 统一 9 个模态弹窗（三段式内外边距、分隔线、右上角关闭、遮罩 `p(24)`）；侧栏 24px 主轴、工具栏 `pb(12)+border_b_1`、卡片 16/内嵌块 12/列表行 `px8 py6`/标签 `px9 py3`；全屏歌词模仿页不在范围。
- **主题与对齐修复**（`20f6df3` / `4f1753f`）：播放队列浮层去掉 `for_theme("dark")` 与硬编码深色，随 `self.pal()`；专辑详情顶部显式 `pt(24)` 与左右一致。
- 验收：`cargo test -p reprise-gui` 25 passed；`cargo check --workspace` 0 警告。

## 信号处理（SP-EXT-01 第一批：淡入淡出 + gapless 开关）

- **引擎**（`ba8f342`）：`Player` 新增 `set_gapless`/`set_fade_ms`；`Status` 新增 `gapless`/`fade_ms`/`fade_active` 原子量；decode 线程在 decode_frames 逐帧应用线性包络（轨头淡入 + 轨尾淡出，仅 PCM；DoP/DSD 位流直通不应用，SP-DSD-04）；fade>0 或 gapless 关闭时 decode_queue 不无缝衔接、结束当前流走上层重协商路径（与 SP-ENG-08 互斥规则一致）；`OutputPath.fade_applied` + `OutputReason::FadeApplied` 纳入 bit-perfect 推导与 reasons（SP-SIG-03）。
- **GUI**（`b93b260`）：设置页播放分类新增「信号处理」卡（命名定为「信号处理」而非「音效增强」）：总开关（默认关）+ 无缝衔接开关 + 淡入淡出时长下拉（关/50/100/250/500 ms）；`Settings` 新增 `processing_enabled`/`processing_gapless`/`processing_fade_ms`（TOML gui 段持久化，旧配置缺省回默认）；播放轮询接线 set_gapless/set_fade_ms，总开关关闭时全部旁路。
- 测试：`cargo test -p reprise-runtime` 249 passed（新增 `fade_envelope_attenuates_track_head_and_marks_status`：包络首帧为 0 + fade_active 标记 + fade 与 gapless 互斥不推第二轨）；`cargo test -p reprise-gui` 27 passed。
- 待真机验收：淡入淡出听感与轨间衔接（本机仅双声道 WASAPI；ASIO 通道偏移 SP-EXT-02 遇到多声道设备再处理）。

## 播放与资料库修复、界面全面中性化与专辑墙虚拟化（v0.3.1）

上游同步 5bd2301 之后的 40 个提交，分三块：

### 播放修复

- **seek 三连修**（`a9900dc`/`238f392`/`d133c21`/`53ef96d`）：单曲视图顶栏封面显示修复；seek 原地续流扩展到 WASAPI（复用 ASIO SeekControl 握手 + 设备时钟基线校准 GetPosition 跨 stop/start 连续）；`TrackDecoder::seek_frame` 对 FLAC/ALAC/MP3/PCM 走 reader 原地精确 seek（不再重开文件前滚解码，AAC/Vorbis 因 priming 保持原路径）；松手进度条闪烁修复（seek_applied 计数 + seek_hold 保持显示目标帧）。顶栏进度条横跨整行消除右侧空隙（`a5d6bc3`）。
- **封面加载回退**（`c9c9441`）：预载/预缩放/持久缓存/异步管道全套尝试后回退到 gpui 原生异步解码（弱 CPU 上问题连环，根因是专辑墙非虚拟化）；保留 dev opt-level=1。
- **设备释放延迟**：50ms 分片尝试引发播放问题已回退，归档到 `TODO.md` 待重新设计（`2bf5ee4`/`65f661b`）。

### 界面全面中性化（gpui kit 风格，三波推进 `1cdf0c5`/`af8353d`/`590b6bd`/`349c8bc`）

- 选中态全系统去蓝：排序箭头、批量勾选行、下拉活动项、元数据候选行、语言胶囊、输入框聚焦/光标/选区、目录下拉勾号、复选框（fg 底 bg 勾）、Primary/图标主按钮（fg 反白）、设备/下载徽章、播放队列当前项、更新胶囊、进度条填充、日志筛选、队列 Running、GD 徽章、Info 通知；新增 `ButtonKind::Selected`（DSD 模式切换）；accent 蓝仅留在 Palette 定义。
- 开关滑块居中修复（绝对定位相对内边距盒，`656640e`）；空态加大（图标 64px/最小高 320px/text_lg，`78cbdfe`）；侧栏英文 Search & Download→Search（`b31668a`）。

### 专辑墙虚拟化与设置卡重排

- **专辑墙虚拟化**（`d07d11c`/`daa0a60`）：全库卡片从 flex_wrap 全量渲染改为 `gpui::list` 按行走行渲染（列数与 flex_wrap 换行行为对齐），只构建可视行；统计行改为列表最后一项跟内容滚动（原设计），容器 overflow_hidden 防溢出重叠。封面加载开销从 O(全库) 降到 O(可视行)——此前封面系列问题的总根源，问题不再出现。
- **信号处理卡重排**（`d71627d`）：总开关/播放行为区/均衡器区三段分明，总开关关时下方区城整体灰化（opacity 0.45）；EQ 关时曲线+参数区灰化；Band 参数两行对齐（导航+启用+Preamp 一行、频点/类型/增益/Q 均分一行），重置移到 EQ 标题行；曲线圆点中性配色。无缝衔接开关独立于 DSP 总开关（`eca9b43`）。
- **EQ 曲线交互**（`905310b`/`8193d43`/`f4d6215`）：点选圆点=选中+启用、右键=选中+禁用（同步勾选框与引擎）、命中半径 20px、拖拽 4px 阈值防误动。
- **下载源页**（`c962180`/`e4b105b`/`3d8067a`）：网易云改为两个独立折叠段（默认全折叠、可同时展开，点标题选源+切换展开），行顶部对齐左栏不随右栏高度重居中；Apple/Qobuz 右栏 self_stretch+justify_center 真居中；卡片顶距补齐。
- **设置页**：搜索源包卡片壳且三开关真横排（原 row 容器为空导致竖排，`5d63309`/`172e91f`）。
- **发版**：README 中/英截图更新（2.5MB PNG→312KB webp，quality 72）；v0.3.1 打包发布（SHA-256 `eb2f2a5b1e9c8b0d47bd89d55a696196f455b4d05c6fac94db74eabe2105ac90`），桌面快捷方式指向刷新后的 `dist\Reprise.exe`。
- 测试：`cargo test --workspace --lib` 317 passed；`cargo test -p reprise-gui` 27 passed；release 构建 1m37s 通过。

### 封面墙内存与流畅度（调研驱动重构）

> 背景：真机实测内存曾达 750–830MB（快捷方式旧包 + 原图直显）；调研业界（Coil/Glide 分级缩略图、Cull/AudioSilo 磁盘缩略图、Zed gpui `ImageCache` PR #27774 与官方 image_gallery LRU）后重构。

- **内存治理**（`ea78e8a`/`b151fd8`）：资料库封面 512px 内缩略化 + LRU 上限 64 张；搜索页网络封面 LRU 上限 128 张；修后真机启动基线 WS 127–133MB / 私有 181MB，空闲 90s 恒定，专辑墙全滚符合预期。
- **磁盘缩略图缓存**（`68dcd29`）：首次展示后台线程生成 ≤512px JPEG q80 落盘 `state/library/thumbs/<FNV-1a 哈希>.jpg`（稳定命名，重扫不重建）；后续会话直接读小文件，UI 线程不再同步解码原图（滚动卡帧根源）。
- **纹理释放**（同上）：资料库/搜索两处 LRU 淘汰时调 `Image::remove_asset(cx)` 从 GPUI asset 缓存摘掉解码结果，避免纹理滞留显存；重扫完成时清空 thumb_pending。
- 测试：`cargo test -p reprise-gui` 28 passed（新增缩略图路径稳定性单测）。

## 最新全量验收快照

- `cargo test --workspace --lib` 317 passed / 1 ignored；`cargo test -p reprise-gui` 27 passed；`dsd_container` 9、`dsd_dop` 3、`player_wasapi` 2 passed / 8 ignored；`player_p0::asio_gui_playback_smoke` 两驱动通过；`cargo build -p reprise-gui` 通过、GUI 启动无 panic；真机 DSD 双驱动 Native/DoP 复核 `underruns=0`。v0.3.1 已发版（release 构建 1m37s，包 SHA-256 见上方条目）。
