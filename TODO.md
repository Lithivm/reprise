# reprise 待办（TODO）

> 进度与范围的唯一未完成清单；已完成阶段、模块、测试数量与验收细节见 `DONE.md`。
> 推进方式：按阶段推进，做完一项勾一项，验证通过后移入 `DONE.md` 并单独提交。
> 最终形态：CLI（agent 友好）+ GPUI 桌面应用，两者共用同一套业务库。

已定技术决策：
- 预取并发：`std::thread::scope` + `mpsc`（零新依赖，精确控制 concurrency）；
- CLI：`clap`（derive 风格）；
- `device_admin.py`：先盘点与 reprise-auth 的重叠，只移植差量；
- radio（`radio.py`/`run_radio`/双轨 mux）：降为后续可选，不进当前排期（见「远期可选」）。

## 本地播放器

- [ ] **P1 播放器剩余验收矩阵**：完成其余验收矩阵，含实际设备失效及恢复、96 kHz/32 位 DAC 指示、系统提示音与失焦行为、硬件数字回环。逐项结果见 `docs/PLAYER_SPEC.md`；已落地部分见 `DONE.md`。
- P2 体验扩展（ReplayGain 播放接入/设置页 UI/侧栏监控）已完成，见 `DONE.md`；其他处理与后端按 SP-EXT 单独评估。

### DSD 直通（SP-DSD，不做软解；D1–D4 已完成，见 DONE.md）

- 本机 `YULONG Audio DSD DAC` 已验收真实 DoP/native DSD 播放与 seek（见 `DONE.md`）；DAC 面板 DSD 指示灯与设备失效恢复仍待补验（SP-DSD-08）。

### 非 HiFi 增强（便捷向 EQ/DSP；独立设置卡片 + 统一开关，现有部分不动）

> 命名定「信号处理」（Signal Processing），设置页播放分类下独立卡片；引擎侧见 SP-EXT-01。

- [x] **独立「信号处理」设置卡片**：现有 bit-perfect 路径、设置页、播放栏与侧栏状态显示一律不动；后续 EQ/DSP 等便捷向功能集中到这张卡片，卡内提供统一总开关（默认关闭、持久化）旁路全部增强阶段，各功能另有独立开关且仅在总开关打开时生效。引擎侧按 `docs/PLAYER_SPEC.md` SP-EXT-01 预留阶段接入可选增强链，不改动 SP-SIG-02 的 bit-perfect 推导与现有 UI；沿用「轻」约束：纯 Rust 最小实现、不引重型音频依赖，不做上采样与可视化。UI 控件沿用现有自绘体系（gpui-kit 已回退）。
- [x] **播放器对照调研（开工前补齐）**：JRiver `DSP Studio`、foobar2000 `DSP Manager`（foo_dsp_eq）、Roon `DSP Engine`、Audirvana / Volumio / moOde 的 DSP 页面组织与 bit-perfect / EQ 共存口径已补齐，见 `docs/DSP_EQ_RESEARCH.md`。
- [x] **① 淡入淡出（已落地）**：引擎层轨头/轨尾线性包络（仅 PCM，DoP/DSD 位流直通不应用），fade>0 或 gapless 关闭时轨间走重协商路径（与 gapless 互斥）；`OutputReason::FadeApplied` 纳入非 bit-perfect 推导；设置卡含总开关/无缝衔接开关/时长下拉（关/50/100/250/500 ms）。与 gapless 的互斥与衔接路径已有对照测试。
- [x] **② 16 段参数 EQ（已落地，随上游合入并打磨）**：自研纯 Rust biquad 链（零新依赖），仅 PCM 路径（位流直通不应用）；设置卡内响应曲线编辑器（点击选中/启用段、右键禁用、拖拽改频点增益带 4px 阈值防误拖、Preamp、重置）+ 参数行（频点/类型/增益/Q 均分四列），详见 `DONE.md` 最新条目。
- [ ] **③ 耳机交叉馈送（BS2B，远期）**。
- [ ] **响度补偿搁置**；已落地的 ReplayGain 与多声道下混保持现状，不并入新卡总开关。验收：信号处理总开关关闭或分项全关时，现有 bit-perfect 单测、设置项与真机 PCM/DoP/native DSD 结果完全不变；任一分项开启时仅增强链生效并可按 SP-EXT-01 报告 `Processing` 标志，切换开关不重建输出流、无爆音；平时不关心此功能的用户不会看到任何变化。

