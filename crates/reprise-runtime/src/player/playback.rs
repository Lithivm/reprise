use std::{
    collections::VecDeque,
    io,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering},
        Arc, Condvar, Mutex,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use rtrb::{Consumer, Producer, RingBuffer};

use crate::library::replaygain::{
    compute_playback_gain, read_replaygain_tags, ReplayGainMode, ReplayGainSettings,
    ReplayGainTagValues,
};

use super::{
    controls::QueueOrder, eq::{EqConfig, EqRuntime}, OutputPath, OutputPreference, QueueTrack,
    RenderStream, SampleKind, Samples, TrackDecoder,
};

type Frame = [u8; 32];
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Clone, Default)]
pub struct PlaybackSnapshot {
    pub generation: u64,
    /// 每次选定曲目自增（含自动换轨/重播）：GUI 播放统计据此识别换轨。
    pub tracks_started: u64,
    pub active: bool,
    pub track_index: usize,
    pub decode_error: bool,
    pub volume: u8,
    pub position: u64,
    pub duration: Option<u64>,
    pub underruns: u64,
    pub mmcss_registered: bool,
    pub output: Option<OutputPath>,
    pub error: Option<String>,
    pub finished: bool,
    /// Current effective ReplayGain in dB for the track being decoded.
    pub replaygain_gain_db: Option<f64>,
    /// Slots currently held in the PCM ring buffer.
    pub ring_filled: u64,
    /// Total slots in the PCM ring buffer.
    pub ring_capacity: u64,
    /// Prefill target (three device buffers); 100% monitor reference.
    pub ring_target: u64,
    /// 已生效的原地 seek 次数（render 每处理完一次请求递增）；上层用它判断
    /// seek 是否落地，落地前保持显示目标位置，避免进度条先跳回旧位置。
    pub seek_applied: u64,
    /// Smoothed audible output energy (0..=1) for visual reactivity.
    pub output_energy: f32,
}

#[derive(Default)]
struct Status {
    details: Mutex<PlaybackSnapshot>,
    boundaries: Mutex<Vec<TrackBoundary>>,
    position: AtomicU64,
    underruns: AtomicU64,
    cancel: AtomicBool,
    decode_interrupted: AtomicBool,
    seek: (Mutex<SeekControl>, Condvar),
    volume: AtomicU8,
    applied_volume: AtomicU8,
    active: AtomicBool,
    replaygain_mode: AtomicU8,
    replaygain_preamp_bits: AtomicU64,
    replaygain_prevent_clipping: AtomicBool,
    downmix: AtomicBool,
    gain_db_bits: AtomicU64,
    /// 无缝衔接开关（SP-ENG-08）：关闭或 fade>0 时轨间走重协商路径。
    gapless: AtomicBool,
    /// 淡入淡出时长（毫秒，0=禁用）：每轨轨头淡入 + 轨尾淡出。
    fade_ms: AtomicU32,
    /// 本流是否实际应用了包络（decode 线程写入，render 同步到 OutputPath）。
    fade_active: AtomicBool,
    /// 参数 EQ 配置（decode 线程读取；rev 递增触发双链交叉淡变）。
    eq_config: Mutex<EqConfig>,
    eq_rev: AtomicU64,
    /// 本流是否实际应用了 EQ（decode 线程写入，render 同步到 OutputPath）。
    eq_active: AtomicBool,
    ring_filled: AtomicU64,
    ring_capacity: AtomicU64,
    ring_target: AtomicU64,
    seek_applied: AtomicU64,
    output_energy_bits: std::sync::atomic::AtomicU32,
}

#[derive(Default)]
struct SeekControl {
    /// 外部最新 seek 请求（后来者覆盖前者）。
    request: Option<u64>,
    /// render 交给 decode 的目标帧。
    target: Option<u64>,
    /// 0=正常，1=解码暂停，2=解码器定位，3=定位完成，4=解码已停稳。
    phase: u8,
}

impl Status {
    fn set_replaygain(&self, settings: ReplayGainSettings) {
        let mode = match settings.mode {
            ReplayGainMode::Off => 0,
            ReplayGainMode::Track => 1,
            ReplayGainMode::Album => 2,
        };
        self.replaygain_mode.store(mode, Ordering::Relaxed);
        self.replaygain_preamp_bits
            .store(settings.preamp_db.to_bits(), Ordering::Relaxed);
        self.replaygain_prevent_clipping
            .store(settings.prevent_clipping, Ordering::Relaxed);
    }

    fn replaygain_settings(&self) -> ReplayGainSettings {
        let mode = match self.replaygain_mode.load(Ordering::Relaxed) {
            1 => ReplayGainMode::Track,
            2 => ReplayGainMode::Album,
            _ => ReplayGainMode::Off,
        };
        ReplayGainSettings {
            mode,
            preamp_db: f64::from_bits(self.replaygain_preamp_bits.load(Ordering::Relaxed)),
            prevent_clipping: self.replaygain_prevent_clipping.load(Ordering::Relaxed),
        }
    }

    fn set_downmix(&self, enabled: bool) {
        self.downmix.store(enabled, Ordering::Relaxed);
    }

    fn set_gapless(&self, enabled: bool) {
        self.gapless.store(enabled, Ordering::Relaxed);
    }

    fn set_fade_ms(&self, ms: u32) {
        self.fade_ms.store(ms, Ordering::Relaxed);
    }

    fn set_eq(&self, config: EqConfig) {
        let mut current = self.eq_config.lock().unwrap();
        if *current != config {
            *current = config;
            drop(current);
            self.eq_rev.fetch_add(1, Ordering::Release);
        }
    }

    /// (当前配置，配置修订号)。
    fn eq_config(&self) -> (EqConfig, u64) {
        (
            self.eq_config.lock().unwrap().clone(),
            self.eq_rev.load(Ordering::Acquire),
        )
    }

    fn set_gain_db(&self, gain_db: Option<f64>) {
        self.gain_db_bits
            .store(gain_db.unwrap_or(f64::NAN).to_bits(), Ordering::Relaxed);
    }

    fn gain_db(&self) -> Option<f64> {
        let gain_db = f64::from_bits(self.gain_db_bits.load(Ordering::Relaxed));
        gain_db.is_finite().then_some(gain_db)
    }
}

struct TrackBoundary {
    index: usize,
    stream_frame: u64,
    duration: Option<u64>,
    source: super::SourceFormat,
}

#[link(name = "avrt")]
extern "system" {
    fn AvSetMmThreadCharacteristicsW(
        name: *const u16,
        task_index: *mut u32,
    ) -> *mut std::ffi::c_void;
    fn AvRevertMmThreadCharacteristics(handle: *mut std::ffi::c_void) -> i32;
}

struct Mmcss(*mut std::ffi::c_void);

