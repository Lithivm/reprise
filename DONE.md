# reprise 已完成档案（DONE）

> 历史记录：已完成的模块、阶段与验收细节（含测试数量与实现要点）。仅更正错误时修改；未完成事项见 `TODO.md`。

对照源：`hiro`（Python，AGPL-3.0，参考实现，位于临时目录）为 Apple Music 源的行为基准；本工作区已扩展为多源下载 + 本地资料库 + 高保真播放 + GPUI 桌面的 Rust 实现，详见下列阶段。
工作区：Rust workspace（`crates/reprise-*`：crypto/net/auth/runtime/cli/gui）。
最终形态：CLI（agent 友好）+ GPUI 桌面应用，两者共用同一套业务库，不各写一遍流程。

已定技术决策：
- 预取并发：`std::thread::scope` + `mpsc`（零新依赖，精确控制 concurrency）；
- CLI：`clap`（derive 风格）；
- `device_admin.py`：先盘点与 reprise-auth 的重叠，只移植差量；
- radio（`radio.py`/`run_radio`/双轨 mux）：降为后续可选，不进当前排期（见 `TODO.md`）。


## 已完成

### reprise-crypto（纯计算格式/加解密层）
- SPC v2/v3、CKC、Classic sinf2/VM、MP4/media/defrag、m3u8、pipeline、movieid/pyrandom
- MP4 freeform 标签原地 upsert：`pipeline::write_mp4_freeform_tag`（hiro `media_pipeline.write_mp4_freeform_tag`；零偏移 delta==0/相邻 free 吸收/追加 free 盒/流式 remux 回退，7 项对照测试 `tests/freeform_tag.rs`）
- `sbsync.rs`、`kbsync.rs`

### reprise-net（网络与下载编排）
- `http`、`pipeline`、`track`、`classic`、`dispatch`、`error`

### 阶段 1：认证基础档案（已完成）
- [x] ADI 原语：`backend`、`parameters`、`tables`、`adi_core`、`adi_arithmetic`、`adi_state`、
      `adi_device`、`adi_mac`、`adi_store`、`adi_windows`（对照 C++ oracle / hiro 向量）
- [x] `file_key.rs`、`state_file.rs`（对照 oracle 向量与 `ref_store_adi.pb` fixture）
- [x] `guid.rs`、`identity.rs`（kotone F1 内核 + 设备身份派生，对照 kotone/hiro 向量）
- [x] `auth_types.rs`（DeviceState / StoreSessionInfo / SessionProfile）
- [x] `profile.rs`：DeviceProfile 核心（OTP/AMD 头、anisette 头、storefront 地区、序列化；
      对照 `ref_store_adi.pb` 的 OTP 向量）
- [x] `state_import.rs`（identity.json + adi.pb 导入，fixture 端到端通过）

## 按阶段（已完成）

### 阶段 2：认证协议与会话
- [x] SAP 组：`sap.py`、`sap_core.py`、`sap_certificate.py`、`sap_driver.py`、`sap_initial.py`、
      `sap_session.py`、`sap_signing.py`（对照 hiro 生成的 25 组向量与自签证书 fixture）
- [x] provisioning 组：`provisioning.py`、`provisioning_hardware.py`、`provisioning_messages.py`、
      `provisioning_session.py`、`provisioning_adjust.py`；以及 `profile.py` 中的 provision_store /
      provision_windows（依赖 provisioning；fixture + mock HTTP 流测试）
- [x] `store.py`：CookieJar、StoreSession、StoreClient 签名请求（接入 `HttpGet`/`HttpPost`，含登录 2FA/换区/SP provisioning 与 21 项测试）
- [x] `windows_session.py` 会话核心：GrandSlam SRP/PET 登录、2FA（受信设备/SMS）、Windows SAP 会话、Store PET 登录与签名请求、`establish_windows_session`（6 项 mock HTTP 测试；播放相关辅助函数待阶段 4 接入 `live`/`subplayback` 后移植）

### 阶段 3：网络与配置支撑
- [x] `UreqClient` 暴露响应头（`HttpResponse.headers`：Date/Age/X-Cache、Set-Cookie 等）
- [x] `net.py`（Clock / 请求封装：HTTP 日期解析、时区同步、默认头合并、GET 重试；流式下载与空闲超时暂缓）
- [x] `certs.py`、`tokens.py`、`log.py`（证书锚点/host 判定、开发者 token 抓取、日志脱敏与格式化；`config.py` 因依赖 TOML/CLI 延迟到阶段 6）
- [x] `urls.py`（链接解析、曲目选择、质量校验、模板校验与渲染、文件名/目录名、stream tags 与排序）

### 阶段 4：取流与 Classic 周边
- [x] `live.py` 剩余部分（AMP 目录/封面/歌词/token、FPS/CKC 会话、下载辅助；下载主流程在 `reprise-net` pipeline/track/classic）
- [x] `live.py` token/FPS/CKC/播放列表辅助：apiToken 签名交换、media-user-token、master/media playlist、FPS 证书、request_ckc
- [x] `live.py` AMP/ iTunes 目录、曲目元数据与 dispatch 元数据提取（`live/catalog.rs`，含 storefront 语言/目录分页/ISRC/查找回退/`to_track_metadata`，21 项测试）
- [x] `live.py` 封面 URL/抓取缓存与歌词 TTML 解析渲染（`live/artwork.rs`、`live/lyrics.rs`，含封面格式/变体回退/CoverCache 并发去重/TTML 解析与 plain·lrc·karaoke 渲染/AMP 歌词抓取，20 项测试）
- [x] `live.py` 下载校验元数据、chunk hash 与 MP4 artifact 检查（`live/verify.rs`，含 dispatch 验证元数据提取、分块 MD5 校验、fMP4/ALAC 流式检查与警告规则，6 项测试）
- [x] Classic 周边：`classic_seed_expand.py`、`classic_sids.py`、`classic_seed.py`、`classic_keybag.py`（`reprise-crypto/src/classic_*.rs`，含 SIDS/h3 解码、种子展开/阶段账、subKeyBag 导入与上下文缓存，33 项测试；`md5` 移入 `reprise-crypto` 共用）
- [x] `media_pipeline.py` 收尾（`reprise-net`）：补 `resolve_muxer`、`mux_av_tracks`（python/ffmpeg/auto 三后端，auto 失败回退 ffmpeg）、`download_and_decrypt_dual_hls`、分 segment 进度日志（对应 hiro `segment_progress_context`，Rust 用 `WriteOptions.total_segments` 显式传递）、`HttpStream` 开放 Range 流式下载与 Classic 断点续传（box 边界恢复、Range 失败告警回退全量）；新增对照测试 `tests/muxer.rs`（7 项）、`tests/classic_resume.rs`（3 项）；保留 hiro 怪癖：`_fragment_tfdt` 对普通 moof+mdat fragment 恒为 None，mux 时 fragment 按 kind 排序（video 先、audio 后）

