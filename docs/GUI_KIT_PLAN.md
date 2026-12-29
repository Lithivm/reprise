# GUI 组件库局部引入计划（gpui-kit）

> 目的：局部引入 `gpui-kit` 1.2.0（Apache-2.0）提升 GUI 视觉与交互质量，并为「非 HiFi 增强」提供现成控件；**不全量替换现有 UI**。
> 状态：现有页面已尽可能替换为 gpui-kit 原版效果（见 §5「现有页面原版化替换」）；新「音效增强」页与 DSP 引擎待实施。与 `../TODO.md`、`DSP_EQ_RESEARCH.md` 配套。
> 基线：`target/release/reprise-gui.exe` 24 MB、`reprise-gui` 依赖树 458 crate、GUI 18,435 行；`gpui =0.3.0` 与本工程**完全一致**。

## 1. 组件清单（最终）

### 首批引入

| 组件 | 用途 |
| --- | --- |
| `Theme` | 替换 `theme.rs` 的多套主题实现框架，注入我们自己的配色（见 §2） |
| `Button` | 通用按钮；简单提示用其自带 `.tooltip()` |
| `Checkbox` | 多项选择 |
| `Input` | 文本输入（搜索、路径、曲线文本等） |
| `NumberInput` | 数值输入（EQ 频率 / Q / 增益、淡入淡出时长） |
| `Select` | 下拉选择（Crossfeed 预设、淡入淡出曲线、音质链等） |
| `Accordion` | 「音效增强」页各分项折叠卡片 |
| `Tooltip` | 复杂悬浮说明（不需要时优先用 `Button::tooltip`） |

### 非 HiFi 新页补充（相对初版清单增补）

| 组件 | 用途 |
| --- | --- |
| `Switch` | 总开关与分项开关（比 Checkbox 更贴合「启用/旁路」语义） |
| `Slider` | 16 段 EQ 增益/频率/Q、淡入淡出时长 |
| `Tabs` | 图形 EQ / 参数 EQ 双视图切换、设置页分组 |
| `Chart`（LineChart） | EQ 频响曲线（UI 图表，非音频可视化，不违反「不做可视化」约束） |
| `GroupBox` / `Form` | 设置卡片与参数表单 |
| `Dialog` / `Popover` | 曲线导入/导出、设置确认（替换或复用现有弹窗骨架） |
| `Label` | 表单无障碍名称 |

### 明确不做 / 后置

- **不引 `OtpInput`（2B 评估结论）**：GUI 的 Apple ID 2FA 验证码在异步 `UiEvent` 回调（无 `Window`）中需清空，`OtpState::set_value` 必须传 `Window`；现有 gpui-kit 掩码 `Input` 已满足 6 位数字校验与粘贴，且不会改变模态宽度，故暂不引入。
- **Sidebar 已第二批落地**：`main.rs` 左侧栏改用 gpui-kit `Sidebar`（`collapsible(None)` + `header`/`children`/`footer`），导航项由 `kit::NavSidebarItem` 实现 `SidebarItem` 接入列表键盘导航并保留既有 Heroicons 视觉；更新提示、下载进度与左下播放监控原样放入 `footer`，状态显示零变化。
- **Toolbar 仅用于命令区**：透明度/内边距由调用方控制，顶部播放栏的传输按钮组使用 `Toolbar`（`.p(0).gap(0)` 保持原有几何）；左下监控卡片保持 div/GroupBox。
- **弹窗保留自绘骨架（2C 决策）**：gpui-kit `Dialog` 是命令式浮层（`window.open_dialog` + `Root` 的 dialog layer），而本工程 8 类模态是 `render()` 内的声明式状态机（自定义焦点追踪、ESC、异步加载态），改造需重写状态机；故 2C 只换容器，不硬套 `Dialog`。`page()` / `page_header()` 为纯布局容器，gpui-kit 无对应件，保持现状。
- **状态显示不动**：播放栏与侧栏的 bit-perfect / Processing 徽标与信息内容按已定口径保持不变（见 `DSP_EQ_RESEARCH.md` 与 `TODO.md`）。
- **原版优先（2026-12-29 用户口径）**：现有页面凡能用 gpui-kit 原版组件/效果替换的，一律直接用原版（含其自带动画、chevron、键盘导航与尺寸），不再「自绘 + 改得像」；仅当结构确实不兼容时才保留自绘并说明理由。
- **行内展开**：账户卡片（3 处）与下载搜索分组改用 gpui-kit `Accordion` 原版（自带 `MotionReveal` 弹性展开与 chevron 旋转）；队列卡片、资料库曲目详情、MB 候选对比为列表行内展开，无法套 `Accordion` 卡片结构，改用同一套 `gpui_base::motion::{spring, MotionReveal}`（即 `Accordion` 内部同源动画）并沿用 Heroicons 箭头。
- **弹窗 / OtpInput / NumberInput / Chart**：8 类声明式模态保持自绘骨架（理由见上）；Apple 2FA 异步回调无 `Window` 故仍不引 `OtpInput`；现有页面无数值微调/图表需求，`NumberInput` / `Chart` 留待新「音效增强」页。