impl Mmcss {
    fn enter() -> Option<Self> {
        let mut task_index = 0;
        for task in ["Pro Audio", "Audio"] {
            let name: Vec<_> = task.encode_utf16().chain([0]).collect();
            let handle = unsafe { AvSetMmThreadCharacteristicsW(name.as_ptr(), &mut task_index) };
            if !handle.is_null() {
                return Some(Self(handle));
            }
        }
        None
    }
}

impl Drop for Mmcss {
    fn drop(&mut self) {
        unsafe { AvRevertMmThreadCharacteristics(self.0) };
    }
}

pub struct Playback {
    status: Arc<Status>,
    thread: JoinHandle<()>,
}

impl Playback {
    pub fn start(
        path: PathBuf,
        endpoint: String,
        shared: bool,
        frame: u64,
        volume: u8,
    ) -> io::Result<Self> {
        Self::start_queue(
            [QueueTrack {
                path,
                title: String::new(),
            }]
            .into(),
            0,
            endpoint,
            shared.into(),
            frame,
            volume,
            QueueOrder::default(),
            ReplayGainSettings::default(),
            crate::player::DsdMode::default(),
            true,
            true,
            0,
        )
    }

    pub(super) fn start_queue(
        queue: Arc<[QueueTrack]>,
        index: usize,
        endpoint: String,
        preference: OutputPreference,
        frame: u64,
        volume: u8,
        order: QueueOrder,
        replaygain: ReplayGainSettings,
        dsd_mode: crate::player::DsdMode,
        downmix: bool,
        gapless: bool,
        fade_ms: u32,
    ) -> io::Result<Self> {
        let status = Arc::new(Status::default());
        status.details.lock().unwrap().track_index = index;
        status.position.store(frame, Ordering::Relaxed);
        status.volume.store(volume.min(100), Ordering::Relaxed);
        status
            .applied_volume
            .store(volume.min(100), Ordering::Relaxed);
        status.set_replaygain(replaygain);
        status.set_downmix(downmix);
        status.set_gapless(gapless);
        status.set_fade_ms(fade_ms);
        let worker_status = Arc::clone(&status);
        let thread = thread::Builder::new()
            .name("wasapi-render".into())
            .spawn(move || {
                let result = play(
                    &queue,
                    index,
                    &endpoint,
                    preference,
                    frame,
                    &order,
                    &worker_status,
                    dsd_mode,
                );
                let mut details = worker_status.details.lock().unwrap();
                details.decode_error = result
                    .as_ref()
                    .err()
                    .is_some_and(|error| error.is::<symphonia::core::errors::Error>());
                details.error = result.err().map(|error| error.to_string());
                details.finished = true;
            })?;
        Ok(Self { status, thread })
    }

    pub fn snapshot(&self) -> PlaybackSnapshot {
        let thread_finished = self.thread.is_finished();
        let mut snapshot = self.status.details.lock().unwrap().clone();
        let boundaries = self.status.boundaries.lock().unwrap();
        snapshot.position = self.status.position.load(Ordering::Relaxed);
        if let Some(track) = boundaries
            .iter()
            .rev()
            .find(|track| track.stream_frame <= snapshot.position)
        {
            snapshot.track_index = track.index;
            snapshot.position -= track.stream_frame;
            snapshot.duration = track.duration;
            if let Some(output) = &mut snapshot.output {
                output.source = track.source;
            }
        }
        snapshot.volume = self.status.applied_volume.load(Ordering::Relaxed);
        snapshot.active = self.status.active.load(Ordering::Acquire) && !snapshot.finished;
        snapshot.underruns = self.status.underruns.load(Ordering::Relaxed);
        let gain_db = f64::from_bits(self.status.gain_db_bits.load(Ordering::Relaxed));
        snapshot.replaygain_gain_db = gain_db.is_finite().then_some(gain_db);
        snapshot.output_energy =
            f32::from_bits(self.status.output_energy_bits.load(Ordering::Relaxed));
        snapshot.ring_filled = self.status.ring_filled.load(Ordering::Relaxed);
        snapshot.ring_capacity = self.status.ring_capacity.load(Ordering::Relaxed);
        snapshot.ring_target = self.status.ring_target.load(Ordering::Relaxed);
        snapshot.seek_applied = self.status.seek_applied.load(Ordering::Relaxed);
        if thread_finished && !snapshot.finished {
            snapshot.finished = true;
            snapshot.error = Some("播放线程意外退出".into());
        }
        snapshot
    }

    pub fn stop(&self) {
        self.status.cancel.store(true, Ordering::Relaxed);
    }

    /// 输出端点支持不重建流的原地 seek：清缓冲后从新位置续流，
    /// 避免 WASAPI 设备重新初始化/ASIO DSD 格式重启导致卡顿。返回是否接受原地 seek。
    pub fn seek_to(&self, frame: u64) -> bool {
        // 只要有活跃输出即可原地 seek：render 循环负责停流/清缓冲/续流；
        // 尚无输出（轨间重建中）时回退上层整体重建。
        let live = self
            .status
            .details
            .lock()
            .unwrap()
            .output
            .as_ref()
            .is_some();
        if !live {
            return false;
        }
        self.status.seek.0.lock().unwrap().request = Some(frame);
        true
    }

    /// 当前已生效的原地 seek 次数（供上层判断请求何时落地）。
    pub fn seek_applied(&self) -> u64 {
        self.status.seek_applied.load(Ordering::Relaxed)
    }

    pub fn set_volume(&self, volume: u8) {
        self.status.volume.store(volume.min(100), Ordering::Relaxed);
    }

    pub fn set_replaygain(&self, settings: ReplayGainSettings) {
        self.status.set_replaygain(settings);
    }

    pub fn set_downmix(&self, enabled: bool) {
        self.status.set_downmix(enabled);
    }

    pub fn set_gapless(&self, enabled: bool) {
        self.status.set_gapless(enabled);
    }

    pub fn set_fade_ms(&self, ms: u32) {
        self.status.set_fade_ms(ms);
    }

    /// 实时更新参数 EQ 配置（不重建流；切换走双链交叉淡变）。
    pub fn set_eq(&self, config: EqConfig) {
        self.status.set_eq(config);
    }

    pub fn shutdown(&self, timeout: Duration) -> bool {
        self.stop();
        let started = Instant::now();
        while !self.thread.is_finished() && started.elapsed() < timeout {
            thread::sleep(Duration::from_millis(2));
        }
        self.thread.is_finished()
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        self.stop();
    }
}

