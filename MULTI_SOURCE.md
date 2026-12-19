# 多源扩展调研：Apple Music 之外的音乐下载源与解密

> 调研目的：reprised 的差异化 = **GUI + 多下载源**。本文盘点 Apple Music 之外的音乐下载源及其「解密」方式，评估扩展可行性。
> **关键结论**：**不存在一个像 hiro/wrapper 那样的「单一解密上游」**——各源加密机制完全不同。中国平台是格式级加密（NCM/QMC/KGM，较易移植 Rust）；西方平台分「API + 部分 DRM」（TIDAL 偏 Widevine）。多源 = 为每个源单独实现「搜索 + 取流 + 解密/mux」，工程量与源数量成正比。

---

## 1. 先修正一个心智模型：「解密」不是一件事

直觉上以为是「找类似 hiro/wrapper 的解密」。实际上生态里的加密分三类，难度与移植方式差异巨大：

| 类型 | 机制 | 移植 Rust 难度 | 代表源 |
| --- | --- | --- | --- |
| **格式级加密** | 文件内嵌密钥 / 简单 AES/XOR，**无在线 DRM** | **低**（纯本地计算，已有 Rust 实现） | 网易云 NCM、QQ QMC/MFLAC、酷狗 KGM/KGMA、酷我 KWM、咪咕 MFLAC/MGG |
| **API + 弱加密/无加密** | 平台 API 直接返回可用流或简单密钥 | 中（需 API 逆向） | Qobuz、Deezer（部分）、网易/QQ 的部分下载接口 |
| **真 DRM** | FairPlay（Apple）/ Widevine（TIDAL、部分视频）/ PlayReady | **高**（需设备身份/CDM，类似 reprised 现有 Apple 路线） | Apple Music（已做）、TIDAL（部分）、视频平台 |

**关键区分**：中国平台大多数「解密工具」（NCM/QMC/KGM 解锁器）做的是**对已下载缓存文件的本地解密**（不是流媒体下载）；而下载器（musicdl / go-music-dl / music-lib）走平台 **API 搜索 + 取流**。reprised 的多源需要后者（像 hiro 对 Apple 那样取流），前者是「附赠」的低垂果实。

---

## 2. 多源下载器生态盘点

### 2.1 中国平台（网易云/QQ/酷狗/酷我/咪咕/B站/汽水…）

**下载器（搜索 + 取流）**
- **musicdl**（CharlesPikachu，9441★，纯 Python）：数十个平台（含 TIDAL/YouTube/Apple/Spotify/Qobuz/SoundCloud），覆盖最全。
- **go-music-dl**（guohuiyuan，7503★，Go）：CLI + Web + TUI + 桌面，10+ 平台，多源并发搜索、音质分析、**源回退**、**AI 可调用接口**，AGPL。
- **music-lib**（guohuiyuan，238★，Go）：**纯库无 UI**——「网易/QQ/酷狗/酷我/汽水/5sing 统一搜索/解析能力，适合下载器/播放器/聚合工具」。**与 reprised「库优先」架构最接近**，是 Go 侧多源码库的最佳参照。
- 其他：Jinkin-92/music-downloader（6 平台）、dylan121322/music-dl（聚合+FLAC+AI 源发现+Chrome CDP 登录+Web/Android）、0xHJK/music-dl、lhy818/music-dl。

**解密工具（本地解锁缓存文件）**
- **Aaron-gx/KGG-Decryptor**（**Rust**，`cargo test`）：KGM v3/v5、NCM、KWM、QMC、MMKV 密钥分析——**直接 Rust 参照**。
- **MusicDecrypto**（.NET，**SIMD 加速**，Native AOT，LGPL 核心 + AGPL 壳）：重性能，格式实现多。
- 其他：HRuiCcc/music-geshizhuanhuan（389★，web+CLI）、skxxxkx666/Kugo-Music-Converter（457★，MFLAC/MGG 走 QQ 兼容接口取 key）、TonyNa-code/MusicDrop（审计过的平台中立核心 + WinForms/Avalonia）、Lin-M11/MusicUnlock（Kotlin+Compose）、zqy857/music-unlock（纯 Python stdlib 零依赖）。

### 2.2 西方平台（TIDAL/Qobuz/Deezer/Spotify/Amazon）

