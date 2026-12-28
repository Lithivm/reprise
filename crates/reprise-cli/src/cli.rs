//! clap derive CLI 树（hiro `cli.py` `build_parser` 的 Rust 对应）。
//!
//! 面向 agent：无 TTY 不提示、`--json` 结构化输出、语义化退出码。全局 flag
//! （`--config`/`-v`/`-q`/`--json`）对所有子命令生效。hiro 的
//! BooleanOptionalAction 正形式（如 `--embed-lyrics`）在默认开启时是冗余的，
//! 这里只保留负形式（`--no-embed-lyrics`），语义等价。

use clap::{Args, Parser, Subcommand};

#[derive(Parser, Debug)]
#[command(
    name = "reprise",
    version,
    about = "Apple Music key acquisition & decryption tool (Rust port of hiro)",
    subcommand_required = true,
    arg_required_else_help = true
)]
pub struct Cli {
    /// TOML 配置文件路径（默认 ./reprise.toml，存在才加载；与 GUI 配置不互通）
    #[arg(long, global = true, value_name = "PATH")]
    pub config: Option<String>,

    /// 详细 DEBUG 日志（stderr）
    #[arg(short = 'v', long, global = true)]
    pub verbose: bool,

    /// 安静模式：不打印进度日志与摘要（错误仍走 stderr）
    #[arg(short = 'q', long, global = true)]
    pub quiet: bool,

    /// 以 JSON（stdout）输出完整结果而非简短摘要；失败时 stdout 也输出结构化 JSON 错误
    #[arg(long, global = true)]
    pub json: bool,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// 解析歌曲/专辑/播放列表链接，取密钥并解密下载
    Run(RunArgs),
    /// 查看/检查本地会话
    Session(SessionArgs),
    /// Classic 密钥离线推导与解密
    Classic(ClassicArgs),
    /// 扫描 ALAC MP4/M4A 并修复损坏的 escape 帧
    RepairAlac(RepairAlacArgs),
    /// 解密中文平台本地缓存文件（NCM/KWM/KGM v3/KGE/QMC/KGM v5/KGG）为可播放音频
    Decrypt(DecryptArgs),
    /// 检查本地能力或探测远端端点（阶段 5 实现）
    Doctor(DoctorArgs),
    /// 认证并刷新 store 会话
    Login(LoginArgs),
    /// 管理设备身份与 ADI 状态目录（阶段 5 实现）
    Device(DeviceArgs),
    /// Qobuz 源：登录 / 搜索 / 专辑与单曲下载
    Qobuz(QobuzArgs),
    /// 网易云源：登录（扫码/手机/cookie）/ 搜索 / 歌单·专辑·单曲下载
    Netease(NeteaseArgs),
    /// 跨源统一搜索（Apple / 网易云 / Qobuz）
    Search(SearchArgs),
    /// 完整性校验：文件大小 / MD5（离线）
    Verify(VerifyArgs),
    /// 本地资料库：扫描、浏览、搜索、标签/封面/响度编辑
    Library(LibraryArgs),
    /// 软件更新：检查新版、下载安装 GUI 发行包
    Update(UpdateArgs),
    /// 艺人专辑批量下载
    Artist(ArtistArgs),
    /// 输出机器可读的完整命令树/参数/枚举（agent 可据此发现用法）
    Schema(SchemaArgs),
    /// 输出解析后的路径、配置与退出码契约
    Env(EnvArgs),
}

#[derive(Args, Debug)]
pub struct SchemaArgs;

#[derive(Args, Debug)]
pub struct EnvArgs;

// ---------------------------------------------------------------------------
// run
// ---------------------------------------------------------------------------

/// `reprise run`：链接解析 + 取密钥 + 解密（hiro run 子命令全集）。
///
/// 值字段一律 `Option`（无 clap 默认值）：缺省时由 config 或内置默认补齐，
/// 保证「CLI flag > TOML 配置 > 默认值」的优先级（hiro `apply_config_to_parser`）。
/// 布尔 flag 为 SetTrue：CLI 只能置 true，缺席时由 config/默认决定。
#[derive(Args, Debug, Default)]
pub struct RunArgs {
    /// 歌曲/专辑/播放列表链接（可多个；多于一个或 --batch-file 时走批量模式）
    #[arg(value_name = "URL")]
    pub urls: Vec<String>,

    /// 从文件读取链接（每行一个，# 注释）
    #[arg(long, value_name = "PATH")]
    pub batch_file: Option<String>,

    /// 跟踪选择表达式（如 1-5,8,10- 或 all）
    #[arg(long)]
    pub tracks: Option<String>,

    /// 音频质量（aac/alac/atmos/lossless…；默认 alac）
    #[arg(long)]
    pub quality: Option<String>,

    /// 质量优先级链（逗号分隔）
    #[arg(long)]
    pub quality_priority: Option<String>,

    /// 视频质量（best/1080p/720p…；默认 best）
    #[arg(long)]
    pub video_quality: Option<String>,

    /// 不执行 ALAC 修复
    #[arg(long)]
    pub no_alac_repair: bool,

    /// 用 ffmpeg 校验输出
    #[arg(long)]
    pub ffmpeg_verify: bool,

    /// 歌词格式（plain/lrc/karaoke/ttml；默认 lrc）
    #[arg(long)]
    pub lyrics_format: Option<String>,

    /// 不写 sidecar 文件（默认写）
    #[arg(long)]
    pub no_sidecars: bool,

    /// 不把歌词嵌入音频文件（默认嵌入）
    #[arg(long)]
    pub no_embed_lyrics: bool,

    /// 不写歌词 sidecar（默认写）
    #[arg(long)]
    pub no_lyrics_sidecar: bool,

    /// 不把封面嵌入音频文件（默认嵌入）
    #[arg(long)]
    pub no_embed_artwork: bool,

    /// 不写封面 sidecar（默认写）
    #[arg(long)]
    pub no_artwork_sidecar: bool,

    /// 写出 playlist.m3u8 到批量输出目录
    #[arg(long)]
    pub save_playlist: bool,

