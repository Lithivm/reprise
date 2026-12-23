# reprise 移植进度与 TODO

对照源：`hiro`（Python，AGPL-3.0，参考实现，位于临时目录），reprise 为 Rust 重写。
工作区：`crates/reprise-auth`、`crates/reprise-crypto`、`crates/reprise-net`。
推进方式：按阶段推进，做一个勾一个，每块都带对照 hiro / 参考向量的测试并单独提交。
最终形态：CLI（agent 友好）+ GPUI 桌面应用，两者共用同一套业务库，不各写一遍流程。

已定技术决策：
- 预取并发：`std::thread::scope` + `mpsc`（零新依赖，精确控制 concurrency）；
- CLI：`clap`（derive 风格）；
- `device_admin.py`：先盘点与 reprise-auth 的重叠，只移植差量；
- radio（`radio.py`/`run_radio`/双轨 mux）：降为后续可选，不进当前排期（见文末）。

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

## 待办（按阶段）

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
  - [x] `run` 编排 B3b（scoped 线程并发 `_run_song_jobs`）：SessionCore 内部可变（3b.2）+ per-track 链 `&RunContext`（4a）+ `run_one` 闭包提取 + `WorkSemaphore`（Mutex+Condvar，零新依赖）+ panic 崩溃自动串行回退均已落地，604 全绿。**多并发暂时搁置**：E2E 发现下载停滞（见阶段 8），默认降回 `song_concurrency=1`（串行），并发代码保留但不默认启用。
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
- [ ] **多并发下载停滞问题（搁置，最后处理）**：E2E（3 首专辑）`--song-concurrency 4` 与 `1` 均在 `ckc: acquired` 后卡死、零字节落盘、300s 超时 → **非并发 bug**（串行路径同样卡）；API（dispatch/master/media/ckc）全部成功，仅 segment 下载（CDN，与 API 不同服务器）卡死。疑为 CDN 限速涓流（`timeout_per_read(60s)` 对「每次 read 都能读到一点」不触发）。**已做缓解**：默认 `song_concurrency` 降回 1（串行），并发代码保留不启用。排查方向：① 加「整首下载」看门狗 timeout（把静默卡死变报错、兼助定位）；② 换时段重试看是否临时限速自愈；③ 复查 segment 下载路径有无 B3b 引入问题。
- [x] 端到端集成测试与收尾：真实专辑 10/10 下载成功（215 MiB、alac、artwork 10/10）；`device slots` 活体验证；`device unbind` CLI 校验确认；`doctor --net` 5 端点探测可用。`device new` 已实现（离线预配链测试通过，活体验证受 GSA 证书链影响）；多并发下载停滞（搁置，见上）

## 本地资料库（L1 完成；L2/L3 主体完成，剩余项见下）

> 定位：GUI 首个默认首页“资料库”的本地音乐管理能力；CLI 只负责下载，不要求等价曲库命令。调研记录见 `LIBRARY_RESEARCH.md`。设计已结合真实下载产物（Radiohead《The Bends》12 首 ALAC/M4A）采样验证并定稿。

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
- [x] **L1d 封面与歌词**：外置封面候选识别（cover/folder/front/album/front cover + jpg/jpeg/png/webp/bmp）、外置优先内嵌提取到 `state/library_cache/covers/<sha256>.<ext>` 去重、`.lrc` 同名/`曲名 - 艺人`/`艺人 - 曲名` 识别+mtime；4 单测+扫描集成测试
- [x] **L1e 查询 API**：专辑列表（首字排序正/反序、标题/艺人过滤）、专辑详情（可见曲目按碟号/曲号/标题排序）、跨专辑搜索（LIKE 转义）、统计、根状态；4 单测
- [x] **L1f GUI 资料库页**：Tab 首位且默认首页、根目录管理（添加/移除、离线标记）、专辑墙（原图直显）、搜索（内存过滤）、名称正/反序、扫描进度/错误/空状态、专辑详情/曲目列表（`view_library.rs`）；启动后台增量扫描
- [x] **L1g 集成验收**：真实下载目录（The Bends 12 首 M4A + cover.jpg）扫描 → 1 张专辑/12 首/外置封面/无错误，二次扫描全跳过；扫描不修改音乐文件、删 DB 重建、根离线/缺失由单测覆盖；更新 TODO/DESIGN
- 验收：添加目录可扫描；重启不全量重扫；变更可增量刷新；删 DB 可重建；扫描不修改音乐文件