- **streamrip**（nathom，5164★，AGPL，Python）：可脚本化，Qobuz/Tidal/SoundCloud/Deezer，aiohttp 并发——西方侧最成熟。
- **Flacora**（spotbye，141★，**Rust**）：Tidal/Qobuz/Amazon/Deezer 真 FLAC，「无需账户」——**西方 hi-res 源的直接 Rust 参照**。
- 其他：ripstream（多源+ALAC/FLAC）、SpotiFLAC-Python（Spotify 曲目匹配无损源）、Carmen（Electron，scraper 级联）、FluentDL、MediaHarbor（桌面+库管理+网络电台）、Raccoon-Ripster（Apple/Qobuz/Deezer/Tidal/Spotify + 内置播放器 + 逐词歌词）。
- **Spotify 本身无无损**——生态通行做法是「用 Spotify 做曲目识别/匹配，从 Tidal/Qobuz/Deezer 取无损」（SpotiFLAC 模式）。

---

## 3. Hi-Fi 视角：哪些源最有价值

用户是 hifi 爱好者（foobar2000）。从「无损 / hi-res」角度：

| 源 | 音质 | 开放度 | hifi 价值 |
| --- | --- | --- | --- |
| **Qobuz** | Hi-res FLAC（至 24bit/192kHz） | API 较开放 | **hi-res 首选** |
| **TIDAL** | 无损 + MQA | 部分 Widevine DRM | 高（但 DRM 难度高） |
| **Deezer** | FLAC/MP3 | 较开放 | 中高 |
| **Apple Music** | ALAC | FairPlay（reprised 已做） | 高（已有） |
| 网易云/QQ「无损」 | 中文用户盘大 | 部分需订阅/DRM | 中（质量参差） |
| Spotify | **无无损** | — | 仅做匹配源 |

**结论**：hifi 多源最有价值的组合 = **Apple（已有）+ Qobuz + TIDAL + Deezer**，中国平台（网易/QQ）作中文用户盘补充。**Flacora（Rust）已覆盖 Tidal/Qobuz/Amazon/Deezer，参照价值最高**。

---

## 4. reprised 多源可行性评估

**优势**
- 已有分层架构（crypto/net/auth/runtime/cli），多源可复用「下载编排 + mux + 打标签」层，每源只新增「源适配器」（搜索/取流/解密）。
- Rust 适合 I/O + 计算混合负载（gamdl / KGG-Decryptor / Flacora 均验证 Rust 可行）。
- GPUI 桌面天然适合「多源聚合搜索 + 统一曲库」的展示。

**挑战**
- **每源需单独 API 逆向 + 加密处理**，工程量与源数量成正比（多源的主要成本）。
- 真 DRM 源（TIDAL Widevine）难度高（类似 reprised 现有 Apple FairPlay 路线）。
- **法律/伦理风险**： circumvent 加密/DRM 在多数司法辖区属灰区；多源扩大暴露面。reprised 已在此空间（Apple/hiro 血统），加源需谨慎权衡。
- 平台风控 / 封号（与 Apple 同理）。

**建议路径（分阶段，供决策）**
1. **阶段 0（低垂果实）**：中国平台**本地解密**（NCM/QMC/KGM/KWM 解锁）——参照 KGG-Decryptor（Rust），纯本地计算、无需 API 逆向，快速获得「多格式解锁」能力。（注意：这是「解锁缓存文件」，非「流下载」）
2. **阶段 1（西方 hi-res）**：**Qobuz/Deezer**（API 较开放、FLAC）——参照 streamrip/Flacora，Rust 源适配器。**对 hifi 价值最高**。
3. **阶段 2（中国平台流媒体）**：网易/QQ **搜索 + 取流**——参照 music-lib（Go 库）/ go-music-dl，需 API 逆向。
4. **阶段 3（高难度）**：TIDAL（Widevine）/ 视频平台——视阶段 1-2 结果再评估。

**差异化叙事**：「**唯一 Rust + GPUI 原生桌面的多源音乐工具**」——Apple(ALAC) + Qobuz/TIDAL/Deezer(FLAC) + 中国平台，统一搜索 / 统一曲库 / 统一打标签，单二进制、agent 友好。这是 hiro（Apple 单源）与 AMDL（Apple 单源）都做不到的。

---

## 5. 待决策问题
1. **纳入哪些源**？（建议 hifi 优先 Qobuz/TIDAL/Deezer，中国平台补充）
2. **法律边界**？（是否接受解密/绕 DRM 的灰区）
3. **分阶段**？（建议先阶段 0 本地解密 + 阶段 1 Qobuz/Deezer）
4. **与 GPUI 的关系**？（多源聚合搜索展示是否作为 GUI 核心卖点）

---

## 6. Rust 现成实现与工作量评估（用户定向后补充）

> 用户已定：功能补 ①③⑤⑥⑦；中文=网易云；hifi 从 Qobuz/TIDAL/Spotify 选；倾向 all-in-one 不重。本节盘点 Rust 现成实现 + 工作量。