### 阶段 5：上层编排与媒体功能
- [x] `session.py`（`reprise-runtime/src/session.rs`：纯序列化/文件 IO 核心 + 在线探测 `check_session_online`/`precheck_subscription`（请求预算包装、探测响应评估、本地/在线订阅评估、会话过期与授权拒绝分流）+ `runtime.rs` 的 `run_subscription_precheck`（skip_precheck 短路、授权拒绝逐曲继续不缓存、成功摘要缓存）；relogin 就绪检查在 `resilience.rs`；对照测试 `tests/session_probe.rs` 15 项）
- [x] `runtime.py`（核心下载流程优先；run/run_collection/run_batch/single_track 全部落地，E2E 已验证真实专辑 10/10 下载）
  - [x] Runtime 门面地基：`create`/`create_with`、访问器（`path`/`save_json`/`device`/`store_profile`/`store_session`/`session_profile`/`store_client`）、`classic_seed_ctx`（media_d80 + 账号材料）、media_d80 读取器；`MediaOutputs`；`make_store_client`
  - [x] `traced_http`：TracedHttp（clock offset 跟踪 + 控制/媒体请求计数、`_is_clock_authoritative`/`_CDN_HOST_RE`/clock-auth host 匹配）
  - [x] `RunContext` / `_prepare_run_context`：source 规范化、store profile 加载、session + AMP token 缓存播种（enhanced-hls 的 open_sap、relogin 回退待补）
  - [x] dispatch building blocks：`call_dispatch` / `dispatch_document_with_sbsync`（复用 reprise-net dispatch，返回 sbsync 原始包供 classic 绑定；派发已改走 StoreClient 认证请求，修复 MZFinance.NoAccount，f74c0f0）
  - [x] FPS 证书：`ensure_run_certificate` / `resolve_fps_certificate` / `validate_der_certificate`（显式路径/缓存/网络抓取三路径 + clock offset 保护 + 原子写缓存）
  - [x] `_execute_single_track` 主路径：`single_track.rs`（subplayback：dispatch→classic 回退→证书→master/variant→逐 key URI CKC（inline 优先）→下载→ALAC 收尾→sidecar→校验→结果字典；enhanced-hls：dev/media token→webPlayback→variant→单 CKC；AMD clock 重试、预取复用/忽略/失败重试、`TrackError` 结构化会话过期；7 项 mock 路由对照测试）
  - [x] 曲目元数据：`song_meta.rs`（`_resolve_song_meta`/`_resolve_song_meta_uncached`/`_merge_catalog_tracks`/`_enrich_track_metadata`/`_prepare_media_metadata`/`_ensure_amp_lyrics_tokens`/`resolve_storefront`；8 项对照测试）
  - [x] 输出收尾：`media_finalize.rs`（`_finalize_alac_output`/`_write_track_sidecars`/`_write_lyrics_sidecar`/`_write_cover_sidecar`/`_cover_sidecar_extension`/`_ffmpeg_decode_verify`/`_is_alac_quality`；8 项对照测试，含 ALAC 损坏帧修复 + `AlacBroken` 标签写盘）
  - [x] classic 回退：`classic_fallback.rs`（`_bind_classic_subkeybag`/`_try_execute_classic_assets`/`_execute_classic_track`；逐 sinf2 种子派生、资产回退顺序、HLS 兑底、结果字典；10 项对照测试，bind 成功路径受 fixture h3 长度限制在 crypto 层验证错误语义）
  - [x] resilience：`resilience.rs`（`inspect_relogin_readiness`/`_resolve_optional_store_profile`、`Runtime::login`（首启自举已实现：`device.json` 缺失时从 email/identity.json 派生身份、挂 provisioner，SP challenge 时现场供应 ADI 并写 `device.json`；`device.json` 存在但非法仍快速失败）、`_reconcile_device_storefront`、`_handle_session_expired` + `SessionExpired` 结构化错误；15 项对照测试 + 5 项首启单测，完整自举流程待用户真实登录验证）
  - [x] `run` 编排 B1（骨架）：`run.rs`（`Runtime::run` 单曲/集合两分支、`_resolve_catalog`（clock offset 保护 + dev token 回填）、lease 三件套（`start_lease`/`renew_lease_if_needed`/`stop_lease`）、`_execute_track_with_fallback` 质量优先级回退、目标规划（`track_output_dir`/`unique_batch_target`/`resolve_single_output`/`effective_dir_template` 等对照 hiro 模块级辅助）、`cover_position` 封面位置簿记接入 single_track/classic 解析点；顺序曲目循环；16 项对照测试）
  - [x] `run` 编排 B2（预取）：`prefetch.rs`（`Runtime::prefetch_track_stream` 对照 `_prefetch_track_stream`：subplayback dispatch→master/variant、AMD clock 重试、classic 早退、enhanced-hls token 链；`dir_group_key`/`prefetch_dir_group_tags` 目录组共享 (codec, quality) 标签；接入 `run_collection`（预取流复用 + 目录组标签优先）；7 项对照测试）
  - [x] `run` 编排 B3a（集合封面/playlist 写出）：`write_collection_cover` 对照 `_write_collection_cover`（集合自身 artwork 写 `cover.<ext>` sidecar，无 artwork 不写、xb 保留旧文件、全部失败降级日志）；`write_batch_playlist` 对照 `_write_batch_playlist`（save_playlist 时导出 `playlist.m3u8`，相对路径/文件名回退、title→stem 回退）；接入 `run_collection`（非流标签播放列表循环前写封面、流标签集合聚合 written_dirs 覆盖 summary_dir + 写封面、summary 报 playlist）；9 项对照测试
  - [x] `run` 编排 B3b（scoped 线程并发 `_run_song_jobs`）：SessionCore 内部可变（3b.2）+ per-track 链 `&RunContext`（4a）+ `run_one` 闭包提取 + `WorkSemaphore`（Mutex+Condvar，零新依赖）+ panic 崩溃自动串行回退均已落地，604 全绿。**多并发已恢复默认启用**：用户实测 4 并发稳定，GUI/runtime/CLI 默认 `song_concurrency=4`。
  - [x] `run` 编排 B3c（`run_batch` 多 URL 队列，顺序版）：`Runtime::run_batch` 对照 hiro `run_batch`（URL 解析失败/目录解析失败进 failed、全 station 批次跳过预检、station 降级记 NotImplemented、队列分类 station/集合/单曲、目录组预取接入、文件名预留 + 重复名分配、非流标签播放列表队列构造时写封面、流标签批次逐集合封面 + 去重、playlist 导出、summary 报 inputs/collections/playlist）；hiro `prefetch_song_metadata` 未引入（single_track 惰性解析等价）；7 项对照测试
- [x] `mux.py`、`mp4stream.py`、`alac_repair.py`（`reprise-crypto/src/mux.rs`、`mp4stream.rs`、`alac_repair.rs`；mux 5 项 + mp4stream 8 项 + alac_repair 14 项对照测试）
- [x] 外围后端：`doctor.py`、`device_admin.py`（先盘点与 reprise-auth 重叠、只搬差量）、`backends/port.py`（port.py 门面函数 `load_profile`/`require_store_profile`/`load_store_session`/`import_state_directory` 已入 `reprise-runtime/src/port.rs`；`make_store_client` 已按 StoreClient 构建器适配；`provision_store_from_challenge` 已入 `reprise-auth/src/profile.rs`（WP3，登录期 SP challenge 供应，pub API 供 device new 使用）；`open_sap_via_port` 已实现且 enhanced-hls 在用（原 `bag_string_map` 适配笔记已过时）。**自举决定（已更新）**：hiro 首启自举已加回 `Runtime::login`（`login_firstboot`：空 store 目录派生身份 → 挂 provisioner → SP challenge 时供应 ADI → 写 `device.json`，对齐 hiro `_firstboot_login_allowed` + `_attach_login_provisioner`）；供应原语 `provision_store_from_challenge` 已有 5 项离线测试，完整流程待用户真实登录验证）。**设备远程三件进展**：`new`/`slots`/`unbind` 均已实现——`new`（`Runtime::provision_device` 对齐 hiro `Runtime.provision_device` + port backend provision：身份派生、已有 wrapper F2 复用、storefront 回退（显式 > store.json > 143441-1,29）、写 `identity.json`/`device.json`；4 项离线单测 + CLI 参数/输出接线）；`slots`/`unbind` 见 `device_remote.rs`（slots 活体验证——当前 session 过期、命中 reauth 检测返回可操作提示；unbind 三条 CLI 校验路径确认 + 离线函数测试，未删真实账号槽位）。`device new` 活体验证仍受 GSA 证书链影响，离线测试覆盖完整预配链

### 阶段 6：Agent 友好 CLI 与配置
CLI 设计原则（先定接口再实现）：
- 非交互可完成全部操作：无 TTY 时不提示，输入全部由 flag / 环境变量 / stdin 提供（密码、2FA、确认等）；
- 双输出模式：默认人类可读，`--json` 输出结构化结果到 stdout；日志、进度、诊断一律走 stderr；
- 稳定契约：语义化退出码、错误信息可定位、`--dry-run`、幂等与可重试；
- 自描述：`--help` 覆盖全部参数与示例；配置探测走 `doctor --json`；
- 对齐 hiro 的 CLI 命令/参数与 TOML 配置语义，差异需记录；参数解析用 `clap`（derive）。
- [x] `config.py`（TOML 解析与参数校验）→ `reprise-cli/src/config.rs`：`--config` 预扫描、`./reprise.toml` 默认、全局段（defaults/global/network）+ 每命令段（`[run]`、`[session.check]` 等）、键名规范化、全键集校验（字符串/布尔/反向布尔对/quality/quality_priority/muxer/subtitles/video_quality/duration/limit/concurrency/song_concurrency/source/tracks/模板/徽标/lyrics_format/artwork/timeout/retries）、未知键报错。
- [x] `cli.py` / 二进制入口（WP6-1）→ `reprise-cli` crate（lib+bin `reprise`）：clap derive 命令树（run/session/classic/repair-alac/doctor/login/device）、`run` 全集 flag（CLI > 配置 > 默认 优先级）、单 URL→`Runtime::run` / 多 URL 或 `--batch-file`→`Runtime::run_batch`、输出契约（`--json` 完整 JSON / 人类可读摘要 / `-q` 静默，stdout 只承载结果）、语义化退出码（0 成功 / 1 动作失败（含批量有失败项）/ 2 配置与用法错误）、FPS 证书日志、`_format_run_summary` 人类可读摘要。
- [x] WP6-2（部分）：`session show/check`、`classic derive/decrypt`、`repair-alac`、`login` 接线到已有库函数（`commands/{session,classic,repair_alac,login}.rs`）；错误路径冒烟测试 8 项。`classic media-d80` 留 WP6-3。`login` 支持 TTY 交互登录（无 `--password-file` 且 TTY 时 `rpassword` 隐藏输入密码 + 交互式 2FA 提示，对齐 hiro getpass；非 TTY 保持 stdin/flag 不变，符合「无 TTY 不提示」）。
- [x] WP6-3（部分）：`classic media-d80`（`commands::classic::media_d80`：`--set` 安装 384/512B seed 校验后写 `<state>/media_d80.bin`；show 诊断动态 IC-Info.sids+device.json → 静态 → env，报告 source/fallback_seed/seed hex）；`tests/binary.rs` 14 项二进制级测试（`CARGO_BIN_EXE_reprise`、stdin 置 null 非交互：version/help→0、无 URL→1、未知命令→2、缺/坏 config→2、session show 缺失→1 / --json 成功→0、derive/repair 缺失→1、login 无密码不挂起→1）。
- [x] WP6-3 余项：`--dry-run` inspect 模式（`--list-variants` 已决定不做：有链接的用户已在 Apple Music 页面、直接看格式即可）：`reprise-runtime/src/inspect.rs` 规划（prefetch 解析 master/classic、不拉 segment/CKC、不创建目录/文件），payload 对齐 hiro（`mode=dry-run`/`dry_run`/`planned_count`/`failed_count`/`tracks[].selected_variant`/`media_request_count=0`），CLI `run --dry-run` 接线。
- [x] 阶段 5 依赖：`doctor`、`device *`（device_admin 搬差量）接线（`device new/slots/unbind` 均已接线）。
  - `device_admin` 库层进度：`show_device`/`list_devices`/`remove_device`（WP5 块 1/2）+ `verify_device` + `export_device`/`import_device_dir`（WP5-2：ADI envelope/tag/解密复用 `import_state_directory`、导出/导入均前后 verify、全离线；17 项集成测试含真实 fixture 解密）。
  - CLI 接线进度：`device list/show/remove`（块 1/2）+ `device verify/export/import`（WP5-2：verify print_json+退出码 0/1、export print_json、import emit_action_output；4 项二进制测试）。
  - `doctor`（WP5-3）：离线状态就绪诊断 `reprise-runtime/src/doctor.rs`（`validate_der_bytes`/`inspect_device_state`/`inspect_session_state`/`inspect_cert_state`/`inspect_state_readiness`/`build_doctor_report`）+ CLI `doctor` 接线（print_json 报告；`--net` 端点探测、`--selftest` 警告后忽略）；12 项库测试 + 2 项二进制测试。网络部分已实现：`probe_endpoints`/`probe_net`（`doctor --net`，5 端点 GET + TLS/HTTP 状态，对照 hiro `probe_endpoints`；偏差：ureq TLS 内含于 GET、不单独报版本号）；kotone 自检不适用、警告后忽略。
  - 已做：`new`（`Runtime::provision_device` + CLI 参数对齐 hiro：`--username/--state/--start-url/--storefront/--proxy/--cacert/--insecure`、payload 与摘要输出；4 项离线单测 + 二进制参数测试）、`slots`/`unbind`（远程 store API，`device_remote.rs`；slots 活体验证、unbind CLI 校验 + 离线测试，未删真实槽位）、doctor `--net` 端点探测。
