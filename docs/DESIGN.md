# DESIGN

> 设计决策记录：架构分层、持久化布局、GUI 设计与已知陷阱、测试策略、未决项。
> 进度与范围见 `../TODO.md`；多源调研见 `MULTI_SOURCE.md`。本文只记「为什么这么定」。

## 1. 总体架构

Rust workspace，分层依赖只向下；业务逻辑只写库层，CLI/GUI 都是薄壳：

| crate | 职责 |
| --- | --- |
| `reprise-crypto` | 纯计算：Apple 格式、中国平台本地缓存解密、密码学地基 |
| `reprise-net` | HTTP、下载编排、证书固定、URL 模板、**日志（log.rs）** |
| `reprise-auth` | ADI、SAP、provisioning、GrandSlam/Store 会话、设备档案 |
| `reprise-runtime` | 上层编排（CLI/GUI 共用）：run 会话、`orchestrate`、多源、device_admin、tagging、**session 落盘（session.rs）** |
| `reprise-cli` | 薄壳：参数树、TOML 配置、`--json` 输出契约、语义化退出码 |
| `reprise-gui` | 薄壳：GPUI 桌面应用（edition 2024） |

双入口共用同一套业务库：

- **CLI**：agent 友好契约——非交互完成全部操作、`--json` 结构化 stdout、日志走 stderr、语义化退出码。
- **GUI**：窗口化同一流程；登录始终由用户本人完成（GUI 只把终端流程搬进窗口，不代持口令逻辑）。

### GUI 事件流

worker 在 `std::thread` 跑业务（搜索/下载/登录轮询）→ `mpsc::Sender` 发 `UiEvent`/`LogRecord` → `render` 里 `try_recv` 排干 → 若有运行中任务 `window.request_animation_frame()` 轮询心跳；空闲不烧 CPU。不用 gpui `Channel`，排干-轮询模型更简单可控。

## 2. 持久化与状态目录

全部明文 JSON，集中在 `--state` 目录（CLI 默认 `state/`，CWD 相对）：

| 数据 | 落盘位置 | 写入时机 |
| --- | --- | --- |
| Apple 运行会话 | `session_out` 指定路径（hiro 兼容） | 登录成功 |
| GrandSlam 商店会话 | `<store_state>/store.json` | 登录/刷新 |
| 设备档案 | 设备目录：`device.json` / `identity.json` / `store-identity.json` / `adi*.pb` | provision / device_admin |
| Qobuz 会话 | `<state>/qobuz.json` | 登录成功 |
| 网易云会话 | `<state>/netease.json`（MUSIC_U 等 cookie） | 扫码/手机登录成功 |
| 配置 | `reprise.toml`（CWD；`[gui]` 段为 GUI 私有，CLI 跳过校验） | 设置页保存 |
| 下载产物 | `--out` 目录 | 下载完成 |

- **原子写**：所有会话/配置落盘走 `reprise_runtime::session::atomic_write_text`（同目录 temp + rename，对照 hiro 的 `tempfile.mkstemp` + `os.replace`），避免崩溃或双进程（GUI+CLI）写坏半截文件。
- **SQLite**：资料库 L1（触发条件 1「本地缓存索引」）已引入 `rusqlite`（bundled），索引 `state/library.db`（可删重建），封面缓存 `state/library_cache/covers/`；凭据/会话仍留 JSON。
- **其余 SQLite 触发条件**（后续按需接入同库或迁移）：
  1. ~~本地缓存索引（封面/歌词/元数据）~~（已由资料库 L1 引入）
  2. 下载历史/队列持久化
  3. 大文件断点续传状态
  4. 多进程并发写同一 state 目录成为常态

## 3. GUI 设计（reprise-gui）

### 模块布局