    /// 目录/批量输出的文件名模板
    #[arg(long)]
    pub name_template: Option<String>,

    /// 播放列表集合的文件名模板
    #[arg(long)]
    pub playlist_name_template: Option<String>,

    /// 专辑/艺术家/单曲目录输出的子目录模板
    #[arg(long)]
    pub dir_template: Option<String>,

    /// 播放列表集合的子目录模板
    #[arg(long)]
    pub playlist_dir_template: Option<String>,

    /// 多碟子目录模板（disc_total > 1 时插入，如 CD{disc}）
    #[arg(long)]
    pub disc_dir_template: Option<String>,

    /// {tag} 模板中 Explicit 徽标文本（'' 禁用）
    #[arg(long)]
    pub explicit_tag: Option<String>,

    /// {tag} 模板中 Clean 徽标文本（'' 禁用）
    #[arg(long)]
    pub clean_tag: Option<String>,

    /// {tag} 模板中 Apple Digital Master 徽标文本（'' 禁用）
    #[arg(long)]
    pub apple_master_tag: Option<String>,

    /// 封面正方形边长像素（默认 5000）
    #[arg(long)]
    pub artwork_size: Option<i64>,

    /// 封面图片格式（jpg/png；默认 jpg）
    #[arg(long)]
    pub artwork_format: Option<String>,

    /// 不写 MP4 元数据标签
    #[arg(long)]
    pub no_metadata: bool,

    /// 不获取封面/不嵌入/不写 cover 文件
    #[arg(long)]
    pub no_artwork: bool,

    /// 禁用 M4A faststart remux
    #[arg(long)]
    pub no_faststart: bool,

    /// 不获取歌词/不嵌入/不写歌词文件
    #[arg(long)]
    pub no_lyrics: bool,

    /// 播放调度来源（subplayback/enhanced-hls；默认 subplayback）
    #[arg(long)]
    pub source: Option<String>,

    /// 输出文件（单曲）或目录（专辑/播放列表/批量；默认 downloads）
    #[arg(short = 'o', long)]
    pub out: Option<String>,

    /// 覆盖已存在的输出文件
    #[arg(long)]
    pub overwrite: bool,

    /// 账号状态目录（默认 state）
    #[arg(long)]
    pub state: Option<String>,

    /// store profile 目录（默认同 --state）
    #[arg(long)]
    pub store_state: Option<String>,

    /// store session JSON 路径（支持 login 的 session.json 或 <state>/store.json）
    #[arg(long)]
    pub session: Option<String>,

    /// FPS 证书 DER 路径（覆盖 <state>/fps_cert.der 自动缓存）
    #[arg(long)]
    pub cert: Option<String>,

    /// 并发分段下载 worker 数（1-8；默认 4）
    #[arg(long)]
    pub concurrency: Option<u32>,

    /// 会话过期时自动重登一次（读 --password-file 或提示；不缓存密码）
    #[arg(long)]
    pub relogin: bool,

    /// --relogin 触发时使用的账号邮箱
    #[arg(long)]
    pub email: Option<String>,

    /// --relogin 触发时按需读取的密码文件
    #[arg(long)]
    pub password_file: Option<String>,

    /// --relogin 的 2FA 码来源（file:<path> 或 cmd:<command>）
    #[arg(long)]
    pub two_factor: Option<String>,

    /// HTTP/HTTPS 代理 URL
    #[arg(long)]
    pub proxy: Option<String>,

    /// 自定义 CA 证书 bundle 路径
    #[arg(long)]
    pub cacert: Option<String>,

    /// 禁用 TLS 证书校验
    #[arg(long)]
    pub insecure: bool,

    /// 跳过播放调度前的订阅预检
    #[arg(long)]
    pub skip_precheck: bool,

    /// subplayback 运行期间管理订阅播放 lease（start -> 自动续期 -> 本地 stop）
    #[arg(long)]
    pub lease: bool,

    /// 视频流字幕处理（off/embed/sidecar；radio 用，默认 sidecar）
    #[arg(long)]
    pub subtitles: Option<String>,

    /// radio 录制时长上限（秒；radio 未实现）
    #[arg(long)]
    pub duration: Option<f64>,

    /// radio 拉取曲目数上限（radio 未实现）
    #[arg(long)]
    pub limit: Option<i64>,

    /// 音视频 muxer 后端（none/auto；默认 none）
    #[arg(long)]
    pub muxer: Option<String>,

    /// 不把碎片化 MP4 整理为可 seek 的 progressive M4A/MP4（默认整理）
    #[arg(long)]
    pub no_progressive: bool,

    /// 大文件下载不从上次完整 MP4 box 续传（默认续传）
    #[arg(long)]
    pub no_resume: bool,

    /// 跳过完成文件与 sidecar 的 fsync（默认 fsync）
    #[arg(long)]
    pub no_fsync: bool,

    /// 集合/批量并发曲目数（1-8；默认 4；1 或 --lease 为串行。B3b 前恒为 1）
    #[arg(long)]
    pub song_concurrency: Option<u32>,

    /// 只解析链接/目录/变体选择，不下载媒体不写文件
    #[arg(long)]
    pub dry_run: bool,

    /// 列出每个目标曲目的可用流变体后退出
    #[arg(long)]
    pub list_variants: bool,
}

// ---------------------------------------------------------------------------
// 其余子命令（WP6-2 接线 / 阶段 5 占位）
// ---------------------------------------------------------------------------

#[derive(Args, Debug)]
pub struct SessionArgs {
    #[command(subcommand)]
    pub command: SessionCommand,
}

#[derive(Subcommand, Debug)]
pub enum SessionCommand {
    /// 打印本地会话摘要
    Show(SessionShowArgs),
    /// 检查会话是否有效（JSON；无效退出码 1）
    Check(SessionCheckArgs),
}

#[derive(Args, Debug)]
pub struct SessionShowArgs {
    /// session JSON 路径或含 session.json 的目录（可选）
    #[arg(value_name = "PATH")]
    pub path: Option<String>,
    /// 显式 store session JSON 路径（覆盖 --state）
    #[arg(long)]
    pub session: Option<String>,
    /// 账号状态目录（默认 state）
    #[arg(long, default_value = "state")]
    pub state: String,
}