fn play(
    queue: &[QueueTrack],
    index: usize,
    endpoint: &str,
    preference: OutputPreference,
    frame: u64,
    order: &QueueOrder,
    status: &Status,
    dsd_mode: crate::player::DsdMode,
) -> Result<()> {
    let mut decoder = TrackDecoder::open_with_mode(&queue[index].path, dsd_mode)?;
    let start = if frame == 0 {
        0
    } else {
        decoder.seek_frame(frame)?
    };
    status.position.store(start, Ordering::Relaxed);
    if status.cancel.load(Ordering::Relaxed) {
        return Ok(());
    }
    let mut stream = RenderStream::open_with_preference(
        endpoint,
        decoder.source_format(),
        preference,
        status.downmix.load(Ordering::Relaxed),
    )?;
    status.boundaries.lock().unwrap().push(TrackBoundary {
        index,
        stream_frame: 0,
        duration: decoder.frame_count(),
        source: decoder.source_format(),
    });
    {
        let mut details = status.details.lock().unwrap();
        details.duration = decoder.frame_count();
        details.output = Some(stream.path().clone());
    }
    let scratch = vec![0; stream.capacity() * stream.block_align() * 3];
    let ring_capacity = stream.capacity() * 8;
    let ring_target = stream.capacity() * 3;
    let (producer, mut consumer) = RingBuffer::new(ring_capacity);
    status
        .ring_capacity
        .store(ring_capacity as u64, Ordering::Relaxed);
    status
        .ring_target
        .store(ring_target as u64, Ordering::Relaxed);
    status.set_gain_db(None);
    let done = AtomicBool::new(false);
    let stop_decode = AtomicBool::new(false);
    thread::scope(|scope| {
        let decode = scope.spawn(|| {
            let result = decode_queue(
                decoder,
                queue,
                index,
                start,
                producer,
                order,
                status,
                &stop_decode,
                dsd_mode,
            );
            done.store(true, Ordering::Release);
            result
        });
        let mmcss = Mmcss::enter();
        status.details.lock().unwrap().mmcss_registered = mmcss.is_some();
        let result = render(&mut stream, &mut consumer, scratch, start, &done, status);
        let stop = stream.stop();
        drop(mmcss);
        status.active.store(false, Ordering::Release);
        drop(stream);
        stop_decode.store(true, Ordering::Relaxed);
        let decoding = decode.join().map_err(|_| "解码线程意外退出")?;
        result?;
        stop?;
        Ok(decoding?)
    })
}

fn decode_queue(
    mut decoder: TrackDecoder,
    queue: &[QueueTrack],
    mut index: usize,
    mut position: u64,
    mut producer: Producer<Frame>,
    order: &QueueOrder,
    status: &Status,
    stop: &AtomicBool,
    dsd_mode: crate::player::DsdMode,
) -> symphonia::core::errors::Result<()> {
    let mut track_start = 0;
    let mut tags = read_replaygain_tags(&queue[index].path).unwrap_or_default();
    loop {
        if status.cancel.load(Ordering::Relaxed) || stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        let (lock, cv) = &status.seek;
        let mut control = lock.lock().unwrap();
        if control.phase == 1 {
            // render 已暂停 ASIO 并等待本线程退出 decode_frames；phase!=0 期间不会推送旧帧。
            control.phase = 4; // 已停稳，等待 render 清空缓冲
            cv.notify_all();
            while control.phase == 4
                && !status.cancel.load(Ordering::Relaxed)
                && !stop.load(Ordering::Relaxed)
            {
                control = cv.wait_timeout(control, Duration::from_millis(10)).unwrap().0;
            }
            if control.phase == 2 {
                let target = control.target.take().unwrap_or(0);
                drop(control);
                let actual = decoder.seek_frame(target)?;
                position = actual;
                track_start = actual;
                let source = decoder.source_format();
                let mut boundaries = status.boundaries.lock().unwrap();
                boundaries.clear();
                boundaries.push(TrackBoundary {
                    index,
                    stream_frame: 0,
                    duration: decoder.frame_count(),
                    source,
                });
                tags = read_replaygain_tags(&queue[index].path).unwrap_or_default();
                control = lock.lock().unwrap();
                control.phase = 3;
                cv.notify_all();
            }
            continue;
        }
        drop(control);
        position += decode_frames(&mut decoder, &mut producer, &tags, status, stop, position)?;
        if status.decode_interrupted.swap(false, Ordering::AcqRel)
            || lock.lock().unwrap().phase != 0
        {
            continue;
        }
        if status.cancel.load(Ordering::Relaxed) || stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        if position == track_start {
            return Err(symphonia::core::errors::Error::DecodeError(
                "曲目没有可播放的采样帧",
            ));
        }
        let Some(next_index) = order.next(index, queue.len()) else {
            return Ok(());
        };
        // fade 启用或 gapless 关闭：不无缝衔接（SP-EXT-01 与 gapless 互斥），
        // 结束当前流走上层重协商路径，轨头/轨尾包络自然遮掩切换。
        if !status.gapless.load(Ordering::Relaxed) || status.fade_ms.load(Ordering::Relaxed) > 0 {
            return Ok(());
        }
        index = next_index;
        let Ok(next) = TrackDecoder::open_with_mode(&queue[index].path, dsd_mode) else {
            return Ok(());
        };
        let source = next.source_format();
        let current = decoder.source_format();
        if source.signal != current.signal
            || !compatible_samples(source.samples, current.samples)
            || source.dop != current.dop
        {
            return Ok(());
        }
        let mut boundaries = status.boundaries.lock().unwrap();
        let consumed = status.position.load(Ordering::Relaxed);
        if let Some(index) = boundaries
            .iter()
            .rposition(|track| track.stream_frame <= consumed)
        {
            boundaries.drain(..index);
        }
        boundaries.push(TrackBoundary {
            index,
            stream_frame: position,
            duration: next.frame_count(),
            source,
        });
        track_start = position;
        tags = read_replaygain_tags(&queue[index].path).unwrap_or_default();
        decoder = next;
    }
}

fn compatible_samples(lhs: SampleKind, rhs: SampleKind) -> bool {
    lhs == rhs
        || matches!(
            (lhs, rhs),
            (SampleKind::Float { .. }, SampleKind::Float { .. })
        )
}

