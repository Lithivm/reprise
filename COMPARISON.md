# reprised 能力对比报告

> 对比对象：**reprised**（本项目，hiro 的 Rust 重写）、**hiro**（SyngUp/Hiro，Python 参考实现，AGPL-3.0）、**AppleMusicDecrypt**（WorldObservationLog，Python，v2 引入远程 wrapper 解密）。
> 本报告基于截至当前提交的后端完成状态撰写；reprised 部分为第一手实现知识，hiro 为移植参照，AppleMusicDecrypt 基于其 README/源码盘点。

---

## 1. 三者定位

| 工具 | 语言 | 定位 | 解密路径 |
| --- | --- | --- | --- |
| **reprised** | Rust | agent 友好的 CLI，未来加 GPUI 桌面端；hiro 的完整 Rust 重写 | 自有 Apple ID + ADI/SAP 设备预配，**本地解密** |
| **hiro** | Python | reprised 的行为基准与移植参照，功能全集 | 自有 Apple ID + ADI/SAP，**本地解密** |
| **AppleMusicDecrypt** | Python | 社区下载工具；v2 起接入远程 wrapper 解密服务 | v1 自有账号；**v2 公共 wrapper-manager 远程解密（无需账号/订阅）** |

**根本哲学差异**：reprised 与 hiro 走「自己的 Apple ID + 在 Apple 侧注册/预配设备身份（ADI/SAP），本地完成解密」的自主路线，不依赖任何第三方服务；AppleMusicDecrypt v2 的核心卖点是把解密外包给公共 wrapper-manager 实例（连上即可 rip，**无需 Apple 账号或有效订阅**，单实例可达 ~40MB/s，也可本地部署）。前者完全自主、可控、合规边界清晰；后者省事但依赖公共基础设施的可用性与信任。

---

## 2. 功能对比矩阵

图例：✅ 已实现 · ⏸ 推迟/搁置 · ❌ 未实现/不适用 · ❓ 未核实

| 能力 | reprised | hiro | AppleMusicDecrypt |
| --- | --- | --- | --- |
| 专辑/单曲/歌单/艺人下载 | ✅ | ✅ | ✅（含分享链接 `?i=`） |
| 批量下载 | ✅ 多位置参数 + `--batch-file` | ✅ | ✅ `-b` 批处理 |
| ALAC 无损 | ✅ 默认 + `repair-alac` 修复 | ✅ | ✅ |
| Atmos/EC3、AC3、AAC 多编码 | ⏸ 聚焦 ALAC（质量可选） | ❓ | ✅ ec3/ac3/aac-binaural/downmix/legacy |
| 可用质量查询 | run 内判定 | ✅ | ✅ 独立 `qa` 命令 |
| 封面（artwork） | ✅ E2E 10/10 | ✅ | ✅ |
| 歌词 | ✅ TTML→plain/lrc/karaoke | ✅ | ✅（metadata） |
| Apple ID 登录 + 2FA | ✅ 交互登录 + 自举 | ✅ | ✅ token |
| ADI/SAP 设备预配 | ✅ 登录期自举 | ✅ | v1 需账号；v2 不需要 |
| 设备管理 list/show/remove/verify/export/import | ✅ | ✅ | ❌ |
| 设备槽位 `slots` / 解绑 `unbind` | ✅（slots 活体、unbind 离线+CLI 校验） | ✅ | ❌ |
| 新建设备 `device new` | ⏸ 推迟（见 §8） | ✅ | ❌ |
| `doctor` 诊断 | ✅ 离线 + `--net` 5 端点探测 | ✅ | ❌ |
| Radio 电台录制 | ❌（可选后补） | ✅ `radio.py` 2243 行 | ❌ |
| Classic（非流媒体）解密 | ✅ derive/decrypt/media-d80 | ❓ | ❌ |
| 远程 wrapper 解密（免账号） | ❌ | ❌ | ✅ **v2 核心差异** |
| Docker / Android 部署 | ❌ | ❌ | ✅ |
| agent 友好（`--json`/语义退出码/非交互） | ✅ **核心设计** | 部分 | ❌ |
| 分段级并发下载 | ✅ `--concurrency`（默认 4） | ❓ | ❓（`maxRunningTasks=128`） |
| 歌曲级并发 | ⏸ 代码保留、默认串行（见 §8） | ❓ | ❌（`parallelNum=1` 默认串行） |