**后续阶段**：
- [x] **L2 元数据/封面编辑**（部分收尾）
  - 已做：单曲元数据双列编辑弹窗（内嵌写回、原子替换、失败不变原文件）；封面悬浮编辑（单曲/专辑，内嵌+外置替换）；专辑菜单（删除=移入回收站并清理封面/歌词侧车/空目录、打开文件位置）；后台增量重扫刷新索引；曲目展开元数据展示
  - 滞后：冲突检测、备份、局部刷新（用户确认当前全局重扫足够）；歌词编辑/展示暂不做；专辑级统一微调不做（多选批量编辑用于散曲合并/部分字段修订，见 L4）
- [x] **L3 响度测量与写入**（主体完成，见 `LOUDNESS_RESEARCH.md`）
  - 选型：`symphonia`（all features，纯 Rust/MPL-2.0）+ `ebur128`（MIT）+ 自研多相插值 True Peak（倍数 1/2/4/8 可编辑，48-tap 窗 sinc）；真实 M4A/ALAC 专辑验证可解码测量（12 首 x4 并行后 ≈15.7s release）
  - 测量：每曲 EBU R128 集成响度 + LRA + True Peak；专辑用多实例门限聚合（`loudness_global_multiple`）与最大峰值
  - 写入：ReplayGain 四件套（`REPLAYGAIN_TRACK/ALBUM_GAIN/PEAK`，原子替换、失败隔离）；参考响度预设（ReplayGain -18 / EBU -23 / Streaming -14 / Apple -16，可切换并持久化 `[gui].replaygain_target_lufs`）；`replaygain_true_peak_oversample` 可编辑并持久化
  - GUI：专辑菜单「增益扫描」→ 弹窗配置（参考响度/过采样/R128）→ 同窗进度条（可取消）→ 结果表（左曲名右 LUFS/增益/True Peak + 专辑汇总 + 削波提示 + 分割线）→ 应用/取消
  - 播放端配置已落 `[gui]`：`replaygain_mode`(off/track/album)、`replaygain_preamp_db`、`replaygain_prevent_clipping`（待播放器接入；设置页 UI 后续随播放器补）
  - 已做：可选 R128 标签开关（结果弹窗 chip，持久化 `[gui].replaygain_write_r128`，仅 FLAC/Ogg/Opus 写 Q7.8 `R128_TRACK/ALBUM_GAIN`）；按曲并行测量（线程数=`available_parallelism()`，本机 4 线程 The Bends x4 45.7s→15.7s）；未做/后续：设置页可视化（播放端三项）、`REPLAYGAIN_REFERENCE_LOUDNESS` 标签（lofty 0.26 不暴露未映射自定义标签，需手写容器格式，暂缓）
