//! 网易云下载引擎（M4）：自适应并发（AIMD）+ 分块 Range + 断点续传 + MD5 校验。
//!
//! 移植自 XDflight/NeteaseMusicDownloader `ncm-core` 的 adaptive/fetch/resolver/engine
//! （AGPL-3.0）。与参考差异：
//! - 同步线程模型（ureq 阻塞 IO + std::thread），参考为 tokio/reqwest 异步任务；
//!   工作线程按下载派生（`min(MAX_CONNECTIONS, 分块数)`），连接预算由 [`Limiter`]
//!   的 AIMD 控制器线程动态调节；
//! - 日志用 `reprise_net::log`（参考用 tracing）；退避抖动用 [`SysRng`]（参考用 rand）；
//! - 续传日志逐块直接追加（参考用后台批量任务 + fsync）：先写数据再记日志，
//!   崩溃至多丢一块（重下），不影响正确性；
//! - 无暂停/恢复（GUI 语义）；CLI 的「续传」= 跨运行经 [`Resume`] 日志继续；
//! - 短链解析不支持（[`crate::sources::netease::link`] 文档说明）。

use std::collections::HashMap;
use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::{Duration, Instant};

use reprise_net::http::HttpAll;
use reprise_net::urls::sanitize_filename;

use crate::sources::netease::ResolveSource;
use crate::sources::netease::client::{Error as ApiError, NeteaseClient};
use crate::sources::netease::gd::GdStudioClient;
use crate::sources::netease::models::{Availability, Level, SongUrl, Track};
use crate::sources::netease::session::SysRng;

// ---------------------------------------------------------------------------
// 调参常量（移植自 ncm-core/src/tuning.rs）
// ---------------------------------------------------------------------------

pub mod tuning {
    use std::time::Duration;

    /// 单个 HTTP `Range` 请求的大小。
    pub const CHUNK_SIZE: u64 = 512 * 1024;

    /// 连接预算下限/初始/上限。
    pub const MIN_CONNECTIONS: usize = 1;
    pub const INITIAL_CONNECTIONS: usize = 2;
    pub const MAX_CONNECTIONS: usize = 8;

    /// 一个测量窗口的长度。
    pub const PROBE_WINDOW: Duration = Duration::from_secs(3);
    /// 控制器采样间隔。
    pub const SAMPLE_INTERVAL: Duration = Duration::from_millis(250);
    /// 窗口须展现的相对吞吐增益，上一个 +1 才算 worthwhile。
    pub const GAIN_THRESHOLD: f64 = 0.15;
    /// 每次成功探测增加的连接数。
    pub const INCREASE_STEP: usize = 1;
    /// 错误或吞吐崩塌时连接上限的乘数。
    pub const DECREASE_FACTOR: f64 = 0.5;

    /// 分块/文件下载的最大重试次数。
    pub const MAX_RETRIES: u32 = 8;
    pub const BACKOFF_BASE: Duration = Duration::from_millis(500);
    pub const BACKOFF_CAP: Duration = Duration::from_secs(15);

    /// 每批解析的曲目 id 数（请求同时服务后续曲目）。
    pub const URL_BATCH: usize = 20;
    /// 解析出的 URL 可用时长。
    pub const URL_CACHE_TTL: Duration = Duration::from_secs(10 * 60);
    /// 连接数之外允许同时准备的曲目数（避免连接空转）。
    pub const LOOKAHEAD_FILES: usize = 2;
    /// 被限流的 API 调用重试次数（间隔 3/6/12/24/48 秒）。
    pub const API_THROTTLE_RETRIES: u32 = 6;

    /// 控制器 settle 后，再等多少个窗口才重新探测 +1。
    pub const HOLD_WINDOWS: u32 = 6;
    /// 慢于 `reference * DROP_TOLERANCE` 的窗口计为吞吐崩塌。
    pub const DROP_TOLERANCE: f64 = 0.8;
    /// 连接忙碌时间占比至少这么高，窗口才有信息量。
    pub const SATURATION_RATIO: f64 = 0.8;
    /// 低于此字节/秒视为空闲（不对网络下结论）。
    pub const IDLE_BYTES_PER_SEC: f64 = 16.0 * 1024.0;
}

/// 允许的音频扩展名（移植自 naming.rs）。
pub const AUDIO_EXTENSIONS: &[&str] = &[
    "mp3", "flac", "m4a", "aac", "wav", "ogg", "opus", "wma", "ape", "aiff", "aif", "wv",
];

// ---------------------------------------------------------------------------
// AIMD 策略（纯状态机；移植自 adaptive.rs，测试随迁）
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct PolicyParams {
    pub min: usize,
    pub initial: usize,
    pub max: usize,
    pub gain: f64,
    pub step: usize,
    pub decrease: f64,
    pub hold_windows: u32,
    pub drop_tolerance: f64,
    pub saturation: f64,
    pub idle_bps: f64,
}

impl Default for PolicyParams {
    fn default() -> Self {
        Self {
            min: tuning::MIN_CONNECTIONS,
            initial: tuning::INITIAL_CONNECTIONS,
            max: tuning::MAX_CONNECTIONS,
            gain: tuning::GAIN_THRESHOLD,
            step: tuning::INCREASE_STEP,
            decrease: tuning::DECREASE_FACTOR,
            hold_windows: tuning::HOLD_WINDOWS,
            drop_tolerance: tuning::DROP_TOLERANCE,
            saturation: tuning::SATURATION_RATIO,
            idle_bps: tuning::IDLE_BYTES_PER_SEC,
        }
    }
}

/// 一个测量窗口内发生的事。
#[derive(Debug, Clone, Copy)]
pub struct Window {
    /// 聚合字节/秒。
    pub throughput: f64,
    /// 硬失败（超时、重置、限流响应）。
    pub errors: u32,
    /// 忙碌连接数的均值。
    pub avg_in_flight: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Idle,
    Increased,
    Reverted,
    Held,
    BackedOff,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Growing,
    Holding(u32),
}

/// 纯状态机；所有计时在外层，便于用模型网络单测。
#[derive(Debug, Clone)]
pub struct Policy {
    p: PolicyParams,
    limit: usize,
    phase: Phase,
    /// 上一个 limit 时的吞吐（Growing）或平滑参考值（Holding）。
    reference: Option<f64>,
}

impl Policy {
    pub fn new(p: PolicyParams) -> Self {
        let limit = p.initial.clamp(p.min, p.max);
        Self {
            p,
            limit,
            phase: Phase::Growing,
            reference: None,
        }
    }

    pub fn limit(&self) -> usize {
        self.limit
    }

    pub fn on_window(&mut self, w: Window) -> Decision {
        if w.errors > 0 {
            self.back_off();
            self.reference = Some(w.throughput);
            return Decision::BackedOff;
        }
        let saturated = w.avg_in_flight >= self.p.saturation * self.limit as f64;
        if w.throughput < self.p.idle_bps || !saturated {
            // 需求不足以对网络下结论。
            return Decision::Idle;
        }

        match (self.phase, self.reference) {
            (Phase::Growing, None) => {
                self.reference = Some(w.throughput);
                self.increase()
            }
            (Phase::Growing, Some(prev)) => {
                if w.throughput >= prev * (1.0 + self.p.gain) {
                    self.reference = Some(w.throughput);
                    self.increase()
                } else if w.throughput < prev * self.p.drop_tolerance {
                    self.back_off();
                    self.reference = Some(w.throughput);
                    self.phase = Phase::Holding(self.p.hold_windows);
                    Decision::BackedOff
                } else {
                    // 多出的连接不值：收回并 settle。
                    self.limit = self.limit.saturating_sub(self.p.step).max(self.p.min);
                    self.reference = Some(w.throughput);
                    self.phase = Phase::Holding(self.p.hold_windows);
                    Decision::Reverted
                }
            }
            (Phase::Holding(left), reference) => {
                let reference = reference.unwrap_or(w.throughput);
                if w.throughput < reference * self.p.drop_tolerance {
                    self.back_off();
                    self.reference = Some(w.throughput);
                    self.phase = Phase::Holding(self.p.hold_windows);
                    return Decision::BackedOff;
                }
                self.reference = Some(0.7 * reference + 0.3 * w.throughput);
                if left <= 1 {
                    // 周期探测：带宽比之前多了吗？
                    self.phase = Phase::Growing;
                    self.reference = Some(w.throughput);
                    self.increase()
                } else {
                    self.phase = Phase::Holding(left - 1);
                    Decision::Held
                }
            }
        }
    }

