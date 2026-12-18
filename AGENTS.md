# reprise

hiro 的 Rust 重写，最终形态为双入口：**agent 友好的 CLI** 与 **GPUI 桌面应用**，共用同一套业务库。**永远以中文交流/提交信息。**

## 技术栈

- Rust workspace，edition 2021；GUI 用 [GPUI](https://github.com/zed-industries/zed)（Zed 的 Rust 原生框架）。
- 分层（依赖只能向下）：
  - `crates/reprise-crypto`：纯计算层（SPC/CKC/Classic/MP4 等格式与加解密），无网络、无 IO 依赖。
  - `crates/reprise-net`：HTTP（`ureq`）、下载编排、目录/track/classic/dispatch。
  - `crates/reprise-auth`：ADI、SAP、provisioning、Store/GrandSlam 会话。
  - 尚未创建：上层编排（阶段 5）、`reprise` CLI（阶段 6）、`reprise-gui` GPUI 应用（阶段 7）。
- CLI 面向 agent：非交互可完成全部操作（无 TTY 不提示），`--json` 结构化输出到 stdout，日志与进度走 stderr，语义化退出码。
- 业务逻辑只写在库层；CLI 与 GUI 都是薄壳，不各写一套流程。
- 依赖复用现有选择（`aes`、`rsa`、`sha2`、`ureq`、`plist`、`serde_json` 等）；Python 只用于 `scripts/gen_*.py` 生成测试向量，运行时不得依赖 Python。

## 参考来源（行为基准）

| 来源 | 语言 / 许可 | 作用 |
| --- | --- | --- |
| [SyngUp/Hiro](https://github.com/SyngUp/Hiro) | Python / AGPL-3.0-only | 整体流程、认证会话、CLI 行为的主要参考 |
| [SyngUp/Kotone](https://github.com/SyngUp/Kotone) | Python / MIT | SPC v2/v3、CKC、GUID 等格式层参考 |

- 本地临时副本：`/tmp/opencode/hiro`、`/tmp/opencode/kotone`（可能被清理，缺失时从上游克隆）。
- 移植纪律：**照参考实现的行为写**，不凭记忆猜格式；每个模块带对照测试（`crates/*/tests/` 下的向量/fixture/mock HTTP），测试通过后才在 `TODO.md` 勾选。
- fixture 已入库，Rust 测试不得依赖 Python；新增向量用 `scripts/gen_*.py` 生成后提交。
- 对照范围包括错误路径与边界条件，不只看正常路径。

## 许可证

- 本项目整体为 **AGPL-3.0-only**（根 `LICENSE`，`Cargo.toml` 的 `license.workspace`）。
- 派生自 kotone 的 `reprise-crypto` 部分仍保留 MIT 许可与版权声明（`LICENSE-MIT`）；搬 kotone 代码时保留其 MIT 注释。
- 不得引入与 AGPL 不兼容的代码。

## 工作流

- `TODO.md` 是进度与范围的唯一来源：按阶段推进，完成一项勾一项。
- 每块改动（一个模块/阶段）测试通过后单独 commit（中文说明）；不主动 push。
- 不提交 `state/`、真实账号凭据、cookie/token 等敏感文件；`target/` 已在 `.gitignore`。
- 只做与当前请求相关的改动，沿用既有代码风格，不顺手重构。