**资料库剩余清单**（按优先级）：
- [ ] 播放器 P2：读取 ReplayGain 标签并应用（库层纯函数已落 `library::replaygain`：解析 RG/R128、off/track/album、preamp、按峰值防削波；`[gui] replaygain_mode/preamp/prevent_clipping` 已配置落位；待播放器调用、补设置页 UI 与独占 bit-perfect 取舍）
- [x] 多格式真实样本验证（临时下载 FLAC/MP3/M4A(ALAC+AAC)/WAV 样本）：扫描、元数据编辑往返、封面写回、ReplayGain 四件套写回、R128 仅 FLAC 写入、响度/True Peak 测量全部通过；重扫刷新正常（样本未入库）
- [x] 手工排序（第三种排序状态，排序按钮三态循环 `bars-arrow-up/bars-arrow-down/arrows-up-down`，卡片悬浮前后移动按钮；顺序存 `[library].album_order`）
- [x] 响度 True Peak 插值优化：倍数 1/2/4/8 编译期特化 + 镜像缓冲（The Bends 12 首 x4 15.7s→10.7s，x8 14.5s→10.9s，数值与优化前一致）
- [x] GUI 搜索接入库层元数据检索：有关键词分「专辑」「曲目」两段展示，曲目点击定位所属专辑（单曲折入未知专辑）；无关键词仍为专辑墙 + 排序
- [ ] 暂缓/低价值：`REPLAYGAIN_REFERENCE_LOUDNESS` 标签（lofty 不支持自定义键）、显式专辑分组键（同上）、歌词展示/编辑、冲突检测/备份/局部刷新（已确认全局增量重扫足够）、歌词正文检索（只做元数据）
- **L4 后续**（已实现并提交）：
  - [x] 文件监听与自动增量刷新：`library::watch`（notify 9.0.1 递归监听根目录，音频/封面/歌词/目录白名单，800ms 去抖）；GUI `LibraryFsChanged` 事件，扫描中合并为 pending 完成后补扫；根目录增删/切页重建 watcher；2 单测
  - [x] 重命名/移动识别：扫描时同根未出现在新路径集合的旧条目按 `(file_size, mtime_ns)` 1:1 匹配，UPDATE 迁移保留 id/first_seen 并清 missing_since；测试覆盖同目录重命名与跨目录移动
  - [x] 未知专辑散曲汇聚 + 多选批量编辑：未知卡片动态汇聚 `unknown` 组与可见单曲组（>=2 自动拆回）；库层 `TagPatch`/`edit_tracks` 部分字段写回（失败隔离/可取消）；GUI 曲目多选、全选与批量编辑弹窗（artist/album_artist/album/year/genre），合并专辑需同时填 album+album_artist；测试覆盖汇聚/拆分与批量合并
  - [x] 元数据全库检索：`query::search` 覆盖专辑（title/album_artist）与曲目（title/artist/album_artist/album/genre），LIKE 转义；测试覆盖字段匹配与通配符转义
  - [x] 播放归一化纯函数：`library/replaygain.rs` 解析 `REPLAYGAIN_*` 并回退 R128 Q7.8（+5 dB 到 -18 LUFS）、preamp 与峰值防削波、album 回退 track、仅 R128 无峰值不预测削波；6 单测（含写读回环）
  - [ ] 暂缓：重复检测（仅能抓字节完全相同副本，标签改动/换格式抓不到，价值低）

**待调研**：
- [x] 调研成熟开源资料库的索引/扫描/专辑归并/编辑/响度设计（Navidrome、Strawberry、beets、Kodi、Jellyfin、gonic、Quod Libet）；成果见 `LIBRARY_RESEARCH.md`
- [x] 结合真实下载产物确认 6 条暂定设计、封面/歌词识别规则（见 `LIBRARY_RESEARCH.md` 采样节）；更多旧库边界情况用测试 fixture 覆盖

## 多源扩展（当前优先：网易云 + Qobuz）