#[derive(Args, Debug)]
pub struct SessionCheckArgs {
    /// session JSON 路径或含 session.json 的目录（可选）
    #[arg(value_name = "PATH")]
    pub path: Option<String>,
    /// 显式 store session JSON 路径（覆盖 --state）
    #[arg(long)]
    pub session: Option<String>,
    /// 账号状态目录（默认 state）
    #[arg(long, default_value = "state")]
    pub state: String,
    /// 专用 store profile 目录（含 device.json）
    #[arg(long)]
    pub store_state: Option<String>,
    /// HTTP/HTTPS 代理 URL
    #[arg(long)]
    pub proxy: Option<String>,
    /// 自定义 CA 证书 bundle 路径
    #[arg(long)]
    pub cacert: Option<String>,
    /// 禁用 TLS 证书校验
    #[arg(long)]
    pub insecure: bool,
}

#[derive(Args, Debug)]
pub struct ClassicArgs {
    #[command(subcommand)]
    pub command: ClassicCommand,
}

#[derive(Subcommand, Debug)]
pub enum ClassicCommand {
    /// 从 sinf2 DER 离线推导 AES-128 密钥与 IV
    Derive(ClassicDeriveArgs),
    /// 离线解密非碎片化 Classic MP4/M4V/M4P
    Decrypt(ClassicDecryptArgs),
    /// 管理每账号 384 字节 Classic 媒体种子（WP6-3 实现）
    MediaD80(ClassicMediaD80Args),
}

#[derive(Args, Debug)]
pub struct ClassicDeriveArgs {
    /// Classic sinf2 DER 文件路径
    #[arg(long)]
    pub sinf2: String,
    /// 轨道类型（audio/video/subtitle；默认 audio）
    #[arg(long, default_value = "audio")]
    pub track: String,
    /// 含 IC-Info.sids + device.json 或 media_d80.bin 的账号状态目录
    #[arg(long)]
    pub state: Option<String>,
    /// 384 字节每账号媒体种子文件
    #[arg(long)]
    pub d80: Option<String>,
}

#[derive(Args, Debug)]
pub struct ClassicDecryptArgs {
    /// 加密的 Classic .m4p/.m4v/.mp4 输入文件
    #[arg(value_name = "INPUT")]
    pub input: String,
    /// 解密输出文件路径
    #[arg(short = 'o', long)]
    pub out: String,
    /// JSON 文件（tracks.{audio,video,subtitle}.{key,iv}）
    #[arg(long)]
    pub keys_json: Option<String>,
    /// Classic 音频 sinf2 文件
    #[arg(long)]
    pub audio_sinf2: Option<String>,
    /// Classic 视频 sinf2 文件
    #[arg(long)]
    pub video_sinf2: Option<String>,
    /// Classic 字幕 sinf2 文件
    #[arg(long)]
    pub subtitle_sinf2: Option<String>,
    /// 音频 AES-128 密钥 hex
    #[arg(long)]
    pub audio_key: Option<String>,
    /// 音频 AES-128 IV hex
    #[arg(long)]
    pub audio_iv: Option<String>,
    /// 视频 AES-128 密钥 hex
    #[arg(long)]
    pub video_key: Option<String>,
    /// 视频 AES-128 IV hex
    #[arg(long)]
    pub video_iv: Option<String>,
    /// 字幕 AES-128 密钥 hex
    #[arg(long)]
    pub subtitle_key: Option<String>,
    /// 字幕 AES-128 IV hex
    #[arg(long)]
    pub subtitle_iv: Option<String>,
    /// 含 IC-Info.sids + device.json 或 media_d80.bin 的账号状态目录
    #[arg(long)]
    pub state: Option<String>,
    /// 384 字节每账号媒体种子文件
    #[arg(long)]
    pub d80: Option<String>,
    /// 不重写 drms/drmi/p608/sinf box 类型
    #[arg(long)]
    pub keep_boxes: bool,
    /// 覆盖已存在的输出文件
    #[arg(long)]
    pub overwrite: bool,
}

#[derive(Args, Debug)]
pub struct ClassicMediaD80Args {
    /// 账号状态目录（默认 state）
    #[arg(long, default_value = "state")]
    pub state: String,
    /// 安装为 <state>/media_d80.bin 的 384 字节种子文件
    #[arg(long)]
    pub set: Option<String>,
    /// 打印当前生效的种子（hex）
    #[arg(long)]
    pub show: bool,
}

#[derive(Args, Debug)]
pub struct RepairAlacArgs {
    /// 要扫描或修复的 ALAC MP4/M4A 文件
    #[arg(value_name = "INPUT")]
    pub input: String,
    /// 只报告损坏帧，不写入任何更改
    #[arg(long)]
    pub dry_run: bool,
    /// 将修复副本写到这里而非原地修改输入
    #[arg(short = 'o', long)]
    pub out: Option<String>,
    /// 双边 VAR 模型阶数（默认 16）
    #[arg(long, default_value_t = 16)]
    pub order: u32,
    /// 上下文半窗（采样数；默认 512）
    #[arg(long, default_value_t = 512)]
    pub half_window: u32,
    /// 跳过嵌入 ----:com.apple.iTunes:AlacBroken 诊断标签
    #[arg(long)]
    pub no_tag: bool,
}