    fn increase(&mut self) -> Decision {
        if self.limit >= self.p.max {
            self.phase = Phase::Holding(self.p.hold_windows);
            return Decision::Held;
        }
        self.limit = (self.limit + self.p.step).min(self.p.max);
        Decision::Increased
    }

    fn back_off(&mut self) {
        let halved = (self.limit as f64 * self.p.decrease).floor() as usize;
        self.limit = halved.max(self.p.min);
        self.phase = Phase::Holding(self.p.hold_windows);
    }
}

// ---------------------------------------------------------------------------
// Gate：容量可运行时调整的符号量（同步信号量）
// ---------------------------------------------------------------------------

/// 容量可运行时变化的信号量。调低不打断持有者；多余的本就随归还而排空。
pub struct Gate {
    state: Mutex<GateState>,
    notify: Condvar,
}

struct GateState {
    capacity: usize,
    in_use: usize,
}

pub struct Permit {
    gate: Arc<Gate>,
}

impl Gate {
    pub fn new(capacity: usize) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(GateState {
                capacity,
                in_use: 0,
            }),
            notify: Condvar::new(),
        })
    }

    /// 阻塞直到有槽位。
    pub fn acquire(self: &Arc<Self>) -> Permit {
        loop {
            if let Some(p) = self.try_acquire() {
                return p;
            }
            let mut state = self.state.lock().expect("gate lock");
            state = self.notify.wait(state).expect("gate condvar");
        }
    }

    /// 阻塞直到有槽位或 `stop()` 为真（后者返回 `None`）。
    ///
    /// 等待带 100ms 超时轮询，保证 job 结束/取消后最多 100ms 内退出（无丢失唤醒）。
    pub fn acquire_until(self: &Arc<Self>, stop: impl Fn() -> bool) -> Option<Permit> {
        loop {
            if let Some(p) = self.try_acquire() {
                return Some(p);
            }
            if stop() {
                return None;
            }
            let mut state = self.state.lock().expect("gate lock");
            let (next, _) = self
                .notify
                .wait_timeout(state, Duration::from_millis(100))
                .expect("gate condvar");
            state = next;
        }
    }

    pub fn try_acquire(self: &Arc<Self>) -> Option<Permit> {
        let mut s = self.state.lock().expect("gate lock");
        if s.in_use < s.capacity {
            s.in_use += 1;
            Some(Permit { gate: self.clone() })
        } else {
            None
        }
    }

    pub fn set_capacity(&self, capacity: usize) {
        self.state.lock().expect("gate lock").capacity = capacity;
        self.notify.notify_all();
    }

    pub fn capacity(&self) -> usize {
        self.state.lock().expect("gate lock").capacity
    }

    pub fn in_use(&self) -> usize {
        self.state.lock().expect("gate lock").in_use
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        self.gate.state.lock().expect("gate lock").in_use -= 1;
        self.gate.notify.notify_one();
    }
}

// ---------------------------------------------------------------------------
// Limiter：抓取 worker 与控制器线程共享的预算/计数
// ---------------------------------------------------------------------------

/// UI 用的实时数字。
#[derive(Debug, Clone, Copy, Default)]
pub struct NetSnapshot {
    pub bytes_per_sec: f64,
    pub in_flight: usize,
    pub limit: usize,
}

/// 控制器与抓取 worker 共享的计数/状态（Arc 包装以便跨线程）。
struct Shared {
    bytes: AtomicU64,
    errors: AtomicU32,
    limit: AtomicUsize,
    speed_bits: AtomicU64,
    stop: AtomicBool,
}

/// 抓取 worker（报告字节/错误）与控制器线程共享。
pub struct Limiter {
    /// 在飞请求。
    pub gate: Arc<Gate>,
    /// 同时处理的曲目数：连接上限加少量前瞻。
    pub files: Arc<Gate>,
    shared: Arc<Shared>,
    controller: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl Limiter {
    pub fn new() -> Arc<Self> {
        let params = PolicyParams::default();
        let initial = params.initial.clamp(params.min, params.max);
        Arc::new(Self {
            gate: Gate::new(initial),
            files: Gate::new(initial + tuning::LOOKAHEAD_FILES),
            shared: Arc::new(Shared {
                bytes: AtomicU64::new(0),
                errors: AtomicU32::new(0),
                limit: AtomicUsize::new(initial),
                speed_bits: AtomicU64::new(0f64.to_bits()),
                stop: AtomicBool::new(false),
            }),
            controller: Mutex::new(None),
        })
    }

    pub fn add_bytes(&self, n: u64) {
        self.shared.bytes.fetch_add(n, Ordering::Relaxed);
    }

    /// 报告硬失败（超时、重置、403/429/5xx）。下一个窗口将退避。
    pub fn report_error(&self) {
        self.shared.errors.fetch_add(1, Ordering::Relaxed);
    }

    pub fn snapshot(&self) -> NetSnapshot {
        NetSnapshot {
            bytes_per_sec: f64::from_bits(self.shared.speed_bits.load(Ordering::Relaxed)),
            in_flight: self.gate.in_use(),
            limit: self.shared.limit.load(Ordering::Relaxed),
        }
    }

    /// 启动 AIMD 控制器线程（窗口采样 → 策略 → 调节 gate 容量）。
    pub fn start_controller(&self) {
        let mut slot = self.controller.lock().expect("controller lock");
        if slot.is_some() {
            return;
        }
        self.shared.stop.store(false, Ordering::Release);
        let gate = self.gate.clone();
        let files = self.files.clone();
        let shared = self.shared.clone();
        *slot = Some(
            std::thread::Builder::new()
                .name("netease-limiter".into())
                .spawn(move || run_controller(&gate, &files, &shared))
                .expect("spawn limiter thread"),
        );
    }

    /// 停止控制器线程（join）。
    pub fn stop_controller(&self) {
        self.shared.stop.store(true, Ordering::Release);
        if let Ok(mut slot) = self.controller.lock() {
            if let Some(handle) = slot.take() {
                let _ = handle.join();
            }
        }
    }
}

impl Drop for Limiter {
    fn drop(&mut self) {
        self.stop_controller();
    }
}

/// 控制器主循环（移植自 `Limiter::run_controller`，同步版）。
fn run_controller(gate: &Gate, files: &Gate, shared: &Shared) {
    let logger = reprise_net::log::get_logger("netease");
    let mut policy = Policy::new(PolicyParams::default());
    let mut window_start = Instant::now();
    let mut window_bytes = shared.bytes.load(Ordering::Relaxed);
    let (mut samples, mut in_flight_sum) = (0u32, 0.0f64);
    let mut last_tick = (Instant::now(), window_bytes);

    while !shared.stop.load(Ordering::Relaxed) {
        std::thread::sleep(tuning::SAMPLE_INTERVAL);
        samples += 1;
        in_flight_sum += gate.in_use() as f64;

        // ~1s 平滑速度（UI）。
        let now = Instant::now();
        let total = shared.bytes.load(Ordering::Relaxed);
        let dt = now.duration_since(last_tick.0);
        if dt >= Duration::from_millis(500) {
            let inst = (total - last_tick.1) as f64 / dt.as_secs_f64();
            let prev = f64::from_bits(shared.speed_bits.load(Ordering::Relaxed));
            shared
                .speed_bits
                .store((0.6 * prev + 0.4 * inst).to_bits(), Ordering::Relaxed);
            last_tick = (now, total);
        }

        let elapsed = now.duration_since(window_start);
        if elapsed < tuning::PROBE_WINDOW {
            continue;
        }
        let w = Window {
            throughput: (total - window_bytes) as f64 / elapsed.as_secs_f64(),
            errors: shared.errors.swap(0, Ordering::Relaxed),
            avg_in_flight: in_flight_sum / f64::from(samples.max(1)),
        };
        let before = policy.limit();
        let decision = policy.on_window(w);
        let after = policy.limit();
        if after != before {
            logger.info(&format!(
                "adaptive: {decision:?} {before} -> {after} connections ({:.2} MiB/s, {} errors)",
                w.throughput / 1_048_576.0,
                w.errors
            ));
            gate.set_capacity(after);
            files.set_capacity(after + tuning::LOOKAHEAD_FILES);
            shared.limit.store(after, Ordering::Relaxed);
        }
        window_start = now;
        window_bytes = total;
        samples = 0;
        in_flight_sum = 0.0;
    }
}

// ---------------------------------------------------------------------------
// 抓取错误
// ---------------------------------------------------------------------------

#[derive(Debug)]
pub enum FetchError {
    /// 链接被拒（token 过期或防盗链）。
    Forbidden(u16),
    Status(u16),
    Network(String),
    Stalled,
    /// 服务器不支持 Range 请求。
    RangeUnsupported,
    Truncated { expected: u64, actual: u64 },
    Io(String),
}

impl fmt::Display for FetchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FetchError::Forbidden(s) => write!(f, "download link rejected (HTTP {s})"),
            FetchError::Status(s) => write!(f, "HTTP {s}"),
            FetchError::Network(e) => write!(f, "network error: {e}"),
            FetchError::Stalled => write!(f, "connection stalled"),
            FetchError::RangeUnsupported => write!(f, "server does not support range requests"),
            FetchError::Truncated { expected, actual } => {
                write!(f, "truncated response: expected {expected} bytes, got {actual}")
            }
            FetchError::Io(e) => write!(f, "disk error: {e}"),
        }
    }
}

