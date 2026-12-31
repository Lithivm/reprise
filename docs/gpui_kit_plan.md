# GUI 组件库引入计划（gpui-kit）

> 目的：局部引入 `gpui-kit` 1.2.0（Apache-2.0）提升 GUI 视觉与交互质量，并为「非 HiFi 增强」提供现成控件；**不全量替换现有 UI**。
> 状态：**自绘等价实现阶段**。全量替换已回退一次（教训见 §7）；当前以「一次一种、自绘对齐 gpui-kit 规范」节奏推进。与 `../TODO.md`、`DSP_EQ_RESEARCH.md` 配套。
> 基线：`target/release/reprise-gui.exe` 24 MB、`reprise-gui` 依赖树 458 crate、GUI 18,435 行；`gpui =0.3.0` 与本工程**完全一致**。

## 0. 实施策略（2026-12-30 定稿）：一次一种

全量引入 gpui-kit 已尝试并回退（§7）：一次性替换面太大，结果不可控。目检表明**一次移植/自绘一种组件**结果可控、效果也好，后续固定按此节奏操作：

1. **单组件立项**：每次只选一个组件（如 Accordion、Select、Sidebar），拉取其官方文档页的交互规范与键盘行为，不动其它组件。
2. **优先自绘等价，不引依赖**：默认自绘实现（弹簧动效、Reveal 裁剪、键盘导航等原语沉淀在 `widgets.rs`），除非结构性不兼容才讨论引包。已沉淀原语：`RevealSpring`/`RevealRegistry`/`reveal`（Accordion）、`reveal_progress_peek`/锚点 scrollspy（Select/Sidebar）。
3. **行为对齐规范，视觉对齐我们**：交互细节（键盘导航、type-ahead、即时弹出 vs 动效）照官方文档；颜色/字重/选中态用我们的 `Palette`，不套 gpui-kit 主题 token。
4. **一批一 commit，可目检可回退**：每完成一种组件单独 commit；用户目检通过才收下一项。
5. **选型查附录 A**：需要新控件时先查附录 A 全量组件表，确认 gpui-kit 有无现成规范可参考，再立项。

已完成的「一次一种」记录：