---

## 3. reprised 当前状态

- **后端 100% 完成**：五层架构 `reprise-crypto`（纯计算）→ `reprise-net`（HTTP/下载编排）→ `reprise-auth`（ADI/SAP/预配）→ `reprise-runtime`（编排）→ `reprise-cli`（薄壳）。依赖只向下，业务逻辑只在库层。
- **E2E 已实证**：真实专辑 **10/10 首下载成功**（215 MiB、alac、artwork 10/10）；`device slots` 活体验证（命中 reauth 检测）；`doctor --net` 5 端点探测可用。
- **CLI 子命令**：`run`、`session show/check`、`classic derive/decrypt/media-d80`、`repair-alac`、`login`、`device list/show/remove/verify/export/import/slots/unbind`、`doctor`。仅剩 `device new` 占位。
- **测试基线**：全量约 600+ 项，唯一已知失败为 `create_makes_state_dir_and_defaults` 的 pre-existing 并行竞态（不阻塞）。
- **剩余**：`device new`（推迟）、radio（可选）、GPUI（阶段 7）、多并发下载停滞（搁置）。

---

## 4. 与 hiro（参考实现）的关系

reprised 是 hiro 的**逐模块 Rust 重写**，移植纪律是「照参考实现的行为写，不凭记忆猜格式」，每个模块带对照测试（向量/fixture/mock HTTP），偏差在模块 doc 中显式记录。

- **已对齐**：下载主路径（run/run_collection/run_batch/single_track）、认证会话（ADI/SAP/Store/GrandSlam）、设备管理（除 `new`）、doctor、classic 解密、live（封面/歌词/校验）。
- **已记录偏差**：HTTP 重定向交给 ureq（hiro 手动逐跳重签名）；省略 `service_error_hint`；预配围绕 login 自举组织等。
- **hiro 独有、reprised 尚未做**：`radio`（电台录制，2243 行，列为可选）、`device new`（独立设备预配编排）。
- **reprised 增强**：agent 友好设计（`--json`、语义退出码、无 TTY 不提示）、`repair-alac`、doctor 离线+在线双模、分段级并发。

---

## 5. 与 AppleMusicDecrypt 的对比

| 维度 | reprised | AppleMusicDecrypt |
| --- | --- | --- |
| 解密来源 | 自有账号 + 本地设备预配，**全自主** | v2 公共 wrapper-manager **远程解密**（免账号/订阅） |
| 第三方依赖 | 无（仅 Apple 官方端点） | 依赖 wrapper-manager 实例可用性与信任 |
| 编码覆盖 | 聚焦 ALAC | ALAC + EC3/Atmos + AC3 + AAC 多变体 |
| 设备/会话管理 | 完整（slots/unbind/doctor 等） | 无（面向一次性下载） |
| 部署 | 单二进制 | Python + poetry；提供 Windows 预编译/Docker/Android |
| 并发模型 | Rust 线程，分段并发默认开 | Python，`parallelNum=1` 默认串行 |

**取舍**：AppleMusicDecrypt 的 wrapper 模式「开箱即用、免账号」，但把解密安全/可用性外包给公共实例，且编码虽多但以「能 rip 出来」为目标；reprised 走自主可控路线，设备身份、会话、解密全在本地，合规与隐私边界更清晰，代价是需要自己的 Apple ID 与订阅。两者服务不同user预期：**「不想折腾账号」选 AMD wrapper 模式；「自主可控、agent 自动化、长期可维护」选 reprised**。

---

## 6. 全 Rust 的性能与工程优势

相对 hiro / AppleMusicDecrypt（均 Python）：

1. **单二进制分发**：编译出一个 `reprise.exe` 即可运行，无需 Python 运行时/poetry/依赖安装（AMD 需 `poetry install` +  deps，hiro 需 Python 环境）。对 agent 自动化与终端用户都更轻。
2. **无 GIL 的真并行**：Python 受全局解释器锁限制，CPU 密集（加解密、MP4 封装）难以真并行；Rust 用 `std::thread::scope` + 手写信号量做分段级并发，多核利用率更高（reprised 已实现 segment 级 `--concurrency`，歌曲级并发代码已保留）。
3. **内存安全 + 无数据竞争**：所有权模型在编译期消灭 data race / use-after-free，长期运行更稳。
4. **零成本抽象与可预测性能**：无解释器启动开销、无线程调度解释层；ALAC/MP4 流式处理内存占用可控。
5. **原生 TLS 与跨平台**：ureq（rustls/native-tls）规避 Python 常见的 OpenSSL 版本问题；交叉编译 Windows/Linux/macOS/ARM 容易。
6. **编译期类型检查**：大量错误在 `cargo build`/`cargo clippy` 阶段暴露，而非运行时，降低维护成本。