impl std::error::Error for FetchError {}

impl From<std::io::Error> for FetchError {
    fn from(e: std::io::Error) -> Self {
        FetchError::Io(e.to_string())
    }
}

impl FetchError {
    fn is_retryable(&self) -> bool {
        match self {
            FetchError::Network(_) | FetchError::Stalled | FetchError::Truncated { .. } => true,
            FetchError::Status(s) => matches!(*s, 408 | 425 | 429 | 500..=599),
            _ => false,
        }
    }

    /// 暗示路径过载或被限流的失败，limiter 应收缩。
    fn signals_congestion(&self) -> bool {
        match self {
            FetchError::Network(_) | FetchError::Stalled => true,
            FetchError::Status(s) => matches!(*s, 429 | 503),
            _ => false,
        }
    }
}

// ---------------------------------------------------------------------------
// 续传日志（.resume 文件）
// ---------------------------------------------------------------------------

const JOURNAL_MAGIC: &str = "NMDR1";

/// 记录部分下载 `part` 哪些分块已完成的文件。
pub fn journal_path(part: &Path) -> PathBuf {
    let mut p = part.as_os_str().to_owned();
    p.push(".resume");
    PathBuf::from(p)
}

/// `part` 是否是可继续的中断下载。
pub fn has_resume_data(part: &Path) -> bool {
    part.is_file() && journal_path(part).is_file()
}

/// 删除部分下载及其日志。
pub fn discard_partial(part: &Path) {
    let _ = std::fs::remove_file(part);
    let _ = std::fs::remove_file(journal_path(part));
}

fn journal_header(key: &str, total: u64) -> String {
    format!(
        "{JOURNAL_MAGIC} {} {total} {key}\n",
        tuning::CHUNK_SIZE
    )
}

/// `path` 记录哪些分块已完成、其中多少字节有效（日志须属于 `header` 描述的下载）。
fn read_journal(path: &Path, header: &str, pieces: u64) -> Option<(Vec<bool>, u64)> {
    let data = std::fs::read(path).ok()?;
    let records = data.strip_prefix(header.as_bytes())?;
    // 只取整记录；半写的最后一条不计入。
    let finished: Vec<&[u8]> = records.chunks_exact(4).collect();
    let mut done = vec![false; pieces as usize];
    for rec in &finished {
        let idx = u32::from_le_bytes([rec[0], rec[1], rec[2], rec[3]]) as usize;
        if let Some(d) = done.get_mut(idx) {
            *d = true;
        }
    }
    Some((done, (header.len() + finished.len() * 4) as u64))
}

fn piece_len(index: u64, total: u64) -> u64 {
    (total - index * tuning::CHUNK_SIZE).min(tuning::CHUNK_SIZE)
}

// ---------------------------------------------------------------------------
// 文件准备 / 定位写 / 退避
// ---------------------------------------------------------------------------

struct Prepared {
    file: Arc<File>,
    /// `done[i]` 为真表示分块 `i` 已在文件中。
    done: Vec<bool>,
    journal: Option<File>,
}

/// 打开目标文件：日志匹配时继续中断的下载，否则全新开始。
fn prepare_file(path: &Path, total: u64, pieces: u64, resume: Option<&Resume>) -> std::io::Result<Prepared> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let fresh = || -> std::io::Result<File> {
        let f = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(path)?;
        f.set_len(total)?;
        Ok(f)
    };
    let none_done = || vec![false; pieces as usize];
    let Some(resume) = resume else {
        return Ok(Prepared {
            file: Arc::new(fresh()?),
            done: none_done(),
            journal: None,
        });
    };

    let journal_file = journal_path(path);
    let header = journal_header(&resume.key, total);
    if resume.reuse {
        let matched = read_journal(&journal_file, &header, pieces).filter(|_| path.is_file());
        if let Some((done, valid_len)) = matched {
            // 日志匹配本内容且 part 在 → 继续；截掉半写的尾部记录后追加。
            OpenOptions::new().write(true).open(&journal_file)?.set_len(valid_len)?;
            let journal = OpenOptions::new().append(true).open(&journal_file)?;
            let file = OpenOptions::new().read(true).write(true).open(path)?;
            return Ok(Prepared {
                file: Arc::new(file),
                done,
                journal: Some(journal),
            });
        }
    }
    let file = fresh()?;    let mut journal = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&journal_file)?;
    journal.write_all(header.as_bytes())?;
    Ok(Prepared {
        file: Arc::new(file),
        done: none_done(),
        journal: Some(journal),
    })
}

/// 定位写（不移动文件光标）；Windows 用 `seek_write` 循环。
fn write_all_at(f: &File, buf: &[u8], offset: u64) -> std::io::Result<()> {
    use std::os::windows::fs::FileExt;
    let mut buf = buf;
    let mut offset = offset;
    while !buf.is_empty() {
        let n = f.seek_write(buf, offset)?;
        if n == 0 {
            return Err(std::io::Error::from(std::io::ErrorKind::WriteZero));
        }
        buf = &buf[n..];
        offset += n as u64;
    }
    Ok(())
}

fn backoff(attempt: u32, rng: &mut SysRng) -> Duration {
    let base = tuning::BACKOFF_BASE.as_millis() as u64;
    let exp = base.saturating_mul(1u64 << attempt.min(16));
    let capped = exp.min(tuning::BACKOFF_CAP.as_millis() as u64);
    // 上半区满抖动，避免并行 worker 同步重试。
    let jittered = capped / 2 + rng.range(0, capped / 2 + 1);
    Duration::from_millis(jittered)
}

// ---------------------------------------------------------------------------
// 抓取器：分块 Range + 断点续传
// ---------------------------------------------------------------------------

pub type ProgressFn = Arc<dyn Fn(u64, u64) + Send + Sync>;

/// 一次文件下载请求。
pub struct FetchRequest {
    pub url: String,
    pub size_hint: Option<u64>,
    pub dest: PathBuf,
    pub progress: ProgressFn,
    pub resume: Option<Resume>,
}

/// 续传标识：`key` 区分内容（曲目 id + MD5）；`reuse` 为假时丢弃旧日志全新下载。
#[derive(Debug, Clone)]
pub struct Resume {
    pub key: String,
    pub reuse: bool,
}

/// 单个文件下载的共享状态。
struct FileJob {
    url: String,
    total: u64,
    file: Arc<File>,
    /// 仍须抓取的分块（升序）。
    pending: Vec<u64>,
    next: AtomicU64,
    remaining: AtomicU64,
    downloaded: AtomicU64,
    reported: AtomicU64,
    failed: AtomicBool,
    /// succeed/fail 置位：worker 与 gate 等待据此退出。
    finished: AtomicBool,
    done: Mutex<Option<mpsc::Sender<Result<u64, FetchError>>>>,
    progress: ProgressFn,
    journal: Mutex<Option<File>>,
}