/// `reprise decrypt`：解密中文平台本地缓存文件为可播放音频。
///
/// 业务逻辑在 `reprise_crypto::chinese`（纯计算）；本命令只是薄壳，
/// 负责读取输入、调用解密、写出输出。
#[derive(Args, Debug)]
pub struct DecryptArgs {
    /// 要解密的中文平台缓存文件（NCM/KWM/KGM v3/KGE/QMC/KGM v5/KGG）
    #[arg(value_name = "INPUT", required = true)]
    pub inputs: Vec<String>,
    /// 将解密输出写到此目录（默认：各输入文件所在目录）
    #[arg(short = 'o', long)]
    pub out: Option<String>,
    /// 目标输出文件已存在时允许覆盖
    #[arg(long)]
    pub overwrite: bool,
    /// KGM v5/KGG 的 ekey（base64 文本；适用于任意 audio_hash 的回退密钥）
    #[arg(long, value_name = "EKEY")]
    pub ekey: Option<String>,
    /// 含 ekey 的文本文件路径（内容即 ekey）
    #[arg(long, value_name = "PATH")]
    pub ekey_file: Option<String>,
    /// audio_hash → ekey 的 JSON 映射文件（{"<hash>": "<ekey>", ...}）
    #[arg(long, value_name = "PATH")]
    pub keys_json: Option<String>,
    /// 酷狗概念版 MMKV 密钥文件（mggkey_multi_process，自动解析 ekey 表）
    #[arg(long, value_name = "PATH")]
    pub mmkv: Option<String>,
}

#[derive(Args, Debug)]
pub struct DoctorArgs {
    /// 探测远端端点可达性（尚未实现，网络后置；警告后忽略）
    #[arg(long)]
    pub net: bool,
    /// 自检本地能力（kotone，reprised 不适用；警告后忽略）
    #[arg(long)]
    pub selftest: bool,
    /// 要检查的账号状态目录（默认 state）
    #[arg(long, default_value = "state")]
    pub state: String,
    /// 可选 FPS 证书 DER 路径（覆盖 <state>/fps_cert.der 自动缓存）
    #[arg(long)]
    pub cert: Option<String>,
}

#[derive(Args, Debug)]
pub struct LoginArgs {
    /// Apple ID（邮箱或手机号）
    #[arg(long)]
    pub email: String,
    /// 含账号密码的文件（agent 非交互推荐；缺省时从 stdin 读一行；凭据不进 stdout）
    #[arg(long)]
    pub password_file: Option<String>,
    /// 2FA 码来源（file:<path> 或 cmd:<command>；非交互必需）
    #[arg(long)]
    pub two_factor: Option<String>,
    /// 账号状态目录（默认 state）
    #[arg(long, default_value = "state")]
    pub state: String,
    /// store profile 目录（默认同 --state）
    #[arg(long)]
    pub store_state: Option<String>,
    /// 可选的运行兼容 session JSON 输出路径（默认 <state>/session.json）
    #[arg(long)]
    pub session_out: Option<String>,
    /// HTTP/HTTPS 代理 URL
    #[arg(long)]
    pub proxy: Option<String>,
    /// 自定义 CA 证书 bundle 路径
    #[arg(long)]
    pub cacert: Option<String>,
    /// 禁用 TLS 证书校验
    #[arg(long)]
    pub insecure: bool,
}

#[derive(Args, Debug)]
pub struct DeviceArgs {
    #[command(subcommand)]
    pub command: DeviceCommand,
}

#[derive(Args, Debug)]
/// `reprise device slots` 参数：查看账号绑定的远程设备槽位（只读）。
pub struct DeviceSlotsArgs {
    /// 账号状态目录（默认 state）
    #[arg(long, default_value = "state")]
    pub state: String,
    /// store profile 目录（默认同 --state）
    #[arg(long)]
    pub store_state: Option<String>,
    /// 输出完整 guid（默认仅掩码预览）
    #[arg(long)]
    pub full_guid: bool,
}

/// `reprise device unbind` 参数：解绑远程设备槽位（破坏性，需 --yes）。
#[derive(Args, Debug)]
pub struct DeviceUnbindArgs {
    /// 目标槽位：完整/前缀 GUID（与 --index 互斥）
    #[arg(long)]
    pub guid: Option<String>,
    /// 目标槽位：1 起始序号（见 `device slots` 输出）
    #[arg(long)]
    pub index: Option<usize>,
    /// 跳过列表预检（需 --guid）
    #[arg(long)]
    pub skip_preflight: bool,
    /// 确认不可逆解绑
    #[arg(long)]
    pub yes: bool,
    /// 账号状态目录（默认 state）
    #[arg(long, default_value = "state")]
    pub state: String,
    /// store profile 目录（默认同 --state）
    #[arg(long)]
    pub store_state: Option<String>,
}

#[derive(Subcommand, Debug)]
pub enum DeviceCommand {
    /// 生成新设备身份
    New(DeviceNewArgs),
    /// 从备份导入设备身份
    Import(DeviceImportArgs),
    /// 列出设备身份
    List(DeviceListArgs),
    /// 查看设备身份详情
    Show(DeviceSelectArgs),
    /// 校验设备身份
    Verify(DeviceVerifyArgs),
    /// 导出设备身份
    Export(DeviceExportArgs),
    /// 移除设备身份
    Remove(DeviceRemoveArgs),
    /// 查看设备槽位
    Slots(DeviceSlotsArgs),
    /// 解绑设备
    Unbind(DeviceUnbindArgs),
}

#[derive(Args, Debug)]
pub struct DeviceNewArgs {
    /// Apple ID / 账号名（用于派生设备身份）
    #[arg(long)]
    pub username: String,
    /// 账号状态目录（默认 state）
    #[arg(long, default_value = "state")]
    pub state: String,
    /// 覆盖 provisioning start 端点
    #[arg(long)]
    pub start_url: Option<String>,
    /// Storefront 覆盖（默认账号会话 storefront 或 143441-1,29）
    #[arg(long)]
    pub storefront: Option<String>,
    /// HTTP/HTTPS 代理 URL
    #[arg(long)]
    pub proxy: Option<String>,
    /// 自定义 CA 证书 bundle 路径（暂不支持，忽略）
    #[arg(long)]
    pub cacert: Option<String>,
    /// 禁用 TLS 证书校验（暂不支持，忽略）
    #[arg(long)]
    pub insecure: bool,
}

