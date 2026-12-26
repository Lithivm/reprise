# 本地资料库调研记录

> 目的：为 reprise 的本地资料库（GUI 首个默认首页“资料库”）确定索引、扫描、专辑归并、编辑与响度设计。
> 范围：第一轮调研 Navidrome、beets、Strawberry；第二轮调研 Kodi、Jellyfin、gonic、Quod Libet。
> 状态：已完成两轮开源实现调研；6 条设计已结合真实下载产物采样验证并定稿（见文末采样节）。阶段与任务见 `../TODO.md` 的“本地资料库”章节。
> 原则：以下项目仅作公开设计与行为参考，不复制源码；若后续借鉴代码，需逐一核对许可证与 AGPL-3.0 的兼容性。

## 调研来源

| 项目 | 类型 | 参考材料 | 入口 |
| --- | --- | --- | --- |
| Navidrome | Go 音乐服务器 | 扫描器设计说明（scanner/README.md） | <https://github.com/navidrome/navidrome/blob/master/scanner/README.md> |
| beets | Python 音乐库管理 | Library API / 数据模型开发文档 | <https://beets.readthedocs.io/en/stable/dev/library.html> |
| Strawberry | C++/Qt 音乐播放器 | 数据库 schema、collection backend | <https://github.com/strawberrymusicplayer/strawberry/blob/master/data/schema/schema.sql> |
| Kodi | C++ 媒体中心 | MusicDatabase 表结构与专辑匹配逻辑 | <https://github.com/xbmc/xbmc/blob/master/xbmc/music/MusicDatabase.cpp> |
| Jellyfin | C# 媒体服务器 | MusicAlbum / Audio 实体与身份键 | <https://github.com/jellyfin/jellyfin/blob/master/MediaBrowser.Controller/Entities/Audio/MusicAlbum.cs> |
| Jellyfin | C# 媒体服务器 | Audio 实体（艺术家、歌词、继承关系） | <https://github.com/jellyfin/jellyfin/blob/master/MediaBrowser.Controller/Entities/Audio/Audio.cs> |
| gonic | Go Subsonic 兼容服务器 | 扫描器、数据库 schema、README | <https://github.com/sentriz/gonic> |
| Quod Libet | Python 桌面播放器 | `album_key` 定义、动态 `AlbumLibrary` | <https://github.com/quodlibet/quodlibet/blob/main/quodlibet/formats/_audio.py> |
| Quod Libet | Python 桌面播放器 | 专辑视图的增量维护 | <https://github.com/quodlibet/quodlibet/blob/main/quodlibet/library/album.py> |

补充技术参考（非资料库实现）：

- foobar2000 ReplayGain 扫描行为：闭源软件，仅作行为对照；默认 `-18 LUFS`、track + album、true peak/防削波。
- loudgain：ReplayGain 命令行实现，作为响度参数与标签写入的对照之一。
- 候选 Rust 依赖：`lofty`（现有标签库）、`rusqlite`（bundled SQLite）、`symphonia`（解码）、`ebur128`（响度）；引入前核对许可证、feature 与二进制体积。
- 响度算法参考：EBU R128 / ITU-R BS.1770。

## 各项目要点

### Navidrome

- 扫描分阶段执行：文件夹扫描 → 缺失/移动曲目匹配 → 只刷新受影响的专辑 → 播放列表，之后再做 GC、封面队列与统计等后续工作。
- 曲目使用持久标识；移动或改名时优先通过 MusicBrainz ID 等稳定标识匹配，避免简单按路径删旧建新。
- 缺失文件先做标记，而不是立即丢弃；扫描时跳过未变化的专辑以降低写库开销。
- 支持多资料库根目录、全量/选择性扫描，并通过时间戳跳过未读过的内容。
- 启示：服务器级实现偏重，但“分阶段扫描、只刷新受影响专辑、缺失先标记、稳定标识用于移动匹配”值得借鉴。

### beets

- SQLite 中有 `items` 与 `albums` 两张主表；不属于专辑的曲目作为 singleton 保留。
- 维护“磁盘文件 mtime”与“数据库记录 mtime”的一致性：外部修改文件后可被检测到。
- 写操作走事务，并有 schema 迁移机制；曲库是长期持久化状态。
- 启示：文件与索引的一致性仍是核心难点。我们的索引可删除重建，初期可简化迁移机制，但编辑后的 mtime/事务/冲突检测不能省。

### Strawberry

- 使用较宽的 `songs` 单表和 `directories` / `subdirectories` 目录表，没有独立 `albums` 表。
- 专辑是按 `effective_albumartist + album + compilation` 动态聚合出来的视图，不是持久化实体。
- 用 `unavailable` / `lastseen` 处理消失文件，适合外置盘或临时离线场景。
- 封面区分 `art_embedded` / `art_automatic` / `art_manual` / `art_unset`，并记录 mtime。
- 歌词记录存储类型与 `.lrc` 文件的 mtime；响度保存 EBU R128 integrated / LRA 等测量值。
- 启示：单表 + 动态专辑实现简单；“不可用标记 + 来源/手动覆盖状态”比直接删除和单一封面字段更稳健。

