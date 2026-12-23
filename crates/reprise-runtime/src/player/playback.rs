use std::{
    collections::VecDeque,
    io,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use rtrb::{Consumer, Producer, RingBuffer};

use super::{
    controls::QueueOrder, OutputPath, QueueTrack, RenderStream, SampleKind, Samples, TrackDecoder,
};

type Frame = [u8; 8];
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Clone, Default)]
pub struct PlaybackSnapshot {
    pub generation: u64,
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
}

#[derive(Default)]
struct Status {
    details: Mutex<PlaybackSnapshot>,
    boundaries: Mutex<Vec<TrackBoundary>>,
    position: AtomicU64,
    underruns: AtomicU64,
    cancel: AtomicBool,
    volume: AtomicU8,
    applied_volume: AtomicU8,
    active: AtomicBool,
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
            shared,
            frame,
            volume,
            QueueOrder::default(),
        )
    }

    pub(super) fn start_queue(
        queue: Arc<[QueueTrack]>,
        index: usize,
        endpoint: String,
        shared: bool,
        frame: u64,
        volume: u8,
        order: QueueOrder,
    ) -> io::Result<Self> {
        let status = Arc::new(Status::default());
        status.details.lock().unwrap().track_index = index;
        status.position.store(frame, Ordering::Relaxed);
        status.volume.store(volume.min(100), Ordering::Relaxed);
        status
            .applied_volume
            .store(volume.min(100), Ordering::Relaxed);
        let worker_status = Arc::clone(&status);
        let thread = thread::Builder::new()
            .name("wasapi-render".into())
            .spawn(move || {
                let result = play(
                    &queue,
                    index,
                    &endpoint,
                    shared,
                    frame,
                    &order,
                    &worker_status,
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
        if thread_finished && !snapshot.finished {
            snapshot.finished = true;
            snapshot.error = Some("播放线程意外退出".into());
        }
        snapshot
    }

    pub fn stop(&self) {
        self.status.cancel.store(true, Ordering::Relaxed);
    }

    pub fn set_volume(&self, volume: u8) {
        self.status.volume.store(volume.min(100), Ordering::Relaxed);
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
    shared: bool,
    frame: u64,
    order: &QueueOrder,
    status: &Status,
) -> Result<()> {
    let mut decoder = TrackDecoder::open(&queue[index].path)?;
    let start = if frame == 0 {
        0
    } else {
        decoder.seek_frame(frame)?
    };
    status.position.store(start, Ordering::Relaxed);
    if status.cancel.load(Ordering::Relaxed) {
        return Ok(());
    }
    let mut stream = RenderStream::open(endpoint, decoder.source_format(), shared)?;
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
    let scratch = vec![0; stream.capacity() * stream.block_align()];
    let (producer, mut consumer) = RingBuffer::new(stream.capacity() * 8);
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
) -> symphonia::core::errors::Result<()> {
    let mut track_start = 0;
    loop {
        position += decode_frames(&mut decoder, &mut producer, &status.cancel, stop)?;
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
        index = next_index;
        let Ok(next) = TrackDecoder::open(&queue[index].path) else {
            return Ok(());
        };
        let source = next.source_format();
        let current = decoder.source_format();
        if source.signal != current.signal || !compatible_samples(source.samples, current.samples) {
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
    cancel: &AtomicBool,
    stop: &AtomicBool,
) -> symphonia::core::errors::Result<u64> {
    let source = decoder.source_format();
    let channels = source.signal.channels.count();
    let mut count = 0;
    while !cancel.load(Ordering::Relaxed) && !stop.load(Ordering::Relaxed) {
        let Some(block) = decoder.read_block()? else {
            break;
        };
        match block.samples {
            Samples::Integer(samples) => {
                let SampleKind::Integer { valid_bits } = source.samples else {
                    unreachable!()
                };
                for samples in samples.chunks_exact(channels) {
                    let frame = pack_integer(samples, valid_bits);
                    if !push_frame(producer, frame, cancel, stop) {
                        return Ok(count);
                    }
                    count += 1;
                }
            }
            Samples::Float(samples) => {
                for samples in samples.chunks_exact(channels) {
                    let mut frame = [0; 8];
                    for (sample, bytes) in samples.iter().zip(frame.chunks_exact_mut(4)) {
                        bytes.copy_from_slice(&sample.to_le_bytes());
                    }
                    if !push_frame(producer, frame, cancel, stop) {
                        return Ok(count);
                    }
                    count += 1;
                }
            }
        }
    }
    Ok(count)
}

fn pack_integer(samples: &[i32], valid_bits: u32) -> Frame {
    let mut frame = [0; 8];
    let bytes_per_sample = if valid_bits == 16 { 2 } else { 4 };
    for (sample, bytes) in samples.iter().zip(frame.chunks_exact_mut(bytes_per_sample)) {
        let container = if valid_bits == 24 {
            *sample << 8
        } else {
            *sample
        };
        bytes.copy_from_slice(&container.to_le_bytes()[..bytes_per_sample]);
    }
    frame
}

fn push_frame(
    producer: &mut Producer<Frame>,
    frame: Frame,
    cancel: &AtomicBool,
    stop: &AtomicBool,
) -> bool {
    while producer.push(frame).is_err() {
        if cancel.load(Ordering::Relaxed) || stop.load(Ordering::Relaxed) {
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
    if frames.is_empty() {
        return Ok(());
    }
    let mut submitted = VecDeque::<Submitted>::with_capacity(32);
    let mut device_cursor = 0;
    let mut source_cursor = start;
    let mut position = start;
    let mut last_device = 0;
    let mut clock_progress = Instant::now();
    let align = stream.block_align();
    let sample_kind = stream.path().source.samples;
    loop {
        if status.cancel.load(Ordering::Relaxed) {
            stream.stop()?;
            if device_cursor > 0 {
                if let Ok(device) = stream.frames_consumed() {
                    position = consume_position(&mut submitted, device, position);
                    status.position.store(position, Ordering::Relaxed);
                }
            }
            return Ok(());
        }
        if device_cursor > 0 {
            stream.wait(500)?;
            let device = stream.frames_consumed()?.min(device_cursor);
            if device > last_device {
                last_device = device;
                clock_progress = Instant::now();
            }
            if clock_progress.elapsed() > Duration::from_secs(2) {
                return Err("播放端点时钟停止推进".into());
            }
            position = consume_position(&mut submitted, device, position);
            status.position.store(position, Ordering::Relaxed);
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
            bytes.copy_from_slice(&frame[..align]);
            valid += 1;
        }
        if valid < available && !final_input {
            status.underruns.fetch_add(1, Ordering::Relaxed);
        }
        if submitted.len() == submitted.capacity() {
            return Err("播放端点未及时消费已提交的缓冲".into());
        }
        let volume = status.volume.load(Ordering::Relaxed);
        if volume != 100 {
            scale_pcm(&mut buffer[..valid * align], sample_kind, volume);
        }
        stream.write(buffer)?;
        status.applied_volume.store(volume, Ordering::Relaxed);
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
            stream.start()?;
            status.active.store(true, Ordering::Release);
            clock_progress = Instant::now();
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
    }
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
    fn packs_unity_integers_in_wasapi_containers() {
        assert_eq!(pack_integer(&[i32::MIN, 1], 32), [0, 0, 0, 128, 1, 0, 0, 0]);
        assert_eq!(pack_integer(&[-1, 1], 24), [0, 255, 255, 255, 0, 1, 0, 0]);
        assert_eq!(
            pack_integer(&[-32768, 32767], 16),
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
}