- 与 hiro 的差异（已记录）：
  - `--cacert`/`--insecure`/`timeout`/`retries`：UreqClient 暂不支持，警告后忽略；
  - `--subtitles`/`--duration`/`--limit`：radio 未实现（后续可选），警告后忽略；
  - `--song-concurrency`>1：B3b 并发前恒为串行，警告；
  - BooleanOptionalAction 正形式（如 `--embed-lyrics`）在默认开启时冗余，只保留 `--no-X` 负形式（语义等价）；
  - `--dry-run`：已实现（runtime 规划，零媒体请求、不落盘）；`--list-variants` 已决定不做（仍报未实现）。
  - 配置回退（CLI > 配置 > 默认）目前仅 `run` 命令完整实现；session/classic/repair-alac/login 直接用 CLI 参数（后续可扩展）。

### GPUI 前置准备：统一下载编排层（阶段 7 前置）

> 动机：当前各源下载各自为政（Qobuz `download_album/single`、网易云 `Engine::download_track/collection`、Apple `Runtime::run/run_collection`），CLI 按源分支；搜索已统一（`unified_search`）但下载未统一。阶段 7 的「下载队列与进度」需要一个统一编排层来复用，否则 GUI 得按源各写一遍编排、做不成薄壳。

- [x] **三源下载归一为统一编排接口**（`reprise-runtime`）：输入 源 + 目标（URL/ID）+ 选项（音质/输出目录/命名模板），输出统一进度回调 + 统一结果/错误类型。薄层即可，不重构各源内部。
- [x] **CLI 收敛按源分支**：`run`/`qobuz`/`netease` 下载子命令改走统一编排层（保留各源特有参数）。
- [x] 验证：GUI「下载队列与进度」能直接调这层（阶段 7 前置冒烟）。

### 阶段 7：GPUI 桌面应用

> 布局定稿（讨论确定）：左侧 tab 顺序 **下载/队列/账户/日志/设置**。
> - 下载：URL/文本搜索 + 源复选框（喂 `SearchOptions.sources`）；结果瀑布流，第一层卡片=封面+信息；点卡片列内展开各源行（左=源图标+名，右=格式胶囊）；点供应商行弹居中模态：大封面+对齐信息、供应商锁定所点、**横向可拖拽格式偏好（临时，初始化自该源全局链，从左到右命中即停）**、并发 1–8 下拉（曲目级）、下载按钮入队。
> - 队列：横条瀑布卡，左=信息右=进度条+自适应 MB/KB·s；右上=打开文件位置，失败卡变色+重试；**不做暂停/继续**（编排层无取消令牌）。
> - 账户：横向大卡展开=账号/密码/2FA/网易云二维码 + 登录 + 测试连接。
> - 日志：接 stderr logger 进 UI。
> - 设置：主题深/浅/跟随系统、语言中英、默认并发（段级+曲目级**两个都开放**）、默认输出目录、**每供应商全局质量偏好链**（横向可拖拽；Qobuz 后端仅单 quality，按其自身形态）、模板/封面/歌词/代理等，读写同一份 `reprise.toml`。
> - UI chrome 中英双语；**后端错误文案为英文**（见阶段 8 英化项）。
- 新建 `reprise-gui` crate；业务逻辑复用共享库（session/runtime/config），GUI 只是薄壳
- [x] 应用骨架与全局状态
- [x] 设备初始化与登录（含 2FA，复用 auth 会话）——GUI 账户页：Apple 邮箱/密码/2FA（登录回调轮询 otp_slot）、Qobuz 登录持久化、网易云窗口内二维码 + 轮询；测试连接按源 ping。
- [x] 链接/搜索 → 选曲 → 下载队列与进度——下载页分组卡片/展开源行/居中模态（临时质量链 + 并发下拉）；队列页进度条/速度/重试/打开文件位置；worker 线程调统一编排层。
- [x] 设置（读写同一份 TOML 配置）与日志/错误展示——设置页草稿表单写回 reprise.toml（标准键进 [defaults]，GUI 私有进 [gui]，CLI 跳过该段）；日志页接 stderr logger sink。
- [x] 按定稿重构五页：共享主题与组件、分列结果和弹窗、队列状态、展开账户卡、日志筛选、分组设置和固定保存区。
- [x] 浅深配色换为 JetBrains Islands Light / Dark，降低普通控件的彩色面积；对比度测试与 Windows 双主题截图验证通过。
- [x] 内置四个主题系列，设置与下载弹窗使用锚定式下拉，品牌图标编译时内嵌；GUI 构建及单测通过。
- [x] GUI 冒烟测试（已验证 Windows 五页切换、展开账户卡、主题落盘和高 DPI 窄窗；用户确认阶段 7 已完成）
- [x] 全局反馈体系：toast（最多 4 条、自动过期）、顶部告警条、通用对话框与错误详情/复制（`feedback.rs`）；模态遮罩不再误触背景关闭。
- [x] 日志页增强：本地时间戳、运行时最低级别、级别筛选与整行告警底色、自动跟随；设置保存改为 toast 提示。
- [x] 软件内更新：GitHub Release 只读检查（302 tag + expanded_assets HTML 摘要，回退 API）、SHA-256 fail-closed 校验、白名单 exe + PE 头校验、Windows 自替换与失败恢复、重启后清理 `.old` 与暂存目录；设置页“关于与更新”卡片 + 启动后台检查 + 告警条入口。
- [x] Release 打包脚本 `scripts/release.ps1`（输出 `dist\reprise-windows-x64.zip`，含 exe/LICENSE/LICENSE-MIT/README.txt；品牌显示名统一为 Reprise）。

> 保留边界：Apple 入队仍未接线（RunOptions 无 Default + 需登录会话）；封面使用音乐图标占位（SearchHit 无 artwork 字段）。

### 阶段 8：端到端集成与收尾
- [x] **gpui 工具链探针（2026-12-20 实测）**：crates.io `gpui`+`gpui_platform` 0.3.0，依赖声明 `default-features=false, features=["font-kit"]`（`windows-manifest` 被 gpui_platform 强制开启，embed-resource 需 windres+gcc）；**stable ≥1.100**（`trim_prefix` 1.100 稳定化；rust-std 必须与 rustc 同版本，半残工具链会报 `core compiled by an incompatible version` 等怪错）；Windows SDK 10.0.18362 提供 `fxc.exe`（用 `GPUI_FXC_PATH` 指定）；WinLibs mingw64 提供 windres/gcc（资源编译需 gcc 在 PATH）。windows-gnu 下 check/build/链接/开窗口冒烟全过。
- [x] **lib 错误文案与 CLI 界面文案英化**（中文注释保留；测试夹具与开发者向消息不动；GUI 中英 chrome 文案阶段 7 建）
- [x] **前置调研（已完成）**：登录与 Apple ID 风控 —— hiro 是唯一完整登录参照（kotone 纯格式层无登录；AppleMusicDecrypt VM + 公共 JWT 不可复用）。hiro 首次登录靠「登录自举」（空 store 目录 + email → 现场供应 ADI）。风控结论：Apple 锁是**临时、非永久封禁**，与登录频率/IP/设备相关；reprised 的 ADI 供应方式较像真实 Android 设备，风险中低。**缓解**：优先备用 Apple ID、可信网络登录、避开 VPN/异常 IP、低请求量、不快速反复登录。**登录一律用户亲自操作**（agent 不经手密码）；状态目录不提交 git。
  - 已知：AppleMusicDecrypt 登录态**不可复用**（账号在 QEMU VM qcow2 里 + 下载用页面抠的公共 JWT + Widevine，与 reprised 的 SAP/ADI 设备身份 + session 不兼容）。
  - 初始化路径已定：**重启登录自举**（`Runtime::login` → `login_firstboot` 已实现）。首次登录 = `reprise login --email <AppleID>`（用户亲自跑，输密码 + 2FA），成功后写 device.json + session，`run`/E2E 即可用（**E2E 已验证：真实专辑 10/10 下载成功，215 MiB**）。剩余在线特性（device 远程三件 + `doctor --net` **已确认要做**）：`device new`/`slots`/`unbind`、`doctor --net`；`--dry-run` 推迟、`--list-variants` 已决定不做。
- [x] 端到端集成测试与收尾：真实专辑 10/10 下载成功（215 MiB、alac、artwork 10/10）；`device slots` 活体验证；`device unbind` CLI 校验确认；`doctor --net` 5 端点探测可用。`device new` 已实现（离线预配链测试通过，活体验证受 GSA 证书链影响）；多并发下载经用户复测正常（`--song-concurrency 4` 可用），原停滞项关闭。

## 本地资料库（L1–L4 已完成；剩余项见 TODO.md）

> 定位：GUI 首个默认首页“资料库”的本地音乐管理能力；CLI 只负责下载，不要求等价曲库命令。调研记录见 `docs/LIBRARY_RESEARCH.md`。设计已结合真实下载产物（Radiohead《The Bends》12 首 ALAC/M4A）采样验证并定稿。