fn decode_frames(
    decoder: &mut TrackDecoder,
    producer: &mut Producer<Frame>,
    tags: &ReplayGainTagValues,
    status: &Status,
    stop: &AtomicBool,
    start_frame: u64,
) -> symphonia::core::errors::Result<u64> {
    let source = decoder.source_format();
    let channels = source.signal.channels.count();
    let cancel = &status.cancel;
    // 淡入淡出包络（仅 PCM；DoP/DSD 位流直通不应用）：轨头淡入 + 轨尾淡出。
    let fade_ms = status.fade_ms.load(Ordering::Relaxed);
    let fade_frames = if fade_ms > 0 {
        ((u64::from(fade_ms)) * u64::from(source.signal.rate) / 1000).max(1)
    } else {
        0
    };
    let track_total = decoder.frame_count();
    // 参数 EQ（仅 PCM；DoP/DSD 位流直通不应用）：每轨/seek 后新建链（即重置滤波器状态）。
    // 链序：ReplayGain → EQ → 淡入淡出。
    let (eq_config, eq_rev_seen) = status.eq_config();
    let mut eq = EqRuntime::new(&eq_config, source.signal.rate, 30);
    let mut last_rg_log: Option<(f64, bool)> = None;
    if eq.is_active() {
        reprise_net::log::get_logger("player").info(&format!(
            "EQ 已启用（{} 段），信号链 ReplayGain → EQ → 淡入淡出",
            eq_config.bands.len()
        ));
    }

    // 计算轨内第 `pos` 帧的包络增益（0..1]，并标注本流已应用。
    let envelope = |pos: u64| -> f64 {
        if fade_frames == 0 {
            return 1.0;
        }
        let mut e = 1.0;
        if pos < fade_frames {
            e = pos as f64 / fade_frames as f64;
        }
        if let Some(total) = track_total {
            let remain = total.saturating_sub(pos);
            if remain < fade_frames {
                e = e.min(remain as f64 / fade_frames as f64);
            }
        }
        if e < 1.0 {
            status.fade_active.store(true, Ordering::Relaxed);
        }
        e
    };
    let mut count = 0;
    while !cancel.load(Ordering::Relaxed) && !stop.load(Ordering::Relaxed) {
        if status.seek.0.lock().unwrap().phase != 0 {
            status.decode_interrupted.store(true, Ordering::Release);
            break;
        }
        let Some(block) = decoder.read_block()? else {
            break;
        };
        // EQ 配置在线更新：检测修订号变化，进入双链交叉淡变（~30ms 等功率）。
        if status.eq_rev.load(Ordering::Relaxed) != eq_rev_seen {
            let (config, rev) = status.eq_config();
            reprise_net::log::get_logger("player").info(&format!(
                "EQ 配置在线更新（{} 段），交叉淡变约 30ms",
                config.bands.len()
            ));
            eq.begin_transition(&config, source.signal.rate);
            let _ = rev;
        }
        if eq.is_active() {
            status.eq_active.store(true, Ordering::Relaxed);
        }
        let settings = status.replaygain_settings();
        // DoP / native DSD 为位精确直通：不应用 ReplayGain / 音量 / 任何 PCM 处理（SP-DSD-04）。
        let bitstream = source.dop || matches!(source.samples, SampleKind::Dsd);
        let gain_db = if bitstream {
            None
        } else {
            let gain = compute_playback_gain(tags, &settings);
            status.set_gain_db(gain.as_ref().map(|g| g.gain_db));
            // ReplayGain 变更时记日志（应用值 + 防削波触发），排障关键点
            let applied = gain.as_ref().map(|g| (g.gain_db, g.clipping_limited));
            if last_rg_log != applied {
                last_rg_log = applied;
                let log = reprise_net::log::get_logger("player");
                match applied {
                    Some((db, limited)) => log.info(&format!(
                        "ReplayGain 已应用: {db:+.2} dB{}",
                        if limited { "（防削波限幅）" } else { "" }
                    )),
                    None => log.info("ReplayGain 未应用（off 或无标签）"),
                }
            }
            applied.map(|(db, _)| db)
        };
        let factor = gain_db.map_or(1.0, |db| 10f64.powf(db / 20.0));
        match block.samples {
            Samples::Integer(samples) => {
                if source.dop {
                    // DoP 字已是完整 24-bit（marker 在最高字节），不做 PCM 打包/移位。
                    // marker 相位按累计输出帧号（而非轨内帧号）确定，跨轨 gapless 连续。
                    for samples in samples.chunks_exact(channels) {
                        let marker = crate::dsd::dop::MARKERS
                            [((start_frame + count) % 2) as usize];
                        let mut frame = [0u8; 32];
                        for (sample, bytes) in samples.iter().zip(frame.chunks_exact_mut(4)) {
                            bytes.copy_from_slice(&sample.to_le_bytes());
                            bytes[3] = marker;
                        }
                        if !push_frame(producer, frame, status, stop) {
                            return Ok(count);
                        }
                        count += 1;
                    }
                } else {
                    let SampleKind::Integer { valid_bits } = source.samples else {
                        unreachable!()
                    };
                    let bytes_per_sample = if valid_bits == 16 { 2usize } else { 4usize };
                    let eq_on = eq.is_active();
                    for samples in samples.chunks_exact(channels) {
                        let envelope = envelope(start_frame + count);
                        let mut frame = [0; 32];
                        if eq_on {
                            // ReplayGain → EQ → 包络：逐样本状态机，不能合并为标量因子。
                            for (sample, bytes) in samples.iter().zip(frame.chunks_exact_mut(bytes_per_sample)) {
                                let x = f64::from(*sample) * factor;
                                let y = eq.process(x) * envelope;
                                pack_integer_value(y, valid_bits, bytes);
                            }
                        } else {
                            let frame_factor = factor * envelope;
                            for (sample, bytes) in samples.iter().zip(frame.chunks_exact_mut(bytes_per_sample)) {
                                let scaled = if frame_factor == 1.0 {
                                    *sample
                                } else {
                                    scale_integer(*sample, valid_bits, frame_factor)
                                };
                                let container = if valid_bits == 16 {
                                    scaled
                                } else {
                                    scaled << (32 - valid_bits)
                                };
                                bytes.copy_from_slice(&container.to_le_bytes()[..bytes_per_sample]);
                            }
                        }
                        if !push_frame(producer, frame, status, stop) {
                            return Ok(count);
                        }
                        count += 1;
                    }
                }
            }
            Samples::Float(samples) => {
                let factor = factor as f32;
                let eq_on = eq.is_active();
                for samples in samples.chunks_exact(channels) {
                    let envelope = envelope(start_frame + count) as f32;
                    let mut frame = [0; 32];
                    for (sample, bytes) in samples.iter().zip(frame.chunks_exact_mut(4)) {
                        let scaled = if eq_on {
                            // ReplayGain → EQ → 包络（f64 状态机）。
                            let y = eq.process(f64::from(*sample) * f64::from(factor)) * f64::from(envelope);
                            (y as f32).clamp(-1.0, 1.0)
                        } else {
                            let frame_factor = (factor * envelope).clamp(0.0, 1.0);
                            if frame_factor == 1.0 {
                                *sample
                            } else {
                                (*sample * frame_factor).clamp(-1.0, 1.0)
                            }
                        };
                        bytes.copy_from_slice(&scaled.to_le_bytes());
                    }
                    if !push_frame(producer, frame, status, stop) {
                        return Ok(count);
                    }
                    count += 1;
                }
            }
            Samples::Dsd(bytes) => {
                let frames = bytes.len() / channels;
                for i in 0..frames {
                    let mut frame = [0u8; 32];
                    for channel in 0..channels {
                        frame[channel] = bytes[channel * frames + i];
                    }
                    if !push_frame(producer, frame, status, stop) {
                        return Ok(count);
                    }
                    count += 1;
                }
            }
        }
    }
    Ok(count)
}

#[cfg(test)]
fn pack_integer(samples: &[i32], valid_bits: u32) -> Frame {
    pack_integer_scaled(samples, valid_bits, 1.0)
}

