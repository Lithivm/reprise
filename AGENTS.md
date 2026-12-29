# reprise

Rust 多源音乐下载/解密与本地音乐工作台，双入口：**agent 友好的 CLI** 与 **GPUI 桌面应用**，共用同一套业务库；含本地资料库、高保真播放器与全屏歌词播放。Apple Music 源以 [SyngUp/Hiro](https://github.com/SyngUp/Hiro) 为行为基准（格式层参考 Kotone），另含 Qobuz、网易云等源；参考谱系见下文「参考来源与移植纪律」。**永远以中文交流/提交信息。**

**「轻」的含义**：在现有功能范围内保持依赖、单二进制体积与运行时开销克制（不引 tokio/reqwest、不把 ffmpeg 作为运行时依赖、不做 DSP/可视化/上采样），而非限制功能扩展——ASIO 输出与 native DSD 已实施（自研最小 FFI + `cc` 编译 vendored SDK，不引 bindgen/LLVM，见 `DONE.md`）；歌词全屏与背景动效属于锦上添花，不为其新增重型依赖。

## 架构（已稳定）

Rust workspace，edition 2021。分层，依赖只能向下；业务逻辑只写在库层，CLI/GUI 都是薄壳、不各写一套流程：

| crate | 职责 |
| --- | --- |
| `reprise-crypto` | 纯计算、无网络/IO：Apple 格式（classic/SPC、ckc、mp4、alac_repair、container/mux）、中国平台本地缓存解密（`chinese`：NCM/KWM/KGM/QMC…）、密码学地基（`aescrypto` 含 PKCS7、`md5`） |
| `reprise-net` | HTTP（`ureq`）、下载编排、目录/track/classic/dispatch、证书固定（`certs`）、URL 模板（`urls`） |
| `reprise-auth` | ADI、SAP、provisioning、GrandSlam/Store 会话、设备档案 |
| `reprise-runtime` | 上层编排（CLI/GUI 共用）：run 会话与 runtime 门面、多源（`sources/`：qobuz/netease/search/naming）、device_admin/doctor、tagging、本地资料库（`library/`）、本地播放器（`player/`）、封面取色与全屏背景（`cover_visual`/`bg_isolation`） |
| `reprise-cli` | 薄壳：参数树、TOML 配置、输出契约、子命令实现 |
| `reprise-gui` | GPUI 桌面应用（阶段 7）：搜索/下载/资料库/播放/设备/日志/设置/更新，全屏歌词播放 |

- **CLI 契约**（agent 友好）：非交互可完成全部操作（无 TTY 不提示），`--json` 结构化输出到 stdout，日志/进度走 stderr，语义化退出码。
- 网易云 **eapi 协议**编解码在 `reprise-runtime/sources/netease/crypto.rs`（区别于 `reprise-crypto/chinese.rs` 的本地缓存解密）。
- **依赖**：复用现有选择（`aes`/`rsa`/`sha2`/`ureq`/`plist`/`serde_json`/`lofty` 等）；Python 只用于 `scripts/gen_*.py` 生成测试向量，运行时不依赖 Python。

## 多源

Apple Music（`run`）、Qobuz（`qobuz`）、网易云（`netease`）三源；跨源统一搜索（`search`）、命名模板（`--name-template`）、音质回退（`--quality-priority`）、完整性校验（`verify`）。各源加密机制与可行性调研见 `docs/MULTI_SOURCE.md`。

## 参考来源与移植纪律

**以核心解码为纲**（把加密流还原成可播放文件才是下载的核心，API/CLI 整合属于外围）：Apple Music 的 FairPlay 密钥派生与流解密源头可追到 Sorrow 原脚本及 [zhaarey/apple-music-downloader](https://github.com/zhaarey/apple-music-downloader) / `zhaarey/wrapper`（Android 原生库派生），纯实现路线由 [SyngUp/Kotone](https://github.com/SyngUp/Kotone)（SPC v2/GUID，MIT）与 [SyngUp/Hiro](https://github.com/SyngUp/Hiro)（AGPL-3.0，`reprise-crypto`/`reprise-auth`/`reprise-cli` 的直接行为基准）承接；中文平台本地缓存解密（NCM/KWM/KGM/QMC）算法源头为 `unlock-music`，本项目直接移植自 [Aaron-gx/KGG-Decryptor](https://github.com/Aaron-gx/KGG-Decryptor)（MIT），在线 eapi 与下载引擎参照 [XDflight/NeteaseMusicDownloader](https://github.com/XDflight/NeteaseMusicDownloader)（AGPL-3.0）；Qobuz 无流加密，仅 API 签名/取流参照 [loxoron218/qobuz-api](https://github.com/loxoron218/qobuz-api)（GPL-3.0，不复制源码）。生态全貌见 `docs/ECOSYSTEM.md` / `docs/MULTI_SOURCE.md`，能力对比见 `docs/COMPARISON.md`，此处不再展开；每处派生仍在源码头部注明出处与许可。

- **照参考实现的行为写**，不凭记忆猜格式；每模块带对照测试（`crates/*/tests/` 下的向量/fixture/mock HTTP），测试通过后才在 `TODO.md` 勾选并移入 `DONE.md`；对照范围含错误路径与边界条件。
- fixture 已入库，Rust 测试不得依赖 Python；新增向量用 `scripts/gen_*.py` 生成后提交。
- 本地临时副本 `/tmp/opencode/`（hiro、nmd=NeteaseMusicDownloader、qobuz-api、KGG-Decryptor；可能被清理，缺失时从上游克隆）。

## 许可证

- 整体 **AGPL-3.0-only**（根 `LICENSE`、`Cargo.toml` 的 `license.workspace`）——**由许可证继承决定，非任意**：网易云源移植自 AGPL-3.0 的 NeteaseMusicDownloader（派生代码），Apple 源亦以同为 AGPL-3.0 的 Hiro 为行为基准，故整体须以 AGPL 发布。上游 `zhaarey/apple-music-downloader` 未声明 LICENSE，仅作生态谱系参照，不构成派生许可来源。
- 派生自 kotone 的 `reprise-crypto` 部分保留 MIT 许可与版权声明（`LICENSE-MIT`）；搬 kotone 代码保留其 MIT 注释；KGG-Decryptor（MIT）派生代码保留署名。
- ASIO SDK（`third_party/asio-sdk`）为 Steinberg **GPLv3**，与 AGPL-3.0 兼容；仅在 `asio` feature 下编译，随仓库 vendored，不自动下载。
- 不得引入与 AGPL 不兼容的代码。

## 工作流

- 进度拆分：`TODO.md` 是未完成待办的唯一来源（按阶段推进，完成一项勾一项）；`DONE.md` 是已完成档案（保留测试数量与验收细节，仅更正错误时修改）。
- 每块改动（一个模块/阶段）测试通过后单独 commit（中文说明）；不主动 push。
- 不提交 `state/`、真实账号凭据、cookie/token 等敏感文件；`target/` 已在 `.gitignore`。
- 只做与当前请求相关的改动，沿用既有代码风格，不顺手重构。

## 构建

- 本机无 MSVC/VS Build Tools：`rust-toolchain.toml` 已钉 `stable-x86_64-pc-windows-gnu`（`rust-mingw` 自带 MinGW 链接器），根目录直接 `cargo build/run/test` 即可；默认 `stable-msvc` 因缺 MSVC `link.exe` 无法链接。
- GUI 机器级前置（`GPUI_FXC_PATH`、WinLibs mingw64 的 `windres`/`gcc` 在 PATH）：首次跑 `powershell -ExecutionPolicy Bypass -File scripts/setup-env.ps1` 持久化到用户环境。
- **构建分两类**：日常双击根目录 `build.bat` = dev 快速增量构建（`[profile.dev] debug="line-tables-only"`，改一个 GUI 文件约 20s）→ 更新 `dist\Reprise-dev.exe` → 从仓库根启动（GUI 的 state/配置/下载目录按 cwd 解析）；`build.bat -Release` 走 release（`thin LTO + codegen-units=4`，改一个 GUI 文件约 8 分钟，体积最小），正式发行用 `scripts/release.ps1`。日常不在乎产物体积，发 release 才在乎体积与时间。
- **构建产物清理**：Cargo 1.100 把产物放在 `target/{profile}/build/<crate>/<hash>/out`，切 profile/feature 会留下旧 hash 目录且不自动回收（曾累计到 26 GB）。`scripts/clean-target.ps1` 先用 `cargo build --message-format=json` 取当前构建实际使用的 unit 目录白名单，只删「不在白名单且 24h 未更新」的孤儿目录与旧 incremental；`build.bat` 每次构建后自动调用（`target` 超 12 GB 时才动手）。不要用 `cargo clean` 代替（会触发 15–30 分钟冷编译）。
- ASIO 后端：`reprise-runtime` 的 `asio` feature 默认关闭，GUI/CLI 默认开启；开启时需 C++ 编译器（WinLibs g++，`build.rs` 用 `cc` 编译 `third_party/asio-sdk` + `asio_shim.cpp`）；SDK 不自动下载，可用 `REPRISE_ASIO_SDK` 覆盖目录。

## 文档索引

| 文档 | 内容 | 何时查阅 |
| --- | --- | --- |
| `TODO.md` | 未完成待办（唯一来源） | 开工前：看当前阶段与未完成项 |
| `DONE.md` | 已完成档案（阶段/模块/测试与验收细节） | 查历史实现与已做范围时 |
| `docs/MULTI_SOURCE.md` | 多源扩展调研（各源加密机制/可行性） | 新增下载源时 |
| `docs/COMPARISON.md` | reprised vs hiro vs AppleMusicDecrypt 能力对比 | 了解能力边界与差异时 |
| `docs/ECOSYSTEM.md` | Apple Music 解密生态调研 + reprised 定位 | 找差异化/借鉴生态时 |
| `docs/DESIGN.md` | 设计决策：分层/持久化布局/GUI 与 gpui 陷阱/测试策略/未决项 | 改架构或持久化、写 GUI、踩 gpui 坑时 |
| `docs/PLAYER_SPEC.md` | 本地高保真播放器规范（bit-perfect 定义/信号路径/引擎/设备生命周期/验收矩阵，播放部分的规范性来源） | 实施播放功能、改设备/输出逻辑时 |
| `docs/PLAYER_RESEARCH.md` | 本地高保真播放调研（开源参照/Rust 库选型/WASAPI 独占与共享/ASIO/P0–P2） | 评估或实施播放功能时（背景依据） |
| `docs/LOUDNESS_RESEARCH.md` | 响度（ReplayGain/EBU R128）调研、解码/测量选型、标签约定与 L3 设计 | 评估/实施响度扫描或播放增益时 |