**已确认决策**：
- **索引模型**：文件系统是唯一事实来源，SQLite 仅作可删除重建的查询缓存；扫描只读，根目录等用户设置进配置，不依赖索引。
- **最小表**：`library_roots`、`albums`、`tracks`；其中 `albums` 作为可由 `tracks` 重建的物化缓存，不单独承载用户数据。artist 独立表、FTS、播放记录等按需再加。
- **技术路线**：优先纯 Rust；**ffmpeg 不作为运行时依赖**；标签沿用 `lofty`，引入 `rusqlite`（bundled）；不引入图片缩放库。
- **代码落位**：`reprise-runtime/src/library/`（db/metadata/scan/cover/query 子模块）。
- **首版格式**：ALAC/M4A、FLAC、MP3、AAC、WAV。
- **CLI 边界**：不新增资料库命令；资料库业务逻辑放库层，GUI 薄壳调用。
- **存储位置**：索引 `state/library.db`；封面缓存 `state/library_cache/covers/<hash>.<ext>`（可删重建）；配置 `[library] roots = [...]`。
- **根目录**：`[defaults].out`（项目下载目录）自动纳入、可移除；用户可添加任意目录；递归扫描不限深度（支持 `/music/专辑/*.flac`、`/music/歌手/专辑/*` 等任意布局）；忽略系统/隐藏目录。
- **默认下载布局**（各源统一）：单曲平铺在下载目录根；专辑下载到 `<下载目录>/<专辑名>/`。
- **封面直显原图**：不生成缩略图；外置封面直接引用文件路径；仅内嵌封面时提取原始字节到缓存（按内容 hash 去重）。实测外置 `cover.jpg` 与内嵌 JPEG（`PictureType=Other`）并存且一致；提取内嵌不限定 FrontCover。
- **排序**：专辑墙按名称首字正/反序（排序键 = 规范化小写名称，Unicode 字典序，不引入拼音等额外依赖）；手工排序作为后续第三种状态，`albums` 预留排序状态/手动序号字段。艺术家视图长期搁置。

**6 条设计（已验证定稿）**：
- **专辑键**：`MusicBrainz Album/ReleaseGroup ID > 规范化(albumartist 或 artist) + 规范化(album) > 非根目录父目录名` 逐级回退（显式分组键待自定义标签读取能力后置）；根目录直属文件缺 album 标签归「未知专辑」（旧默认扁平布局遗留，不能把根目录名当专辑）；排序字段与身份字段分开。
- **专辑缓存**：`albums` 保留为可重建物化缓存，用于封面墙、专辑级展示与统计，不作为唯一事实来源。
- **分组来源**：标签优先，目录兜底仅对非根目录子目录生效；不默认“一目录 = 一专辑”，也不以首曲标签覆盖整张专辑。
- **缺失文件**：先标记缺失/不可用并隐藏，不立即硬删；区分根目录离线与文件删除；同根内按 `(file_size, mtime_ns)` 1:1 识别移动/重命名并复用曲目 id/first_seen。
- **来源与覆盖状态**：封面/歌词/响度记录来源、时间与手动覆盖状态；封面优先级 手动 > 外置 > 内嵌；歌词识别同目录同名 `.lrc` 并记录 mtime；响度测量值与写回标签状态分开。
- **艺术家模型**：L1 保留单艺术家展示文本，schema/API 预留扩展多艺术家/credits（如 `artists_json`），不把单字符串当最终模型。

**其他**：
- **扫描**：启动增量扫描（`path + size + mtime` 未变跳过）+ 手动重扫；白名单扩展名（大小写不敏感）；进度/错误事件发 GUI，支持取消；单文件失败跳过隔离；`notify` 监听根目录（白名单过滤 + 800ms 去抖）触发增量刷新；移动/重命名识别已做。
- **编辑写回**：元数据写内嵌标签，封面/歌词写外置 sidecar；原子替换与失败回滚，是否默认备份待确认；sidecar 命名待结合参考实现与真实文件定。
- **响度**：参考 foobar2000 行为（闭源，只能做行为对照；默认 `-18 LUFS`、track+album、true peak/防削波）；不复制其代码，不依赖 ffmpeg。

**L1 拆分**：
- [x] **L1a 配置与数据层**：`[library] roots` 读取/保存（含默认下载目录自动纳入/可移除；CLI 跳过该段、GUI 保存保留）；`rusqlite`(bundled) 接入、`state/library.db` schema（library_roots/albums/tracks、user_version 重建）、删库重建、根目录同步与孤儿专辑清理；8 单测
- [x] **L1b 元数据读取与专辑归并**：`lofty` 读取字段（title/artist/albumartist/album/disc/track/year/genre/duration/sample_rate/bits/bitrate/内嵌封面有无/MB Release+ReleaseGroup ID）+ 专辑键回退（MBID > RG > 规范化 albumartist/artist+album > 非根父目录名 > unknown）+ 规范化/排序键；9 单测（含最小 WAV 读取与坏文件）；显式分组键暂缓（lofty 0.26 不暴露未映射自由格式标签）
- [x] **L1c 扫描器**：递归遍历（任意深度、忽略隐藏/系统目录）、白名单、增量跳过（path+size+mtime，侧车变更也会刷新）、缺失标记、根离线（曲目保留不标缺失、专辑缓存隐藏）、进度/取消、只读保证、单文件错误隔离；6 单测
- [x] **L1d 封面与歌词**：外置封面候选识别（cover/folder/front/album/front cover + jpg/jpeg/png/webp/bmp）、外置优先内嵌提取到 `state/library_cache/covers/<sha256>.<ext>` 去重、歌词侧车同名/`曲名 - 艺人`/`艺人 - 曲名` 识别+mtime（按 `.ttml → .yrc → .lrc → .txt` 优先，支持标签内嵌歌词）；4 单测+扫描集成测试
- [x] **L1e 查询 API**：专辑列表（首字排序正/反序、标题/艺人过滤）、专辑详情（可见曲目按碟号/曲号/标题排序）、跨专辑搜索（LIKE 转义）、统计、根状态；4 单测
- [x] **L1f GUI 资料库页**：Tab 首位且默认首页、根目录管理（添加/移除、离线标记）、专辑墙（原图直显）、搜索（内存过滤）、名称正/反序、扫描进度/错误/空状态、专辑详情/曲目列表（`view_library.rs`）；启动后台增量扫描
- [x] **L1g 集成验收**：真实下载目录（The Bends 12 首 M4A + cover.jpg）扫描 → 1 张专辑/12 首/外置封面/无错误，二次扫描全跳过；扫描不修改音乐文件、删 DB 重建、根离线/缺失由单测覆盖；更新 TODO/DESIGN
- 验收：添加目录可扫描；重启不全量重扫；变更可增量刷新；删 DB 可重建；扫描不修改音乐文件

**后续阶段**：
- [x] **L2 元数据/封面编辑**（部分收尾）
  - 已做：单曲元数据双列编辑弹窗（内嵌写回、原子替换、失败不变原文件）；封面悬浮编辑（单曲/专辑，内嵌+外置替换）；专辑菜单（删除=移入回收站并清理封面/歌词侧车/空目录、打开文件位置）；后台增量重扫刷新索引；曲目展开元数据展示
  - 滞后：冲突检测、备份、局部刷新（用户确认当前全局重扫足够）；歌词编辑暂不做（全屏歌词展示已另行完成）；专辑级统一微调不做（多选批量编辑用于散曲合并/部分字段修订，见 L4）
- [x] **L3 响度测量与写入**（主体完成，见 `docs/LOUDNESS_RESEARCH.md`）
  - 选型：`symphonia`（all features，纯 Rust/MPL-2.0）+ `ebur128`（MIT）+ 自研多相插值 True Peak（倍数 1/2/4/8 可编辑，48-tap 窗 sinc）；真实 M4A/ALAC 专辑验证可解码测量（12 首 x4 并行后 ≈15.7s release）
  - 测量：每曲 EBU R128 集成响度 + LRA + True Peak；专辑用多实例门限聚合（`loudness_global_multiple`）与最大峰值
  - 写入：ReplayGain 四件套（`REPLAYGAIN_TRACK/ALBUM_GAIN/PEAK`，原子替换、失败隔离）；参考响度预设（ReplayGain -18 / EBU -23 / Streaming -14 / Apple -16，可切换并持久化 `[gui].replaygain_target_lufs`）；`replaygain_true_peak_oversample` 可编辑并持久化
  - GUI：专辑菜单「增益扫描」→ 弹窗配置（参考响度/过采样/R128）→ 同窗进度条（可取消）→ 结果表（左曲名右 LUFS/增益/True Peak + 专辑汇总 + 削波提示 + 分割线）→ 应用/取消
  - 播放端配置已落 `[gui]`：`replaygain_mode`(off/track/album)、`replaygain_preamp_db`、`replaygain_prevent_clipping`（播放器接入与设置页 UI 见「本地播放器 P2」）
  - 已做：可选 R128 标签开关（结果弹窗 chip，持久化 `[gui].replaygain_write_r128`，仅 FLAC/Ogg/Opus 写 Q7.8 `R128_TRACK/ALBUM_GAIN`）；按曲并行测量（线程数=`available_parallelism()`，本机 4 线程 The Bends x4 45.7s→15.7s）；未做/后续：设置页可视化（播放端三项）、`REPLAYGAIN_REFERENCE_LOUDNESS` 标签（lofty 0.26 不暴露未映射自定义标签，需手写容器格式，暂缓）