## 2. 主题策略：只保留我们自己的配色

gpui-kit `themes/` 内置 20+ 主题（Ayu、Tokyo Night、Catppuccin、Nord、Gruvbox、One 等）与我们 `theme.rs` 现有配色族**高度重叠**，故：

- **不移植、不加载内置主题文件**，也不启用 `ThemeRegistry::watch_dir`（避免 `notify` 后台文件监听）。
- 保留现有 `Settings.theme`（`light` / `dark` / `system`）与 `theme_family`（`jetbrains`、`jetbrains-islands`、`one`、`ayu`、`tokyo-night`、`catppuccin`、`nord`、`gruvbox`、`nethub`）与 4px `metrics`。
- 在 `theme.rs` 中建立「`Palette::preset(...)` → gpui-kit 主题 token（`ThemeColor` / `apply_config`）」映射，使 `cx.theme()` 返回我们的配色；各 view 逐步从 `pal.*` 迁到 `cx.theme().*`，先保证组件与现有页面颜色一致。

## 3. 图标策略：沿用 Heroicons

- 现有图标为 Heroicons inline `svg().data()`，无运行时文件依赖；组件库默认 Lucide 图标不引入。
- gpui-kit 的 `Icon::default().data(bytes)` 可直接把 SVG 字节传给 `Button::icon(...)`、`SidebarMenuItem::icon(...)`、菜单项等，无需注册资源源。
- 依赖 feature 用 `gpui-pre`（`gpui-kit-assets` 不开 `bundled`，避免拉进 `reqwest`）。沿用 `docs/DESIGN.md` 的 gpui 陷阱：`Svg` 必须设 `.text_color()` 才绘制。

## 4. 依赖与体积估算（实测 + 估算）

**隔离验证（2026-12-29，`/tmp/gpui-kit-probe`）**：`gpui 0.3.0`（`default-features=false, features=["font-kit"]`）+ `gpui_platform 0.3.0` + `gpui-component 1.2.0` 默认 feature，调用 `gpui_component::init(cx)`，渲染 Button(tooltip)/Checkbox/Switch/Accordion/Slider/Input 六个组件，无业务逻辑，`release` + `strip="symbols"` + `lto=true` + `codegen-units=1`：

- **编译链接通过**（Windows `stable-x86_64-pc-windows-gnu` + `GPUI_FXC_PATH` + WinLibs mingw64）；冷编译约 15 分钟（本机 CPU 弱）。
- **实测产物 17 MB**；链接器有 `warning: .rsrc merge failure: multiple non-default manifests`（主工程自带 manifest/ICO，集成时需留意）。
- **实测传递依赖新增 71 个 crate**（`cargo tree` 去重对比；此前按直接依赖估的「约 12 个」偏乐观）：除 gpui-base/component/assets/macros 外，还拉入 `smol` 与 `async-io/async-fs/async-net/async-process/blocking/futures-lite/polling`、`markdown`/`html5ever`/`xml5ever`/`ropey`/`ignore`/`globwalk`、`lsp-types`、`rust-i18n` 等；并有少量版本重复（`itertools 0.11`、`libc 0.2.192` 等）。
- `gpui-component::init(cx)` 在 release 下仍初始化约 20 个子系统（theme/global_state/root/gpui_base/input/diff/date_picker/dock/sheet/dialog/list/command/carousel/notification/popover/questionnaire/menu/table/tooltip），这是空壳即达 17 MB 的主因。