#[derive(Args, Debug)]
pub struct DeviceImportArgs {
    /// 导入源（设备或 ADI 状态目录）
    #[arg(long)]
    pub source: String,
    /// 目标状态目录（默认 state）
    #[arg(long, default_value = "state")]
    pub state: String,
    /// ADI 状态文件名（默认 adi.pb）
    #[arg(long, default_value = "adi.pb")]
    pub name: String,
    /// Storefront 覆盖
    #[arg(long)]
    pub storefront: Option<String>,
    /// 目标已含 device.json 时覆盖
    #[arg(long)]
    pub overwrite: bool,
}

#[derive(Args, Debug)]
pub struct DeviceVerifyArgs {
    /// 设备 ID 或名称（设备目录）；缺省用 --state
    #[arg(long)]
    pub device: Option<String>,
    /// 账号状态目录（默认 state）
    #[arg(long, default_value = "state")]
    pub state: String,
    /// 显式指定要校验的 adi*.pb 文件名（缺省自动检测）
    #[arg(long)]
    pub name: Option<String>,
}

#[derive(Args, Debug)]
pub struct DeviceExportArgs {
    /// 设备 ID 或名称（源设备目录）；缺省用 --state
    #[arg(long)]
    pub device: Option<String>,
    /// 账号状态目录（默认 state）
    #[arg(long, default_value = "state")]
    pub state: String,
    /// 导出目标目录（必填）
    #[arg(long)]
    pub dest: String,
    /// 包含 session 文件（account.json/store.json）
    #[arg(long)]
    pub include_sessions: bool,
    /// 目标目录非空时覆盖
    #[arg(long)]
    pub overwrite: bool,
}

#[derive(Args, Debug)]
pub struct DeviceListArgs {
    /// 状态根目录（扫描其下的设备目录，默认 state）
    #[arg(long, default_value = "state")]
    pub state: String,
}

#[derive(Args, Debug)]
pub struct DeviceRemoveArgs {
    /// 设备 ID 或名称
    #[arg(long)]
    pub device: Option<String>,
    /// 账号状态目录（默认 state）
    #[arg(long, default_value = "state")]
    pub state: String,
    /// 确认移除（必需，否则拒绝）
    #[arg(long)]
    pub yes: bool,
}

#[derive(Args, Debug)]
pub struct DeviceSelectArgs {
    /// 设备 ID 或名称
    #[arg(long)]
    pub device: Option<String>,
    /// 账号状态目录（默认 state）
    #[arg(long, default_value = "state")]
    pub state: String,
}

// ---------------------------------------------------------------------------
// qobuz（M3：Qobuz 源）
// ---------------------------------------------------------------------------

#[derive(Args, Debug)]
pub struct QobuzArgs {
    #[command(subcommand)]
    pub command: QobuzCommand,
}

#[derive(Subcommand, Debug)]
pub enum QobuzCommand {
    /// 邮箱 + 密码登录并持久化会话（<state>/qobuz.json）
    Login(QobuzLoginArgs),
    /// 搜索曲目（--albums 改为搜索专辑）
    Search(QobuzSearchArgs),
    /// 下载整张专辑（音质回退链 + lofty 打标）
    Album(QobuzDownloadArgs),
    /// 下载单曲（音质回退链 + lofty 打标）
    Track(QobuzDownloadArgs),
}

/// 各 qobuz 子命令共享的连接参数。
#[derive(Args, Debug)]
pub struct QobuzCommon {
    /// Qobuz app id（缺省取环境变量 QOBUZ_APP_ID 或 <state>/qobuz.json）
    #[arg(long)]
    pub app_id: Option<String>,
    /// Qobuz app secret（缺省取环境变量 QOBUZ_APP_SECRET 或 <state>/qobuz.json）
    #[arg(long)]
    pub app_secret: Option<String>,
    /// 账号状态目录（默认 state）
    #[arg(long, default_value = "state")]
    pub state: String,
    /// HTTP/HTTPS 代理 URL
    #[arg(long)]
    pub proxy: Option<String>,
}

#[derive(Args, Debug)]
pub struct QobuzLoginArgs {
    #[command(flatten)]
    pub common: QobuzCommon,
    /// Qobuz 账号邮箱（缺省取环境变量 QOBUZ_EMAIL）
    #[arg(long)]
    pub email: Option<String>,
    /// 含密码的文件（agent 非交互推荐；缺省依次取环境变量 QOBUZ_PASSWORD、stdin 一行）
    #[arg(long)]
    pub password_file: Option<String>,
}

#[derive(Args, Debug)]
pub struct QobuzSearchArgs {
    /// 搜索词
    #[arg(value_name = "QUERY")]
    pub query: String,
    /// 返回条数上限（默认 10）
    #[arg(long, default_value_t = 10)]
    pub limit: u32,
    /// 搜索专辑而非曲目
    #[arg(long)]
    pub albums: bool,
    #[command(flatten)]
    pub common: QobuzCommon,
}

#[derive(Args, Debug)]
pub struct QobuzDownloadArgs {
    /// 专辑/单曲的 Qobuz id 或 URL（www.qobuz.com/album/… 或 open.qobuz.com/track/…）
    #[arg(value_name = "ID_OR_URL")]
    pub target: String,
    /// 目标类型（album|track；缺省按 URL/纯数字启发式判定）
    #[arg(long)]
    pub kind: Option<String>,
    /// 输出目录（默认 downloads）
    #[arg(long, default_value = "downloads")]
    pub out: String,
    /// 音质：best（默认，24/192→24/96→16/44→mp3）| hires | cd | mp3
    #[arg(long, default_value = "best")]
    pub quality: String,
    /// 不嵌入封面
    #[arg(long)]
    pub no_cover: bool,
    /// 不抓取歌词（缺省尽力获取 Qobuz 歌词并写入同名 `.lrc`）
    #[arg(long)]
    pub no_lyrics: bool,
    /// 覆盖已存在文件（缺省断点续传）
    #[arg(long)]
    pub overwrite: bool,
    /// 专辑曲目选择（1 起始，如 1-5,8 或 all；仅专辑生效）
    #[arg(long, value_name = "EXPR")]
    pub tracks: Option<String>,
    /// 文件名模板（复用 Apple 路线语法；缺省 "{:02} - {title}"）
    #[arg(long)]
    pub name_template: Option<String>,
    /// 目录模板（如 "{album_artist}/{album}"；缺省专辑名）
    #[arg(long)]
    pub dir_template: Option<String>,
    #[command(flatten)]
    pub common: QobuzCommon,
}