### 暂不做（已记录，待后续排期）

- [ ] **设备释放「暂停/退出即释放」复审**：架构上已满足（pause/stop → cancel → render 循环 `stream.stop()` + drop 释放 WASAPI/ASIO；`Player::drop` shutdown 750ms）。render 循环主等待 `stream.wait(500)` 使 cancel 感知延迟 ≤500ms，曾改为 50ms×10 分片（`2bf5ee4`）但引发播放问题已回退（`65f661b`）；如需进一步降低延迟须重新设计唤醒机制（如 cancel 事件注入等待），不可简单分片。

- [ ] **SP-SIG-05 标签口径待定**：`docs/PLAYER_SPEC.md` 的 SP-SIG-02(5) / SP-SIG-05(2) 要求「整数源容器比特宽度必须等于有效位深」，即 16-bit 源装进 24/32-bit ASIO 容器一律标 `BitDepthConverted`、不算 bit-perfect；但物理上左对齐零扩展数值无损。当前 `OutputPath::bit_perfect()` 未按容器位宽判定（不做 bit-perfect UI 显示）；ASIO 侧已补齐 `output_valid_bits` / `bound_channels` / `device_channels` 与 `ReplayGainApplied` 原因（真正丢精度仍报 `BitDepthConverted`，而 `pcm_type_supported` 已在开流时拒绝源位深 > 驱动有效位）。待定口径：A 严格按规格 / B 按物理零改动放宽并修订 SPEC / C 双层口径（bit-perfect 严格 + 独立「数值无损」指示）。
- [ ] **输出起始通道偏移 UI**（SP-EXT-02）：部分 ASIO 驱动按通道块输出（如仅 1/2 声道设备起始通道为 2/3 / 3/4），需要可配置起始通道；当前按驱动报告的前 N 个通道绑定。
- [ ] **Atmos / 高度与对象声道**：E-AC-3 JOC、Dolby MAT、5.1.4 / 7.1.4 及以上布局暂不支持；当前只做 1–8 声道标准平面布局 PCM（`0x73F` mask 子集）与 ATSC Lo/Ro 自动下混，见 `DONE.md` 最新条目。
- [ ] **DSD 多声道下混**：需 DSD→PCM 软解与 ΔΣ 重调制，与 SP-DSD「不做软解、纯直通」冲突，暂不实施。
- [ ] **硬件数字回环验收（HW-07）**：用户已决定不做（数字输出按「肯定没问题」处理，且本机无数字输入捕捉设备）；P1 其余项（设备失效恢复、DAC DSD 指示灯、96 kHz/32 位指示、系统提示音与失焦行为）仍待补验。

## GUI 美化与组件库（gpui-kit 1.2.0：已回退）

> 原计划见 `docs/gpui_kit_plan.md`（保留作历史调研）。用户目检后决定回退：顶部播放栏样式改变、专辑内单曲展开换行、输出设备下拉重叠、选中行滥用强调色，且引发 render 期实体重入与 Button hover 断言崩溃。GUI 源码已恢复至 `1a8cded`（gpui-kit 引入前、保留此前视觉规范统一），移除 `gpui-component`/`gpui-base` 依赖与 `kit.rs`；后续 UI 沿用自绘控件，`docs/gpui_kit_plan.md` 不再作为实施依据。

## 本地资料库

### 单曲视图（foobar2000 风行式表格）