#[cfg(test)]
fn pack_integer_scaled(samples: &[i32], valid_bits: u32, factor: f64) -> Frame {
    let mut frame = [0; 32];
    let bytes_per_sample = if valid_bits == 16 { 2 } else { 4 };
    for (sample, bytes) in samples.iter().zip(frame.chunks_exact_mut(bytes_per_sample)) {
        let scaled = if factor == 1.0 {
            *sample
        } else {
            scale_integer(*sample, valid_bits, factor)
        };
        let container = if valid_bits == 16 {
            scaled
        } else {
            scaled << (32 - valid_bits)
        };
        bytes.copy_from_slice(&container.to_le_bytes()[..bytes_per_sample]);
    }
    frame
}

fn scale_integer(sample: i32, valid_bits: u32, factor: f64) -> i32 {
    let max = (1i64 << (valid_bits - 1)) - 1;
    let min = -(1i64 << (valid_bits - 1));
    (sample as f64 * factor).round().clamp(min as f64, max as f64) as i32
}

/// EQ 开启路径：每样本 f64 值（已含 ReplayGain/EQ/包络）量化并打包进容器字节。
fn pack_integer_value(value: f64, valid_bits: u32, bytes: &mut [u8]) {
    let max = (1i64 << (valid_bits - 1)) - 1;
    let min = -(1i64 << (valid_bits - 1));
    let scaled = value.round().clamp(min as f64, max as f64) as i32;
    let container = if valid_bits == 16 {
        scaled
    } else {
        scaled << (32 - valid_bits)
    };
    let width = if valid_bits == 16 { 2usize } else { 4usize };
    bytes[..width].copy_from_slice(&container.to_le_bytes()[..width]);
}

fn push_frame(
    producer: &mut Producer<Frame>,
    frame: Frame,
    status: &Status,
    stop: &AtomicBool,
) -> bool {
    while producer.push(frame).is_err() {
        if status.cancel.load(Ordering::Relaxed)
            || stop.load(Ordering::Relaxed)
            || status.seek.0.lock().unwrap().phase != 0
        {
            status.decode_interrupted.store(true, Ordering::Release);
            return false;
        }
        thread::sleep(Duration::from_millis(2));
    }
    true
}

struct Submitted {
    device_start: u64,
    device_end: u64,
    source_start: u64,
    valid_frames: u64,
}

fn render(
    stream: &mut RenderStream,
    frames: &mut Consumer<Frame>,
    mut scratch: Vec<u8>,
    start: u64,
    done: &AtomicBool,
    status: &Status,
) -> Result<()> {
    let target = stream.capacity() * 3;
    while frames.slots() < target && !done.load(Ordering::Acquire) {
        if status.cancel.load(Ordering::Relaxed) {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(2));
    }
    status
        .ring_filled
        .store(frames.slots() as u64, Ordering::Relaxed);
    if frames.is_empty() {
        return Ok(());
    }
    let mut submitted = VecDeque::<Submitted>::with_capacity(32);
    let mut device_cursor = 0;
    let mut source_cursor = start;
    let mut position = start;
    let mut last_device = 0;
    // 设备时钟基线：原地 seek 后 WASAPI GetPosition 不归零（stop/start 保持连续），
    // ASIO clear 后归零；以 seek 时刻读数为准，后续读数减去基线才是本次续流的已消费帧数。
    let mut clock_base = 0u64;
    let mut clock_progress = Instant::now();
    let mut energy_written_at = Instant::now();
    let align = stream.block_align();
    let sample_kind = stream.path().source.samples;
    let source_channels = stream.path().source.signal.channels;
    let sample_bytes = match sample_kind {
        SampleKind::Integer { valid_bits: 16 } => 2,
        SampleKind::Integer { .. } | SampleKind::Float { .. } => 4,
        SampleKind::Dsd => 1,
    };
    let src_align = source_channels.count() * sample_bytes;
    let downmix = stream.path().downmixed && src_align != align;
    if align != src_align && !downmix {
        return Err("播放端点声道数与源不一致".into());
    }
    let is_dop = stream.path().source.dop;
    let bitstream = is_dop || matches!(sample_kind, SampleKind::Dsd);
    let mut awaiting_start = false;
    loop {
        if status.cancel.load(Ordering::Relaxed) {
            stream.stop()?;
            if device_cursor > 0 {
                if let Ok(device) = stream.frames_consumed() {
                    let device = device.saturating_sub(clock_base).min(device_cursor);
                    position = consume_position(&mut submitted, device, position);
                    status.position.store(position, Ordering::Relaxed);
                }
            }
            return Ok(());
        }
        let (lock, cv) = &status.seek;
        let mut control = lock.lock().unwrap();
        let frame = control.request.take();
        if let Some(frame) = frame {
            // 原地 seek：仅停流并清空两端缓冲，不重建设备/切换格式（WASAPI stop/start 连续时钟见 clock_base）。
            stream.stop()?;
            control.phase = 1;
            cv.notify_all();
            while control.phase == 1
                && !done.load(Ordering::Acquire)
                && !status.cancel.load(Ordering::Relaxed)
            {
                control = cv.wait_timeout(control, Duration::from_millis(10)).unwrap().0;
            }
            stream.clear();
            while frames.pop().is_ok() {}
            // WASAPI stop 后 GetPosition 保持连续，记录基线供后续读数扣减；ASIO clear 后归零，基线为 0。
            clock_base = stream.frames_consumed().unwrap_or(0);
            control.target = Some(frame);
            control.phase = 2;
            cv.notify_all();
            while control.phase == 2
                && !done.load(Ordering::Acquire)
                && !status.cancel.load(Ordering::Relaxed)
            {
                control = cv.wait_timeout(control, Duration::from_millis(10)).unwrap().0;
            }
            control.phase = 0;
            cv.notify_all();
            drop(control);
            submitted.clear();
            device_cursor = 0;
            source_cursor = frame;
            position = frame;
            last_device = 0;
            clock_progress = Instant::now();
            status.position.store(frame, Ordering::Relaxed);
            status.seek_applied.fetch_add(1, Ordering::Relaxed);
            awaiting_start = true;
            continue;
        }
        drop(control);
        if awaiting_start {
            if frames.slots() < target && !done.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(2));
                continue;
            }
            awaiting_start = false;
        }
        if device_cursor > 0 {
            stream.wait(500)?;
            let extra = stream.take_underruns();
            if extra > 0 {
                status.underruns.fetch_add(extra, Ordering::Relaxed);
                reprise_net::log::get_logger("player").warning(&format!(
                    "检测到输出欠载（underrun ×{extra}）"
                ));
            };
            let device = stream
                .frames_consumed()?
                .saturating_sub(clock_base)
                .min(device_cursor);
            if device > last_device {
                last_device = device;
                clock_progress = Instant::now();
            }
            if clock_progress.elapsed() > Duration::from_secs(2) {
                return Err("播放端点时钟停止推进".into());
            }
            position = consume_position(&mut submitted, device, position);
            status.position.store(position, Ordering::Relaxed);
            status
                .ring_filled
                .store(frames.slots() as u64, Ordering::Relaxed);
            if done.load(Ordering::Acquire) && frames.is_empty() && position == source_cursor {
                return Ok(());
            }
        }
        let available = stream.available()?;
        if available == 0 {
            continue;
        }
        let buffer = &mut scratch[..available * align];
        buffer.fill(0);
        let final_input = done.load(Ordering::Acquire);
        let mut valid = 0;
        for bytes in buffer.chunks_exact_mut(align) {
            let Ok(frame) = frames.pop() else {
                break;
            };
            if downmix {
                let (bits, float) = match sample_kind {
                    SampleKind::Integer { valid_bits } => (valid_bits, false),
                    SampleKind::Float { .. } => (32, true),
                    SampleKind::Dsd => unreachable!("DSD 不做 PCM 下混"),
                };
                super::downmix::downmix_frame(
                    &frame[..src_align],
                    source_channels.bits(),
                    sample_bytes,
                    bits,
                    float,
                    align / sample_bytes,
                    sample_bytes,
                    bits,
                    float,
                    bytes,
                );
            } else {
                bytes.copy_from_slice(&frame[..align]);
            }
            valid += 1;
        }
        if bitstream && valid < available {
            fill_bitstream_silence(
                &mut buffer[valid * align..],
                align,
                sample_kind,
                is_dop,
                source_cursor + valid as u64,
            );
        }
        if valid < available && !final_input {
            status.underruns.fetch_add(1, Ordering::Relaxed);
        }
        if submitted.len() == submitted.capacity() {
            return Err("播放端点未及时消费已提交的缓冲".into());
        }
        let volume = status.volume.load(Ordering::Relaxed);
        let rg_applied = !bitstream && status.gain_db().is_some();
        let fade_applied = !bitstream && status.fade_active.load(Ordering::Relaxed);
        let eq_applied = !bitstream && status.eq_active.load(Ordering::Relaxed);
        if stream.path().replaygain_applied != rg_applied
            || stream.path().fade_applied != fade_applied
            || stream.path().eq_applied != eq_applied
        {
            stream.path_mut().replaygain_applied = rg_applied;
            stream.path_mut().fade_applied = fade_applied;
            stream.path_mut().eq_applied = eq_applied;
            if let Some(output) = status.details.lock().unwrap().output.as_mut() {
                output.replaygain_applied = rg_applied;
                output.fade_applied = fade_applied;
                output.eq_applied = eq_applied;
            }
        }
        if !bitstream && volume != 100 {
            scale_pcm(&mut buffer[..valid * align], sample_kind, volume);
        }
        let target_energy = pcm_energy(&buffer[..valid * align], sample_kind, is_dop);
        let energy_now = Instant::now();
        let dt = energy_now
            .duration_since(energy_written_at)
            .as_secs_f32()
            .clamp(0.0, 0.25);
        energy_written_at = energy_now;
        let previous =
            f32::from_bits(status.output_energy_bits.load(Ordering::Relaxed)).clamp(0.0, 1.0);
        let tau = if target_energy > previous { 0.045 } else { 0.22 };
        let smoothing = 1.0 - (-dt / tau).exp();
        let energy = (previous + (target_energy - previous) * smoothing).clamp(0.0, 1.0);
        status
            .output_energy_bits
            .store(energy.to_bits(), Ordering::Relaxed);
        stream.write(buffer)?;
        status
            .applied_volume
            .store(if bitstream { 100 } else { volume }, Ordering::Relaxed);
        let device_end = device_cursor + available as u64;
        submitted.push_back(Submitted {
            device_start: device_cursor,
            device_end,
            source_start: source_cursor,
            valid_frames: valid as u64,
        });
        device_cursor = device_end;
        source_cursor += valid as u64;
        if submitted.len() == 1 && device_cursor == available as u64 {
            stream.set_dop_phase(source_cursor + valid as u64);
            stream.start()?;
            status.active.store(true, Ordering::Release);
            clock_progress = Instant::now();
        }
    }
}