| 项 | 数值 / 估算 |
| --- | --- |
| 当前主工程 release exe | **24 MB 实测**（同 profile） |
| `gpui-component` + `gpui-base` | **134,348 + 167,851 = 302,199 行 Rust**（crate 包 1.37 + 1.65 MB） |
| 部分引入后主工程 release exe | **39 MB 实测**（原 24 MB；`lto="thin"` + `codegen-units=4`） |
| 运行时 | 无新异步运行时被我们主动启动（`smol` 由组件库自带，非业务使用）；音频线程零影响；渲染元素增加带来每次重绘数 ms 级开销与约 +10–30 MB 常驻内存（估） |
| 编译 | 冷编译实测约 30 分钟（626 单元累计 CPU 5491s、8 核有效并行约 3x）；release 改单 GUI 文件约 7m50s；`build.bat` 默认 dev profile（无 LTO、`debug="line-tables-only"`）改单文件约 **20s** |

> 若后续需要进一步压缩体积，可评估 `gpui_base::init`（零样式原语）替代 `gpui_component::init`，但那等于放弃现成样式组件，当前不采用。

## 5. 实施顺序与验收（每步单独 commit；每批改动完成后统一一次编译检查）

> 本机 CPU 弱、`lto=true` 链接慢：同一批内的主题映射、控件替换与单测一次性写完，再统一跑一次 `cargo check/test`，不逐个小改反复编译。

### 已完成（2026-12-29，批次 1 + 2C + 2A + 2B）

- 批次 1：`crates/reprise-gui/src/kit.rs` 的 gpui-kit `init` 与 `Theme` 映射（51 个 color token，来自我们自己的 `Palette`，不加载内置主题文件）、Heroicons 内联 SVG 字节适配（`icons::icon_doc`）、`icon_button`/`switch` 试点控件；`main.rs` 接入 `kit::init(cx)`、`gpui_component::Root`、`kit::sync_theme`；设置页 2 个图标按钮与 5 个 toggle 切换。
- 2C：`widgets::panel(pal)` 改为返回 gpui-kit `GroupBox`（清零内部默认 gap 以兼容 20 处调用方的自定义间距）；设置页 `settings_group` 用 `GroupBox::fill().title().footer()` 替换手绘标题/说明；`modal_base` 与 `widgets::swallow` 改为接受任意 `IntoElement`（事件吞掉行为不变），5 处返回 `Div` 的函数包一层 `div().child(...)`。
- 2A：`widgets::text_button` / `icon_button` / `chip` / `checkbox` 与 `view_player` 的全屏/播放栏图标按钮全部改为 gpui-kit `Button` / `Checkbox` + Heroicons + `.tooltip()`；自绘 `TooltipView` / `attach_tooltip` 与不再使用的 `metrics::SM` 删除。
- 2B：删除自绘 `search_input.rs`（含 `bind_keys`），新增 `kit::TextInput` 包装 gpui-kit `InputState` + `Input`（保留 `set_style`/`set_placeholder`/`content`/`set_content`/`is_composing`/`Focusable` API，异步无 `Window` 设置暂存至 `render` 应用，搜索框 Enter 改由 `InputEvent::PressEnter` 触发）；下拉触发器改为 `Button.dropdown_caret(true)`，锚定菜单保留以兼容动态选项与声明式模态焦点/ESC（不强行迁移到需独立 `SelectState` 实体的 `Select`）。
- 验证：`cargo test -p reprise-gui` 28 passed；`cargo check --workspace` 0 警告。视觉总验收由用户统一执行。
### 现有页面原版化替换（2026-12-29，批次 3）