### 6.1 两个关键澄清
- **Spotify 无无损**（最高 ~320kbps 有损）——**不算 hifi 源**，只能做「曲目匹配」（用 Spotify 识别 → 从 Qobuz/TIDAL 取无损，SpotiFLAC 模式）。hifi 应选 **Qobuz（hi-res FLAC，foobar2000 原生友好）** 或 TIDAL。
- **「只解密不下载」的真相**：中国平台解锁器只解密「已有缓存文件」；从平台取流需下载器（API 搜索+取流）。**网易云在 Rust 侧下载器已存在**（见下），**无需降级为只解密**。

### 6.2 网易云（中文）——Rust 生态成熟，工作量低
| 用途 | 现成 Rust 实现 | 说明 |
| --- | --- | --- |
| API SDK | **ncm-api-rs**（74★，crates.io） | 从 NeteaseCloudMusicApi Enhanced 移植，Tokio，无 Node 依赖；登录/搜索/歌曲/歌单/歌词全 |
| API SDK（备选） | ddy314/netease-music、two-mountains/ncmapi-rs（MIT，纯 Rust crypto） | weapi/eapi/linuxapi |
| 下载器 | **XDflight/NeteaseMusicDownloader**（云音下载姬，AGPL） | 歌单/专辑/单曲，自选音质，自动封面+歌词，自适应并发 |
| 下载器（QQ+网易） | **lv-wenqiang/uta**（单静态二进制，PolyForm Noncommercial） | 从 musicdl 移植「快速无损」路径 |
| 解密 | **KGG-Decryptor**（Rust） | NCM 等格式解锁 |
- **工作量：低**——SDK/下载/解密均有 Rust 现成实现，可复用 crate 或移植。
- **风控**：ncm-api-rs 文档明确警告「勿频繁调登录接口，可能被风控」——需低请求量（与 Apple 同理）。无损/hi-res 需网易云 VIP（账号制）。

### 6.3 Qobuz（hifi）——Rust 库存在，工作量中
- **qobuz-api**（loxoron218，Rust，GPL-3.0，crates.io，~5K SLoC 轻量）：Qobuz API 客户端（认证/搜索/专辑/艺人/曲目），从 C# 移植。
- 下载编排/mux/打标签需自建（或参照 streamrip Python）。Qobuz 相对开放（FLAC，无重 DRM）。
- **工作量：中**——API 库已有，需补下载编排。hi-res FLAC 对 foobar2000 用户最友好。

### 6.4 TIDAL（hifi）——Rust 下载器存在，工作量中-高
- **tdl**（epicsagas/tdl，Rust）：OAuth device flow + 下载。但 TIDAL 无损/MQA 可能涉及 Widevine DRM + MQA 解码（争议/需特定组件），**活体支持度待验证**。
- **工作量：中-高**——DRM/MQA 复杂度。对 foobar2000 用户，MQA 需额外组件，不如 Qobuz FLAC 干净。

### 6.5 all-in-one 评估
- **无完美「轻量 all-in-one Rust」覆盖 网易云+Qobuz+TIDAL**。
- **Flacora**（Rust，141★）：all-in-one 但**重**（完整桌面 GUI app + 主题/库/播放器，provider 走扩展）——与 reprised 架构冲突，不建议整体采用。
- **musid-dli**（Rust 库）：多源 provider 聚合（搜索/流解析/歌词/歌单），**轻量库**——可作 reprised 聚合层地基（返回流元数据，reprised 负责下载/解密/mux）。
- **建议**：不采用重型 all-in-one app，而是**把 Rust crate（ncm-api-rs/qobuz-api/KGG-Decryptor/musid-dli）集成进 reprised 现有分层架构**，每源写「源适配器」。这比硬套 all-in-one 更符合 reprised「库优先、薄壳」设计。

### 6.6 法律边界（重要）
- Flacora/tdl 等宣称「no account required」= 从服务取流但不走官方授权 = **灰区/偏侵权**。
- reprised 现有 Apple 路线是**账号制**（自己的 Apple ID + 订阅）。**建议 Qobuz/TIDAL/网易云也走账号制**（自己的订阅 + 官方 API），与 reprised 设计一致、法律更干净。Qobuz/TIDAL 无损本就需订阅。

### 6.7 推荐（供拍板）
1. **网易云先行**（工作量低、Rust 现成、中文曲库价值）——复用 ncm-api-rs + KGG-Decryptor + 下载逻辑。
2. **Qobuz 次之**（hifi 价值最高、foobar2000 友好）——qobuz-api + 自建下载编排。
3. **TIDAL 缓议**（DRM/MQA 复杂、对 foobar2000 不如 Qobuz 干净）——视 Qobuz 进展再定。
4. **Spotify 不做 hifi 源**（无无损）；将来可做「匹配源」（可选）。
5. **架构**：集成 Rust crate 进 reprised 分层，每源一个适配器；聚合搜索层可参照 musid-dli。