### Kodi

- 音乐库有独立 `album`、`artist`、`album_artist`、`song`、`path`、genre、art 等表；专辑艺术家与曲目艺术家是带顺序/角色的多对多关系。
- 专辑匹配逻辑：有 MusicBrainz Album ID 时按 ID 匹配；否则按 `艺术家显示名 + 专辑名`（且无该 MBID）匹配。
- 专辑另有 `bCompilation`、发行类型、多碟 boxset 推断等字段；封面存在独立 `art` 表，按媒体类型与封面类型管理。
- 启示：成熟媒体库最终会拆出多对多 credits、独立封面表和专辑级字段；L1 不必一次做完，但不能把单艺术家字符串当成不可扩展的最终模型。

### Jellyfin

- 模型为 `MusicArtist → MusicAlbum → Audio` 的实体层级；专辑和曲目都有多级身份键。
- 专辑身份优先使用 MusicBrainz Album / ReleaseGroup 等外部 ID，再回退到 `专辑艺术家 + 专辑名` 等组合键。
- 专辑艺术家、曲目艺术家是多值字段；封面支持从上级专辑继承；`Audio` 记录多个 `LyricFiles`。
- 元数据刷新按“曲目 → 专辑 → 艺术家”的关系逐级刷新。
- 启示：专辑身份应由多级键组成，不能只靠自增 ID；封面/歌词需要记录来源与继承关系。

### gonic

- 支持多个音乐目录与目录别名；扫描目录时读取标签，按目录路径建立专辑，并支持父目录作为上层专辑。
- 专辑键基本是目录路径组合，明显假设“一个目录 = 一张专辑”；专辑字段多取自首曲标签。
- 增量扫描通过文件 mtime 判断；有文件监听和扫描后清理未见条目的逻辑。
- 封面在目录内寻找候选并选择最佳项；schema 包含多值艺术家/流派、厂牌、碟标题、ReplayGain 字段等。
- README 给出的性能量级：5 万首初始扫描约 10 分钟，增量扫描约 6 秒。
- 启示：目录分组实现简单且适合规范下载目录，但面对任意用户旧库不可靠；“首曲标签决定整张专辑”不应成为我们的规则。扫描后直接清理未见条目也不适合外置盘离线场景。

### Quod Libet

- 没有持久化专辑表；`AlbumLibrary` 是歌曲库之上的动态视图，监听歌曲新增/删除/修改并按 `song.album_key` 聚合。
- `album_key = (显式 album_grouping_key 或 labelid 或 musicbrainz_albumid, albumsort, albumartistsort)`；排序字段参与键的构造。
- 当歌曲标签变化导致 album key 改变时，专辑库会把歌曲从旧专辑移到新专辑，并处理空专辑删除与专辑变更事件。
- 启示：专辑可以作为由曲目物化出来的分组；显式分组键对合辑/特殊专辑有用；排序字段应与身份字段分开保存。

## 横向结论

1. **专辑身份应是多级回退，而非单一字段**
   - 常见顺序是：显式分组键 / 外部稳定 ID（MusicBrainz Album 或 ReleaseGroup）优先，组合字段（专辑艺术家 + 专辑名）兜底，目录名最后兜底。
   - 排序字段（专辑排序名、艺术家排序名等）应与身份字段分开，避免显示排序变化导致专辑身份变化。

2. **专辑有两种建模方式**
   - 持久化专辑实体：Navidrome、beets、Kodi、Jellyfin、gonic。
   - 由曲目动态聚合的视图：Strawberry、Quod Libet。
   - reprise 选择中间方案：保留 `albums` 表作为可重建的物化缓存，方便封面墙、专辑级展示和统计，但不把它当唯一事实来源。

3. **标签分组与目录分组各有适用场景**
   - gonic 式目录分组简单快速，但要求目录结构规范且标签一致；Strawberry/Quod Libet/Navidrome 等更依赖标签和专辑键。
   - reprise 采用标签优先、目录兜底，不默认“一目录 = 一专辑”，也不采用“首曲标签覆盖整张专辑”的简化规则。

4. **缺失文件应先标记而非立即硬删**
   - Strawberry 的 `unavailable + lastseen` 与 Navidrome 的缺失标记比直接删除更适合桌面端与可移动磁盘。
   - 需要区分“根目录整体离线”和“单个文件被删除”；移动/重命名识别可以后置，但缺失记录不能无脑清理。

5. **封面、歌词、响度需要记录来源与状态**
   - 封面：区分内嵌、外置自动发现、手动设置，并记录 mtime/来源；优先级需结合真实文件验证。
   - 歌词：记录存储位置/类型以及 `.lrc` 文件 mtime。
   - 响度：区分“测量结果（LUFS/LRA/true peak）”与“已写回标签状态”，两者不能混为一个字段。

6. **多艺术家/credits 是长期需求，但可分阶段实现**
   - Kodi、Jellyfin、gonic 均对艺术家/专辑艺术家/曲目艺术家做了多值或多对多建模。
   - L1 可先保留单艺术家展示文本以控制复杂度，但 schema 与 API 应为后续拆分 `artists`、`album_artists`、`track_artists` 留出空间。