// ---------------------------------------------------------------------------
// netease（M4：网易云源）
// ---------------------------------------------------------------------------

#[derive(Args, Debug)]
pub struct NeteaseArgs {
    #[command(subcommand)]
    pub command: NeteaseCommand,
}

#[derive(Subcommand, Debug)]
pub enum NeteaseCommand {
    /// 登录：扫码（缺省）/ 手机（--cellphone）/ cookie 导入（--cookie-file）
    Login(NeteaseLoginArgs),
    /// 搜索曲目
    Search(NeteaseSearchArgs),
    /// 下载整张歌单（自适应并发 + 断点续传 + lofty 打标）
    Playlist(NeteaseDownloadArgs),
    /// 下载整张专辑
    Album(NeteaseDownloadArgs),
    /// 下载单曲
    Song(NeteaseDownloadArgs),
    /// 退出登录（清除本地会话）
    Logout(NeteaseCommon),
}

/// 各 netease 子命令共享的连接参数。
#[derive(Args, Debug)]
pub struct NeteaseCommon {
    /// 账号状态目录（默认 state；会话存 <state>/netease.json）
    #[arg(long, default_value = "state")]
    pub state: String,
    /// HTTP/HTTPS 代理 URL
    #[arg(long)]
    pub proxy: Option<String>,
}

#[derive(Args, Debug)]
pub struct NeteaseLoginArgs {
    #[command(flatten)]
    pub common: NeteaseCommon,
    /// agent 非交互登录请优先用 --cookie-file 或 --cellphone + --captcha/--send-captcha；缺省扫码会轮询等待手机确认
    #[arg(long)]
    pub cellphone: Option<String>,
    /// 手机区号（默认 86）
    #[arg(long, default_value = "86")]
    pub country_code: String,
    /// 短信验证码（先跑 --send-captcha 收取）
    #[arg(long)]
    pub captcha: Option<String>,
    /// 只发送短信验证码，不登录
    #[arg(long)]
    pub send_captcha: bool,
    /// 含密码的文件（缺省依次取环境变量 NETEASE_PASSWORD、stdin 一行）
    #[arg(long)]
    pub password_file: Option<String>,
    /// 从文件导入 cookie 文本（agent 非交互首选；浏览器复制的整串 cookie）
    #[arg(long)]
    pub cookie_file: Option<String>,
    /// 扫码登录超时秒数（默认 120；无 TTY 可用 --timeout 限制等待）
    #[arg(long, default_value_t = 120)]
    pub timeout: u64,
}

#[derive(Args, Debug)]
pub struct NeteaseSearchArgs {
    /// 搜索词
    #[arg(value_name = "QUERY")]
    pub query: String,
    /// 返回条数上限（默认 10）
    #[arg(long, default_value_t = 10)]
    pub limit: u32,
    #[command(flatten)]
    pub common: NeteaseCommon,
}

#[derive(Args, Debug)]
pub struct NeteaseDownloadArgs {
    /// 歌单/专辑/单曲的 id 或 URL（163cn.tv 短链不支持，请先展开）
    #[arg(value_name = "ID_OR_URL")]
    pub target: String,
    /// 输出目录（默认 downloads）
    #[arg(long, default_value = "downloads")]
    pub out: String,
    /// 请求音质：standard|higher|exhigh|lossless|hires|jyeffect|sky|jymaster（默认 lossless）
    #[arg(long, default_value = "lossless")]
    pub level: String,
    /// 不嵌入封面
    #[arg(long)]
    pub no_cover: bool,
    /// 不写 .lrc 歌词旁路
    #[arg(long)]
    pub no_lyrics: bool,
    /// 覆盖已存在文件（缺省跳过）
    #[arg(long)]
    pub overwrite: bool,
    /// 允许低于请求的音质落盘（缺省报错）
    #[arg(long)]
    pub allow_lower_quality: bool,
    /// ⑥ 音质/codec 回退优先级（降序逗号分隔，如 "lossless,exhigh,higher"）；
    /// 缺省只试 --level 并严格校验
    #[arg(long, value_name = "LEVELS")]
    pub quality_priority: Option<String>,
    /// 文件名模板（复用 Apple 路线语法，如 "{artist} - {title}"；缺省 "{:02} - {title}"）
    #[arg(long)]
    pub name_template: Option<String>,
    /// 目录模板（如 "{album_artist}/{album}"；缺省专辑名）
    #[arg(long)]
    pub dir_template: Option<String>,
    /// 专辑/歌单曲目选择（1 起始，如 1-5,8 或 all；仅专辑/歌单生效）
    #[arg(long, value_name = "EXPR")]
    pub tracks: Option<String>,
    /// 取流来源：auto（未登录走 GD Studio，已登录走官方）| official | gd
    #[arg(long, default_value = "auto")]
    pub source: String,
    #[command(flatten)]
    pub common: NeteaseCommon,
}

// ---------------------------------------------------------------------------
// search（M5①：跨源统一搜索）
// ---------------------------------------------------------------------------

#[derive(Args, Debug)]
pub struct SearchArgs {
    /// 搜索词
    #[arg(value_name = "QUERY")]
    pub query: String,
    /// 每源返回条数上限（默认 10）
    #[arg(long, default_value_t = 10)]
    pub limit: u32,
    /// 包含专辑结果
    #[arg(long)]
    pub include_albums: bool,
    /// 包含艺人结果
    #[arg(long)]
    pub include_artists: bool,
    /// 只搜指定源（可重复；缺省全部）：apple|netease|qobuz
    #[arg(long = "source", value_name = "SOURCE")]
    pub sources: Vec<String>,
    /// 账号状态目录（Qobuz 凭据 / 网易云会话；默认 state）
    #[arg(long, default_value = "state")]
    pub state: String,
    /// HTTP/HTTPS 代理 URL
    #[arg(long)]
    pub proxy: Option<String>,
}