**资料库已完成补充（后续清单已完成项）**：
- [x] 多格式真实样本验证（临时下载 FLAC/MP3/M4A(ALAC+AAC)/WAV 样本）：扫描、元数据编辑往返、封面写回、ReplayGain 四件套写回、R128 仅 FLAC 写入、响度/True Peak 测量全部通过；重扫刷新正常（样本未入库）
- [x] 手工排序（第三种排序状态，排序按钮三态循环 `bars-arrow-up/bars-arrow-down/arrows-up-down`，卡片悬浮前后移动按钮；顺序存 `[library].album_order`）
- [x] 响度 True Peak 插值优化：倍数 1/2/4/8 编译期特化 + 镜像缓冲（The Bends 12 首 x4 15.7s→10.7s，x8 14.5s→10.9s，数值与优化前一致）
- [x] GUI 搜索接入库层元数据检索：有关键词分「专辑」「曲目」两段展示，曲目点击定位所属专辑（单曲折入未知专辑）；无关键词仍为专辑墙 + 排序
- **L4 后续**（已实现并提交）：
  - [x] 文件监听与自动增量刷新：`library::watch`（notify 9.0.1 递归监听根目录，音频/封面/歌词/目录白名单，800ms 去抖）；GUI `LibraryFsChanged` 事件，扫描中合并为 pending 完成后补扫；根目录增删/切页重建 watcher；2 单测
  - [x] 重命名/移动识别：扫描时同根未出现在新路径集合的旧条目按 `(file_size, mtime_ns)` 1:1 匹配，UPDATE 迁移保留 id/first_seen 并清 missing_since；测试覆盖同目录重命名与跨目录移动
  - [x] 未知专辑散曲汇聚 + 多选批量编辑：未知卡片动态汇聚 `unknown` 组与可见单曲组（>=2 自动拆回）；库层 `TagPatch`/`edit_tracks` 部分字段写回（失败隔离/可取消）；GUI 曲目多选、全选与批量编辑弹窗（artist/album_artist/album/year/genre），合并专辑需同时填 album+album_artist；测试覆盖汇聚/拆分与批量合并
  - [x] 元数据全库检索：`query::search` 覆盖专辑（title/album_artist）与曲目（title/artist/album_artist/album/genre），LIKE 转义；测试覆盖字段匹配与通配符转义
  - [x] 播放归一化纯函数：`library/replaygain.rs` 解析 `REPLAYGAIN_*` 并回退 R128 Q7.8（+5 dB 到 -18 LUFS）、preamp 与峰值防削波、album 回退 track、仅 R128 无峰值不预测削波；6 单测（含写读回环）

**待调研**：
- [x] 调研成熟开源资料库的索引/扫描/专辑归并/编辑/响度设计（Navidrome、Strawberry、beets、Kodi、Jellyfin、gonic、Quod Libet）；成果见 `docs/LIBRARY_RESEARCH.md`
- [x] 结合真实下载产物确认 6 条暂定设计、封面/歌词识别规则（见 `docs/LIBRARY_RESEARCH.md` 采样节）；更多旧库边界情况用测试 fixture 覆盖

## 多源扩展（当前优先：网易云 + Qobuz）

> 战略：reprised 差异化 = **Rust 原生 + GPUI 桌面 + 多源**（hiro/AMDL 均 Apple 单源）。调研详见 `docs/MULTI_SOURCE.md` / `docs/ECOSYSTEM.md` / `docs/COMPARISON.md`。

**已确认决策**：
- **源**：网易云（中文曲库）+ Qobuz（hi-res FLAC）；TIDAL 缓议；Spotify 不做 hifi 源（无无损）。
- **实现路线**：借参考逻辑 + **ureq 自实现**（**不引 tokio/reqwest**，保住「纯 Rust + 轻+小+快」）。参考：网易云=NeteaseMusicDownloader（AGPL-3.0 同许可）、Qobuz=qobuz-api（作蓝图）、中国平台解密=KGG-Decryptor `formats.rs`（MIT）。
- **lofty**：直接引入（FLAC/音频打标；Qobuz/网易云无损均为 FLAC）。
- **账号策略**：Qobuz 无损为账号制（需订阅）；网易云默认账号制，另增**免登录取流源 GD Studio API**（未登录默认勾选、登录后默认官方，互斥可切换，来源与 CC BY-NC 4.0 非商用标注见 GUI）；中国平台缓存解密（formats.rs）为被动 utility（附赠 QQ/酷狗/酷我）。
- **功能**：补 ①跨源搜索 ⑤富标签+命名模板 ⑥codec 回退 ⑦完整性校验（②FLAC 转码、③MCP、④多流对冲 不做/缓）。
- **验证约束**：Qobuz 无账号→mock 测试；网易云无损需 VIP 账号（用户侧）。

**阶段清单**：
- [x] M1 源抽象：`Source` 枚举 + URL 分发（`from_url`）+ `SourceTrack` 源无关统一曲目模型（`reprise-runtime/src/sources.rs`，5 单测）；搜索/下载 trait 随首个源（M3）具体化
- [x] M2a 解密地基：拆 KGG-Decryptor `formats.rs` → `reprise-crypto/src/chinese.rs`（NCM/KWM/KGM v3/KGE 解密，零新依赖）+ `reprise decrypt` 命令（8 单测 + 2 E2E）
- [x] M2b QMC 系列（QQ）/KGM v5/KGG 解密：`reprise-crypto/src/qmc.rs`（TEA/derive_key/QmcCipher(Map/Rc4/Static)/decrypt_qmc/KGG 头解析/MMKV 密钥库）+ `chinese::decrypt_bytes_with_keys` 带密钥入口 + `decrypt` CLI 加 `--ekey/--ekey-file/--keys-json/--mmkv`；KGMusicV3.db（SQLite）不自动提取（保持纯 Rust+轻，密钥经 CLI 显式提供）；musicex/STag 尾部需会话取钥，干净报错
- [x] M3 Qobuz 源：`reprise-runtime/src/sources/qobuz.rs`（登录 MD5 口令 + 会话持久化 qobuz.json、请求签名 MD5(METHOD+endpoint+排序 params+secret)、搜索/专辑/曲目、getFileUrl 直链 + Range 续传 + 音质回退链 27→7→6→5、lofty Vorbis/ID3 打标 + 封面）+ `reprise qobuz login/search/album/track` CLI；mock 测试（15 集成 + 9 单测 + 5 CLI E2E）
- [x] M4 网易云源：`reprise-runtime/src/sources/netease/`（eapi AES-128-ECB/PKCS7 编解码 + 匿名访客用户名、桌面客户端风控 UA/header/cookie/节流、QR·手机·cookie 导入登录、歌单/专辑/单曲/搜索目录、AIMD 自适应并发 + 分块 Range + `.resume` 断点续传 + MD5 校验下载引擎、lofty 打标 + 封面 + LRC 旁路）+ `reprise netease login/search/playlist/album/song/logout` CLI；移植自 NeteaseMusicDownloader（AGPL-3.0，保留出处）；mock 测试（6 引擎集成 + 4 CLI E2E + 单测）
- [x] M5 功能 ①⑤⑥⑦：①`reprise search` 跨源统一搜索（Apple iTunes 公共 API/网易云/Qobuz，逐源 best-effort）；⑤`sources/naming.rs` 命名模板桥接（复用 urls.rs 模板引擎，netease/qobuz 下载加 `--name-template/--dir-template`）；⑥netease `--quality-priority` 音质回退链（逐个尝试取第一个可用）；⑦`reprise verify` 离线完整性校验（大小/MD5，netease 引擎落盘校验已有）
- [x] 网易云免登录取流源（GD Studio API）：`sources/netease/gd.rs`（`types=url&source=netease`，`br` 128/192/320/740/999 映射、串行双窗口限流（10s≤5、60s≤10）+ 最小间隔 + 429/503 按 Retry-After 退避 + 360s 直链缓存、第三方 size 不作分块/校验依据）；`ResolveSource`（official/gd/auto：未登录默认 gd）；GUI 网易云卡片互斥打勾复选框（扫码登录 / GD Studio API，含 CC BY-NC 4.0 署名与非商用标注）+ 设置页质量偏好中的取流源下拉（auto/official/gd，共用 `[gui] netease_source`）；CLI `netease --source auto|official|gd`；mock 单测 + GD 下载集成测试

## 本地播放器

- [x] **P0 软件验证**：整数 WAV → 原值 PCM → Mock 端点，覆盖预填、暂停恢复、seek 清空及尾帧排空（SP-ACC-SW-01/03/05 的原型验证）。
- [x] **P0 格式验证**：5 个 fixture 核实显式 32-bit FLAC 帧、32-bit ALAC CAF escape 帧、Ogg Opus、MP3 与 AAC/M4A 裁切，结果见 `docs/PLAYER_RESEARCH.md`。
- [x] **P0 Windows 验证**：WASAPI 探针实测端点枚举、独占协商、事件整块写入、端点时钟和设备重开，结果见 `docs/PLAYER_RESEARCH.md`。

**P1 播放器（已落地部分；剩余验收项见 TODO.md）**：
  - [x] 运行库逐包 PCM 解码与帧级定位首批实现。测试覆盖整数 WAV、24-in-32、f32 样本位模式、WAV 定位和 MP3 裁切后定位。
  - [x] 单曲 WASAPI 播放引擎。有界 PCM 环形缓冲、独占优先与同端点共享回退、端点时钟、播放中数字音量、暂停释放与同端点恢复。
  - [x] 资料库单曲入口及全局顶部播放条。播放、暂停、恢复、停止、进度定位、设备选择和播放设置持久化。
  - [x] 设置页提供 WASAPI 独占／共享与设备组合下拉框。运行库保留信号路径诊断。
  - [x] 专辑顺播队列，覆盖从指定曲目开始、上一曲、下一曲和自然播完前进。
  - [x] 队列添加、移除、重排、乱序播放、单曲及队列循环。乱序和循环互斥。
  - [x] 同格式曲目共用输出流，端点消费到边界时切换曲目位置。不同格式排空后重新协商。
  - [x] 监听当前端点移除、禁用和格式变更。默认设备变化不触发改投。
  - [x] AAC/M4A 单段等速编辑列表裁切，复用样本验证播放长度与定位。
  - [x] 32-bit ALAC 双声道 M4A 压缩帧逐样本与跨包定位验证，补测 24-bit FLAC。
  - [x] 本机 44.1 kHz/16 位与 48 kHz/24-in-32 独占切换，同格式单流顺播和满核压力验证。
  - [x] 播放设置往返与损坏恢复，缺失端点可重试，连续 50 次定位及切歌的流代次与位置检查。