7. **扫描应增量且尽量只刷新受影响部分**
   - `path + size + mtime` 是多个实现共同采用的增量判断基础。
   - 启动扫描 + 手动重扫可满足 L1；文件监听、移动到新路径匹配与重复检测放到后续阶段。

## 对 reprise 设计的落点

以下 6 条已写入 `../TODO.md`，并经真实下载产物采样验证：

- **专辑键**：`显式分组键 > MusicBrainz Album/ReleaseGroup ID > 规范化 album artist + album > 目录名` 逐级回退；排序字段与身份字段分开。
- **专辑缓存**：`albums` 保留为可重建物化缓存，用于封面墙、专辑级展示与统计，不作为唯一事实来源。
- **分组来源**：标签优先，目录兜底；不默认“一目录 = 一专辑”，也不以首曲标签覆盖整张专辑。
- **缺失文件**：先标记缺失/不可用并隐藏，不立即硬删；区分根目录离线与文件删除，移动/重命名识别后置。
- **来源与覆盖状态**：封面/歌词/响度记录来源、时间与手动覆盖状态；封面优先级暂定手动 > 外置 > 内嵌（待真实文件验证）；歌词记录存储类型+mtime；响度测量值与写回标签状态分开。
- **艺术家模型**：L1 暂保留单艺术家展示文本，但 schema/API 预留扩展多艺术家/credits，不把单字符串当最终模型。

## 真实下载产物采样（第一轮）

样本：GUI/CLI 默认下载目录下的 Radiohead《The Bends》（12 首 ALAC/M4A，共 355 MB）。

- **布局**：采样时曲目直接位于下载根目录（`1-01 Planet Telex.m4a` …），无专辑子目录；同目录有外置 `cover.jpg`；无 `.lrc`。（采样后已改默认布局：单曲平铺、专辑 `<下载目录>/<专辑名>/`；旧扁平目录仍需兼容。）
- **标签**：`TrackTitle/TrackArtist/AlbumTitle/AlbumArtist/RecordingDate/Genre/Composer/TrackNumber/TrackTotal/DiscNumber/DiscTotal/Isrc/Label` 及各类 `*SortOrder` 齐全；无 MusicBrainz ID、无自定义分组键。
- **音频属性**：44.1 kHz / 16 bit，比特率 ~0.9–1.1 Mbps；lofty 可直接读取。
- **封面**：每曲内嵌 1.45 MB JPEG，`PictureType::Other`（非 FrontCover）；外置 `cover.jpg` 与内嵌一致。

结论与设计修正：

1. **扁平根目录不能做专辑兜底**：旧默认下载布局把多张专辑的曲目平铺在同一目录，目录名兜底仅对非根目录子目录生效；根目录直属文件缺 album 标签时归「未知专辑」。（新默认布局为专辑建 `<专辑名>/` 子目录，但旧库/扁平目录仍可能存在。）
2. **内嵌封面提取不限定 FrontCover**：`PictureType=Other` 常见，取第一张图片即可（有 FrontCover 时优先）；按内容 hash 去重（同一专辑 12 首内嵌同一封面）。
3. **封面直显原图**：外置存在直接用外置路径；仅内嵌时提取原始字节到 `state/library_cache/covers/<hash>.<ext>`。不生成缩略图、不引入图片缩放库。
4. **标签归并实测命中**：`Radiohead + The Bends` 将散落在根目录的 12 曲聚合为一张专辑。无 MBID，显式分组键/MBID/目录兜底分支用 fixture 测试覆盖。
5. **首字排序**：名称首字正/反序，排序键用规范化小写名称（Unicode 字典序），**不引入额外依赖**；手工排序作为后续第三种状态。

## 仍待真实验证的问题

- **专辑归并细节**：真实文件中标签缺失、标签不一致、合辑、多碟、多艺术家、同一专辑分散在多个目录、一个目录内有多张专辑的情况。
- **规范化规则**：专辑艺术家/专辑名的大小写、全角半角、标点、空白、Unicode 规范化方式；是否需要在第一版引入显式分组键。
- **缺失清理策略**：外置盘离线与真实删除的区分方式；缺失记录保留多久、何时回收；是否需要后续移动匹配。
- **封面优先级**：已定 手动 > 外置 > 内嵌（实测外置与内嵌并存）；手动覆盖如何标记与撤销、多候选封面选取待 L2。
- **歌词格式**：侧车文件命名、编码识别、`.lrc` 时间戳与内嵌歌词的优先级、外部修改后的 mtime 处理。
- **编辑写回**：各格式（尤其是 WAV/AAC/M4A）标签写入能力差异；是否默认备份；sidecar 命名与冲突处理。
- **响度兼容**：各格式 ReplayGain/R128 标签约定、`-18 LUFS` 默认目标、true peak/防削波策略、专辑聚合范围与多碟处理。
- **艺术家模型**：何时从单文本升级到独立 `artists`/credits 表，以及是否影响搜索、排序和专辑归并。
- **性能规模**：用户真实资料库规模下的启动扫描、增量扫描、封面提取与内存占用（不做缩略图）。