// ---------------------------------------------------------------------------
// verify（M5⑦：完整性校验）
// ---------------------------------------------------------------------------

#[derive(Args, Debug)]
pub struct VerifyArgs {
    /// 待校验文件
    #[arg(value_name = "FILE")]
    pub file: String,
    /// 期望 MD5（32 位十六进制）；缺省只报告不校验
    #[arg(long)]
    pub md5: Option<String>,
    /// 期望大小（字节）；缺省只报告不校验
    #[arg(long)]
    pub size: Option<u64>,
}

// ---------------------------------------------------------------------------
// library（本地资料库：与 GUI 共用 reprise-runtime::library）
// ---------------------------------------------------------------------------

#[derive(Args, Debug)]
pub struct LibraryArgs {
    #[command(subcommand)]
    pub command: LibraryCommand,
}

#[derive(Args, Debug, Clone)]
pub struct LibraryCommon {
    /// 账号状态目录（library.db 位于 <state>/library.db，默认 state）
    #[arg(long, default_value = "state")]
    pub state: String,
}

#[derive(Subcommand, Debug)]
pub enum LibraryCommand {
    /// 列出/增删资料库根目录（写 reprise.toml 的 [library].roots）
    Roots(LibraryRootsArgs),
    /// 增量扫描资料库
    Scan(LibraryCommon),
    /// 列出专辑与统计
    List(LibraryListArgs),
    /// 查看专辑详情（含曲目与元数据）
    Show(LibraryShowArgs),
    /// 库内搜索（专辑/曲目）
    Search(LibrarySearchArgs),
    /// 编辑单曲标签
    Edit(LibraryEditArgs),
    /// 批量编辑曲目标签
    BatchEdit(LibraryBatchEditArgs),
    /// 替换曲目或专辑封面
    Cover(LibraryCoverArgs),
    /// MusicBrainz 录制检索
    Mb(LibraryMbArgs),
    /// 按 MusicBrainz 候选写回单曲标签
    MbApply(LibraryMbApplyArgs),
    /// 响度扫描（EBU R128）与 ReplayGain 标签写入
    Loudness(LibraryLoudnessArgs),
    /// 删除资料库中的曲目/专辑文件（需 --yes）
    Delete(LibraryDeleteArgs),
}

#[derive(Args, Debug)]
pub struct LibraryRootsArgs {
    /// 添加根目录
    #[arg(long, value_name = "PATH", conflicts_with = "remove")]
    pub add: Option<String>,
    /// 移除根目录（不删音乐文件）
    #[arg(long, value_name = "PATH")]
    pub remove: Option<String>,
    #[command(flatten)]
    pub common: LibraryCommon,
}

#[derive(Args, Debug)]
pub struct LibraryListArgs {
    /// 排序：title-asc|title-desc|manual
    #[arg(long, default_value = "title-asc", value_parser = ["title-asc", "title-desc", "manual"])]
    pub sort: String,
    /// 按标题/艺人子串过滤
    #[arg(long)]
    pub filter: Option<String>,
    /// 返回条数上限（缺省全部；配合 --offset 分页）
    #[arg(long)]
    pub limit: Option<usize>,
    /// 跳过的专辑数（配合 --limit 分页，默认 0）
    #[arg(long, default_value_t = 0)]
    pub offset: usize,
    #[command(flatten)]
    pub common: LibraryCommon,
}

#[derive(Args, Debug)]
pub struct LibraryShowArgs {
    /// 专辑键（见 library list 的 key）
    #[arg(value_name = "ALBUM_KEY")]
    pub album: String,
    #[command(flatten)]
    pub common: LibraryCommon,
}

#[derive(Args, Debug)]
pub struct LibrarySearchArgs {
    /// 搜索词
    #[arg(value_name = "QUERY")]
    pub query: String,
    #[command(flatten)]
    pub common: LibraryCommon,
}

/// 单曲/批量标签修订共用参数：未指定字段保持不变，--clear-* 清空对应字段。
#[derive(Args, Debug, Default)]
pub struct TagPatchArgs {
    #[arg(long)]
    pub title: Option<String>,
    #[arg(long)]
    pub artist: Option<String>,
    #[arg(long)]
    pub album_artist: Option<String>,
    #[arg(long)]
    pub album: Option<String>,
    #[arg(long)]
    pub year: Option<i32>,
    #[arg(long)]
    pub genre: Option<String>,
    #[arg(long)]
    pub track_no: Option<u32>,
    #[arg(long)]
    pub disc_no: Option<u32>,
    #[arg(long)]
    pub clear_title: bool,
    #[arg(long)]
    pub clear_artist: bool,
    #[arg(long)]
    pub clear_album_artist: bool,
    #[arg(long)]
    pub clear_album: bool,
    #[arg(long)]
    pub clear_year: bool,
    #[arg(long)]
    pub clear_genre: bool,
    #[arg(long)]
    pub clear_track_no: bool,
    #[arg(long)]
    pub clear_disc_no: bool,
}

#[derive(Args, Debug)]
pub struct LibraryEditArgs {
    /// 音频文件路径
    #[arg(value_name = "FILE")]
    pub path: String,
    #[command(flatten)]
    pub patch: TagPatchArgs,
    #[command(flatten)]
    pub common: LibraryCommon,
}

#[derive(Args, Debug)]
pub struct LibraryBatchEditArgs {
    /// 专辑键（取该专辑下全部曲目）
    #[arg(long = "album-key", value_name = "ALBUM_KEY")]
    pub album_key: Option<String>,
    /// 音频文件路径（可重复）
    #[arg(long = "path", value_name = "FILE")]
    pub paths: Vec<String>,
    /// 从文件读取路径（每行一个，# 注释）
    #[arg(long, value_name = "PATH")]
    pub paths_from: Option<String>,
    #[command(flatten)]
    pub patch: TagPatchArgs,
    #[command(flatten)]
    pub common: LibraryCommon,
}