- [x] **数据层**：`library/query.rs` 新增 `list_tracks(db, TrackSort, query)`，排序枚举与 AlbumSort 同构（TitleAsc/TitleDesc），可见性口径与 `album_detail` 一致；单测对齐。
- [x] **表格 UI**：资料库页内「专辑 / 单曲」分段切换；`uniform_list` 虚拟滚动（行高 32px、无背景 + 底部分割线、表头点击排序）、双击播放（队列 = 过滤后全量曲目）、右键复用 TrackContextMenu；排序持久化 `track_sort`（独立于专辑）。
- [x] **行展开与批量**：行尾 chevron 复用 Reveal 弹簧 + render_track_expand（抽共用）；批量选择接入现有 checkbox/批量编辑。
- [x] **日志页表格化**：表头列（时间/级别/模块/消息）+ 行分割线；时间升降序 toggle，持久化 `log_sort_desc`（独立字段）。

- [ ] 暂缓/低价值：`REPLAYGAIN_REFERENCE_LOUDNESS` 标签（lofty 不支持自定义键）、显式专辑分组键（同上）、歌词编辑、冲突检测/备份/局部刷新（已确认全局增量重扫足够）、歌词正文检索（只做元数据；歌词展示/全屏歌词已完成，见 `DONE.md`）。
- [ ] 暂缓：重复检测（仅能抓字节完全相同副本，标签改动/换格式抓不到，价值低）。
- 已完成 L1–L4、6 条设计决策与多格式样本验证等见 `DONE.md`。

## 全屏播放与歌词

- [ ] **全屏播放 1080p/4K 视觉复验**：对照真正的 Apple Music（用户有账号与订阅）在 4K 与 1080p 下的正常窗口与全屏截图，核对版式/字号/比例（已实现项见 `DONE.md`「全屏播放与歌词」）。

### 歌词后续（非阻塞，待评估/排期）
- [ ] Ruby / 注音排版（主文字与注音分离定位；需自行处理换行/缩放）
- [ ] 逐词/逐字辉光近似、非焦点行景深模糊近似（GPUI 无 shader/blur；仅低性价比近似，暂缓）

### 背景 B3：性能与可选增强（后续，B1+B2 已完成，见 `DONE.md`）
- [ ] 若需要 AMLL 默认 MeshGradientRenderer 的 GPU 网格变形质感：独立评估 wgpu/D3D11 子渲染层或修改 GPUI 渲染器（高成本，非首期目标）
- [ ] 相关设置：背景动效开关/强度（低优先，等效果稳定后再加）

## 远期可选（不进当前排期）

- [ ] **Apple Music 正式目录 API 搜索（远期）**：把 Apple 搜索主路径从 iTunes Search API 迁到 `amp-api.music.apple.com/v1/catalog/{storefront}/search`（MusicKit/Apple Music API，需 developer token，可选 media-user-token），补齐 storefront/语言、token 刷新与匿名 fallback，评估替换现有 iTunes `entity=song` 反推专辑补丁。
- [ ] **radio 功能**：`radio.py`（2243 行：station info/next tracks/play asset/cert/license）、`runtime.run_radio`（录制时长/track limit/变体列表/dry-run）、双轨 mux 录制路径。不阻塞 CLI 主路径；CLI 的 `radio` 子命令可后补。
- [ ] **高性能本地播放器（远期工程；评估见 `docs/PLAYER_RESEARCH.md`，规范见 `docs/PLAYER_SPEC.md`）**：用户是 hifi 爱好者（日常用 foobar2000，闭源）。定位：要做就做得性能比肩 foobar2000/JRiver 等闭源成熟软件——追求**性能 + 轻**（而非「随便做个 WASAPI + 系统声音」的播放器），**不需要生态**。核心路径坚持纯粹 bit-perfect（不含 EQ/DSP/可视化/上采样）；便捷向 EQ/DSP 另见「非 HiFi 增强」，同样不做上采样与可视化；内核=解码（symphonia）→ 缓冲/时钟 → 输出（WASAPI 独占优先 + 共享兜底，ASIO 可选后置）+ 播放状态机 + 基础 UI。工作量巨大，仍未排期；规范性要求（决策/引擎不变量/验收矩阵）以 `docs/PLAYER_SPEC.md` 为准。