**P2 体验扩展（ReplayGain 播放接入 + 侧栏监控）**：
  - [x] 播放端 ReplayGain：解码线程按曲读取 ReplayGain/R128 标签，结合 `[gui] replaygain_mode/preamp_db/prevent_clipping` 在打包 PCM 前逐帧应用增益（整数按有效位钳制、浮点钳制 ±1；关闭/无标签时保持原样本）；设置变化通过原子量实时下发，同流顺播切轨自动重算；`PlaybackSnapshot` 暴露当前生效增益（dB）。
  - [x] 设置页 ReplayGain 分组：响度标准化 off/track/album、预增益 -12..+12 步进 1 dB、防止削波开关，持久化到 `[gui]`。
  - [x] 侧栏底部纯文本状态区（无标题、无卡片/底色/边框，字段名统一英文）：播放字段（Output、Source、Container、Codec、ReplayGain、Buffer、Underruns、仅异常显示 Error）；存在下载任务时追加 Downloads（Active、Failed 仅失败时、Speed、Progress）；`PlaybackSnapshot` 增加环形缓冲 filled/capacity/target 实时字段。
  - [x] 测试：`player::playback` 新增 ReplayGain 缩放/钳制单测；`cargo test -p reprise-runtime --lib playback::` 4/4；`cargo check -p reprise-gui` 通过（仅既有 `view_player.rs` 未使用变量警告）。

## 全屏播放与歌词（Apple Music 风格）

> 目标：先做“朴素但流畅”的全屏播放/歌词基础，再逐步逼近 Apple Music 的逐词动画与观感；背景作为下一阶段单独推进。

### 已完成（歌词 + 全屏播放页）
- [x] 播放栏封面悬浮入口（Heroicons `arrows-pointing-out`）点击进入全屏播放页；左侧大封面/歌曲信息/上一曲·播放暂停·下一曲（灰色圆形控件）/可拖拽且可点击跳转的进度条/底部信息；歌曲信息区右侧显示采样率与 `XmXXs/XmXXs` 时间进度；全屏页支持 `[` / `]` 微调歌词偏移（±50ms，持久化 `lyrics_offset_ms`）
- [x] 多格式歌词加载与统一模型（`reprise-runtime/src/lyrics.rs`）：TTML（Apple，逐词/翻译/音译/对唱 `ttm:agent`/背景人声 `x-bg` 精确拆分）、网易云 YRC（逐词）、增强 LRC（`<mm:ss.xx>`）、普通 LRC、纯文本；侧车查找 `.ttml → .yrc → .lrc → .txt` + 内嵌歌词；网易云下载额外写 `.translation.lrc` / `.romaji.lrc` 并加载期合并
- [x] Apple GUI 下载歌词请求改存 `.ttml` 侧车保留词级/翻译/对唱/背景信息；网易云写 `.yrc`；逐词时间缺失时自动回退整行匀速扫亮；纯文本静态展示
- [x] 全屏歌词绘制（GPUI canvas + `LineLayout`）：左对齐换行/行平衡、逐词边界换行、当前行 24→34px 字号过渡 + 逐词/整行软边扫亮、非当前行按距离压暗（未开始行额外缩小 21/19/17.5px + SEMIBOLD + 降透明度近似景深）、翻译/音译当前行下方显示、对唱左右对齐、背景人声小字暗色、底部歌曲信息块及曲末对齐
- [x] 逐词弹性缩放与长音上浮（当前词 sin 曲线缩放/上浮，长音节强调更强）、逐行透明度平滑弹簧、弹簧居中滚动、间奏三点圆点提前 700ms 淡入 + 正弦呼吸 + 淡出、滚轮手动浏览且 3 秒后回归自动跟随、点击任意歌词行 seek
- [x] 暂停时停帧（播放/滚动/淡入/过渡结束后停止请求动画帧）+ 换行布局缓存
- [x] 歌词多行副行与动态行高：翻译/音译按可用宽度预拆行，多条副行跟随对应源行最后一行；每行 focus 独立平滑（`fs_line_focus`），行高在 84px 基准上按聚焦状态动态插值；滚动目标、间奏/曲末定位、点击 seek 命中均改用动态行高与行顶重算；`lyrics_canvas` 按动态位置绘制多行副行
- [x] Qobuz 歌词：下载时 `QobuzClient::fetch_lyrics` 请求 `/track/get?track_id=...&extra=lyrics`，优先 `lyrics.sync` 再退回 `lyrics.text`，写同名 `.lrc` 侧车（best-effort，不破坏音频下载；已有文件默认覆盖由 `write_lyrics` 控制）；CLI 新增 `--no-lyrics`，GUI Qobuz 表单 `fetch_lyrics` 接入任务参数；单测覆盖 JSON 选择与侧车写入/覆盖
- [x] 120Hz/高刷支持：全屏动画全部使用真实 `Instant` 时间差（无固定 16ms/60fps 假设），GPUI Windows 帧调度跟随 DWM 合成器 vsync；能量衰减期间继续请求动画帧；本机仅 60Hz，120Hz 实机未验证
- [x] 本地播放队列第一档（参考 AMLL `NowPlaylistCard`）：随窗口 50vh 半透明深色面板、封面 + 歌名/副标题两行、当前行高亮与播放指示、双击播放、悬浮操作（上移/下移/移出，乱序隐藏上移下移）、当前行自动滚入可见区域、按实际乱序播放顺序展示
- [x] 资料库专辑详情：复选框默认隐藏（仅专辑菜单「批量编辑」进入选择模式）、移除单曲播放/加号常驻按钮、双击播放、单曲右键菜单（插播/最后播放/打开文件位置）、专辑菜单批量编辑入口
- [x] 播放控制：手动上一曲/下一曲按队列循环（首曲上一首回末曲，按钮始终可用不变色）；曲目级并发默认 4


### 全屏播放 HiDPI 与单击全屏
- [x] 全屏播放 `□` 改回单击：顶部拖拽条 `.right(px(132.0))`，不遮挡标题栏按钮
- [x] 全屏播放 HiDPI（4K）布局打磨：字体随视口高度缩放（`ui = (viewport_height / 1080).clamp(1.0, 3.0)`），行高/封面/边距/控件同步缩放；进度条长度与专辑封面宽度一致；封面最大显示尺寸已增大；左侧 45% / 右侧 55% 分栏、10 层前缀羽化过渡；待 1080p/4K 视觉复验（见 `TODO.md`）

## 全屏背景（B1+B2 已完成，参考 AMLL）

> 约束：GPUI 0.3 没有公开自定义 shader/blur 后处理，先做纯 Rust + GPUI 原生可实现的“封面取色（4 色）+ 预模糊封面 + 动态氛围层”；真正的 mesh 流体/TAA 若后续确需，再评估独立 D3D11/wgpu 渲染层。
> 参照：AMLL `packages/core/src/bg-render/palette`（调色板 LRU 32、直方图 LRU 8、异步 + in-flight 去重 + requestId 丢弃、64×64 采样、kmeans/octree auto、intent dominant、4 色 OkLab、1000ms smoothstep 过渡、每专辑 roll 流动参数；算法派生自 Impressionist，MIT）。

### 现状（已完成的基础底子）
- [x] 封面解码后量化取色：主色（16 级量化直方图最频桶）+ 平均色 + 暗色底（`extract_cover_colors`）
- [x] 封面预模糊：后台路径生成 64×64 + 高斯模糊 PNG，按封面路径缓存 `fs_bg_cache`
- [x] 换歌背景交叉淡入（0.8s：旧图淡出 + 新图淡入）与缓慢正弦漂移；全屏中性灰黑渐变压暗层保证文字可读；无封面时中性灰降级

### 背景 B1：取色算法升级 + 异步加载（纯 Rust，参考 AMLL）
- [x] 取色纯函数放 runtime（`reprise-runtime/src/cover_visual.rs`，可单测）：64×64 采样直方图 → k-means + octree auto 选优（dominant 意图、ignoreWhite 选项）→ 4 色 palette + theme；sRGB↔OkLab、LAB 亮度判定
- [x] `CoverVisual`：4 色 palette + 64×64 预模糊 PNG + 径向色斑 PNG；palette 用 OkLab `mix_palette` 供 1000ms smoothstep 过渡；`overlay_alpha()` 保证白字对比度 ≥ 4.5
- [x] 缓存与异步：`CoverVisualCache` LRU 上限 32（对齐 AMLL `PALETTE_CACHE_LIMIT`，失败也缓存 `None` 防重试）；GUI 换歌未命中不在 render 解码，后台线程生成 + in-flight 去重 + key 校验丢弃过期结果，期间沿用旧背景
- 验收：已知封面 fixture 取色稳定/确定性；浅/深/高饱和封面下文字始终可读；重复打开同一封面不重复解码；首帧异步不阻塞 UI

### 背景 B2：动态背景构成（AMLL IsolationRenderer CPU 移植）
- [x] 按 AMLL IsolationEffect 着色器逻辑逐像素渲染（`reprise-runtime/src/bg_isolation.rs`，MIT 派生注明）：4 色 OkLab 渐变 + 域扭曲 flow 渐变噪声、角度抖动、lightWave 曝光波纹、可选抖动；封面只取色（移除预模糊封面/色斑 PNG/胶片噪声图）
- [x] 低分辨率渲染（≤320×180）分条带并行，GUI 转 BGRA `RenderImage` 填满全屏；暂停停帧，恢复从当前相位继续
- [x] 换歌过渡：palette OkLab 1000ms smoothstep；无封面/坏封面降级默认色；封面 hash 派生随机参数与配色顺序
- [x] 背景 B3：音频能量律动：播放线程按输出 PCM（缩放后整数/浮点）计算 RMS 能量，经起音 45ms / 释放 220ms 时间常数平滑写入 `PlaybackSnapshot.output_energy`；全屏背景按 AMLL mesh volume 风格随能量旋转/缩放渐变并轻微压暗；暂停后能量平滑衰减，衰减期间继续请求帧
- 测试：`bg_isolation` 参数范围/渲染变化/不透明度单测、`pcm_energy` 静音/满幅/低能量/16-bit 单测；`cargo test -p reprise-runtime --lib` 229 passed；`cargo check -p reprise-runtime -p reprise-cli -p reprise-gui` 通过（仅既有 `view_player.rs` 未使用变量警告）
- 验收：换歌无闪跳/卡顿；无封面/坏封面有降级；1080p 窗口持续播放不显著掉帧；暂停后不再持续重绘

## DSD 直通（D1–D3 已完成；native DSD 见下方 ASIO 阶段）