fn fill_bitstream_silence(
    bytes: &mut [u8],
    align: usize,
    kind: SampleKind,
    dop: bool,
    first_frame: u64,
) {
    if matches!(kind, SampleKind::Dsd) {
        bytes.fill(0x69);
        return;
    }
    if !dop {
        bytes.fill(0);
        return;
    }
    for (index, frame) in bytes.chunks_exact_mut(align).enumerate() {
        let marker: u32 = if (first_frame + index as u64) % 2 == 0 {
            0x05
        } else {
            0xFA
        };
        let word = ((marker << 24) | (0x69 << 16) | (0x69 << 8)) as i32;
        for sample in frame.chunks_exact_mut(4) {
            sample.copy_from_slice(&word.to_le_bytes());
        }
    }
}

fn scale_pcm(bytes: &mut [u8], kind: SampleKind, volume: u8) {
    match kind {
        SampleKind::Integer { valid_bits: 16 } => {
            for sample in bytes.chunks_exact_mut(2) {
                let value = i16::from_le_bytes([sample[0], sample[1]]);
                let scaled = (i32::from(value) * i32::from(volume) / 100) as i16;
                sample.copy_from_slice(&scaled.to_le_bytes());
            }
        }
        SampleKind::Integer { valid_bits } => {
            let shift = 32 - valid_bits;
            for sample in bytes.chunks_exact_mut(4) {
                let value = i32::from_le_bytes(sample.try_into().unwrap()) >> shift;
                let scaled = (i64::from(value) * i64::from(volume) / 100) as i32;
                sample.copy_from_slice(&(scaled << shift).to_le_bytes());
            }
        }
        SampleKind::Float { .. } => {
            for sample in bytes.chunks_exact_mut(4) {
                let value = f32::from_le_bytes(sample.try_into().unwrap());
                let scaled = if volume == 0 {
                    0.0
                } else {
                    value * (f32::from(volume) / 100.0)
                };
                sample.copy_from_slice(&scaled.to_le_bytes());
            }
        }
        SampleKind::Dsd => {}
    }
}