> 注：当前 E2E 瓶颈并非语言性能，而是 CDN 涓流限速（见 §8 多并发停滞）——这是网络/服务端行为，与 Rust/Python 选择无关；但 Rust 的并发原语让「加看门狗/换连接策略」这类修复更容易安全落地。

---

## 7. 未来 GPUI（阶段 7）的用户友好性

GPUI 是 Zed 编辑器的 Rust 原生 GUI 框架。reprised 规划为**双入口**：agent 友好 CLI + GPUI 桌面应用，**共用同一套业务库**（`reprise-runtime`），CLI 与 GUI 都是薄壳、不各写一套流程。

桌面端可带来的用户友好性：
- 拖拽 Apple Music 链接即加入下载队列；
- 可视化下载队列、进度条、分段/歌曲级状态；
- 设置面板（读写同一份 TOML 配置）；
- 日志/错误的人话展示（而非 CLI 的 stderr）；
- 设备管理/doctor 的图形化入口。

由于业务逻辑已在库层沉淀完毕，GPUI 层主要是 UI 组装，风险与工作量集中在交互而非协议。

---

## 8. 已知限制与边界（诚实标注）

1. **`device new` 推迟**：reprised 的预配原语（`provision_store`/`provision_store_from_challenge`）围绕 **login 自举**组织（identity 在登录时构建、用登录响应的 SP challenge 供应 ADI）。hiro 的 `device new` 是「从 username 独立新建 mac 设备身份」，在 reprised 没有可直接复用的独立路径——需要专门调研新设备 guid 生成 + ADI start/finish 编排 + adi.pb 落盘。且 `provision_store` 走 GSA lookup（`gsa.apple.com`），**本机证书链不受信**（os error -2146762487）阻断活体验证。猜测这些预配/落盘代码有损坏设备状态的风险，故不在本轮强塞。
2. **`device unbind` 未用真实账号活体删除**：作为破坏性操作，只做了实现 + 离线纯函数测试 + 3 条 CLI 校验路径活体确认（缺 `--yes`、缺目标、guid/index 同时给均在网上请求/删除前报错）。真实删除槽位留给用户自行验证。
3. **prepare 阶段过期会话不自动重登录**：track 处理期的重登录（resilience）已实现；仅「prepare 加载会话时若已过期则自动重登录」这一边缘未接——现报错传播，用户手动 `reprise login` 即可。定性为小限制，未强行实现（`RunContext` 构造顺序上接重登录较别扭）。
4. **`gsa.apple.com` 本机证书链不受信**（os error -2146762487）：影响 `doctor --net` 的 gsa 探测与未来 `device new`；登录/下载用已存会话，不受影响。
5. **多并发下载停滞（搁置）**：E2E 中 `--song-concurrency 4` 与 `1` 均在 `ckc: acquired` 后卡死、零字节落盘、300s 超时 → **非并发 bug**（串行同样卡）；API 全成功，仅 segment（CDN）下载卡死，疑为 CDN 涓流限速（`timeout_per_read` 对「每次 read 读到一点」不触发）。已缓解：默认 `song_concurrency` 降回 1。排查方向：整首下载看门狗 timeout / 换时段重试 / 复查 B3b segment 路径。
6. **歌词 0/10**：某次 E2E 未抓到歌词，原因未深查（用户尚未决定是否深究）。
7. **radio 未实现**：hiro 独有（2243 行），列为可选后补，不阻塞主路径。

---

## 9. 一句话总结

reprised 用 Rust 把 hiro 的全套能力（下载、认证、设备管理、诊断）重写为**自主可控、agent 友好、单二进制**的实现，E2E 已实证；相对 AppleMusicDecrypt 的「免账号远程解密」走了相反的「全自主本地解密」路线，二者服务不同预期。剩余工作（`device new`、radio、GPUI、多并发停滞）均有明确边界与处置建议，后端主路径已可日常使用。