| 组件 | 方式 | 状态 |
| --- | --- | --- |
| Accordion（行内展开） | 自绘等价（弹簧 + Reveal 裁剪 + chevron 旋转），推广至专辑曲目/账户卡/下载分组/队列/MB 候选 | ✅ |
| Select（下拉选择） | 自绘对齐规范：撤弹簧改即时弹出，补键盘导航/type-ahead | ✅ |
| Sidebar（两级导航） | 自绘对齐规范：分组/可展开父项/缩进子项；设置页锚点 + scrollspy | ✅ |
| 弹出/右键菜单（menu/context_menu） | 自绘对齐规范：Up/Down/Home/End/Enter/Esc/Tab 键盘导航、悬停同步高亮、最常用项靠前、危险项红字置于分隔线后、全屏遮罩点击外部关闭（专辑「更多」+ 单曲右键两处） | ✅ |
| 进度条（progress） | 自绘对齐规范：value 0–1 超出裁剪、卡住 30s 转不确定进度动画（`with_animation` 滑动填充）并忽略 value（队列页总进度+单曲进度两处，`widgets::progress_bar`） | ✅ |
| Tooltip | 自绘对齐规范：500ms 显示延迟、popover 背景+边框+约 6px 圆角+中等投影、长文本 max_w(320) 换行；已知偏差：离开后宽限期需 Root 级管理，gpui 原生 tooltip 机制不支持 | ✅ |
| 表格（DataTable） | 自绘对齐规范：排序三态循环（默认→降序→升序→默认，取消后无箭头）、表头方向指示箭头（12px，单曲标题列/日志时间列）；已知偏差：列宽拖拽/虚拟表格焦点/键盘行导航未做（自绘行式表格形态保留） | ✅ |
| Switch | 自绘对齐规范：药丸开关（36×20 轨道 + 16px 滑块 + label 左置，开态 accent 底/accent_fg 滑块），替换二元开关类 chip 共 12 处（设置页 8 + 搜索源 3 + 响度 R128 1）；筛选/单选/动作类 chip 保留原形态；Space/Enter 键盘切换；150ms 滑块位移动画（SwitchRegistry 版本号重播 with_animation）；配色改灰白中性色（去 accent 蓝）；已知偏差：多停靠点 Tab 遍历未做 | ✅ |
| Spinner | 自绘对齐规范：0.8s 循环 360° 旋转（repeat_synced + Transformation::rotate），feather loader 图标（8 栖条，MIT）；接入搜索中空态（empty_loading）与设备扫描提示 | ✅ |
| Empty | 核对已有自绘 widgets::empty（图标块 + 标题 + muted 描述，居中列布局）——结构已对齐规范（媒体/标题/描述/操作插槽中前三项齐备，无操作按钮场景）；已接入搜索/资料库/日志/队列共 7 处；搜索中态用 empty_loading（spinner 替代静态图标）；无新增改动 | ✅ 核对 |
| Toast | 核对对齐 gpui-kit base toast 规范：分级 TTL（Info/Success 4s、Warn 8s、Error 12s）、栈上限 4 条挤最旧、手动关闭按钮、错误详情对话框兑底（重要消息不只靠自动消失）；本批补齐：悬停暂停自动消失（on_hover + 全局 ToastHoverRegistry）、250ms 进场动画（淡入+上移，每条独立 id 重播）；计时改为逐帧推进 remaining（>1s 间隔按 1s clamp）；已知偏差：无出场动画（移除为瞬时） | ✅ 核对 |
| 全屏歌词行为 | 无歌词也可点歌词按钮进入左右分屏：新增 fs_side_want 意图态（None=默认有歌词展开/无歌词收起），右侧简约空态（仅一行暗色文字，无图标）；按钮始终可点，active 态 = 侧栏展开 | ✅ |
| Radio | 自绘对齐规范：16px 圆形轨道 + 选中实心圆点 + label 右置，中性灰白配色（与 switch 一致）；落点：网易云取流源互斥打勾改真单选圆点；已知偏差：无 RadioGroup 组容器/键盘方向键切换（落点仅 2 项，点击足够） | ✅ |
| Tabs | 无落点：项目导航为侧栏树（无页内顶部 tab 场景），不采用 | ⏭️ |
| Checkbox | 无页面级落点：项目多选均发生在菜单内（目录多选/日志筛选），勾选态遵循 menu 规范（行首 check 占位，menu 批次已对齐），不硬造落点 | ⏭️ |
| Input / Dialog | 核对：Dialog 已齐（Esc 关闭/点遮罩关闭/关闭钮/焦点接管）；本批补 Enter 触发主按钮（alert-dialog 规范）；Input 已齐（点击外部失焦/placeholder/光标与选区），搜索框补可清空按钮（× ghost 钮，非空时显示）；已知偏差：光标无 500ms 闪烁（常亮，自研 TextInput 用 paint quad 逐帧闪烁成本高） | ✅ 核对 |
| Slider | 已实施后按用户目检回退（效果一般），原语与键盘行为代码在历史 commit（1bc65ca）可复用；后续若重做先出原型目检 | ↩️ |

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

---

## 附录 A：gpui-kit 1.2.0 全量组件清单（选型索引）

> 来源：`gpui-component 1.2.0` 源码 `src/` 实际清单（75+ 组件/原语）。选型时先在此表确认有无现成规范，再按 §0「一次一种」立项；官方文档：`https://gpui-kit.com/zh-CN/component/<name>/`。

### 基础控件

| 组件 | 用途 |
| --- | --- |
| `button` | 按钮（primary/ghost/尺寸变体、自带 tooltip） |
| `checkbox` | 复选框 |
| `radio` | 单选框 |
| `switch` | 开关（启用/旁路语义） |
| `slider` | 滑杆 |
| `stepper` | 步进器（分步流程/数值步进） |
| `input` | 文本输入族：单行/`textarea` 多行/`number_input` 数值/`search` 搜索/`otp_input` 验证码/内容类型与语法高亮 |
| `select` | 下拉选择（键盘导航、type-ahead、搜索、分组） |
| `combobox` | 可输入的下拉组合框 |
| `color_picker` | 颜色选择器 |
| `time` | 日历 / 日期选择器 / 时间输入 |
| `rating` | 评分 |
| `kbd` | 键盘快捷键徽标 |
| `clipboard` | 剪贴板按钮/指示 |
| `icon` / `label` / `tag` / `badge` / `avatar` | 图标、标签、标记、徽标、头像（avatar_group 头像组） |

