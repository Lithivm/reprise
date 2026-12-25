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

- [ ] **P1 播放器剩余验收矩阵**：完成其余验收矩阵，含实际设备失效及恢复、96 kHz/32 位 DAC 指示、系统提示音与失焦行为、硬件数字回环。逐项结果见 `PLAYER_SPEC.md`；已落地部分见 `DONE.md`。
- P2 体验扩展（ReplayGain 播放接入/设置页 UI/侧栏监控）已完成，见 `DONE.md`；其他处理与后端按 SP-EXT 单独评估。

### DSD 直通（SP-DSD，不做软解；native 随 ASIO 阶段）

- [ ] **D1 容器与资料库**：DSF/DFF 解复用与对照向量测试；资料库扫描白名单、元数据/封面；响度扫描对 DSD 跳过并标注。
- [ ] **D2 DoP 1.1 硬解**：抽出 `SampleSource` 抽象，实现 DoP 打包；WASAPI 独占协商、强制不回退/不重采样、不支持即报错；信号路径与状态快照标注 DSD 位精确。
- [ ] **D3 设置卡片与验收**：`reprise.toml` `[gui]` 键、DSD 设置卡片（模式/失败策略/当前路径）、i18n 双语；全量测试与规范验收记录。
- [ ] **D4 native DSD**：随 ASIO 输出后端（ASIO 2.2 DSD extension）一并实施。

## 本地资料库

- [ ] 暂缓/低价值：`REPLAYGAIN_REFERENCE_LOUDNESS` 标签（lofty 不支持自定义键）、显式专辑分组键（同上）、歌词编辑、冲突检测/备份/局部刷新（已确认全局增量重扫足够）、歌词正文检索（只做元数据；歌词展示/全屏歌词已完成，见 `DONE.md`）。
- [ ] 暂缓：重复检测（仅能抓字节完全相同副本，标签改动/换格式抓不到，价值低）。
- 已完成 L1–L4、6 条设计决策与多格式样本验证等见 `DONE.md`。

## 全屏播放与歌词

### 歌词后续（非阻塞，待评估/排期）
- [x] 翻译/音译多行换行（已按可用宽度预拆行，见 `DONE.md`）
- [x] 动态行高过渡（按每行 focus 平滑插值行高并重算滚动目标/点击命中，见 `DONE.md`）
- [ ] Ruby / 注音排版（主文字与注音分离定位；需自行处理换行/缩放）
- [ ] 逐词/逐字辉光近似、非焦点行景深模糊近似（GPUI 无 shader/blur；仅低性价比近似，暂缓）
- [x] Qobuz 歌词请求接入（`/track/get?extra=lyrics`，写 `.lrc`，见 `DONE.md`）

### 背景 B3：性能与可选增强（后续，B1+B2 已完成，见 `DONE.md`）
- [x] 全屏背景按 AMLL IsolationRenderer 着色器 CPU 移植（lightWave + 音频能量律动；已移除自定义噪点/色斑，见 `DONE.md`）
- [ ] 若需要 AMLL 默认 MeshGradientRenderer 的 GPU 网格变形质感：独立评估 wgpu/D3D11 子渲染层或修改 GPUI 渲染器（高成本，非首期目标）
- [ ] 相关设置：背景动效开关/强度（低优先，等效果稳定后再加）

## 远期可选（不进当前排期）

- [ ] **Apple Music 正式目录 API 搜索（远期）**：把 Apple 搜索主路径从 iTunes Search API 迁到 `amp-api.music.apple.com/v1/catalog/{storefront}/search`（MusicKit/Apple Music API，需 developer token，可选 media-user-token），补齐 storefront/语言、token 刷新与匿名 fallback，评估替换现有 iTunes `entity=song` 反推专辑补丁。
- [ ] **radio 功能**：`radio.py`（2243 行：station info/next tracks/play asset/cert/license）、`runtime.run_radio`（录制时长/track limit/变体列表/dry-run）、双轨 mux 录制路径。不阻塞 CLI 主路径；CLI 的 `radio` 子命令可后补。
- [ ] **高性能本地播放器（远期工程；评估见 `PLAYER_RESEARCH.md`，规范见 `PLAYER_SPEC.md`）**：用户是 hifi 爱好者（日常用 foobar2000，闭源）。定位：要做就做得性能比肩 foobar2000/JRiver 等闭源成熟软件——追求**性能 + 轻**（而非「随便做个 WASAPI + 系统声音」的播放器），**不需要生态**。范围收窄为最纯粹的高保真播放：不做 DSP/可视化/上采样；内核=解码（symphonia）→ 缓冲/时钟 → 输出（WASAPI 独占优先 + 共享兜底，ASIO 可选后置）+ 播放状态机 + 基础 UI。工作量巨大，仍未排期；规范性要求（决策/引擎不变量/验收矩阵）以 `PLAYER_SPEC.md` 为准。