fn pcm_energy(bytes: &[u8], kind: SampleKind, dop: bool) -> f32 {
    if dop {
        // DoP 字小端存放为 [0x00, d1, d0, marker]，只取 DSD 载荷计算位密度能量。
        let mut sum = 0.0_f64;
        let mut count = 0u64;
        for word in bytes.chunks_exact(4) {
            for &byte in &word[1..3] {
                let ones = byte.count_ones();
                let value = (ones as f32 * 2.0 - 8.0) / 8.0;
                sum += f64::from(value) * f64::from(value);
                count += 1;
            }
        }
        return energy_from_sum(sum, count);
    }
    let mut sum = 0.0_f64;
    let mut count = 0u64;
    match kind {
        SampleKind::Integer { valid_bits: 16 } => {
            for sample in bytes.chunks_exact(2) {
                let value = f32::from(i16::from_le_bytes([sample[0], sample[1]])) / 32768.0;
                sum += f64::from(value) * f64::from(value);
                count += 1;
            }
        }
        SampleKind::Integer { valid_bits } => {
            let shift = 32 - valid_bits;
            let scale = 1.0 / (1u64 << (valid_bits - 1).min(31)) as f32;
            for sample in bytes.chunks_exact(4) {
                let value = i32::from_le_bytes(sample.try_into().unwrap()) >> shift;
                let value = value as f32 * scale;
                sum += f64::from(value) * f64::from(value);
                count += 1;
            }
        }
        SampleKind::Float { .. } => {
            for sample in bytes.chunks_exact(4) {
                let value = f32::from_le_bytes(sample.try_into().unwrap());
                let value = if value.is_finite() { value.clamp(-1.0, 1.0) } else { 0.0 };
                sum += f64::from(value) * f64::from(value);
                count += 1;
            }
        }
        SampleKind::Dsd => {
            // 以 8 bit 字节的位密度衡量能量：0x69 idle 约等于 0，全 1/全 0 为最大。
            for byte in bytes {
                let ones = byte.count_ones();
                let value = (ones as f32 * 2.0 - 8.0) / 8.0;
                sum += f64::from(value) * f64::from(value);
                count += 1;
            }
        }
    }
    energy_from_sum(sum, count)
}

fn energy_from_sum(sum: f64, count: u64) -> f32 {
    if count == 0 {
        return 0.0;
    }
    let rms = (sum / count as f64).sqrt() as f32;
    (rms * 2.6).clamp(0.0, 1.0).powf(0.72)
}