### 容器与布局

| 组件 | 用途 |
| --- | --- |
| `sidebar` | 侧边栏（header/group/menu/footer、嵌套可展开子项、键盘导航） |
| `tab` | 标签页与 TabBar |
| `group_box` / `form` | 分组卡片 / 表单（字段布局） |
| `setting` | 设置页框架（page/group/item/fields/reveal） |
| `separator` / `sizing` / `grid_layout` | 分隔线、尺寸原语、网格布局 |
| `resizable` | 可拖拽调整面板尺寸 |
| `scroll` | 滚动容器原语（scrollable） |
| `title_bar` / `window_border` / `beyond_window` | 标题栏、窗口边框与出界区 |
| `toolbar` / `status_bar` | 工具栏 / 状态栏 |
| `carousel` | 轮播 |
| `empty` / `skeleton` / `shimmer` / `spinner` / `marker` | 空态、骨架屏、微光、加载圈、标记 |
| `progress` | 进度条与环形进度 |
| `hover_card` / `popover` / `tooltip` | 悬浮卡 / 弹层 / 工具提示 |
| `dialog` | 模态对话框族（alert_dialog、header/footer/title） |
| `sheet` / `notification` / `message` / `alert` / `bubble` / `questionnaire` | 侧滑面板、通知、消息、警告、气泡、问卷 |
| `collapsible` / `accordion` | 折叠面板 / 手风琴（弹性展开） |
| `pagination` | 分页 |

### 数据展示

| 组件 | 用途 |
| --- | --- |
| `table` / `data_table` | 数据表（虚拟滚动、列固定/宽调整、排序、单元格选择） |
| `list` / `virtual_list` / `searchable_list` / `tree` | 列表（delegate）、虚拟列表、可搜索列表、树 |
| `chart` | 图表族：line/area/bar/pie/candlestick/scatter/radar/sankey/radial_bar |
| `plot` | 轻量绘图（带 tooltip） |
| `description_list` / `diff` / `history` / `index_path` | 描述列表、文本 diff、历史记录、索引路径 |
| `text` | 富文本（样式/frontmatter/窗口级选择） |
| `highlighter` | 语法高亮（Tree-sitter） |
| `attachment` | 附件展示 |

### 菜单与命令

| 组件 | 用途 |
| --- | --- |
| `menu` | 菜单族：popup_menu、context_menu、dropdown_menu、app_menu_bar、window_menu |
| `command` | 命令面板/命令注册 |
| `native_menu` | 原生系统菜单 |

### 框架级 / 专项

| 组件 | 用途 |
| --- | --- |
| `theme` | 主题系统（Theme/ThemeColor/ActiveTheme 语义 token） |
| `dock` | 停靠面板布局（DockArea/TabPanel，可序列化） |
| `root` | 应用根（浮层/通知/对话框挂载层） |
| `inspector` / `global_state` / `component_traits` / `element_ext` / `styled` / `sizing` / `window_ext` / `live_region` | 检查器、全局状态、组件 trait、元素扩展、样式原语、无障碍 live region |
| `speech` | 语音（麦克风电平/识别/波形） |
| `touch_selection` | 触屏文本选择（编辑菜单/手柄） |
| `gpui_kit::test` | UI 集成测试（headless 窗口驱动鼠标键盘，验证 Focus/布局/无障碍） |

### 与本工程的适配注记

- **不会引入**（「轻」约束或语义不符）：`speech`（语音）、`questionnaire`、`chart` 的金融图表族（candlestick/sankey 等非音频场景）、`dock`（无停靠需求）、`native_menu`、`window_border/beyond_window`（自绘标题栏已就绪）。
- **候选参考**（自绘时查规范）：`setting`（若设置页继续细化）、`table`/`virtual_list`（资料库单曲视图的长列表方案）、`command`（若做命令面板）、`input::number_input`（响度/EQ 数值项）。