按「尽可能用原版效果」复核此前列出的全部组件与现有自绘实现，统一一次 `cargo test -p reprise-gui` 28 passed、`cargo check --workspace` 0 警告：

| 组件 | 现有页面落点 | 说明 |
| --- | --- | --- |
| `Select` | 设置页 8 处、下载专辑/歌手弹窗、资料库响度参考、播放设置音质链 | `kit::KitSelect` + `widgets::dropdown(_owned)`，动态选项与状态回写不变，自绘锚定菜单与 `open_drop` 删除 |
| `Accordion` | 账户页 3 张供应商卡片、下载页搜索结果分组 | 原版 trigger/chevron/弹性展开，`on_toggle_click` 回写登录态与 QR 触发 |
| `MotionReveal` + `spring` | 队列专辑卡片、资料库曲目详情、MB 候选差异（共 4 处） | `kit::reveal` / `kit::spring_progress` 复用 `Accordion` 同源动画与 `motion_tokens().spring_control`；列表行内结构不套卡片 |
| `Slider` | 顶部播放进度、音量、全屏进度（共 3 处） | `kit::KitSlider` + `SliderEvent::Change/Release`：拖动预览、释放 seek、音量即时生效并持久化；删除自绘 `canvas` 拖拽滑块与 `volume_drag_start` |
| `TabBar` | 日志等级过滤、设置页语言切换、响度 x2/x4/x8 倍频采样 | 原版 `pill()` 分段控件，替换自绘 chip 分段 |
| `Form` / `Field` | 设置页代理输入行 | `h_form().label_width(px(120.0))` + `field().label()` |

- **视觉修复（用户首轮目检反馈）**：`switch.background` 映射从 `focus_accent` 改为 `pal.border`（关闭态灰轨 + 左滑块，开启态蓝轨 + 右滑块，新增单测 `switch_off_track_is_neutral_and_distinct_from_on_track`）；全屏窗口控制与顶部播放栏图标按钮改用 `Button::ghost().compact().px(0)` + `kit::heroicon_size` 去掉 gpui-kit 默认底框/内边距，恢复原有扁平观感与 `player_icon_button` 26px 宽（专辑占位图坐标恢复）。

1. **Theme + 入口隔离验证**：先在独立分支/临时 crate 验证 `gpui-component` 默认 feature 在 `stable-x86_64-pc-windows-gnu` + `GPUI_FXC_PATH` 下编译链接；再接入 `init(cx)` / `Root` 与配色映射。验收：`cargo test -p reprise-gui` 25 项通过、现有主题族对比截图一致、GUI 启动无 panic、空闲无新增后台线程。
2. **基础控件设置页试点**：Button / Checkbox / Input / NumberInput / Select / Tooltip + Heroicons SVG 接入，仅替换设置页手写控件。验收：现有设置项与持久化往返测试不变，播放栏与侧栏状态显示零变化。
3. **新「音效增强」页**：用 Accordion / Switch / Slider / Tabs / Chart / GroupBox / Dialog 搭建页面骨架与总开关/分项开关（默认全关、持久化），随后按 `DSP_EQ_RESEARCH.md` 接入 Fade / 16 段 EQ / Crossfeed 引擎。验收见 `TODO.md` 非 HiFi 增强项。
4. ~~**Sidebar / Toolbar 按效果再定**~~：已完成（见「已完成」小节），Sidebar 第二批 + Toolbar 播放命令区，左下监控卡片未动。

## 6. 风险与注意

- `Select` / `Tooltip` / `Dialog` / `Popover` 的浮层依赖 `Root` 包装与 `init(cx)` 初始化，需先确认与现有 `main.rs` 入口的兼容。
- 组件库主题颜色来自 `cx.theme()`；映射不完整会导致个别组件配色与我们的页面不一致，需在亮/暗与全部 `theme_family` 下目检。
- 图标尺寸档位（xsmall 12 / small 14 / medium 16 / large 24 px）与现有 Heroicons 尺寸对齐；组件 `Icon::data` 会复制 SVG 字节，注意传入的是静态内联数据。