fn consume_position(submitted: &mut VecDeque<Submitted>, device: u64, mut source: u64) -> u64 {
    while let Some(block) = submitted.front() {
        if device < block.device_start {
            break;
        }
        source =
            source.max(block.source_start + (device - block.device_start).min(block.valid_frames));
        if device < block.device_end {
            break;
        }
        submitted.pop_front();
    }
    source
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pcm_energy_is_silent_for_zero_and_high_for_full_scale() {
        let silent = [0u8; 16];
        let float = SampleKind::Float { lossless: true };
        assert_eq!(pcm_energy(&silent, float, false), 0.0);
        let full = [f32::to_le_bytes(1.0), f32::to_le_bytes(-1.0)].concat();
        assert!(pcm_energy(&full, float, false) > 0.95);
        let quiet = [f32::to_le_bytes(0.05), f32::to_le_bytes(-0.05)].concat();
        let quiet_energy = pcm_energy(&quiet, float, false);
        assert!(quiet_energy > 0.0 && quiet_energy < 0.3);
        let pcm16 = [i16::to_le_bytes(i16::MAX), i16::to_le_bytes(i16::MIN)].concat();
        assert!(pcm_energy(
            &pcm16,
            SampleKind::Integer { valid_bits: 16 },
            false
        ) > 0.95);
        // DoP 静音字（marker + 0x69 载荷）应视为静音，不被 marker 当作 PCM 幅度。
        let dop_idle = [0x00, 0x69, 0x69, 0x05, 0x00, 0x69, 0x69, 0xFA];
        assert_eq!(
            pcm_energy(&dop_idle, SampleKind::Integer { valid_bits: 24 }, true),
            0.0
        );
    }

    #[test]
    fn matching_tracks_enter_the_ring_without_padding_between_them() {
        let path =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/player/alac32.caf");
        let queue = [
            QueueTrack {
                path: path.clone(),
                title: "第一曲".into(),
            },
            QueueTrack {
                path: path.clone(),
                title: "第二曲".into(),
            },
        ];
        let (producer, mut consumer) = RingBuffer::new(112);
        let status = Status::default();
        status.set_gapless(true);
        status.set_fade_ms(0);
        let stop = AtomicBool::new(false);
        let decoder = TrackDecoder::open(&path).unwrap();
        decode_queue(
            decoder,
            &queue,
            0,
            0,
            producer,
            &QueueOrder::default(),
            &status,
            &stop,
            crate::player::DsdMode::default(),
        )
        .unwrap();
        let expected = [i32::MIN, -257, -1, 0, 1, 257, i32::MAX].repeat(16);
        for sample in expected {
            assert_eq!(&consumer.pop().unwrap()[..4], &sample.to_le_bytes());
        }
        assert!(consumer.is_empty());
        assert_eq!(status.boundaries.lock().unwrap()[0].stream_frame, 56);
    }

    #[test]
    fn eq_preamp_scales_output_and_marks_status() {
        let path =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/player/alac32.caf");
        let queue = [QueueTrack {
            path: path.clone(),
            title: "EQ预放大".into(),
        }];
        let (producer, mut consumer) = RingBuffer::new(64);
        let status = Status::default();
        status.set_gapless(true);
        status.set_fade_ms(0);
        // 只用 preamp（-6.0206 dB = 20·log10(0.5)）：段全禁用，走 EQ 链但无滤波器。
        status.set_eq(EqConfig {
            enabled: true,
            preamp_db: 20.0 * 0.5f64.log10(),
            bands: vec![],
        });
        let stop = AtomicBool::new(false);
        let decoder = TrackDecoder::open(&path).unwrap();
        decode_queue(
            decoder,
            &queue,
            0,
            0,
            producer,
            &QueueOrder::default(),
            &status,
            &stop,
            crate::player::DsdMode::default(),
        )
        .unwrap();
        let expected = [i32::MIN, -257, -1, 0, 1, 257, i32::MAX];
        for source in expected.iter().cycle().take(56) {
            let frame = consumer.pop().unwrap();
            let value = i64::from(i32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]]));
            let want = (f64::from(*source) * 0.5).round();
            assert!((value as f64 - want).abs() <= 1.0, "{value} ≠ 0.5×{source}");
        }
        assert!(consumer.is_empty());
        assert!(status.eq_active.load(Ordering::Relaxed));
    }

    #[test]
    fn eq_disabled_leaves_output_untouched() {
        let path =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/player/alac32.caf");
        let queue = [QueueTrack {
            path: path.clone(),
            title: "EQ关闭".into(),
        }];
        let (producer, mut consumer) = RingBuffer::new(64);
        let status = Status::default();
        status.set_gapless(true);
        status.set_fade_ms(0);
        // 配置存在但 enabled=false：decode 线程仍构建链，但全平坦 → 旁路。
        status.set_eq(EqConfig::flat_16());
        let stop = AtomicBool::new(false);
        let decoder = TrackDecoder::open(&path).unwrap();
        decode_queue(
            decoder,
            &queue,
            0,
            0,
            producer,
            &QueueOrder::default(),
            &status,
            &stop,
            crate::player::DsdMode::default(),
        )
        .unwrap();
        let expected = [i32::MIN, -257, -1, 0, 1, 257, i32::MAX].repeat(8);
        for sample in expected {
            let frame = consumer.pop().unwrap();
            assert_eq!(&frame[..4], &sample.to_le_bytes());
        }
        assert!(consumer.is_empty());
        assert!(!status.eq_active.load(Ordering::Relaxed));
    }

    #[test]
    fn fade_envelope_attenuates_track_head_and_marks_status() {
        let path =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/player/alac32.caf");
        let queue = [
            QueueTrack {
                path: path.clone(),
                title: "第一曲".into(),
            },
            QueueTrack {
                path: path.clone(),
                title: "淡入淡出".into(),
            },
        ];
        let (producer, mut consumer) = RingBuffer::new(112);
        let status = Status::default();
        status.set_gapless(true);
        status.set_fade_ms(1); // 32kHz → 32 帧包络
        let stop = AtomicBool::new(false);
        let decoder = TrackDecoder::open(&path).unwrap();
        decode_queue(
            decoder,
            &queue,
            0,
            0,
            producer,
            &QueueOrder::default(),
            &status,
            &stop,
            crate::player::DsdMode::default(),
        )
        .unwrap();
        // fade>0 时与 gapless 互斥：只推第一轨 56 帧，第二轨走上层重协商路径。
        let expected = [i32::MIN, -257, -1, 0, 1, 257, i32::MAX].repeat(8);
        for (i, sample) in expected.iter().enumerate() {
            let frame = consumer.pop().unwrap();
            if i == 0 {
                let value = i64::from(i32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]]));
                assert_eq!(value, 0, "首帧包络增益应为 0");
            } else {
                // 56 帧短轨整体落在 32 帧淡入/淡出包络内：只断言幅度不超过源值。
                let value = i64::from(i32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]]));
                let source = i64::from(*sample);
                assert!(
                    value.abs() <= source.abs(),
                    "帧 {i} 应处于包络内：{value} vs {source}"
                );
            }
        }
        assert!(consumer.is_empty());
        assert!(status.fade_active.load(Ordering::Relaxed));
    }

    #[test]
    fn packs_unity_integers_in_wasapi_containers() {
        assert_eq!(&pack_integer(&[i32::MIN, 1], 32)[..8], [0, 0, 0, 128, 1, 0, 0, 0]);
        assert_eq!(&pack_integer(&[-1, 1], 24)[..8], [0, 255, 255, 255, 0, 1, 0, 0]);
        assert_eq!(
            &pack_integer(&[-32768, 32767], 16)[..8],
            [0, 128, 255, 127, 0, 0, 0, 0]
        );
    }

    #[test]
    fn clock_advances_in_source_frames_and_skips_silence() {
        let mut blocks = VecDeque::from([
            Submitted {
                device_start: 0,
                device_end: 8,
                source_start: 10,
                valid_frames: 3,
            },
            Submitted {
                device_start: 8,
                device_end: 16,
                source_start: 13,
                valid_frames: 8,
            },
        ]);
        assert_eq!(consume_position(&mut blocks, 2, 10), 12);
        assert_eq!(consume_position(&mut blocks, 7, 12), 13);
        assert_eq!(consume_position(&mut blocks, 9, 13), 14);
        assert_eq!(consume_position(&mut blocks, 16, 14), 21);
        assert!(blocks.is_empty());
    }

    #[test]
    fn replaygain_scales_and_clamps_pcm_samples() {
        let half = pack_integer_scaled(&[1000, -1000], 16, 0.5);
        assert_eq!(i16::from_le_bytes([half[0], half[1]]), 500);
        assert_eq!(i16::from_le_bytes([half[2], half[3]]), -500);
        let clamped = pack_integer_scaled(&[30000, -30000], 16, 2.0);
        assert_eq!(i16::from_le_bytes([clamped[0], clamped[1]]), i16::MAX);
        assert_eq!(i16::from_le_bytes([clamped[2], clamped[3]]), i16::MIN);
        assert_eq!(scale_integer(i32::MAX, 32, 2.0), i32::MAX);
        assert_eq!(scale_integer(i32::MIN, 32, 2.0), i32::MIN);
        assert_eq!(scale_integer(8388607, 24, 2.0), 8388607);
        assert_eq!(scale_integer(-8388608, 24, 2.0), -8388608);
        let wide = pack_integer_scaled(&[1, -1], 20, 1.0);
        assert_eq!(i32::from_le_bytes(wide[0..4].try_into().unwrap()), 1 << 12);
        assert_eq!(i32::from_le_bytes(wide[4..8].try_into().unwrap()), -1 << 12);
    }

    #[test]
    fn dop_frames_keep_marker_and_payload() {
        use crate::player::DsdMode;

        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/dsd/dsf64.dsf");
        let queue = [QueueTrack { path, title: "dop".into() }];
        let (producer, mut consumer) = RingBuffer::new(4096);
        let status = Status::default();
        let stop = AtomicBool::new(false);
        let decoder = TrackDecoder::open_with_mode(&queue[0].path, DsdMode::Dop).unwrap();
        decode_queue(
            decoder,
            &queue,
            0,
            0,
            producer,
            &QueueOrder::default(),
            &status,
            &stop,
            DsdMode::Dop,
        )
        .unwrap();
        for frame in 0..4 {
            let bytes = consumer.pop().unwrap();
            let marker = if frame % 2 == 0 { 0x05 } else { 0xFA };
            let ch0 = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
            let ch1 = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
            assert_eq!(ch0 >> 24, marker);
            assert_eq!(ch1 >> 24, marker);
            assert_eq!(ch0 & 0xff, 0);
            assert_eq!(ch1 & 0xff, 0);
        }
    }

    #[test]
    fn bitstream_tail_silence_uses_dsd_idle_and_dop_markers() {
        let mut dsd = [0u8; 6];
        fill_bitstream_silence(&mut dsd, 2, SampleKind::Dsd, false, 0);
        assert_eq!(dsd, [0x69; 6]);

        let mut dop = [0u8; 16];
        fill_bitstream_silence(&mut dop, 8, SampleKind::Integer { valid_bits: 24 }, true, 0);
        assert_eq!(&dop[0..4], &0x0569_6900u32.to_le_bytes());
        assert_eq!(&dop[4..8], &0x0569_6900u32.to_le_bytes());
        assert_eq!(&dop[8..12], &0xFA69_6900u32.to_le_bytes());
        assert_eq!(&dop[12..16], &0xFA69_6900u32.to_le_bytes());
        // seek 到奇数帧后 marker 相位反转。
        fill_bitstream_silence(&mut dop, 8, SampleKind::Integer { valid_bits: 24 }, true, 5);
        assert_eq!(&dop[0..4], &0xFA69_6900u32.to_le_bytes());
    }
}