> 范围与约束见 `docs/PLAYER_SPEC.md` SP-DSD：仅 DSF/DFF 未压缩 DSD 直通，不做软解；DoP 1.1 强制独占、不回退共享/PCM/重采样；native DSD 随 ASIO 阶段。新增依赖：无。

- [x] **D1 容器与资料库**：`reprise-runtime/src/dsd/container.rs` 零依赖解析 DSF 1.01（LSB-first 位序反转、块对齐、ID3 定位）与 DSDIFF（大端 PROP/SNDR + 交错转按通道），统一输出 MSB-first 1=+1 字节流，支持 seek、DSD64–1024 与 44.1/48 kHz 家族；`dsd/id3.rs` 最小 ID3v2.3/2.4 文本帧解析（DFF `ID3 ` 块，DSF 由 lofty 原生支持）；资料库 `SUPPORTED_EXTENSIONS` 增加 `dsf`/`dff`、`read_meta` 接入 DFF 属性与标签；响度 `measure_album` 对 DSD 跳过并标注「DSD 不支持响度扫描」且不写标签
- [x] **D2 DoP 1.1 硬解**：`dsd/dop.rs` 按 DoP 1.1 将每通道 16 bit DSD 装入 24-bit 左对齐 PCM 字，marker `0x05`/`0xFA` 逐帧交替、seek 保持相位；`TrackDecoder` 改为 Pcm/Dop 双后端，`SourceFormat.dop` 标记；`RenderStream` 对 DoP 强制独占、禁用 WAVEFORMATEX 回退、失败统一报 `DopExclusiveRequired`；`decode_frames`/`render` 对 DoP 旁路 ReplayGain 与音量缩放；`OutputPath::bit_perfect`/`reasons` 按 DSD 直通语义处理；GUI 信号路径显示 `DoP DSD64 / 176.4k`
- [x] **D3 设置卡片**：`reprise.toml` `[gui]` 新增 `dsd_mode`（`dop`，`native` 随 ASIO 置灰）与 `dsd_dop_fallback = "error"` round-trip；播放设置页 DSD 卡片展示模式、失败策略（报错不回退）与当前 DSD 路径；i18n 中英双语
- 测试：`dsd_container` 8 个集成测试 + `dsd::id3` 单测；`dsd_dop` 3 个集成测试 + `dsd::dop` 单测（DSF/DFF → DoP 位精确对照向量）；runtime lib 231 passed、`player_formats` 9、`player_p0` 6、`player_wasapi` 2 passed/8 ignored；GUI `playback_settings_round_trip` 通过、`cargo check -p reprise-gui` 通过
- 未验收（硬件）：本机无 DSD DAC，真实设备 DoP 直通、驱动独占协商与 DAC 面板 DSD 指示待家用机验证（SP-DSD-08）

## ASIO 输出后端与 native DSD（A1–A4 软件部分已完成；硬件验收待真实设备）

> 范围与约束见 `docs/PLAYER_SPEC.md` SP-EXT-02 / SP-DSD-07。行为基准：Steinberg ASIO SDK 2.3（`third_party/asio-sdk`，GPLv3）。

- [x] **A1 SDK 与构建**：放弃 `asio-sys`/bindgen 路线（MinGW 下 bindgen 因 `x86intrin.h`/虚基类布局失败，且引 LLVM 依赖违反「轻」），改为 vendored `third_party/asio-sdk`（common + host 侧约 124K，GPLv3）+ 自研最小 FFI：`player/asio_ffi.rs`（`#[repr(C)]` 声明，`ffi_layout_matches_sdk` 用 C++ 侧 `offsetof` 实测对照 16 项）+ `player/asio_shim.cpp`（`extern "C"` 包装全部 `reprise_asio_*`，因 SDK 的 `extern "C"` 块仅覆盖 macOS）；`reprise-runtime/build.rs` 仅在 `--features asio` + Windows 时用 `cc` 编译（WinLibs g++，链接 advapi32/ole32/user32）；不自动下载 SDK（缺文件报错并提示 `REPRISE_ASIO_SDK` 覆盖）；GUI/CLI 的 Cargo.toml 默认开启 `asio` feature
- [x] **A2 后端驱动**：`player/asio.rs`（约 1130 行）与 WASAPI 并列的 `RenderStream`：驱动枚举（HKLM\SOFTWARE\ASIO）、采样率/缓冲协商（granularity 步长 / 2 的幂 / DSD 下 8 的倍数）、PCM/DSD 双分支 bufferSwitch、`kAsioResetRequest`→设备失效、resync/overload→欠载计数；全局单驱动租约（`BUSY` CAS + `ACTIVE` 原子指针）；SPSC 环（`rtrb`，容量×8）+ 2 缓冲延迟报告 `frames_consumed`；PCM 按驱动 sample type 位精确编码（左对齐 MSB 反转字节、`INT32_LSB16/18/20/24` 右移）；native DSD/DoP 一律 bitstream（跳过 ReplayGain/音量）
- [x] **A3 D4 native DSD**：`dsd/native.rs` 新增 `NativeDsdDecoder`（MSB-first 1=+1，帧 = 每通道 1 字节 = 8 个 DSD bit，源采样率 = rate/8）；`TrackDecoder` 增 `DecoderKind::NativeDsd`；ASIO 侧 `ASIOFuture(kAsioSetIoFormat, kASIODSDFormat)` 协商，按驱动报告的 `ASIOSTDSDInt8{MSB1,LSB1,NER8}` 写入（LSB1 逐字节反位、NER8 逐位展开），欠载填 `0x69` 静音；`DsdMode::Native` 开放（设置 `dsd_mode = "native"`），失败报 `NativeDsdUnsupported` 不回退；DoP 仍走 WASAPI 独占（WASAPI 对 DSD 源直接拒绝）
- [x] **A4 设置页**：GUI 端点下拉合并 ASIO 设备（键 `asio:<driver>`）；选中 ASIO 时显示官方 logo（`assets/branding/asio-logo.png` 原样，商标归属注释）+ 控制面板按钮（驱动独占，先停播放，后台线程 + mpsc 轮询结果）；DSD 模式改为 native/DoP 两按钮切换（`!ASIO_AVAILABLE` 时 native 置灰）；信号路径显示 `Native DSD{rate}/...`；`player.rs` 增 `ASIO_AVAILABLE`/`open_asio_control_panel` cfg 分支
- 测试：`player::asio` 7 个单测（PCM 位精确对齐、跨族拒绝、有效位校验、缓冲选择、端点 id 往返、ACP 驱动名往返）+ `ffi_layout_matches_sdk` + 1 个 `#[ignore]` 真驱动协商冒烟；`player_p0::asio_gui_playback_smoke` 1 个 `#[ignore]` 真驱动播放验收；`cargo test -p reprise-runtime --features asio --lib` 240 passed / 1 ignored；`cargo test -p reprise-gui` 23 passed；`cargo check -p reprise-cli` 通过
- 真机排错与验收：修复两处导致真 ASIO 驱动播放崩溃/卡死的缺陷——(1) 驱动保存 `ASIOCallbacks*` 而非复制，`callbacks` 改为 `Box` 堆分配并与流同生命周期（原先栈上局部变量导致 `STATUS_ACCESS_VIOLATION` 闪退）；(2) `Cleanup::drop` 无条件清空 `ACTIVE`，导致 `open_inner` 成功返回后回调空转、`wait` 报「等待音频事件超时」，改为仅在 state 未移交时清 `ACTIVE`。本机 `YULONG Audio DSD DAC` 实测播放 2 秒 48kHz/16-bit WAV：`position=96000`、`underruns=0`、`finished=true`、无错误
- 硬件验收进展：本机 `YULONG Audio DSD DAC` 真机已验收 PCM/DoP/native DSD 播放与 seek（见下方「ASIO 音质与 DSD seek 修复」）；设备失效恢复仍待验证（SP-DSD-08）。`DSD 转码器 (DoP/Native)` 为 foobar2000 `foo_input_sacd` 注册的虚拟桥接驱动，可正常协商与播放

## ASIO 音质与 DSD seek 修复、输出链路复审及设置页打磨

> 提交 `cf4208e` → `c9d2022` → `fabc9a1` → `92a6c9d` → `5c8b6ad`；真机 `YULONG Audio DSD DAC` + `DSD 转码器 (DoP/Native)`，真实 DSD 文件（Eagles `B2.+Hotel+California.dsf`）与合成 DSF 向量。

- **DoP 标记移位修复**（`cf4208e`）：`decode_frames` 在 `source.dop` 时直接拷贝完整 32-bit DoP 字（`sample.to_le_bytes()`），不再经 `pack_integer_scaled` 二次左移；`pack_integer_scaled` 对非 16-bit 整数源统一左对齐到 Q31；bitstream 尾部/欠载填合法静音（native DSD `0x69`、DoP `marker 0x05/0xFA` + `0x69` 载荷、相位连续）；ASIO 启动前按规范预填充半缓冲，DSD 缓冲目标约 40ms（PCM 约 10ms）。单测 `dop_frames_keep_marker_and_payload`、`bitstream_tail_silence_uses_dsd_idle_and_dop_markers`、`encodes_pcm_bit_exact_alignment`。
- **DSD seek 后持续破音根因与修复**（`fabc9a1`）：`DsdStream::read_bytes` 在 DSF 跨 4096 字节块读取时把每个块按 `[ch0片段][ch1片段]` 追加，破坏平面布局 `ch0[0..n], ch1[0..n]`；seek 到非块对齐位置后每次跨块读取都使通道错位，破音不自愈。改为按通道预分配平面输出再按块填充，新增 `dsf_cross_block_reads_keep_channels_planar` 回归测试。同时为 ASIO DSD/DoP 实现原地 seek（`Status::seek` 的 `Mutex<SeekControl>+Condvar` 握手 + `Output::clear`），仅停流/清缓冲/解码器定位后重启，不再销毁重建驱动与反复切换 `SET_IO_FORMAT`；PCM 仍走原 restart 路径。
- **输出链路复审**（`92a6c9d`）：逐项对照 ASIO SDK 2.3 规范核对 FFI 布局、FFI/shim、格式协商、PCM 左/右对齐与 MSB 字节序、DoP 24-in-32 字、DSD `MSB1/LSB1/NER8`、缓冲/时钟与错误路径。修复 `OutputPath::bit_perfect` 对 DoP-over-ASIO 误判为非位精确；`pcm_energy` 对 DoP 只取 DSD 载荷计算位密度能量（不被 marker 干扰）；新增 `dop_words_survive_asio_pcm_encoding` 覆盖 5 种 ASIO 整数容器；修正 `#[ignore]` 真驱动测试的 DSD 源速率（字节率 ×8 得 ASIO 位率）。
- **设置页打磨**（`5c8b6ad`）：去掉「保存后写入 reprise.toml」横幅与保存按钮，所有设置（含主题/语言/质量链/输出目录/代理）点击或输入即写盘生效，移除草稿 `editing` 字段；修复 ASIO 控制面板按钮图标名错误（`settings-gear` → `cog-6-tooth`，消除按钮左侧 20px 空白）；模式卡文案精简为 `DoP 1.1` / `Native DSD (ASIO 2.2)`，选中态改主色按钮而非置灰；当前路径与 ASIO 商标行压缩为紧凑布局（logo 28px、`items_center`）。
- 测试与验收：`cargo test --workspace --lib` 246 passed / 1 ignored；`--test dsd_container` 9 passed；`--test dsd_dop` 3 passed；`cargo test -p reprise-gui` 23 passed；`cargo build -p reprise-gui` 通过。真机两驱动 Native/DoP 多位置 seek 探针 `underruns=0`、`error=None`、无挂起；`player_p0::asio_gui_playback_smoke` 两驱动通过；用户确认 `asio:yulong` native DSD seek 后破音消失。