impl FileJob {
    fn fail(&self, e: FetchError) {
        self.failed.store(true, Ordering::SeqCst);
        self.finished.store(true, Ordering::SeqCst);
        if let Some(tx) = self.done.lock().expect("done lock").take() {
            let _ = tx.send(Err(e));
        }
    }

    fn succeed(&self, total: u64) {
        self.finished.store(true, Ordering::SeqCst);
        if let Some(tx) = self.done.lock().expect("done lock").take() {
            let _ = tx.send(Ok(total));
        }
    }

    fn add_progress(&self, n: u64) {
        let now = self.downloaded.fetch_add(n, Ordering::Relaxed) + n;
        let last = self.reported.load(Ordering::Relaxed);
        if now.saturating_sub(last) >= 64 * 1024 || now >= self.total {
            self.reported.store(now, Ordering::Relaxed);
            (self.progress)(now.min(self.total), self.total);
        }
    }

    fn sub_progress(&self, n: u64) {
        self.downloaded.fetch_sub(n, Ordering::Relaxed);
    }

    fn report_now(&self) {
        let now = self.downloaded.load(Ordering::Relaxed);
        self.reported.store(now, Ordering::Relaxed);
        (self.progress)(now.min(self.total), self.total);
    }
}

/// 抓取器：经注入的 [`HttpAll`] 下载；连接预算由 [`Limiter`] 调节。
pub struct Fetcher {
    http: Arc<dyn HttpAll>,
    limiter: Arc<Limiter>,
    cancel: Arc<AtomicBool>,
}

impl Fetcher {
    pub fn new(http: Arc<dyn HttpAll>, limiter: Arc<Limiter>) -> Self {
        Self {
            http,
            limiter,
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn limiter(&self) -> &Arc<Limiter> {
        &self.limiter
    }

    /// 请求取消所有进行中的下载。
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Release);
    }

    /// 下载 `req.url` 到 `req.dest`。服务器不支持 Range 时回退单流下载。
    pub fn download(&self, req: FetchRequest) -> Result<u64, FetchError> {
        let total = match req.size_hint.filter(|s| *s > 0) {
            Some(s) => s,
            None => match self.probe_size(&req.url)? {
                Some(s) => s,
                None => return self.stream_download(&req),
            },
        };

        let pieces = total.div_ceil(tuning::CHUNK_SIZE);
        let prepared = prepare_file(&req.dest, total, pieces, req.resume.as_ref())?;
        let pending: Vec<u64> = (0..pieces)
            .filter(|&i| !prepared.done[i as usize])
            .collect();
        let have: u64 = (0..pieces)
            .filter(|&i| prepared.done[i as usize])
            .map(|i| piece_len(i, total))
            .sum();
        if have > 0 {
            reprise_net::log::get_logger("netease").info(&format!(
                "continuing {}: {have} of {total} bytes are already on disk",
                req.dest.display()
            ));
            (req.progress)(have, total);
        }
        if pending.is_empty() {
            return Ok(total);
        }

        let (tx, rx) = mpsc::channel();
        let pending_count = pending.len();
        let job = Arc::new(FileJob {
            url: req.url.clone(),
            total,
            file: prepared.file.clone(),
            pending,
            next: AtomicU64::new(0),
            remaining: AtomicU64::new(pending_count as u64),
            downloaded: AtomicU64::new(have),
            reported: AtomicU64::new(have),
            failed: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            done: Mutex::new(Some(tx)),
            progress: req.progress.clone(),
            journal: Mutex::new(prepared.journal),
        });

        let workers = tuning::MAX_CONNECTIONS.min(job.pending.len());
        let mut handles = Vec::with_capacity(workers);
        for _ in 0..workers {
            let job = job.clone();
            let http = self.http.clone();
            let limiter = self.limiter.clone();
            let cancel = self.cancel.clone();
            handles.push(
                std::thread::Builder::new()
                    .name("netease-fetch".into())
                    .spawn(move || worker_loop(&job, &http, &limiter, &cancel))
                    .map_err(|e| FetchError::Io(e.to_string()))?,
            );
        }

        // 等待 succeed/fail（worker 完成全部/失败分块时发送）。
        let outcome = rx.recv();
        for handle in handles {
            let _ = handle.join();
        }
        match outcome {
            Ok(Ok(n)) => Ok(n),
            Ok(Err(FetchError::RangeUnsupported)) => {
                reprise_net::log::get_logger("netease").debug(&format!(
                    "range unsupported, streaming {}",
                    req.dest.display()
                ));
                // 整文件重写，已记的分块不再有意义。
                let _ = std::fs::remove_file(journal_path(&req.dest));
                self.stream_download(&req)
            }
            Ok(Err(e)) => Err(e),
            Err(_) => Err(FetchError::Io("fetch worker died".into())),
        }
    }

    /// 用 1 字节 Range 请求问服务器总大小。`Ok(None)` 表示不支持 Range。
    fn probe_size(&self, url: &str) -> Result<Option<u64>, FetchError> {
        let _permit = self.limiter.gate.acquire();
        let mut headers = std::collections::BTreeMap::new();
        headers.insert("User-Agent".into(), crate::sources::netease::client::USER_AGENT.into());
        let resp = self
            .http
            .get(url, &headers, Some((0, 1)))
            .map_err(|e| FetchError::Network(e.to_string()))?;
        match resp.status {
            206 => {
                let total = resp
                    .headers
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("content-range"))
                    .and_then(|(_, v)| v.rsplit('/').next())
                    .and_then(|n| n.trim().parse().ok());
                Ok(total)
            }
            200 => Ok(None),
            s @ (401 | 403) => Err(FetchError::Forbidden(s)),
            s => Err(FetchError::Status(s)),
        }
    }

    /// 单连接整文件下载（Range 不受支持时）。
    fn stream_download(&self, req: &FetchRequest) -> Result<u64, FetchError> {
        let max_attempts = tuning::MAX_RETRIES.min(3);
        let mut attempt = 0u32;
        let mut rng = SysRng::new();
        loop {
            if self.cancel.load(Ordering::Relaxed) {
                return Err(FetchError::Io("cancelled".into()));
            }
            let _permit = self.limiter.gate.acquire();
            let result = self.stream_once(req);
            drop(_permit);
            match result {
                Ok(n) => return Ok(n),
                Err(e) if e.is_retryable() && attempt < max_attempts => {
                    if e.signals_congestion() {
                        self.limiter.report_error();
                    }
                    std::thread::sleep(backoff(attempt, &mut rng));
                    attempt += 1;
                }
                Err(e) => return Err(e),
            }
        }
    }

    fn stream_once(&self, req: &FetchRequest) -> Result<u64, FetchError> {
        let mut headers = std::collections::BTreeMap::new();
        headers.insert("User-Agent".into(), crate::sources::netease::client::USER_AGENT.into());
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&req.dest)?;
        let total = req.size_hint.unwrap_or(0);
        let written = self
            .http
            .stream_from(&req.url, &headers, 0, &mut file)
            .map_err(|e| {
                // HttpStream 对「服务器忽略 Range」等给出错误文本；归类为网络错误。
                FetchError::Network(e.to_string())
            })?;
        file.flush()?;
        self.limiter.add_bytes(written);
        (req.progress)(written, total.max(written));
        if total > 0 && written < total {
            return Err(FetchError::Truncated {
                expected: total,
                actual: written,
            });
        }
        Ok(written)
    }
}