> 战略：reprised 差异化 = **Rust 原生 + GPUI 桌面 + 多源**（hiro/AMDL 均 Apple 单源）。调研详见 `MULTI_SOURCE.md` / `ECOSYSTEM.md` / `COMPARISON.md`。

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
- [x] **P0 格式验证**：5 个 fixture 核实显式 32-bit FLAC 帧、32-bit ALAC CAF escape 帧、Ogg Opus、MP3 与 AAC/M4A 裁切，结果见 `PLAYER_RESEARCH.md`。
- [x] **P0 Windows 验证**：WASAPI 探针实测端点枚举、独占协商、事件整块写入、端点时钟和设备重开，结果见 `PLAYER_RESEARCH.md`。
- [ ] **P1 播放器**：接入资料库与 GUI，按 `PLAYER_SPEC.md` 落实数字音量、同端点共享回退、设备丢失处理、gapless 和完整验收矩阵。
  - [x] 运行库逐包 PCM 解码与帧级定位首批实现。测试覆盖整数 WAV、24-in-32、f32 样本位模式、WAV 定位和 MP3 裁切后定位。
  - [x] 单曲 WASAPI 播放引擎。有界 PCM 环形缓冲、独占优先与同端点共享回退、端点时钟、播放中数字音量、暂停释放与同端点恢复。
  - [x] 资料库单曲入口及全局顶部播放条。播放、暂停、恢复、停止、进度定位、设备选择和播放设置持久化。
  - [x] 播放条显示共享回退原因与由设备混音格式推导的处理项。
  - [x] 专辑顺播队列，覆盖从指定曲目开始、上一曲、下一曲和自然播完前进。
  - [x] 队列添加、移除、重排、乱序播放、单曲及队列循环。乱序和循环互斥。
  - [x] 同格式曲目共用输出流，端点消费到边界时切换曲目位置。不同格式排空后重新协商。
  - [x] 监听当前端点移除、禁用和格式变更。默认设备变化不触发改投。
  - [x] AAC/M4A 单段等速编辑列表裁切，复用样本验证播放长度与定位。
  - [x] 32-bit ALAC 双声道 M4A 压缩帧逐样本与跨包定位验证，补测 24-bit FLAC。
  - [x] 本机 44.1 kHz/16 位与 48 kHz/24-in-32 独占切换，同格式单流顺播和满核压力验证。
  - [x] 播放设置往返与损坏恢复，缺失端点可重试，连续 50 次定位及切歌的流代次与位置检查。
  - [ ] 完成其余验收矩阵，含实际设备失效及恢复、96 kHz/32 位 DAC 指示、系统提示音与失焦行为、硬件数字回环。逐项结果见 `PLAYER_SPEC.md`。
- [ ] **P2 体验扩展**：接入资料库 ReplayGain 应用及设置。其他处理与后端按 SP-EXT 单独评估。

## 后续可选（不进当前排期）
- [ ] **Apple Music 正式目录 API 搜索（远期）**：把 Apple 搜索主路径从 iTunes Search API 迁到 `amp-api.music.apple.com/v1/catalog/{storefront}/search`（MusicKit/Apple Music API，需 developer token，可选 media-user-token），补齐 storefront/语言、token 刷新与匿名 fallback，评估替换现有 iTunes `entity=song` 反推专辑补丁。
- [ ] radio 功能：`radio.py`（2243 行：station info/next tracks/play asset/cert/license）、
      `runtime.run_radio`（录制时长/track limit/变体列表/dry-run）、双轨 mux 录制路径。
      不阻塞 CLI 主路径；CLI 的 `radio` 子命令可后补。
- [ ] **高性能本地播放器（远期工程；评估见 `PLAYER_RESEARCH.md`，规范见 `PLAYER_SPEC.md`）**：用户是 hifi 爱好者（日常用 foobar2000，闭源）。定位：要做就做得性能比肩 foobar2000/JRiver 等闭源成熟软件——追求**性能 + 轻**（而非「随便做个 WASAPI + 系统声音」的播放器），**不需要生态**。范围收窄为最纯粹的高保真播放：不做 DSP/可视化/上采样；内核=解码（symphonia）→ 缓冲/时钟 → 输出（WASAPI 独占优先 + 共享兜底，ASIO 可选后置）+ 播放状态机 + 基础 UI。工作量巨大，仍未排期；规范性要求（决策/引擎不变量/验收矩阵）以 `PLAYER_SPEC.md` 为准。