## ASIO DoP 加固、音质档位重规划、多声道下混与资料库体验（后续打磨）

> 提交 `8f927d2` → `f50089f` → `ba1105f` → `cae22bc` → `90a2994` → `eba6dc2` → `e42ef9a` → `f2d7ca6` → `05c8cbd` → `5088325` → `514e245`；以下各项均经真机与单测验收。

- **ASIO 版权徽标最终布局**（`8f927d2` / `ba1105f` / `cae22bc`）：DSD 卡片 `.relative()`，ASIO logo 恢复 100px 并绝对定位到右下角（`.bottom(8).right(12)`），左侧法律文案保持原文档流并 `.pr(118)` 避让，与 logo 高度解耦；实测 1080p/4K 不挤压左侧文案。
- **DoP 欠载与跨轨相位加固**（`90a2994`）：`CallbackState` 增 `dop_pad` / `dop_pad_phase`，`fill_half` 在环形缓冲欠载时写合法交替 marker `0x05/0xFA` + `0x69` 载荷，并对实际 DoP 帧规范 marker 位；`AsioStream::set_dop_phase` 由 `render()` 按 `source_cursor` 传入，首帧起相位连续；`decode_frames` 以 `start_frame + count` 计算 marker 修复奇数帧跨轨跳相。单测 `dop_underrun_pads_legal_markers_and_alternates_phase`；真机 DSF × 两驱动 × Native/DoP × 3 次 seek 全通（`underruns=0`）。此前误将 `ASIOST_DSD_INT8_MSB1` 的 `buffer_size` 再除 8，真机报 `-995` / `NativeDsdUnsupported`，已完整回退并确认 SDK 的 bit 计数语义。
- **三源音质档位重规划**（`f50089f`）：`reprise-crypto::m3u8::QUALITIES` 扩至 9 项，Apple 新增显式采样率上限档 `lossless-48` / `hi-res-96` / `hi-res-192`，保留 `alac` / `hi-res` 旧别名兼容；`reprise-net::urls::SUPPORTED_QUALITIES` 同步 9 项；网易云 8 档补全官方中文名（高清环绕声 / 沉浸环绕声 / 超清母带），GUI 新增 `i18n::quality_label` 统一本地化质量徽标；默认 `chain_apple = ["hi-res-192","hi-res-96","lossless-48"]`。测试：`m3u8` 9 passed（新增 `alac_tiers_select_expected_sample_rate`）、`stage3` 9 passed、GUI `quality_labels_localize_all_capsules`。
- **1–8 声道标准平面布局与 ATSC Lo/Ro 自动下混**（`eba6dc2`）：新增 `player/downmix.rs`，严格按 ATSC A/52 §7.8.2 Lo/Ro 矩阵（`clev = slev = 1/√2`、LFE 不混入），6.1/7.1 按逐级下混等价系数 `0.5` 折叠，不做额外归一化/限幅，整数量化仅饱和钳位；`Frame` 扩到 `[u8; 32]`，`source_wave_format` 放宽到 `0x73F` mask 子集（Mono/Stereo/3.0/4.0/3.1/5.0/4.1/5.1 两种标记/6.1/7.1），高度与对象声道明确拒绝；输出端按开关自动下混并标记 `ChannelMapped` / 非 bit-perfect，关闭则报 `UnsupportedFormat`，不静默丢声道亦不下混 DSD/DoP 位流；设置页「多声道自动下混（ATSC Lo/Ro）」默认开、点击即写回。真机 YULONG 播放合成 5.1 / 7.1 WAV：`downmixed=true`、`underruns=0`；关闭开关报「播放端点不支持该格式」。
- **ASIO 路径 `reasons()` 补齐**（`f2d7ca6`）：`OutputPath` 增 `output_valid_bits` / `bound_channels` / `device_channels` / `replaygain_applied`，`OutputReason` 增 `ReplayGainApplied`；`render()` 同步生效的 ReplayGain 标志（位流恒 false）；`reasons()` 仅在驱动有效位低于源有效位（真实精度损失）时报 `BitDepthConverted`，16-in-32 零扩展不报（`pcm_type_supported` 已在开流时拒绝源位深 > 驱动有效位）。真机 FLAC+RG → `[ReplayGainApplied]`，无 RG / native DSD+RG → 空原因集。
- **资料库专辑墙排序与缩放**（`05c8cbd` / `5088325` / `514e245`）：`library/query.rs::sort_albums` 按首字分组，字母 → 中文 → 数字 → 符号，未知专辑排末尾；专辑墙卡片由固定 168px 改为按窗口状态切换列数：默认窗口 5 列、最大化 8 列（`window.is_maximized()`），卡片宽度按内容区均分（168–420px），封面/字号/间距/排序箭头同比缩放。
- **暂不做事项归档**（`e42ef9a`）：SP-SIG-05 标签口径、输出起始通道偏移 UI、Atmos 与高度/对象声道、DSD 多声道下混、HW-07 数字回环统一记入 `TODO.md`「暂不做」，不进当前排期。
- 测试与验收：`cargo test --workspace --lib` 255 passed / 1 ignored；`cargo test -p reprise-gui` 25 passed；`dsd_container` 9、`dsd_dop` 3、`player_wasapi` 2 passed / 8 ignored；`player_p0::asio_gui_playback_smoke` 两驱动通过；`cargo build -p reprise-gui` 通过、GUI 启动无 panic；真机 DSD 双驱动 Native/DoP 复核 `underruns=0`。
- **中/en README 与截图入库**：新增 `README.md` / `README.en.md`（语言互链、顶部横版带字 wordmark-banner + 一句话定位 + 徽章、上游解码库与 GD音乐台致谢、多源下载 / 资料库 / WASAPI+ASIO 播放器三章并穿插两张截图、格式支持表、快速开始、许可与第三方声明）；桌面截图挪入 `docs/screenshots/`（`library-zh.webp`、`library-en.webp`、`fullscreen-player.webp`，1600px 宽 WebP q90，各约 227–253 KB；前两版按语言选用，全屏播放两版共用）。
- **v0.3.0 发版**：`scripts/release.ps1` 以工作区版本 0.3.0 完成 release 构建并打包 `dist/reprise-windows-x64.zip`（SHA-256 `a0947ec21d399da19f9925f1ec3ddb1eae7e969790823aab847493077059cf5e`），包含 `Reprise.exe` / `LICENSE` / `LICENSE-MIT` / `README.txt`；已 `git push origin main`、`git tag v0.3.0` 并推送、创建 GitHub Release `https://github.com/Lithivm/reprise/releases/tag/v0.3.0`。

## GUI 视觉统一与播放队列浮层修复
- **间距与圆角规范**（`8a12f37`）：`theme.rs` 增加 4px 网格 `metrics`（4/8/12/16/20/24），圆角沿用 gpui `sm/md/lg/xl` 按尺寸分级；`widgets.rs::page()` 引用统一档位。侧栏品牌/导航/更新提示/进度条/系统监控统一 24px 主轴；各页一级工具栏统一 `pb(12) + border_b_1`；卡片内边距 16、内嵌块 12、列表行 `px8 py6`、标签 `px9 py3`；队列子进度条补 `rounded_full`，资料库详情块改 `rounded_lg`，版本徽标改 `rounded_full`。全屏歌词模仿页不在本次范围。
- **弹窗骨架统一**（`8a12f37`）：`widgets.rs` 新增 `modal_base/header/body/footer`，9 个模态弹窗（下载三弹窗、资料库单曲/批量编辑、响度扫描、MusicBrainz、Apple 2FA、设备解绑确认、通用对话框）统一为「header 标题+右上关闭+底分隔线 / body 左右 20+滚动 / footer 按钮右对齐+顶分隔线」，遮罩统一 `p(24)`、焦点捕获与 Esc 关闭；关闭动作沿用各自原有取消逻辑。
- **播放队列浮层主题修复**（`20f6df3`）：`view_player_panel` / `view_playback_queue` 移除 `Palette::for_theme("dark")` 及硬编码深色背景/白色文字，改用 `self.pal()` 的 `card`/`border`/`fg`/`accent_soft`/`overlay`，浅色主题下不再保持深色。
- **资料库专辑详情顶部对齐**（`4f1753f`）：`render_album_detail` 显式 `pt(metrics::XXL)`（24px），与左右边距一致，消除原先 `pt(4)+pt(13)=17px` 的偏差与多余包装层。
- 测试与验收：`cargo test -p reprise-gui` 25 passed；`cargo check --workspace` 0 警告。