| 文件 | 职责 |
| --- | --- |
| `main.rs` | 全局状态根 `RepriseApp`、工作区侧栏、窗口外观和 worker 事件泵 |
| `view_download.rs` | 搜索 + 源 chips + 跨源分组卡片 + 居中模态（临时音质链、并发下拉） |
| `view_queue.rs` | 横排卡片：进度条、自适应速度、完成打开位置、失败重试 |
| `view_account.rs` | 三源可展开卡：Apple 邮箱/密码/2FA、Qobuz 账密、网易云窗内二维码轮询；测试连接 |
| `view_logs.rs` | 日志列表（ring 500）、按级别筛选与着色、清空 |
| `view_library.rs` | 资料库页：专辑封面墙（磁盘缩略图缓存 state/library/thumbs/512px JPEG、后台生成、内存 LRU 64 张+淘汰释放纹理、搜索/名称排序）、专辑详情曲目列表、根目录管理与扫描状态（业务在 `reprise-runtime/src/library/`） |
| `view_settings.rs` | 草稿表单（editing）→ 保存 `reprise.toml` |
| `icons.rs` | Heroicons outline（MIT）24×24 inline SVG，`icon(name, color, size)` |
| `i18n.rs` | `Lang::{Zh,En}` + `t()`；未知 key 返回空串 |
| `settings.rs` | `reprise.toml` 读写：标准键进 `[defaults]`，GUI 私有进 `[gui]`，保留未知段 |
| `search_input.rs` | 移植 gpui 示例 `examples/input.rs`（Apache-2.0，截断至 TextInput impl） |
| `theme.rs` / `widgets.rs` | 统一调色板、页面骨架、状态徽标、空状态、图标按钮和拖拽胶囊 |

### 视觉系统

- **全局播放条**：与侧栏品牌区共用 57 个逻辑像素的顶排高度，窗口按钮位于右上角。左侧是乱序、曲目切换与循环控件，中间是左贴边封面、居中曲目信息与底边进度条，右侧是静音、音量滑块和队列。队列面板浮在页面上方，设置页用一个下拉框选择 WASAPI 模式与输出设备。空闲时仍保留播放条。

- **Palette**：内置 Default（内部键 `nethub`，默认系列）、JetBrains、JetBrains Islands、One、Ayu、Tokyo Night、Catppuccin、Nord、Gruvbox。`[gui].theme_family` 选择系列，原有 `[gui].theme` 保留深色、浅色与跟随系统；Ayu 额外支持 Mirage。主题只是 `theme.rs` 里的色值常量（无资源文件，每个系列仅增加几 KB 编译体积），新主题须通过对比度测试。
- **配色来源署名**：Default 配色映射自 Lithivm/NetHub（MIT）的 `DESIGN.md` / `style.css` 浅深 token；Tokyo Night、Catppuccin、Nord、Gruvbox 分别取自 enkia/tokyo-night-vscode-theme、catppuccin/catppuccin、nordtheme/nord、morhetz/gruvbox 的公开配色。
- **下拉与品牌**：下拉在根节点中按触发器位置锚定，不参与表单排版；品牌图标与 Reprise 标志编译时嵌入，不在运行时请求图标。
- **布局**：侧栏固定，页面头部与主操作可见，长内容在各页独立滚动。搜索卡片宽窗双列、窄窗单列；展开只影响所在列。模态独立滚动，可点遮罩或按 `Esc` 关闭。
- **字体**：拉丁/数字 UI 用内置 **Inter**（`assets/fonts/`，OFL-1.1，Regular/SemiBold/Bold 三字重共约 1.2MB，编进 exe），中文经 `FontFallbacks` 回退系统 **Microsoft YaHei UI / Microsoft YaHei**（不内置中文字体，避免 +10MB 体积；项目仅面向 Windows，回退确定）。等宽场景（日志、版本号、仓库地址、错误详情）保留系统 `Consolas`。字体策略与文案解耦，不按界面文案做子集裁剪，改文案无需重做字体包；许可证在 `assets/fonts/OFL.txt`。
- **图标**：Heroicons inline `svg().data()`（无运行时文件依赖）；**动作按钮纯图标，状态文字保持文字**；导航 tab 图标+文字。
- **提示形式**（统一约定；顶部横幅 `NoticeBar` 机制已删除）：

  | 形式 | 实现 | 何时用 |
  | --- | --- | --- |
  | 右下角 toast | `feedback::ToastCenter`（`toast_success` / `toast_error` / `toast`） | 瞬时操作结果；4/8/12 秒过期、最多 4 条；错误 toast 可点开详情对话框 |
  | 模态对话框 | `feedback::DialogState`（`open_dialog` / `show_error_detail`） | 需要用户确认或展示长文本（删除确认、错误详情） |
  | 侧栏行 | `view_sidebar_update`（有可用更新，带「更新」一键安装与关闭）、`view_sidebar_progress`（下载进度） | 持续状态：不常驻，条件满足才出现，无背景，位于侧栏底部导航与播放器监视区之间 |
  | 页内状态文本 | 各视图内联（账户状态、扫描进度、设置页更新状态行等） | 页面自身的局部状态，不跨页 |