/// 抓取 worker：领分块 → 取连接预算 → 抓取（带重试）→ 定位写 → 记日志。
fn worker_loop(job: &Arc<FileJob>, http: &Arc<dyn HttpAll>, limiter: &Arc<Limiter>, cancel: &Arc<AtomicBool>) {
    let mut rng = SysRng::new();
    loop {
        if job.finished.load(Ordering::SeqCst) || cancel.load(Ordering::Relaxed) {
            break;
        }
        let pos = job.next.fetch_add(1, Ordering::SeqCst);
        let Some(&idx) = job.pending.get(pos as usize) else {
            break;
        };
        let stop = || job.finished.load(Ordering::SeqCst) || cancel.load(Ordering::Relaxed);
        let Some(permit) = limiter.gate.acquire_until(stop) else {
            break;
        };
        let start = idx * tuning::CHUNK_SIZE;
        let end = (start + tuning::CHUNK_SIZE).min(job.total) - 1;
        match fetch_with_retry(job, http, limiter, start, end, &mut rng) {
            Ok(buf) => {
                if let Err(e) = write_all_at(&job.file, &buf, start) {
                    job.fail(e.into());
                    break;
                }
                // 数据落盘后才记日志（崩溃至多丢一块）。
                if let Some(journal) = job.journal.lock().expect("journal lock").as_mut() {
                    let _ = journal.write_all(&(idx as u32).to_le_bytes());
                    let _ = journal.flush();
                }
                if job.remaining.fetch_sub(1, Ordering::SeqCst) == 1 && !job.failed.load(Ordering::SeqCst)
                {
                    job.succeed(job.total);
                }
            }
            Err(e) => {
                job.fail(e);
                break;
            }
        }
        drop(permit);
    }
}

/// 抓一个分块（带重试）；连接许可（permit）跨重试持有（无暂停语义）。
fn fetch_with_retry(
    job: &Arc<FileJob>,
    http: &Arc<dyn HttpAll>,
    limiter: &Arc<Limiter>,
    start: u64,
    end: u64,
    rng: &mut SysRng,
) -> Result<Vec<u8>, FetchError> {
    let mut attempt = 0u32;
    loop {
        if job.finished.load(Ordering::SeqCst) {
            return Err(FetchError::Io("cancelled".into()));
        }
        let mut counted = 0u64;
        let result = fetch_range_once(job, http, limiter, start, end, &mut counted);
        match result {
            Ok(buf) => return Ok(buf),
            Err(e) => {
                job.sub_progress(counted);
                job.report_now();
                if !e.is_retryable() || attempt >= tuning::MAX_RETRIES {
                    return Err(e);
                }
                if e.signals_congestion() {
                    limiter.report_error();
                }
                reprise_net::log::get_logger("netease").debug(&format!(
                    "chunk {start}-{end} failed ({e}); retry {}",
                    attempt + 1
                ));
                std::thread::sleep(backoff(attempt, rng));
                attempt += 1;
            }
        }
    }
}

/// 抓一个分块一次。
fn fetch_range_once(
    job: &Arc<FileJob>,
    http: &Arc<dyn HttpAll>,
    limiter: &Arc<Limiter>,
    start: u64,
    end: u64,
    counted: &mut u64,
) -> Result<Vec<u8>, FetchError> {
    let expected = end - start + 1;
    let mut headers = std::collections::BTreeMap::new();
    headers.insert(
        "User-Agent".into(),
        crate::sources::netease::client::USER_AGENT.into(),
    );
    let resp = http
        .get(&job.url, &headers, Some((start, expected)))
        .map_err(|e| FetchError::Network(e.to_string()))?;
    match resp.status {
        206 => {}
        200 if start == 0 && resp.body.len() as u64 == expected => {}
        200 => return Err(FetchError::RangeUnsupported),
        s @ (401 | 403) => return Err(FetchError::Forbidden(s)),
        s => return Err(FetchError::Status(s)),
    }
    if resp.body.len() as u64 != expected {
        return Err(FetchError::Truncated {
            expected,
            actual: resp.body.len() as u64,
        });
    }
    *counted += resp.body.len() as u64;
    limiter.add_bytes(resp.body.len() as u64);
    job.add_progress(resp.body.len() as u64);
    Ok(resp.body)
}

// ---------------------------------------------------------------------------
// 完整性校验（大小 + MD5）
// ---------------------------------------------------------------------------