#[derive(Args, Debug)]
pub struct LibraryCoverArgs {
    /// 单曲路径
    #[arg(long, value_name = "FILE", conflicts_with = "album_key")]
    pub path: Option<String>,
    /// 专辑键
    #[arg(long = "album-key", value_name = "ALBUM_KEY")]
    pub album_key: Option<String>,
    /// 封面图片路径
    #[arg(long, value_name = "IMAGE")]
    pub image: String,
    #[command(flatten)]
    pub common: LibraryCommon,
}

#[derive(Args, Debug)]
pub struct LibraryMbArgs {
    /// 歌曲标题
    #[arg(value_name = "TITLE")]
    pub title: String,
    /// HTTP/HTTPS 代理 URL
    #[arg(long)]
    pub proxy: Option<String>,
}

#[derive(Args, Debug)]
pub struct LibraryMbApplyArgs {
    /// 音频文件路径
    #[arg(value_name = "FILE")]
    pub path: String,
    /// 搜索用标题（缺省取当前文件标签）
    #[arg(long)]
    pub title: Option<String>,
    /// MusicBrainz 候选序号（1 起始，见 library mb 输出）
    #[arg(long)]
    pub index: usize,
    /// HTTP/HTTPS 代理 URL
    #[arg(long)]
    pub proxy: Option<String>,
    #[command(flatten)]
    pub common: LibraryCommon,
}

#[derive(Args, Debug)]
pub struct LibraryLoudnessArgs {
    /// 专辑键
    #[arg(long = "album-key", value_name = "ALBUM_KEY")]
    pub album_key: String,
    /// 参考目标响度（LUFS，默认 -18）
    #[arg(long, default_value_t = -18.0)]
    pub reference_lufs: f64,
    /// True Peak 过采样倍数（1/2/4/8，默认 4）
    #[arg(long, default_value = "4", value_parser = ["1", "2", "4", "8"])]
    pub oversample: String,
    /// 同时写 R128 标签（仅 FLAC/Ogg/Opus 生效）
    #[arg(long)]
    pub write_r128: bool,
    /// 将计算结果写回 ReplayGain 标签
    #[arg(long)]
    pub apply: bool,
    #[command(flatten)]
    pub common: LibraryCommon,
}

#[derive(Args, Debug)]
pub struct LibraryDeleteArgs {
    /// 专辑键
    #[arg(long = "album-key", value_name = "ALBUM_KEY", conflicts_with = "paths")]
    pub album_key: Option<String>,
    /// 音频文件路径（可重复）
    #[arg(long = "path", value_name = "FILE")]
    pub paths: Vec<String>,
    /// 从文件读取路径（每行一个，# 注释；`-` 从 stdin 读，可接 library list/search --json 的 path）
    #[arg(long, value_name = "PATH")]
    pub paths_from: Option<String>,
    /// 确认删除（破坏性操作必需）
    #[arg(long)]
    pub yes: bool,
    #[command(flatten)]
    pub common: LibraryCommon,
}

// ---------------------------------------------------------------------------
// update（检查新版 / 下载安装 GUI 发行包）
// ---------------------------------------------------------------------------

#[derive(Args, Debug)]
pub struct UpdateArgs {
    #[command(subcommand)]
    pub command: UpdateCommand,
}

#[derive(Subcommand, Debug)]
pub enum UpdateCommand {
    /// 检查 GitHub Releases 最新版本
    Check(UpdateCheckArgs),
    /// 下载并校验发行包，安装 GUI 程序到指定目录
    Install(UpdateInstallArgs),
}

#[derive(Args, Debug)]
pub struct UpdateCheckArgs {
    /// HTTP/HTTPS 代理 URL
    #[arg(long)]
    pub proxy: Option<String>,
}

#[derive(Args, Debug)]
pub struct UpdateInstallArgs {
    /// GUI 安装目录（发行包解出 Reprise.exe；默认当前工作目录，不替换 CLI 自身）
    #[arg(long, value_name = "DIR")]
    pub install_dir: Option<String>,
    /// HTTP/HTTPS 代理 URL
    #[arg(long)]
    pub proxy: Option<String>,
    /// 即使版本没有更新也强制安装
    #[arg(long)]
    pub force: bool,
    /// 确认安装（覆盖目标目录的 Reprise.exe 前必需）
    #[arg(long)]
    pub yes: bool,
}

// ---------------------------------------------------------------------------
// artist（艺人 → 专辑列表批量下载）
// ---------------------------------------------------------------------------

#[derive(Args, Debug)]
pub struct ArtistArgs {
    /// 艺人 ID（来自 search --include-artists 的 source_id；可多个）
    #[arg(value_name = "ARTIST_ID")]
    pub ids: Vec<String>,
    /// 从文件读取艺人 ID（每行一个，# 注释；`-` 从 stdin 读）
    #[arg(long, value_name = "PATH")]
    pub ids_from: Option<String>,
    /// 艺人所属源：apple|netease|qobuz（兼容别名 itunes|wy）
    #[arg(long, value_name = "SOURCE", value_parser = ["apple", "itunes", "netease", "wy", "qobuz"])]
    pub source: String,
    /// 艺人名称（用于输出/日志；缺省用 ID）
    #[arg(long)]
    pub name: Option<String>,
    /// 专辑选择表达式（1 起始，如 1-3,5 或 all；缺省全部）
    #[arg(long, value_name = "EXPR")]
    pub albums: Option<String>,
    /// 专辑内曲目选择表达式（1 起始，如 1-5,8 或 all）
    #[arg(long, value_name = "EXPR")]
    pub tracks: Option<String>,
    /// 输出目录（默认 downloads）
    #[arg(short = 'o', long, default_value = "downloads")]
    pub out: String,
    /// 质量/优先级链
    #[arg(long)]
    pub quality: Option<String>,
    /// 并发数（默认 4）
    #[arg(long, default_value_t = 4)]
    pub concurrency: u32,
    /// 账号状态目录（默认 state）
    #[arg(long, default_value = "state")]
    pub state: String,
    /// HTTP/HTTPS 代理 URL
    #[arg(long)]
    pub proxy: Option<String>,
    /// 确认下载所选专辑
    #[arg(long)]
    pub yes: bool,
}