- **gpui 陷阱**：`Svg` 仅当设了 `text_color` 才绘制（svg.rs paint 的 gate）→ 图标必须 `.text_color()`，文档内 `stroke="currentColor"` 由该色接管。

### gpui 0.3 已知陷阱（踩坑记录）

1. **`on_click` 管线在本环境不可靠**（down 记 pending → up 派发不触发）→ 全部动作改 `on_mouse_down(Left, …)`。
2. **鼠标监听不自动重绘** → `widgets::click` 统一阻止冒泡并调用 `cx.notify()`；源行、卡头和模态各自处理交互。
3. **Svg 无 `text_color` 不绘制**（见上）。
4. **滚动**：`StatefulInteractiveElement`（含 `overflow_y_scroll`）只对 `Stateful<E>`/`Img` 实现，普通 `Div` 没有 → 共享滚动容器设置稳定 `id` 和 `min_h_0`。
5. **bat 脚本必须 ASCII + CRLF**，中文注释 + LF 会被 cmd 打碎。
6. **构建前置与提速**：`rust-toolchain.toml` 钉 gnu 工具链；`GPUI_FXC_PATH` 指向 Windows SDK `fxc.exe`；PATH 含 WinLibs mingw64（`windres`+`gcc`）。一次性配置用 `scripts/setup-env.ps1`（自动探测并写入用户环境），之后直接 `cargo`；双击根目录 `build.bat` 默认走 dev profile（无 LTO、`debug="line-tables-only"`）→ `dist\Reprise-dev.exe` → 从仓库根启动，用于视觉验收高频迭代（不在乎产物体积，只在乎快）；`build.bat -Release` 走 release（`lto="thin"`, `codegen-units=4`，体积最小、时间可长），`scripts/release.ps1` 用于正式打包。
7. **构建产物回收**：Cargo 1.100 产物落在 `target/{profile}/build/<crate>/<hash>/out`，切 profile/feature 会残留旧 hash 目录且不自动回收（实测累计 26 GB）。`scripts/clean-target.ps1` 依据 `cargo build --message-format=json` 给出的当前 unit 目录白名单，只删除「不在白名单且 24h 未更新」的孤儿目录与旧 incremental 缓存，由 `build.bat` 在每次构建后自动调用（`target` 超过 12 GB 才动手）。实测：dev 改单文件约 20s，release 改单文件约 7m50s，release 冷编译约 30m（大头 `windows` 508s、`reprise-gui` 474s、`gpui` 309s、`gpui-base` 280s、`libsqlite3-sys` C 编译 255s、`gpui-component` 213s）。

## 4. 测试策略（三层）

| 层 | 工具 | 验证什么 |
| --- | --- | --- |
| 业务逻辑 | `cargo test` | runtime/net/crypto 行为与对照向量（fixture 入库，不依赖 Python） |
| 视图状态机 | gpui `TestAppContext`（headless、进程内、无窗口） | tab 切换、入队、设置保存等状态迁移（待建） |
| 视觉冒烟 | Windows `PrintWindow`（PW_RENDERFULLCONTENT）窗口快照 | 排版目检；不截桌面、不引像素 diff 进 CI（主题/动画/字体渲染会抖） |

OS 级 SendInput 自动化只用于一次性排障，不固化为测试。

**编译节奏**：本机 CPU 弱、`lto=true` 链接慢，一律「一批改动写完后统一一次 `cargo check/test`」，不逐轮小改反复编译；依赖评估用独立临时 crate，避免污染主工程 target。

## 5. 未决项

- 封面为占位块（`SearchHit` 无 artwork 字段）。
- Apple 入队需已登录会话（`RunOptions` 无 `Default`）。
- 真实会话的搜索、登录和下载端到端冒烟。
