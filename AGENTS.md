# reprise

Rust 多源音乐下载/解密与本地音乐工作台，双入口：**agent 友好的 CLI** 与 **GPUI 桌面应用**，共用同一套业务库；含本地资料库、高保真播放器与全屏歌词播放。Apple Music 源处于 [zhaarey/apple-music-downloader](https://github.com/zhaarey/apple-music-downloader)（初代 AMDL）→ [SyngUp/Hiro](https://github.com/SyngUp/Hiro) 的演进链上，直接以 Hiro 为行为基准（格式层另参考 Kotone），另含 Qobuz、网易云等源。**永远以中文交流/提交信息。**

**「轻」的含义**：在现有功能范围内保持依赖、单二进制体积与运行时开销克制（不引 tokio/reqwest、不把 ffmpeg 作为运行时依赖、不做 DSP/可视化/上采样），而非限制功能扩展——ASIO 输出与 DSD 支持仍在后续规划；歌词全屏与背景动效属于锦上添花，不为其新增重型依赖。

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

Apple Music（`run`）、Qobuz（`qobuz`）、网易云（`netease`）三源；跨源统一搜索（`search`）、命名模板（`--name-template`）、音质回退（`--quality-priority`）、完整性校验（`verify`）。各源加密机制与可行性调研见 `MULTI_SOURCE.md`。

## 参考来源与移植纪律

多源 + 多格式，先理清生态谱系的上游源头，再列直接移植/借鉴的实现；每处派生都在源码头部注明出处与许可：

| 来源 | 语言 / 许可 | 作用 |
| --- | --- | --- |
| [zhaarey/apple-music-downloader](https://github.com/zhaarey/apple-music-downloader)（AMDL） | Go / 仓库未声明 LICENSE | **Apple Music 下载器生态的上游源头**：原脚本由 Sorrow 编写，初代 Go 下载器（wrapper-lite 路线，ALAC/Atmos/AAC/MV、元数据与歌词）；README 推荐改用 Hiro（无需 wrapper）。**谱系/生态参照，非 reprise 直接代码来源** |
| [SyngUp/Hiro](https://github.com/SyngUp/Hiro) | Python / AGPL-3.0 | Apple Music 源**直接行为基准**（认证/下载/CLI 行为，纯 Python 无 wrapper 实现） |
| [SyngUp/Kotone](https://github.com/SyngUp/Kotone) | Python / MIT | SPC/CKC/GUID/device_auth 等格式层（`reprise-crypto` 多处 port） |
| [Aaron-gx/KGG-Decryptor](https://github.com/Aaron-gx/KGG-Decryptor) | Rust / MIT | 中国平台本地缓存解密（`chinese.rs`/`qmc.rs`，自其 `formats.rs`） |
| [XDflight/NeteaseMusicDownloader](https://github.com/XDflight/NeteaseMusicDownloader)（云音下载姬） | Rust / AGPL-3.0 | 网易云源（`netease/crypto.rs` eapi 编解码 + `engine.rs` 下载引擎，自 ncm-api/ncm-core） |
| [loxoron218/qobuz-api](https://github.com/loxoron218/qobuz-api) | Rust / GPL-3.0 | Qobuz 源行为蓝图（**仅借鉴 API/签名/下载链行为，不复制源码**） |

- **Apple Music 谱系**：`zhaarey/apple-music-downloader`（初代 Go AMDL，基于 Sorrow 原脚本与 `zhaarey/wrapper`，与 AppleMusicDecrypt 同属 wrapper 路线）→ `SyngUp/Hiro`（纯实现、免 wrapper，reprise 直接移植/对齐）→ `reprise`；格式层另取 `SyngUp/Kotone`。生态全貌见 `ECOSYSTEM.md`。

- 本地临时副本 `/tmp/opencode/`（hiro、nmd=NeteaseMusicDownloader、qobuz-api、KGG-Decryptor；可能被清理，缺失时从上游克隆）。
- **照参考实现的行为写**，不凭记忆猜格式；每模块带对照测试（`crates/*/tests/` 下的向量/fixture/mock HTTP），测试通过后才在 `TODO.md` 勾选并移入 `DONE.md`；对照范围含错误路径与边界条件。
- fixture 已入库，Rust 测试不得依赖 Python；新增向量用 `scripts/gen_*.py` 生成后提交。

## 许可证

- 整体 **AGPL-3.0-only**（根 `LICENSE`、`Cargo.toml` 的 `license.workspace`）——**由许可证继承决定，非任意**：网易云源移植自 AGPL-3.0 的 NeteaseMusicDownloader（派生代码），Apple 源亦以同为 AGPL-3.0 的 Hiro 为行为基准，故整体须以 AGPL 发布。上游 `zhaarey/apple-music-downloader` 未声明 LICENSE，仅作生态谱系参照，不构成派生许可来源。
- 派生自 kotone 的 `reprise-crypto` 部分保留 MIT 许可与版权声明（`LICENSE-MIT`）；搬 kotone 代码保留其 MIT 注释；KGG-Decryptor（MIT）派生代码保留署名。
- 不得引入与 AGPL 不兼容的代码。

## 工作流

- 进度拆分：`TODO.md` 是未完成待办的唯一来源（按阶段推进，完成一项勾一项）；`DONE.md` 是已完成档案（保留测试数量与验收细节，仅更正错误时修改）。
- 每块改动（一个模块/阶段）测试通过后单独 commit（中文说明）；不主动 push。
- 不提交 `state/`、真实账号凭据、cookie/token 等敏感文件；`target/` 已在 `.gitignore`。
- 只做与当前请求相关的改动，沿用既有代码风格，不顺手重构。

## 构建

- 本机无 MSVC/VS Build Tools：`rust-toolchain.toml` 已钉 `stable-x86_64-pc-windows-gnu`（`rust-mingw` 自带 MinGW 链接器），根目录直接 `cargo build/run/test` 即可；默认 `stable-msvc` 因缺 MSVC `link.exe` 无法链接。
- GUI 机器级前置（`GPUI_FXC_PATH`、WinLibs mingw64 的 `windres`/`gcc` 在 PATH）：首次跑 `powershell -ExecutionPolicy Bypass -File scripts/setup-env.ps1` 持久化到用户环境。根目录 `gui.bat` = 增量 release 构建 → 更新 `dist\reprise-gui.exe` → 从仓库根启动（GUI 的 state/配置/下载目录按 cwd 解析）。

## 文档索引

| 文档 | 内容 | 何时查阅 |
| --- | --- | --- |
| `TODO.md` | 未完成待办（唯一来源） | 开工前：看当前阶段与未完成项 |
| `DONE.md` | 已完成档案（阶段/模块/测试与验收细节） | 查历史实现与已做范围时 |
| `MULTI_SOURCE.md` | 多源扩展调研（各源加密机制/可行性） | 新增下载源时 |
| `COMPARISON.md` | reprised vs hiro vs AppleMusicDecrypt 能力对比 | 了解能力边界与差异时 |
| `ECOSYSTEM.md` | Apple Music 解密生态调研 + reprised 定位 | 找差异化/借鉴生态时 |
| `DESIGN.md` | 设计决策：分层/持久化布局/GUI 与 gpui 陷阱/测试策略/未决项 | 改架构或持久化、写 GUI、踩 gpui 坑时 |
| `PLAYER_SPEC.md` | 本地高保真播放器规范（bit-perfect 定义/信号路径/引擎/设备生命周期/验收矩阵，播放部分的规范性来源） | 实施播放功能、改设备/输出逻辑时 |
| `PLAYER_RESEARCH.md` | 本地高保真播放调研（开源参照/Rust 库选型/WASAPI 独占与共享/ASIO/P0–P2） | 评估或实施播放功能时（背景依据） |
| `LOUDNESS_RESEARCH.md` | 响度（ReplayGain/EBU R128）调研、解码/测量选型、标签约定与 L3 设计 | 评估/实施响度扫描或播放增益时 |