/// 校验成品文件的大小，以及服务端公布 MD5 时的 MD5。
pub fn verify_file(path: &Path, expected_size: u64, md5: Option<&str>) -> Result<(), String> {
    let len = std::fs::metadata(path)
        .map_err(|e| format!("cannot read file: {e}"))?
        .len();
    if expected_size > 0 && len != expected_size {
        return Err(format!("file size mismatch (expected {expected_size}, got {len})"));
    }
    if let Some(expected) = md5.filter(|m| m.len() == 32) {
        let mut data =
            std::fs::read(path).map_err(|e| format!("failed to read file: {e}"))?;
        let digest = reprise_crypto::md5::md5(&data);
        data.clear();
        let actual: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        if !actual.eq_ignore_ascii_case(expected) {
            return Err("file verification failed (MD5 mismatch); please retry".into());
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// URL 解析器（批量 + 短缓存 + 限流退避）
// ---------------------------------------------------------------------------

/// 曲目 id → 下载 URL 的解析器，带短生命周期缓存。
pub struct UrlResolver {
    api: NeteaseClient,
    cache: Mutex<HashMap<(u64, Level), (Instant, SongUrl)>>,
    /// 串行化查询：给 API 节流，并等待后有机会命中缓存。
    lock: Mutex<()>,
}

impl UrlResolver {
    pub fn new(api: NeteaseClient) -> Self {
        Self {
            api,
            cache: Mutex::new(HashMap::new()),
            lock: Mutex::new(()),
        }
    }

    fn cached(&self, level: Level, id: u64) -> Option<SongUrl> {
        let cache = self.cache.lock().expect("cache lock");
        cache
            .get(&(id, level))
            .filter(|(at, _)| at.elapsed() < tuning::URL_CACHE_TTL)
            .map(|(_, u)| u.clone())
    }

    /// `id` 的 URL；同一请求顺带解析 `upcoming` 中至多 `URL_BATCH - 1` 个 id，
    /// 使后续曲目由缓存服务。
    pub fn resolve(
        &self,
        level: Level,
        id: u64,
        upcoming: &[u64],
        fresh: bool,
    ) -> std::result::Result<SongUrl, ApiError> {
        if !fresh {
            if let Some(u) = self.cached(level, id) {
                return Ok(u);
            }
        }
        let _guard = self.lock.lock().expect("resolver lock");
        if !fresh {
            if let Some(u) = self.cached(level, id) {
                return Ok(u);
            }
        }

        let mut ids = vec![id];
        ids.extend(
            upcoming
                .iter()
                .copied()
                .filter(|i| *i != id && self.cached(level, *i).is_none())
                .take(tuning::URL_BATCH.saturating_sub(1)),
        );

        let results = self.lookup_with_backoff(&ids, level)?;
        let now = Instant::now();
        let mut wanted = None;
        {
            let mut cache = self.cache.lock().expect("cache lock");
            for u in results {
                if u.id == id {
                    wanted = Some(u.clone());
                }
                if u.is_usable() {
                    cache.insert((u.id, level), (now, u));
                }
            }
            cache.retain(|_, (at, _)| at.elapsed() < tuning::URL_CACHE_TTL);
        }
        Ok(wanted.unwrap_or(SongUrl {
            id,
            ..SongUrl::default()
        }))
    }

    fn lookup_with_backoff(
        &self,
        ids: &[u64],
        level: Level,
    ) -> std::result::Result<Vec<SongUrl>, ApiError> {
        let mut delay = Duration::from_secs(3);
        for attempt in 0..tuning::API_THROTTLE_RETRIES {
            match self.api.song_urls(ids, level) {
                Err(e) if e.is_throttled() && attempt + 1 < tuning::API_THROTTLE_RETRIES => {
                    reprise_net::log::get_logger("netease").warn(&format!(
                        "URL lookup throttled ({e}); waiting {delay:?}"
                    ));
                    std::thread::sleep(delay);
                    delay *= 2;
                }
                other => return other,
            }
        }
        Err(ApiError::Decode("url lookup exhausted retries".into()))
    }
}

// ---------------------------------------------------------------------------
// 引擎编排（每曲：解析 → 下载 → 校验 → 打标）
// ---------------------------------------------------------------------------

/// 失败种类（影响 CLI 提示与退出码）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailKind {
    Network,
    VipRequired,
    Quality,
    Disk,
    Other,
}

#[derive(Debug)]
pub enum TrackError {
    /// 用户取消。
    Cancelled,
    /// 已存在（跳过）。
    Skipped(PathBuf),
    Failed { kind: FailKind, message: String },
}

impl fmt::Display for TrackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TrackError::Cancelled => write!(f, "cancelled"),
            TrackError::Skipped(p) => write!(f, "skipped (exists): {}", p.display()),
            TrackError::Failed { message, .. } => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for TrackError {}

impl TrackError {
    fn failed(kind: FailKind, message: impl Into<String>) -> Self {
        TrackError::Failed {
            kind,
            message: message.into(),
        }
    }
}

/// 引擎选项。
#[derive(Debug, Clone)]
pub struct EngineOptions {
    /// 请求音质（服务端按账号供给至多此档）。
    pub level: Level,
    /// 输出目录。
    pub out_dir: PathBuf,
    /// 覆盖已存在文件（否则跳过）。
    pub overwrite: bool,
    /// 嵌入封面。
    pub embed_cover: bool,
    /// 写 .lrc 歌词旁路文件。
    pub write_lyrics: bool,
    /// 允许低于请求的音质（否则报错）。
    pub allow_lower_quality: bool,
    /// ⑥ codec/音质回退优先级（降序，如 `[Lossless, Exhigh, Higher]`）。
    ///
    /// 非空时逐个尝试、取第一个可用的；空（缺省）时只试 [`level`](Self::level)
    /// 并严格校验（低于请求报错，除非 [`allow_lower_quality`](Self::allow_lower_quality)）。
    pub quality_priority: Vec<Level>,
    /// 文件名模板（M5⑤；缺省 `{:02} - {title}`）。复用 `reprise-net::urls` 渲染。
    pub name_template: Option<String>,
    /// 目录模板（M5⑤；缺省专辑名）。复用 `reprise-net::urls` 渲染。
    pub dir_template: Option<String>,
    /// 取流来源：官方 eapi 或 GD Studio 公共解析 API（未登录默认，见 [`ResolveSource`]）。
    pub resolve_source: ResolveSource,
}

impl Default for EngineOptions {
    fn default() -> Self {
        Self {
            level: Level::Exhigh,
            out_dir: PathBuf::from("downloads"),
            overwrite: false,
            embed_cover: true,
            write_lyrics: true,
            allow_lower_quality: false,
            quality_priority: Vec::new(),
            name_template: None,
            dir_template: None,
            resolve_source: ResolveSource::Official,
        }
    }
}

/// 单曲下载结果。
#[derive(Debug, Clone)]
pub struct TrackResult {
    pub id: u64,
    pub path: PathBuf,
    pub bytes: u64,
    /// 实际落盘音质（服务端实供，可能低于请求）。
    pub level: String,
    pub warnings: Vec<String>,
}

/// 下载引擎：API 客户端 + 抓取器 + URL 解析器。
pub struct Engine {
    api: NeteaseClient,
    fetcher: Fetcher,
    resolver: UrlResolver,
    /// GD Studio 公共解析（免登录取流；仅 `ResolveSource::GdStudio` 时使用）。
    gd: GdStudioClient,
    limiter: Arc<Limiter>,
}

impl Engine {
    pub fn new(api: NeteaseClient, http: Arc<dyn HttpAll>) -> Self {
        let limiter = Limiter::new();
        let fetcher = Fetcher::new(http.clone(), limiter.clone());
        let resolver = UrlResolver::new(api.clone());
        let gd = GdStudioClient::new(http);
        Self {
            api,
            fetcher,
            resolver,
            gd,
            limiter,
        }
    }

    pub fn limiter(&self) -> &Arc<Limiter> {
        &self.limiter
    }

    /// 启动/停止 AIMD 控制器（批量下载期间保持启动）。
    pub fn start_controller(&self) {
        self.limiter.start_controller();
    }
    pub fn stop_controller(&self) {
        self.limiter.stop_controller();
    }

    /// 解析曲目下载 URL。
    ///
    /// `GdStudio`：只走 GD Studio 公共解析 API（互斥，不混用账号权益），
    /// 失败/无源直接报错并提示切换到登录源；`Official`：流式端点 → 下载端点兜底 →
    /// VIP/版权/音质判定（原逻辑）。
    fn resolve_song(
        &self,
        track: &Track,
        level: Level,
        upcoming: &[u64],
        fresh: bool,
        source: ResolveSource,
    ) -> Result<SongUrl, TrackError> {
        if source == ResolveSource::GdStudio {
            return match self.gd.resolve(track.id, level) {
                Ok(Some(song)) if song.is_usable() => Ok(song),
                Ok(_) => Err(TrackError::failed(
                    FailKind::Network,
                    format!(
                        "GD Studio API returned no audio source for track {} (try the login source)",
                        track.id
                    ),
                )),
                Err(e) => Err(TrackError::failed(
                    FailKind::Network,
                    format!("GD Studio API request failed: {e}"),
                )),
            };
        }
        let mut song = self
            .resolver
            .resolve(level, track.id, upcoming, fresh)
            .map_err(|e| TrackError::failed(FailKind::Network, format!("failed to fetch download URL: {e}")))?;
        if !song.is_usable() {
            // 客户端专用下载端点在流式端点只给试听时有时能成功。
            if let Ok(Some(d)) = self.api.download_url(track.id, level) {
                if d.is_usable() {
                    song = d;
                }
            }
        }
        if !song.is_usable() {
            let logged_in = self.api.is_logged_in();
            return Err(if song.is_trial
                || track.availability() == Availability::VipRequired
                || track.is_vip_only()
            {
                let hint = if logged_in { "VIP membership required" } else { "login required (VIP track)" };
                TrackError::failed(FailKind::VipRequired, hint)
            } else if track.availability() == Availability::PurchaseRequired {
                TrackError::failed(FailKind::VipRequired, "requires separate purchase")
            } else {
                TrackError::failed(
                    FailKind::Network,
                    format!("no available source (unlicensed or removed, code {})", song.code),
                )
            });
        }
        Ok(song)
    }

    /// 下载单曲：解析 → 命名 → 分块下载（续传）→ 校验（失败重下一次）→ 改名 → 打标。
    pub fn download_track(
        &self,
        track: &Track,
        opts: &EngineOptions,
        progress: ProgressFn,
    ) -> Result<TrackResult, TrackError> {
        // 目录与文件名：显式模板 → 复用 urls.rs 渲染；缺省 → M4 硬编码命名。
        let fields = template_fields(track);
        let album_dir = match opts.dir_template.as_deref() {
            // 空模板：单曲任务平铺在输出目录。
            Some("") => opts.out_dir.clone(),
            Some(tmpl) => match crate::sources::naming::render_dir(&fields, tmpl) {
                Ok(rel) if !rel.is_empty() => opts.out_dir.join(rel),
                _ => opts.out_dir.join(sanitize_filename(&track.album.name, 150)),
            },
            None => opts.out_dir.join(sanitize_filename(&track.album.name, 150)),
        };

        // 已存在 → 跳过。
        if !opts.overwrite {
            if let Some(existing) = self.find_existing_track(&album_dir, track) {
                return Err(TrackError::Skipped(existing));
            }
        }

        let upcoming: Vec<u64> = Vec::new(); // M4：逐曲解析，无前瞻批。
        // ⑥ codec/音质回退：按优先级逐个尝试，取第一个可用的。
        // 缺省（无优先级）只试请求音质并严格校验；优先级列表视为显式回退意图。
        let candidates: Vec<Level> = if opts.quality_priority.is_empty() {
            vec![opts.level]
        } else {
            opts.quality_priority.clone()
        };
        let mut song = None;
        let mut last_err = None;
        for &lvl in &candidates {
            match self.resolve_song(track, lvl, &upcoming, false, opts.resolve_source) {
                Ok(s) => {
                    song = Some(s);
                    break;
                }
                Err(e) => last_err = Some(e),
            }
        }
        let mut song = match song {
            Some(s) => s,
            None => {
                return Err(last_err
                    .unwrap_or_else(|| TrackError::failed(FailKind::Network, "no available source")))
            }
        };
        let ext = pick_extension(&song);
        let level = song
            .level
            .clone()
            .unwrap_or_else(|| opts.level.as_str().to_owned());
        // 音质门槛：仅单音质模式严格校验；优先级列表模式取第一个可用项。
        if opts.quality_priority.is_empty()
            && !opts.allow_lower_quality
            && song
                .level
                .as_deref()
                .and_then(Level::parse)
                .is_some_and(|actual| actual < opts.level)
        {
            return Err(TrackError::failed(
                FailKind::Quality,
                format!(
                    "quality \"{}\" not available; best is \"{}\"",
                    opts.level.label(),
                    song.level.as_deref().and_then(Level::parse).map(|l| l.label()).unwrap_or("?")
                ),
            ));
        }

        let file_name = match opts.name_template.as_deref() {
            Some(tmpl) => crate::sources::naming::render_name(&fields, tmpl, &ext)
                .map_err(|e| TrackError::failed(FailKind::Other, format!("naming template render failed: {e}")))?,
            None => format!(
                "{:02} - {}.{ext}",
                track.track_no,
                sanitize_filename(&track.name, 150)
            ),
        };
        let final_path = album_dir.join(&file_name);
        let part_path = album_dir.join(format!("{file_name}.part"));

        // 续传键：曲目 id + MD5。
        let resume_key = format!("{}:{}", track.id, song.md5.as_deref().unwrap_or_default());
        let mut reuse = has_resume_data(&part_path);
        let bytes = loop {
            let result = self.fetcher.download(FetchRequest {
                url: song.url.clone().expect("usable song has a url"),
                // GD 的 size 来自第三方（可能不一致）：不当作分块总长，让 Fetcher 自行探测。
                size_hint: (opts.resolve_source == ResolveSource::Official && song.size > 0)
                    .then_some(song.size),
                dest: part_path.clone(),
                progress: progress.clone(),
                resume: Some(Resume {
                    key: resume_key.clone(),
                    reuse,
                }),
            });
            match result {
                Ok(n) => {
                    // 校验：大小 + MD5。GD 无 MD5 且 size 来自第三方，跳过严格校验。
                    let (expect_size, expect_md5) = match opts.resolve_source {
                        ResolveSource::Official => (song.size, song.md5.as_deref()),
                        ResolveSource::GdStudio => (0, None),
                    };
                    match verify_file(&part_path, expect_size, expect_md5) {
                        Ok(()) => break n,
                        Err(msg) => {
                            discard_partial(&part_path);
                            if reuse {
                                reprise_net::log::get_logger("netease").warn(&format!(
                                    "{} did not verify after a resume ({msg}); downloading it again",
                                    track.id
                                ));
                                reuse = false;
                                continue;
                            }
                            return Err(TrackError::failed(FailKind::Network, msg));
                        }
                    }
                }
                Err(FetchError::Forbidden(_)) => {
                    // 链接在排队期间过期：取新链接重试一次。
                    song = self.resolve_song(track, opts.level, &upcoming, true, opts.resolve_source)?;
                    continue;
                }
                Err(FetchError::Io(e)) => {
                    return Err(TrackError::failed(FailKind::Disk, format!("disk error: {e}")));
                }
                Err(e) => {
                    return Err(TrackError::failed(
                        FailKind::Network,
                        format!("download failed: {e}"),
                    ));
                }
            }
        };

        // 改名 part → 成品。
        std::fs::rename(&part_path, &final_path)
            .map_err(|e| TrackError::failed(FailKind::Disk, format!("rename failed: {e}")))?;

        // 打标（封面 + 歌词旁路）；失败仅告警不阻断。
        let mut warnings = Vec::new();
        if opts.embed_cover || opts.write_lyrics {
            let tags = crate::sources::netease::tagging::TrackTags::from_track(track, &level);
            let cover = if opts.embed_cover {
                track
                    .album
                    .pic_url
                    .as_deref()
                    .and_then(|u| self.fetch_image(u).ok())
            } else {
                None
            };
            let lyrics_doc = if opts.write_lyrics {
                self.api.lyrics(track.id).ok()
            } else {
                None
            };
            let lyrics = lyrics_doc.as_ref().and_then(|l| l.lrc.clone());
            if let Some(yrc) = lyrics_doc
                .as_ref()
                .and_then(|l| l.word_by_word.as_deref())
                .filter(|text| !text.trim().is_empty())
            {
                let sidecar = final_path.with_extension("yrc");
                if let Err(e) = std::fs::write(&sidecar, yrc) {
                    warnings.push(format!("write yrc failed: {e}"));
                }
            }
            let stem = final_path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or("");
            if !stem.is_empty() {
                let dir = final_path.parent().unwrap_or_else(|| std::path::Path::new(""));
                if let Some(translation) = lyrics_doc
                    .as_ref()
                    .and_then(|l| l.translation.as_deref())
                    .filter(|text| !text.trim().is_empty())
                {
                    let _ = std::fs::write(
                        dir.join(format!("{stem}.translation.lrc")),
                        translation,
                    );
                }
                if let Some(romaji) = lyrics_doc
                    .as_ref()
                    .and_then(|l| l.romaji.as_deref())
                    .filter(|text| !text.trim().is_empty())
                {
                    let _ = std::fs::write(dir.join(format!("{stem}.romaji.lrc")), romaji);
                }
            }
            let cover_mime = track
                .album
                .pic_url
                .as_deref()
                .map(crate::sources::netease::tagging::cover_mime_from_url)
                .unwrap_or("image/jpeg");
            if let Err(e) = crate::sources::netease::tagging::tag_audio_file(
                &final_path,
                &tags,
                cover.as_deref(),
                cover_mime,
                lyrics.as_deref(),
            ) {
                warnings.push(format!("tagging failed: {e}"));
            }
        }

        Ok(TrackResult {
            id: track.id,
            path: final_path,
            bytes,
            level,
            warnings,
        })
    }

    /// 批量下载（逐曲；M4 不做跨曲前瞻管线）。
    pub fn download_collection(
        &self,
        tracks: &[Track],
        opts: &EngineOptions,
        progress: ProgressFn,
    ) -> (Vec<TrackResult>, Vec<TrackError>) {
        let mut done = Vec::new();
        let mut failed = Vec::new();
        for track in tracks {
            match self.download_track(track, opts, progress.clone()) {
                Ok(result) => done.push(result),
                Err(e) => failed.push(e),
            }
        }
        (done, failed)
    }

    fn find_existing_track(&self, album_dir: &Path, track: &Track) -> Option<PathBuf> {
        let title = sanitize_filename(&track.name, 150);
        let base = format!("{:02} - {title}", track.track_no);
        for ext in AUDIO_EXTENSIONS {
            let candidate = album_dir.join(format!("{base}.{ext}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        None
    }

    fn fetch_image(&self, url: &str) -> Result<Vec<u8>, ApiError> {
        let mut headers = std::collections::BTreeMap::new();
        headers.insert(
            "User-Agent".into(),
            crate::sources::netease::client::USER_AGENT.into(),
        );
        // 封面经 HttpGet（trait 对象）拉取。
        let http: Arc<dyn HttpAll> = self.fetcher_http();
        let resp = http
            .get(url, &headers, None)
            .map_err(|e| ApiError::Http(e.to_string()))?;
        if resp.status != 200 {
            return Err(ApiError::Http(format!("fetch image HTTP {}", resp.status)));
        }
        Ok(resp.body)
    }

    fn fetcher_http(&self) -> Arc<dyn HttpAll> {
        // 借出 Fetcher 持有的 http（Arc 克隆廉价）。
        self.fetcher.http.clone()
    }
}

/// 由 song.kind / URL 推断扩展名。
fn pick_extension(song: &SongUrl) -> String {
    if let Some(k) = song
        .kind
        .as_deref()
        .filter(|k| !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric()))
    {
        return k.to_ascii_lowercase();
    }
    song.url
        .as_deref()
        .and_then(|u| u.split('?').next())
        .and_then(|p| p.rsplit('.').next())
        .filter(|e| AUDIO_EXTENSIONS.contains(e))
        .unwrap_or("mp3")
        .to_owned()
}

/// 曲目 → 命名模板字段（M5⑤）。
fn template_fields(track: &Track) -> crate::sources::naming::TemplateFields {
    let year = track
        .publish_time_ms
        .filter(|ms| *ms > 0)
        .and_then(|ms| {
            let days = ms / 1000 / 86_400;
            let (y, _, _) = crate::sources::netease::tagging::civil_from_days(days);
            (1970..=2100).contains(&y).then(|| y.to_string())
        });
    crate::sources::naming::TemplateFields {
        title: track.name.clone(),
        artist: track.artist_names("、"),
        album: track.album.name.clone(),
        album_artist: None,
        track_number: (track.track_no > 0).then_some(track.track_no as i64),
        track_total: None,
        disc_number: track.disc.parse::<i64>().ok(),
        disc_total: None,
        year,
        genre: None,
        id: Some(track.id.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 对模型网络跑 `windows` 个窗口。
    fn simulate(
        model: impl Fn(usize, usize) -> f64,
        windows: usize,
        params: PolicyParams,
    ) -> Vec<usize> {
        let mut policy = Policy::new(params);
        let mut trace = Vec::new();
        for i in 0..windows {
            let limit = policy.limit();
            let w = Window {
                throughput: model(limit, i),
                errors: 0,
                avg_in_flight: limit as f64,
            };
            policy.on_window(w);
            trace.push(policy.limit());
        }
        trace
    }

    const MIB: f64 = 1_048_576.0;

    #[test]
    fn climbs_until_link_is_saturated_then_settles() {
        // 每连接 1 MiB/s，链路顶 5 MiB/s。
        let trace = simulate(|n, _| (n as f64).min(5.0) * MIB, 40, PolicyParams::default());
        let settled = *trace.last().unwrap();
        assert!((5..=6).contains(&settled), "settled at {settled}: {trace:?}");
        assert!(trace.iter().all(|&l| l <= 8));
    }

    #[test]
    fn climbs_on_a_fat_pipe_until_relative_gain_drops_below_threshold() {
        // 完美线性扩展：第 n 个连接加 1/n。15% 阈值下停在 7（1/7 = 14.3%）。
        let trace = simulate(|n, _| n as f64 * 3.0 * MIB, 40, PolicyParams::default());
        let settled = *trace.last().unwrap();
        assert!((6..=8).contains(&settled), "settled at {settled}: {trace:?}");
    }

    #[test]
    fn never_exceeds_max() {
        let p = PolicyParams {
            gain: 0.0,
            ..PolicyParams::default()
        };
        let trace = simulate(|n, _| n as f64 * 3.0 * MIB, 40, p);
        assert!(trace.iter().all(|&l| l <= 8), "{trace:?}");
        assert_eq!(*trace.last().unwrap(), 8);
    }

    #[test]
    fn backs_off_on_errors_and_never_drops_below_min() {
        let mut policy = Policy::new(PolicyParams::default());
        for _ in 0..10 {
            policy.on_window(Window {
                throughput: 2.0 * MIB,
                errors: 3,
                avg_in_flight: 2.0,
            });
        }
        assert_eq!(policy.limit(), 1);
    }

    #[test]
    fn halves_on_throughput_collapse() {
        let p = PolicyParams {
            initial: 8,
            ..PolicyParams::default()
        };
        let mut policy = Policy::new(p);
        // 建立参考值，然后崩塌。
        policy.on_window(Window {
            throughput: 8.0 * MIB,
            errors: 0,
            avg_in_flight: 8.0,
        });
        let d = policy.on_window(Window {
            throughput: 2.0 * MIB,
            errors: 0,
            avg_in_flight: 8.0,
        });
        assert_eq!(d, Decision::BackedOff);
        assert_eq!(policy.limit(), 4);
    }

    #[test]
    fn follows_a_bandwidth_change() {
        // 3 MiB/s 链路，30 个窗口后跳到 7 MiB/s。
        let model = |n: usize, i: usize| (n as f64).min(if i < 30 { 3.0 } else { 7.0 }) * MIB;
        let trace = simulate(model, 120, PolicyParams::default());
        assert!(trace[29] <= 4, "before the change: {}", trace[29]);
        assert!(
            *trace.last().unwrap() >= 6,
            "after the change: {:?}",
            &trace[30..]
        );
    }

    #[test]
    fn idle_windows_do_not_change_anything() {
        let mut policy = Policy::new(PolicyParams::default());
        let d = policy.on_window(Window {
            throughput: 0.0,
            errors: 0,
            avg_in_flight: 0.0,
        });
        assert_eq!(d, Decision::Idle);
        assert_eq!(policy.limit(), 2);
    }

    #[test]
    fn gate_capacity_can_shrink_and_grow() {
        let gate = Gate::new(2);
        let a = gate.acquire();
        let b = gate.acquire();
        assert!(gate.try_acquire().is_none());
        gate.set_capacity(1);
        drop(a);
        assert!(
            gate.try_acquire().is_none(),
            "still one holder over the reduced capacity"
        );
        drop(b);
        let c = gate.try_acquire().expect("capacity 1 free again");
        gate.set_capacity(3);
        assert!(gate.try_acquire().is_some());
        drop(c);
    }

    #[test]
    fn gate_acquire_until_respects_stop() {
        let gate = Gate::new(1);
        let _held = gate.acquire();
        // 无槽位且 stop → 立即 None。
        assert!(gate.acquire_until(|| true).is_none());
        // 释放后可得。
        drop(_held);
        assert!(gate.acquire_until(|| false).is_some());
    }

    #[test]
    fn verify_detects_size_and_hash_problems() {
        let dir = std::env::temp_dir().join(format!("netease-verify-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("f.bin");
        std::fs::write(&p, b"abc").unwrap();
        assert!(verify_file(&p, 3, Some("900150983cd24fb0d6963f7d28e17f72")).is_ok());
        assert!(verify_file(&p, 4, None).unwrap_err().contains("size mismatch"));
        assert!(verify_file(&p, 3, Some("00000000000000000000000000000000"))
            .unwrap_err()
            .contains("MD5"));
        assert!(verify_file(&p, 0, None).is_ok());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn pick_extension_prefers_kind_then_url() {
        let s = SongUrl {
            id: 1,
            kind: Some("FLAC".into()),
            ..SongUrl::default()
        };
        assert_eq!(pick_extension(&s), "flac");
        let s = SongUrl {
            id: 1,
            url: Some("https://x/a.m4a?token=1".into()),
            ..SongUrl::default()
        };
        assert_eq!(pick_extension(&s), "m4a");
        let s = SongUrl {
            id: 1,
            url: Some("https://x/stream?x=1".into()),
            ..SongUrl::default()
        };
        assert_eq!(pick_extension(&s), "mp3");
    }

    #[test]
    fn piece_len_last_chunk_shorter() {
        let total = 512 * 1024 + 100;
        assert_eq!(piece_len(0, total), 512 * 1024);
        assert_eq!(piece_len(1, total), 100);
        // 不足一块时只有一块。
        assert_eq!(piece_len(0, 1000), 1000);
    }

    #[test]
    fn journal_roundtrip() {
        let dir = std::env::temp_dir().join(format!("netease-journal-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let part = dir.join("x.part");
        let header = journal_header("9:abc", 1000);
        // 写日志：分块 0、2 完成。
        std::fs::write(journal_path(&part), [header.as_bytes(), &[0u8, 0, 0, 0], &[2u8, 0, 0, 0]].concat()).unwrap();
        let (done, valid) = read_journal(&journal_path(&part), &header, 2).unwrap();
        assert_eq!(valid as usize, header.len() + 8);
        assert!(done[0] && !done[1]);
        // 半写记录被忽略（其前面的整记录仍有效）。
        std::fs::write(journal_path(&part), [header.as_bytes(), &[0u8, 0, 0, 0], &[1]].concat()).unwrap();
        let (done2, valid2) = read_journal(&journal_path(&part), &header, 2).unwrap();
        assert!(done2[0], "完整记录在残记录之前仍有效");
        assert_eq!(valid2 as usize, header.len() + 4);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn limiter_controller_runs_and_stops() {
        let limiter = Limiter::new();
        limiter.start_controller();
        limiter.add_bytes(1024);
        std::thread::sleep(Duration::from_millis(300));
        limiter.stop_controller();
        // 停止后快照仍可读。
        let _ = limiter.snapshot();
    }
}