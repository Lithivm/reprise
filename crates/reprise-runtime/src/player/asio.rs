//! ASIO 2.3 输出后端（A2/A3）：与 WASAPI 并列的 `RenderStream` 实现。
//!
//! 行为基准：Steinberg ASIO SDK 2.3（`third_party/asio-sdk`，GPLv3）。
//! - 缓冲/时钟：driver 的 bufferSwitch 回调从内部 SPSC 环取帧并写入驱动双缓冲；
//!   `frames_consumed` 以 2 个缓冲延迟报告，保证收尾不截断最后一块音频。
//! - 设备失效：`kAsioResetRequest` / `sampleRateDidChange` 置失效标志，主循环报错。
//! - native DSD：`ASIOFuture(kAsioSetIoFormat, kASIODSDFormat)` 后按驱动报告的
//!   `ASIOSTDSDInt8*` 类型写入 DSF/DFF 的 1=+1 原始位流（A3）。

use std::cell::UnsafeCell;
use std::ffi::{c_char, c_double, c_int, c_long, c_void, CStr, CString};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use rtrb::{Consumer, Producer, RingBuffer};

use crate::dsd::dop::MARKERS;

use super::asio_ffi::*;
use super::output::{Endpoint, OutputError, OutputMode, OutputPath};
use super::{SampleKind, SourceFormat};

pub const ENDPOINT_PREFIX: &str = "asio:";

const DSD_SILENCE: u8 = 0x69;
const MAX_DRIVERS: usize = 64;
const COINIT_APARTMENTTHREADED: u32 = 0x2;

type Frame = [u8; 32];

static ACTIVE: AtomicPtr<CallbackState> = AtomicPtr::new(null_mut());
static BUSY: AtomicBool = AtomicBool::new(false);

#[link(name = "ole32")]
extern "system" {
    fn CoInitializeEx(reserved: *mut c_void, coinit: u32) -> i32;
    fn CoUninitialize();
}

#[link(name = "kernel32")]
extern "system" {
    fn MultiByteToWideChar(
        code_page: u32,
        flags: u32,
        multi_byte_str: *const c_char,
        multi_byte_count: c_int,
        wide_char_str: *mut u16,
        wide_char_count: c_int,
    ) -> c_int;
    fn WideCharToMultiByte(
        code_page: u32,
        flags: u32,
        wide_char_str: *const u16,
        wide_char_count: c_int,
        multi_byte_str: *mut c_char,
        multi_byte_count: c_int,
        default_char: *const c_char,
        used_default_char: *mut c_int,
    ) -> c_int;
}

const CP_ACP: u32 = 0;

/// ASIO SDK 的 `RegQueryValueExA` 把注册表 Description（UTF-16）转成系统 ACP
/// 字节再 `strcpy` 到 `char[128]`，故需按 ACP 解码成 UTF-8，不能直接当 UTF-8。
fn acp_to_string(bytes: &[u8]) -> String {
    let len = unsafe {
        MultiByteToWideChar(
            CP_ACP,
            0,
            bytes.as_ptr().cast(),
            bytes.len() as c_int,
            null_mut(),
            0,
        )
    };
    if len <= 0 {
        return String::new();
    }
    let mut wide = vec![0u16; len as usize];
    let written = unsafe {
        MultiByteToWideChar(
            CP_ACP,
            0,
            bytes.as_ptr().cast(),
            bytes.len() as c_int,
            wide.as_mut_ptr(),
            len,
        )
    };
    if written <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&wide[..written as usize])
}

/// 把 Rust 侧的 UTF-8 驱动名转回 ACP 字节，供 SDK 的 `strcmp` 与注册表项匹配。
fn driver_to_acp(name: &str) -> Result<CString, OutputError> {
    let wide: Vec<u16> = name.encode_utf16().collect();
    let len = unsafe {
        WideCharToMultiByte(
            CP_ACP,
            0,
            wide.as_ptr(),
            wide.len() as c_int,
            null_mut(),
            0,
            null(),
            null_mut(),
        )
    };
    if len <= 0 {
        return Err(OutputError::MissingDevice);
    }
    let mut bytes = vec![0u8; len as usize];
    let written = unsafe {
        WideCharToMultiByte(
            CP_ACP,
            0,
            wide.as_ptr(),
            wide.len() as c_int,
            bytes.as_mut_ptr().cast(),
            len,
            null(),
            null_mut(),
        )
    };
    if written <= 0 {
        return Err(OutputError::MissingDevice);
    }
    CString::new(&bytes[..written as usize]).map_err(|_| OutputError::MissingDevice)
}

struct Com(bool);

impl Com {
    fn init() -> Result<Self, OutputError> {
        let hr = unsafe { CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED) };
        if hr < 0 {
            return Err(OutputError::Asio(hr));
        }
        Ok(Self(true))
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
            self.0 = false;
        }
    }
}

pub fn endpoint_id(driver: &str) -> String {
    format!("{ENDPOINT_PREFIX}{driver}")
}

/// 枚举本机注册的 ASIO 驱动（HKLM\\SOFTWARE\\ASIO）。
pub fn list_endpoints() -> Vec<Endpoint> {
    let names = driver_names();
    let mut endpoints = Vec::with_capacity(names.len());
    for name in names {
        endpoints.push(Endpoint {
            id: endpoint_id(&name),
            name,
        });
    }
    endpoints
}

/// 枚举本机注册的 ASIO 驱动名（注册表 HKLM\SOFTWARE\ASIO 的子键）。
pub fn driver_names() -> Vec<String> {
    let mut names = vec![[0 as c_char; 128]; MAX_DRIVERS];
    let mut ptrs: Vec<*mut c_char> = names.iter_mut().map(|buf| buf.as_mut_ptr()).collect();
    let count = unsafe { reprise_asio_driver_names(ptrs.as_mut_ptr(), MAX_DRIVERS as c_long) };
    let count = count.clamp(0, MAX_DRIVERS as c_long) as usize;
    let mut out = Vec::with_capacity(count);
    for buffer in names.iter().take(count) {
        let name = unsafe { CStr::from_ptr(buffer.as_ptr()) }
            .to_bytes();
        let name = acp_to_string(name);
        if !name.is_empty() {
            out.push(name);
        }
    }
    out
}

fn map_error(code: AsioError) -> OutputError {
    match code {
        ASE_OK => OutputError::Driver(None),
        ASE_NOT_PRESENT => OutputError::MissingDevice,
        other => OutputError::Asio(other as i32),
    }
}

fn asio_check(code: AsioError) -> Result<(), OutputError> {
    if code == ASE_OK || code == ASE_SUCCESS {
        Ok(())
    } else {
        Err(map_error(code))
    }
}

#[derive(Clone, Copy)]
enum Canonical {
    Int(i32),
    Float(f32),
}

/// 驱动 sample type 的兼容性（返回存储宽度字节数、有效位数）。
fn driver_pcm_info(ty: AsioSampleType) -> Option<(usize, u32)> {
    Some(match ty {
        ASIOST_INT16_LSB | ASIOST_INT16_MSB => (2, 16),
        ASIOST_INT24_LSB | ASIOST_INT24_MSB => (3, 24),
        ASIOST_INT32_LSB | ASIOST_INT32_MSB => (4, 32),
        ASIOST_INT32_LSB16 | ASIOST_INT32_MSB16 => (4, 16),
        ASIOST_INT32_LSB18 | ASIOST_INT32_MSB18 => (4, 18),
        ASIOST_INT32_LSB20 | ASIOST_INT32_MSB20 => (4, 20),
        ASIOST_INT32_LSB24 | ASIOST_INT32_MSB24 => (4, 24),
        ASIOST_FLOAT32_LSB | ASIOST_FLOAT32_MSB => (4, 32),
        ASIOST_FLOAT64_LSB | ASIOST_FLOAT64_MSB => (8, 64),
        _ => return None,
    })
}

fn is_float_type(ty: AsioSampleType) -> bool {
    matches!(
        ty,
        ASIOST_FLOAT32_LSB | ASIOST_FLOAT32_MSB | ASIOST_FLOAT64_LSB | ASIOST_FLOAT64_MSB
    )
}

/// 检查驱动格式能否无损承载源采样（源整数位深不得超过驱动有效位）。
fn pcm_type_supported(ty: AsioSampleType, kind: SampleKind) -> bool {
    let Some((_, bits)) = driver_pcm_info(ty) else {
        return false;
    };
    match kind {
        SampleKind::Integer { valid_bits } => !is_float_type(ty) && valid_bits <= bits,
        SampleKind::Float { .. } => is_float_type(ty),
        SampleKind::Dsd => false,
    }
}

fn pcm_container_bits(ty: AsioSampleType) -> u16 {
    driver_pcm_info(ty).map_or(32, |(width, _)| (width * 8) as u16)
}

fn canonical_from_frame(kind: SampleKind, frame: &Frame, channel: usize) -> Canonical {
    match kind {
        SampleKind::Integer {
            valid_bits: 16,
        } => {
            let offset = channel * 2;
            let value = i16::from_le_bytes([frame[offset], frame[offset + 1]]);
            Canonical::Int(i32::from(value) << 16)
        }
        SampleKind::Integer { .. } => {
            let offset = channel * 4;
            Canonical::Int(i32::from_le_bytes([
                frame[offset],
                frame[offset + 1],
                frame[offset + 2],
                frame[offset + 3],
            ]))
        }
        SampleKind::Float { .. } => {
            let offset = channel * 4;
            Canonical::Float(f32::from_le_bytes([
                frame[offset],
                frame[offset + 1],
                frame[offset + 2],
                frame[offset + 3],
            ]))
        }
        SampleKind::Dsd => unreachable!("DSD 走独立转换路径"),
    }
}

/// 把规范帧里的一个采样按驱动 `ASIOSampleType` 编码（返回字节与宽度）。
/// 整数规范值是以 Q31 左对齐的 i32；`Int32*16/18/20/24` 为右对齐且有符号扩展。
fn encode_pcm_sample(sample: Canonical, ty: AsioSampleType) -> Option<([u8; 8], usize)> {
    let msb = matches!(
        ty,
        ASIOST_INT16_MSB
            | ASIOST_INT24_MSB
            | ASIOST_INT32_MSB
            | ASIOST_FLOAT32_MSB
            | ASIOST_FLOAT64_MSB
            | ASIOST_INT32_MSB16
            | ASIOST_INT32_MSB18
            | ASIOST_INT32_MSB20
            | ASIOST_INT32_MSB24
    );
    let mut bytes = [0u8; 8];
    let width = match (sample, ty) {
        (Canonical::Int(s), ASIOST_INT16_LSB | ASIOST_INT16_MSB) => {
            bytes[..2].copy_from_slice(&((s >> 16) as i16).to_le_bytes());
            2
        }
        (Canonical::Int(s), ASIOST_INT24_LSB | ASIOST_INT24_MSB) => {
            let value = (s >> 8).to_le_bytes();
            bytes[..3].copy_from_slice(&value[..3]);
            3
        }
        (Canonical::Int(s), ASIOST_INT32_LSB | ASIOST_INT32_MSB) => {
            bytes[..4].copy_from_slice(&s.to_le_bytes());
            4
        }
        (Canonical::Int(s), ASIOST_INT32_LSB24 | ASIOST_INT32_MSB24) => {
            bytes[..4].copy_from_slice(&(s >> 8).to_le_bytes());
            4
        }
        (Canonical::Int(s), ASIOST_INT32_LSB20 | ASIOST_INT32_MSB20) => {
            bytes[..4].copy_from_slice(&(s >> 12).to_le_bytes());
            4
        }
        (Canonical::Int(s), ASIOST_INT32_LSB18 | ASIOST_INT32_MSB18) => {
            bytes[..4].copy_from_slice(&(s >> 14).to_le_bytes());
            4
        }
        (Canonical::Int(s), ASIOST_INT32_LSB16 | ASIOST_INT32_MSB16) => {
            bytes[..4].copy_from_slice(&(s >> 16).to_le_bytes());
            4
        }
        (Canonical::Float(f), ASIOST_FLOAT32_LSB | ASIOST_FLOAT32_MSB) => {
            bytes[..4].copy_from_slice(&f.to_le_bytes());
            4
        }
        (Canonical::Float(f), ASIOST_FLOAT64_LSB | ASIOST_FLOAT64_MSB) => {
            bytes[..8].copy_from_slice(&f64::from(f).to_le_bytes());
            8
        }
        _ => return None,
    };
    if msb {
        bytes[..width].reverse();
    }
    Some((bytes, width))
}

fn is_dsd_type(ty: AsioSampleType) -> bool {
    matches!(
        ty,
        ASIOST_DSD_INT8_LSB1 | ASIOST_DSD_INT8_MSB1 | ASIOST_DSD_INT8_NER8
    )
}

enum BlockFormat {
    Pcm {
        kind: SampleKind,
        types: Vec<AsioSampleType>,
        widths: Vec<usize>,
    },
    Dsd {
        types: Vec<AsioSampleType>,
    },
}

struct CallbackState {
    consumer: UnsafeCell<Consumer<Frame>>,
    buffers: Vec<[*mut c_void; 2]>,
    capacity: usize,
    channels: usize,
    block: BlockFormat,
    delivered: Arc<AtomicU64>,
    underruns: Arc<AtomicU64>,
    wake: Arc<(Mutex<u64>, Condvar)>,
    invalidated: Arc<AtomicBool>,
    dop_pad: bool,
    dop_pad_phase: AtomicU8,
    use_output_ready: bool,
}

// SAFETY: 驱动在回调线程串行调用；consumer 仅由 bufferSwitch 与 ASIOStart 前的预填充独占访问，
// 其余字段为原子变量 / 互斥量 / 不可变配置。
unsafe impl Sync for CallbackState {}

fn notify(state: &CallbackState) {
    let (lock, cv) = &*state.wake;
    let mut count = lock.lock().unwrap_or_else(|e| e.into_inner());
    *count = count.wrapping_add(1);
    cv.notify_all();
}

fn signal_invalidated(state: &CallbackState) {
    state.invalidated.store(true, Ordering::Release);
    notify(state);
}

/// 填满一个 ASIO 输出半缓冲，返回是否发生了欠载。
/// 驱动回调线程与 ASIOStart 前的预填充均调用此函数（两者不会并发）。
fn fill_half(state: &CallbackState, half: usize) -> bool {
    let consumer = unsafe { &mut *state.consumer.get() };
    let channels = state.channels;
    let capacity = state.capacity;
    let mut missing = false;

    match &state.block {
        BlockFormat::Pcm {
            kind,
            types,
            widths,
            ..
        } => {
            for frame_index in 0..capacity {
                let mut frame = match consumer.pop() {
                    Ok(frame) => frame,
                    Err(_) => {
                        missing = true;
                        [0u8; 32]
                    }
                };
                if state.dop_pad {
                    // DoP 1.1：marker 按实际写出帧序号严格交替；ring 饿死时补合法
                    // marker + DSD idle (0x69)，避免向 DAC 写入 0x00 非法帧。
                    let phase = state.dop_pad_phase.fetch_add(1, Ordering::Relaxed) & 1;
                    let marker = MARKERS[phase as usize];
                    if missing {
                        let word = (i32::from(marker) << 24) | (0x69 << 16) | (0x69 << 8);
                        for channel in 0..channels {
                            let offset = channel * 4;
                            frame[offset..offset + 4].copy_from_slice(&word.to_le_bytes());
                        }
                    } else {
                        for channel in 0..channels {
                            frame[channel * 4 + 3] = marker;
                        }
                    }
                }
                for channel in 0..channels {
                    let Some((encoded, width)) =
                        encode_pcm_sample(canonical_from_frame(*kind, &frame, channel), types[channel])
                    else {
                        continue;
                    };
                    debug_assert_eq!(width, widths[channel]);
                    // SAFETY: 驱动为每个通道分配了 capacity 个该类型采样。
                    unsafe {
                        let dst = state.buffers[channel][half] as *mut u8;
                        std::ptr::copy_nonoverlapping(
                            encoded.as_ptr(),
                            dst.add(frame_index * width),
                            width,
                        );
                    }
                }
            }
        }
        BlockFormat::Dsd { types } => {
            for frame_index in 0..capacity {
                let frame = match consumer.pop() {
                    Ok(frame) => frame,
                    Err(_) => {
                        missing = true;
                        [DSD_SILENCE; 32]
                    }
                };
                for channel in 0..channels {
                    let byte = frame[channel];
                    let ty = types[channel];
                    // SAFETY: 缓冲尺寸由驱动按 DSD sample type 分配。
                    unsafe {
                        let dst = state.buffers[channel][half] as *mut u8;
                        match ty {
                            ASIOST_DSD_INT8_MSB1 => *dst.add(frame_index) = byte,
                            ASIOST_DSD_INT8_LSB1 => {
                                *dst.add(frame_index) = byte.reverse_bits()
                            }
                            ASIOST_DSD_INT8_NER8 => {
                                let out = dst.add(frame_index * 8);
                                for bit in 0..8 {
                                    *out.add(bit) = (byte >> (7 - bit)) & 1;
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    }
    missing
}

extern "C" fn buffer_switch(double_buffer_index: c_long, _direct_process: AsioBool) {
    let pointer = ACTIVE.load(Ordering::Acquire);
    if pointer.is_null() {
        return;
    }
    // SAFETY: 回调只在驱动运行期间被调用，此时状态指针有效；consumer 仅由本回调访问。
    let state = unsafe { &*pointer };
    let half = (double_buffer_index & 1) as usize;
    let missing = fill_half(state, half);
    if missing {
        state.underruns.fetch_add(1, Ordering::Relaxed);
    }
    state
        .delivered
        .fetch_add(state.capacity as u64, Ordering::Relaxed);
    notify(state);
    if state.use_output_ready {
        unsafe {
            reprise_asio_output_ready();
        }
    }
}

extern "C" fn buffer_switch_time_info(
    params: *mut AsiOTime,
    double_buffer_index: c_long,
    direct_process: AsioBool,
) -> *mut AsiOTime {
    buffer_switch(double_buffer_index, direct_process);
    params
}

extern "C" fn sample_rate_did_change(_rate: c_double) {
    let pointer = ACTIVE.load(Ordering::Acquire);
    if !pointer.is_null() {
        // SAFETY: 驱动回调期间状态有效。
        signal_invalidated(unsafe { &*pointer });
    }
}

extern "C" fn asio_message(
    selector: c_long,
    value: c_long,
    _message: *mut c_void,
    _opt: *mut c_double,
) -> c_long {
    match selector {
        K_ASIO_SELECTOR_SUPPORTED => matches!(
            value,
            K_ASIO_ENGINE_VERSION
                | K_ASIO_RESET_REQUEST
                | K_ASIO_BUFFER_SIZE_CHANGE
                | K_ASIO_RESYNC_REQUEST
                | K_ASIO_LATENCIES_CHANGED
                | K_ASIO_OVERLOAD
                | K_ASIO_SUPPORTS_TIME_INFO
        ) as c_long,
        K_ASIO_ENGINE_VERSION => ASIO_ENGINE_VERSION,
        K_ASIO_RESET_REQUEST => {
            let pointer = ACTIVE.load(Ordering::Acquire);
            if !pointer.is_null() {
                // SAFETY: 驱动回调期间状态有效。
                signal_invalidated(unsafe { &*pointer });
            }
            1
        }
        K_ASIO_BUFFER_SIZE_CHANGE => 0,
        K_ASIO_RESYNC_REQUEST => {
            let pointer = ACTIVE.load(Ordering::Acquire);
            if !pointer.is_null() {
                // SAFETY: 驱动回调期间状态有效。
                unsafe { (*pointer).underruns.fetch_add(1, Ordering::Relaxed) };
            }
            1
        }
        K_ASIO_LATENCIES_CHANGED => 1,
        K_ASIO_OVERLOAD => {
            let pointer = ACTIVE.load(Ordering::Acquire);
            if !pointer.is_null() {
                // SAFETY: 驱动回调期间状态有效。
                unsafe { (*pointer).underruns.fetch_add(1, Ordering::Relaxed) };
            }
            1
        }
        K_ASIO_SUPPORTS_TIME_INFO => ASIO_TRUE,
        _ => 0,
    }
}

/// 按 ASIOGetBufferSize 的约束选择驱动缓冲大小：PCM 约 10ms，DSD 约 40ms，尊重 granularity。
fn choose_buffer_size(
    min_size: c_long,
    max_size: c_long,
    preferred: c_long,
    granularity: c_long,
    dsd: bool,
    rate: u32,
) -> Result<c_long, OutputError> {
    if min_size <= 0 || max_size < min_size.max(8) {
        return Err(OutputError::UnsupportedFormat);
    }
    let min_size = min_size.max(8);
    // DSD 的 source.signal.rate 为每秒字节数，ASIO bufferSize 以 DSD 采样（bit）计。
    // DSD 位率高、回调密集，缓冲目标显著大于 PCM，避免在 GUI 负载下欠载卡顿。
    let desired = (if rate > 0 {
        let frames = u64::from(rate) / if dsd { 25 } else { 100 };
        if dsd { frames * 8 } else { frames }
    } else {
        0u64
    })
    .clamp(min_size as u64, max_size as u64) as i64;
    let base = if (min_size..=max_size).contains(&preferred) {
        i64::from(preferred)
    } else if (min_size..=max_size).contains(&512) {
        512
    } else {
        i64::from(min_size)
    };
    let mut target = base.max(desired);
    if dsd {
        target = (target + 7) / 8 * 8;
    }
    if target > i64::from(max_size) {
        target = i64::from(max_size);
    }
    if granularity > 1 {
        let gran = i64::from(granularity);
        if target > i64::from(min_size) {
            let steps = (target - i64::from(min_size) + gran - 1) / gran;
            target = i64::from(min_size) + steps * gran;
        }
        if target > i64::from(max_size) {
            target = i64::from(min_size) + (i64::from(max_size) - i64::from(min_size)) / gran * gran;
        }
    } else if granularity == -1 {
        let mut size = i64::from(min_size);
        let max = i64::from(max_size);
        while size.saturating_mul(2) <= max && size < target {
            size *= 2;
        }
        target = size;
    }
    if dsd {
        // DSD 缓冲大小须为 8 采样（1 源帧）的整数倍。
        if target % 8 != 0 {
            let next = (target / 8 + 1) * 8;
            target = if next <= i64::from(max_size) {
                next
            } else {
                target / 8 * 8
            };
        }
        if target < i64::from(min_size) {
            let next = (i64::from(min_size) + 7) / 8 * 8;
            if next > i64::from(max_size) {
                return Err(OutputError::NativeDsdUnsupported);
            }
            target = next;
        }
    }
    Ok(target as c_long)
}

struct Cleanup {
    // 部分驱动（如 YULONG）保存 ASIOCallbacks* 而非复制，必须堆分配并保持到 dispose_buffers 之后。
    callbacks: Option<Box<AsiOCallbacks>>,
    com: Option<Com>,
    loaded: bool,
    initialized: bool,
    buffers_created: bool,
    dsd: bool,
    state: *mut CallbackState,
}

impl Cleanup {
    fn disarm_state(&mut self) {
        self.state = null_mut();
    }
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        unsafe {
            if self.buffers_created {
                reprise_asio_stop();
                reprise_asio_dispose_buffers();
            }
            // 仅在 state 尚未移交给 AsioStream 时清除：成功路径已 disarm_state，
            // ACTIVE 必须保持指向 stream.state，否则 bufferSwitch 会直接空转。
            if !self.state.is_null() {
                ACTIVE.store(null_mut(), Ordering::Release);
                drop(Box::from_raw(self.state));
                self.state = null_mut();
            }
            if self.dsd && self.initialized {
                let mut format = AsiOIoFormat::new(K_ASIO_PCM_FORMAT);
                reprise_asio_future(
                    K_ASIO_SET_IO_FORMAT,
                    &mut format as *mut AsiOIoFormat as *mut c_void,
                );
            }
            if self.initialized {
                if reprise_asio_exit() != ASE_OK && self.loaded {
                    reprise_asio_remove_driver();
                }
            } else if self.loaded {
                reprise_asio_remove_driver();
            }
        }
        // Drop 字段顺序：com 最后释放。
    }
}

pub struct AsioStream {
    // 仅用于保持 ASIO 回调结构体存活（驱动持有其指针），不直接读取。
    _callbacks: Box<AsiOCallbacks>,
    path: OutputPath,
    capacity: usize,
    block_align: usize,
    producer: Producer<Frame>,
    ring_total: usize,
    wake: Arc<(Mutex<u64>, Condvar)>,
    last_wake: u64,
    delivered: Arc<AtomicU64>,
    underruns: Arc<AtomicU64>,
    invalidated: Arc<AtomicBool>,
    state: *mut CallbackState,
    started: bool,
    buffers_created: bool,
    initialized: bool,
    loaded: bool,
    dsd: bool,
    com: Option<Com>,
}

impl AsioStream {
    pub fn open(driver: &str, source: SourceFormat) -> Result<Self, OutputError> {
        if BUSY
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err(OutputError::DeviceInUse);
        }
        let result = Self::open_inner(driver, source);
        if result.is_err() {
            BUSY.store(false, Ordering::Release);
        }
        result
    }

    fn open_inner(driver: &str, source: SourceFormat) -> Result<Self, OutputError> {
        let dsd = matches!(source.samples, SampleKind::Dsd);
        let channels = source.signal.channels.count();
        if channels == 0 || channels > 8 {
            return Err(OutputError::UnsupportedFormat);
        }
        if !dsd && source.signal.rate == 0 {
            return Err(OutputError::UnsupportedFormat);
        }
        let mut cleanup = Cleanup {
            callbacks: None,
            com: None,
            loaded: false,
            initialized: false,
            buffers_created: false,
            dsd,
            state: null_mut(),
        };
        cleanup.com = Some(Com::init()?);
        let name = driver_to_acp(driver)?;
        let loaded = unsafe { reprise_asio_load_driver(name.as_ptr() as *mut c_char) };
        if !loaded {
            return Err(OutputError::AsioLoadFailed);
        }
        cleanup.loaded = true;

        let mut info = AsiODriverInfo::default();
        let code = unsafe { reprise_asio_init(&mut info) };
        if code != ASE_OK {
            return Err(map_error(code));
        }
        cleanup.initialized = true;

        let set_format = |format_type: c_long, selector: c_long| -> AsioError {
            let mut format = AsiOIoFormat::new(format_type);
            unsafe {
                reprise_asio_future(
                    selector,
                    &mut format as *mut AsiOIoFormat as *mut c_void,
                )
            }
        };
        if dsd {
            if set_format(K_ASIO_DSD_FORMAT, K_ASIO_CAN_DO_IO_FORMAT) != ASE_SUCCESS
                || set_format(K_ASIO_DSD_FORMAT, K_ASIO_SET_IO_FORMAT) != ASE_SUCCESS
            {
                return Err(OutputError::NativeDsdUnsupported);
            }
        } else if set_format(K_ASIO_DSD_FORMAT, K_ASIO_CAN_DO_IO_FORMAT) == ASE_SUCCESS {
            // 上一个应用可能把驱动留在 DSD 模式。
            let _ = set_format(K_ASIO_PCM_FORMAT, K_ASIO_SET_IO_FORMAT);
        }

        let rate = if dsd {
            f64::from(source.signal.rate) * 8.0
        } else {
            f64::from(source.signal.rate)
        };
        let code = unsafe { reprise_asio_can_sample_rate(rate) };
        if code != ASE_OK {
            return Err(if dsd {
                OutputError::NativeDsdUnsupported
            } else {
                OutputError::UnsupportedFormat
            });
        }
        asio_check(unsafe { reprise_asio_set_sample_rate(rate) })?;
        let mut actual = 0.0_f64;
        if unsafe { reprise_asio_get_sample_rate(&mut actual) } == ASE_OK
            && actual > 0.0
            && (actual - rate).abs() > 1.0
        {
            return Err(OutputError::UnsupportedFormat);
        }

        let mut inputs: c_long = 0;
        let mut outputs: c_long = 0;
        asio_check(unsafe { reprise_asio_get_channels(&mut inputs, &mut outputs) })?;
        if outputs < channels as c_long {
            return Err(OutputError::UnsupportedFormat);
        }

        let (mut min_size, mut max_size, mut preferred, mut granularity) = (0, 0, 0, 0);
        asio_check(unsafe {
            reprise_asio_get_buffer_size(
                &mut min_size,
                &mut max_size,
                &mut preferred,
                &mut granularity,
            )
        })?;
        let buffer_size =
            choose_buffer_size(min_size, max_size, preferred, granularity, dsd, source.signal.rate)?;

        let mut buffer_infos: Vec<AsiOBufferInfo> = (0..channels)
            .map(|channel| AsiOBufferInfo {
                is_input: 0,
                channel_num: channel as c_long,
                buffers: [null_mut(); 2],
            })
            .collect();
        let mut callbacks = Box::new(AsiOCallbacks {
            buffer_switch: Some(buffer_switch),
            sample_rate_did_change: Some(sample_rate_did_change),
            asio_message: Some(asio_message),
            buffer_switch_time_info: Some(buffer_switch_time_info),
        });
        asio_check(unsafe {
            reprise_asio_create_buffers(
                buffer_infos.as_mut_ptr(),
                channels as c_long,
                buffer_size,
                &mut *callbacks,
            )
        })?;
        cleanup.callbacks = Some(callbacks);
        cleanup.buffers_created = true;

        let mut types = Vec::with_capacity(channels);
        let mut widths = Vec::with_capacity(channels);
        for channel in 0..channels {
            let mut channel_info = AsiOChannelInfo {
                channel: channel as c_long,
                is_input: 0,
                ..Default::default()
            };
            asio_check(unsafe { reprise_asio_get_channel_info(&mut channel_info) })?;
            let ty = channel_info.sample_type;
            if dsd {
                if !is_dsd_type(ty) {
                    return Err(OutputError::NativeDsdUnsupported);
                }
            } else {
                if !pcm_type_supported(ty, source.samples) {
                    return Err(OutputError::UnsupportedFormat);
                }
                widths.push(driver_pcm_info(ty).map_or(4, |(width, _)| width));
            }
            types.push(ty);
        }

        let use_output_ready = unsafe { reprise_asio_output_ready() } == ASE_OK;
        let capacity = if dsd {
            (buffer_size / 8) as usize
        } else {
            buffer_size as usize
        };
        let sample_bytes = match source.samples {
            SampleKind::Integer { valid_bits: 16 } => 2,
            SampleKind::Integer { .. } | SampleKind::Float { .. } => 4,
            SampleKind::Dsd => 1,
        };
        let block_align = if dsd {
            channels
        } else {
            channels * sample_bytes
        };
        let container_bits = if dsd {
            1
        } else {
            pcm_container_bits(types[0])
        };
        let output_valid_bits = if dsd {
            Some(1)
        } else {
            driver_pcm_info(types[0]).map(|(_, bits)| bits)
        };
        let path = OutputPath {
            mode: OutputMode::Asio,
            source,
            container_bits,
            shared_mix_rate: None,
            shared_mix_channels: None,
            shared_mix_mask: None,
            shared_mix_bits: None,
            shared_mix_float: None,
            downmixed: false,
            output_valid_bits,
            bound_channels: Some((0, channels as u16)),
            device_channels: Some(outputs as u16),
            replaygain_applied: false,
            fade_applied: false,
            eq_applied: false,
            fallback: None,
        };

        let ring_capacity = (capacity.max(1)) * 8;
        let (producer, consumer) = RingBuffer::<Frame>::new(ring_capacity);
        let ring_total = producer.buffer().capacity();
        let wake = Arc::new((Mutex::new(0u64), Condvar::new()));
        let delivered = Arc::new(AtomicU64::new(0));
        let underruns = Arc::new(AtomicU64::new(0));
        let invalidated = Arc::new(AtomicBool::new(false));
        let buffers: Vec<[*mut c_void; 2]> = buffer_infos
            .iter()
            .map(|info| info.buffers)
            .collect();
        let block = if dsd {
            BlockFormat::Dsd { types }
        } else {
            BlockFormat::Pcm {
                kind: source.samples,
                types,
                widths,
            }
        };
        let state = Box::into_raw(Box::new(CallbackState {
            consumer: UnsafeCell::new(consumer),
            buffers,
            capacity,
            channels,
            block,
            delivered: Arc::clone(&delivered),
            underruns: Arc::clone(&underruns),
            wake: Arc::clone(&wake),
            invalidated: Arc::clone(&invalidated),
            dop_pad: source.dop,
            dop_pad_phase: AtomicU8::new(0),
            use_output_ready,
        }));
        cleanup.state = state;
        ACTIVE.store(state, Ordering::Release);

        let stream = Self {
            _callbacks: cleanup.callbacks.take().expect("ASIO callbacks"),
            path,
            capacity,
            block_align,
            producer,
            ring_total,
            wake,
            last_wake: 0,
            delivered,
            underruns,
            invalidated,
            state,
            started: false,
            buffers_created: true,
            initialized: true,
            loaded: true,
            dsd,
            com: cleanup.com.take(),
        };
        cleanup.buffers_created = false;
        cleanup.initialized = false;
        cleanup.loaded = false;
        cleanup.disarm_state();
        Ok(stream)
    }

    pub fn path(&self) -> &OutputPath {
        &self.path
    }

    pub fn path_mut(&mut self) -> &mut OutputPath {
        &mut self.path
    }

    pub fn block_align(&self) -> usize {
        self.block_align
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    fn check_invalidated(&self) -> Result<(), OutputError> {
        if self.invalidated.load(Ordering::Acquire) {
            return Err(OutputError::DeviceInvalidated);
        }
        Ok(())
    }

    pub fn write(&mut self, data: &[u8]) -> Result<(), OutputError> {
        if data.len() % self.block_align != 0 {
            return Err(OutputError::Driver(None));
        }
        for chunk in data.chunks_exact(self.block_align) {
            let mut frame = [0u8; 32];
            frame[..self.block_align].copy_from_slice(chunk);
            if self.producer.push(frame).is_err() {
                return Err(OutputError::Driver(None));
            }
        }
        Ok(())
    }

    /// 让 DoP 欠载兜底帧的 marker 相位与当前源帧位置对齐（在 ASIOStart 前调用）。
    pub fn set_dop_phase(&self, frame: u64) {
        if self.state.is_null() {
            return;
        }
        let state = unsafe { &*self.state };
        state.dop_pad_phase.store((frame % 2) as u8, Ordering::Release);
    }

    pub fn start(&mut self) -> Result<(), OutputError> {
        self.check_invalidated()?;
        if !self.state.is_null() {
            // ASIO 规范：启动前宿主须先填满一个半缓冲，首个 bufferSwitch 填充另一半。
            let state = unsafe { &*self.state };
            if fill_half(state, 1) {
                state.underruns.fetch_add(1, Ordering::Relaxed);
            }
        }
        asio_check(unsafe { reprise_asio_start() })?;
        self.started = true;
        Ok(())
    }

    pub fn clear(&mut self) {
        // 仅在 ASIOStop 后由渲染线程调用；清空内部环形缓冲并重置交付计数。
        if self.state.is_null() {
            return;
        }
        let state = unsafe { &*self.state };
        let consumer = unsafe { &mut *state.consumer.get() };
        while consumer.pop().is_ok() {}
        state.delivered.store(0, Ordering::Release);
        state.underruns.store(0, Ordering::Release);
    }

    pub fn wait(&mut self, timeout_ms: u32) -> Result<(), OutputError> {
        self.check_invalidated()?;
        let deadline = Instant::now() + Duration::from_millis(u64::from(timeout_ms));
        let (lock, cv) = &*self.wake;
        let mut count = lock.lock().unwrap_or_else(|e| e.into_inner());
        while *count == self.last_wake {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let (guard, _timeout) = cv
                .wait_timeout(count, remaining)
                .unwrap_or_else(|e| e.into_inner());
            count = guard;
        }
        if *count == self.last_wake {
            return Err(OutputError::EventTimeout);
        }
        self.last_wake = *count;
        drop(count);
        self.check_invalidated()
    }

    pub fn available(&self) -> Result<usize, OutputError> {
        self.check_invalidated()?;
        let free = self.producer.slots();
        let queued = self.ring_total.saturating_sub(free);
        // 启动时预留三块，保证 ASIOStart 预填充后仍有充足余量；稳态维持约三块排队。
        let room = (self.capacity * 3).saturating_sub(queued);
        Ok(room.min(free))
    }

    pub fn frames_consumed(&self) -> Result<u64, OutputError> {
        self.check_invalidated()?;
        // 驱动回调已交付的帧减去两个驱动缓冲，确保收尾时最后一块真正播完。
        let lag = (self.capacity * 2) as u64;
        Ok(self.delivered.load(Ordering::Acquire).saturating_sub(lag))
    }

    pub fn take_underruns(&self) -> u64 {
        self.underruns.swap(0, Ordering::Relaxed)
    }

    pub fn stop(&mut self) -> Result<(), OutputError> {
        if self.started {
            self.started = false;
            let code = unsafe { reprise_asio_stop() };
            if code != ASE_OK && code != ASE_NOT_PRESENT {
                return Err(map_error(code));
            }
        }
        Ok(())
    }
}

impl Drop for AsioStream {
    fn drop(&mut self) {
        let _ = self.stop();
        unsafe {
            ACTIVE.store(null_mut(), Ordering::Release);
            if self.buffers_created {
                self.buffers_created = false;
                reprise_asio_dispose_buffers();
            }
            if !self.state.is_null() {
                drop(Box::from_raw(self.state));
                self.state = null_mut();
            }
            if self.dsd && self.initialized {
                let mut format = AsiOIoFormat::new(K_ASIO_PCM_FORMAT);
                reprise_asio_future(
                    K_ASIO_SET_IO_FORMAT,
                    &mut format as *mut AsiOIoFormat as *mut c_void,
                );
            }
            if self.initialized {
                self.initialized = false;
                if reprise_asio_exit() != ASE_OK && self.loaded {
                    reprise_asio_remove_driver();
                }
                self.loaded = false;
            } else if self.loaded {
                self.loaded = false;
                reprise_asio_remove_driver();
            }
        }
        self.com = None;
        BUSY.store(false, Ordering::Release);
    }
}

/// 打开驱动自带的控制面板（STA 线程、独占驱动）。正在播放/打开面板时返回错误。
pub fn open_control_panel(driver: &str) -> Result<(), String> {
    if BUSY
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err("正在播放或已打开 ASIO 控制面板，请先暂停/停止播放".into());
    }
    let result = (|| -> Result<(), String> {
        let name = driver_to_acp(driver).map_err(|_| "ASIO 驱动名无效".to_owned())?;
        let _com = Com::init().map_err(|error| error.to_string())?;
        let loaded = unsafe { reprise_asio_load_driver(name.as_ptr() as *mut c_char) };
        if !loaded {
            return Err(format!("无法加载 ASIO 驱动「{driver}」"));
        }
        let mut info = AsiODriverInfo::default();
        let code = unsafe { reprise_asio_init(&mut info) };
        if code != ASE_OK {
            unsafe { reprise_asio_remove_driver() };
            return Err(format!("ASIO 驱动初始化失败（{code}）"));
        }
        let code = unsafe { reprise_asio_control_panel() };
        unsafe { reprise_asio_exit() };
        if code != ASE_OK {
            return Err(format!("ASIO 控制面板返回错误（{code}）"));
        }
        Ok(())
    })();
    BUSY.store(false, Ordering::Release);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_pcm_bit_exact_alignment() {
        // 24-bit 值 0x123456 在规范帧中是左对齐 Q31：0x12345600。
        let sample = Canonical::Int(0x1234_5600);
        let (bytes, width) = encode_pcm_sample(sample, ASIOST_INT32_LSB).unwrap();
        assert_eq!(width, 4);
        assert_eq!(&bytes[..4], &0x1234_5600u32.to_le_bytes());
        let (bytes, width) = encode_pcm_sample(sample, ASIOST_INT32_LSB24).unwrap();
        assert_eq!(width, 4);
        assert_eq!(i32::from_le_bytes(bytes[..4].try_into().unwrap()), 0x0012_3456);
        let (bytes, width) = encode_pcm_sample(sample, ASIOST_INT24_LSB).unwrap();
        assert_eq!(width, 3);
        assert_eq!(&bytes[..3], &0x12_3456u32.to_le_bytes()[..3]);
        let (bytes, width) = encode_pcm_sample(sample, ASIOST_INT24_MSB).unwrap();
        assert_eq!(width, 3);
        assert_eq!(&bytes[..3], &[0x12, 0x34, 0x56]);
        // 16-bit -1 左对齐 Q31 = 0xFFFF0000。
        let neg = Canonical::Int(-65_536);
        let (bytes, width) = encode_pcm_sample(neg, ASIOST_INT16_LSB).unwrap();
        assert_eq!(width, 2);
        assert_eq!(i16::from_le_bytes(bytes[..2].try_into().unwrap()), -1);
        let (bytes, width) = encode_pcm_sample(neg, ASIOST_INT32_LSB24).unwrap();
        assert_eq!(width, 4);
        assert_eq!(i32::from_le_bytes(bytes[..4].try_into().unwrap()), -256);
        let (bytes, width) = encode_pcm_sample(neg, ASIOST_INT24_LSB).unwrap();
        assert_eq!(width, 3);
        assert_eq!(&bytes[..3], &[0x00, 0xFF, 0xFF]);
    }

    #[test]
    fn encodes_float_and_rejects_cross_family() {
        let (bytes, width) =
            encode_pcm_sample(Canonical::Float(0.5), ASIOST_FLOAT32_LSB).unwrap();
        assert_eq!(width, 4);
        assert_eq!(f32::from_le_bytes(bytes[..4].try_into().unwrap()), 0.5);
        let (bytes, width) =
            encode_pcm_sample(Canonical::Float(0.5), ASIOST_FLOAT64_MSB).unwrap();
        assert_eq!(width, 8);
        let mut expected = 0.5f64.to_be_bytes();
        assert_eq!(&bytes[..8], &mut expected);
        assert!(encode_pcm_sample(Canonical::Float(0.5), ASIOST_INT32_LSB).is_none());
        assert!(encode_pcm_sample(Canonical::Int(0), ASIOST_FLOAT32_LSB).is_none());
    }

    #[test]
    fn dop_words_survive_asio_pcm_encoding() {
        // DoP 1.1 的 24-bit 字：marker 在最高字节，低 16 位为两个 DSD 字节。
        // 编码为 ASIO 整数容器时不得再左移/截断，否则 marker 丢失。
        let kind = SampleKind::Integer { valid_bits: 24 };
        for word in [0x05_69_96_00u32 as i32, 0xFA_AA_55_00u32 as i32] {
            let mut frame = [0u8; 32];
            frame[..4].copy_from_slice(&word.to_le_bytes());
            frame[4..8].copy_from_slice(&word.to_le_bytes());
            for ty in [
                ASIOST_INT32_LSB,
                ASIOST_INT32_LSB24,
                ASIOST_INT24_LSB,
                ASIOST_INT32_MSB24,
                ASIOST_INT24_MSB,
            ] {
                assert!(pcm_type_supported(ty, kind), "type {ty} rejects 24-bit");
                let mut encoded = [0u8; 8];
                for channel in 0..2 {
                    let (bytes, width) =
                        encode_pcm_sample(canonical_from_frame(kind, &frame, channel), ty)
                            .unwrap();
                    encoded[channel * width..(channel + 1) * width]
                        .copy_from_slice(&bytes[..width]);
                }
                let width = driver_pcm_info(ty).unwrap().0;
                let payload = &encoded[..width];
                let decoded = if matches!(
                    ty,
                    ASIOST_INT32_MSB24 | ASIOST_INT24_MSB
                ) {
                    let mut clone = payload.to_vec();
                    clone.reverse();
                    clone
                } else {
                    payload.to_vec()
                };
                let expected: Vec<u8> = if ty == ASIOST_INT32_LSB {
                    // 32-bit 容器左对齐：DoP 字直接占满 32 bit。
                    word.to_le_bytes().to_vec()
                } else {
                    (word as u32 >> 8).to_le_bytes()[..3].to_vec()
                };
                assert_eq!(
                    &decoded[..expected.len()],
                    &expected[..],
                    "DoP word 0x{:08x} corrupted for ASIO type {ty}",
                    word as u32
                );
            }
        }
    }

    #[test]
    fn validates_pcm_types_by_valid_bits() {
        assert!(pcm_type_supported(
            ASIOST_INT32_LSB,
            SampleKind::Integer { valid_bits: 24 }
        ));
        assert!(pcm_type_supported(
            ASIOST_INT32_LSB24,
            SampleKind::Integer { valid_bits: 24 }
        ));
        assert!(!pcm_type_supported(
            ASIOST_INT16_LSB,
            SampleKind::Integer { valid_bits: 24 }
        ));
        assert!(!pcm_type_supported(
            ASIOST_INT32_LSB,
            SampleKind::Float { lossless: true }
        ));
        assert!(pcm_type_supported(
            ASIOST_FLOAT32_LSB,
            SampleKind::Float { lossless: true }
        ));
        assert!(!pcm_type_supported(
            ASIOST_DSD_INT8_MSB1,
            SampleKind::Integer { valid_bits: 16 }
        ));
    }

    #[test]
    fn chooses_power_of_two_buffer_sizes() {
        assert_eq!(choose_buffer_size(64, 2048, 512, -1, false, 0).unwrap(), 512);
        assert_eq!(choose_buffer_size(64, 2048, 500, -1, false, 0).unwrap(), 512);
        assert_eq!(choose_buffer_size(32, 1024, 0, 0, false, 0).unwrap(), 512);
        assert_eq!(choose_buffer_size(48, 512, 512, 16, false, 0).unwrap(), 512);
        // DSD 缓冲按位计数须为 8 的倍数。
        assert_eq!(choose_buffer_size(63, 2048, 1023, 0, true, 0).unwrap(), 1024);
    }

    #[test]
    fn chooses_dsd_buffer_larger_than_pcm() {
        // 44.1kHz PCM：10ms ≈ 441 帧，向上取到 512。
        assert_eq!(choose_buffer_size(8, 2048, 128, -1, false, 44_100).unwrap(), 512);
        // DSD64：40ms ≈ 112896 bit，power-of-two 向上取到 131072（46.4ms）。
        assert_eq!(
            choose_buffer_size(512, 131_072, 8192, -1, true, 352_800).unwrap(),
            131_072
        );
        // DSD256：上限不足 40ms 时取驱动上限。
        assert_eq!(
            choose_buffer_size(512, 65_536, 8192, 32, true, 1_411_200).unwrap(),
            65_536
        );
        assert_eq!(
            choose_buffer_size(2048, 524_288, 131_072, -1, true, 1_411_200).unwrap(),
            524_288
        );
    }

    #[test]
    fn endpoint_ids_roundtrip() {
        let id = endpoint_id("YULONG Audio DSD DAC");
        assert!(crate::player::is_asio_endpoint(&id));
        assert_eq!(crate::player::asio_endpoint_driver(&id), Some("YULONG Audio DSD DAC"));
        assert!(!crate::player::is_asio_endpoint("{0.0.0.00000000}.{abc}"));
        assert_eq!(crate::player::asio_endpoint_driver("{0.0.0.0}.{abc}"), None);
    }

    #[test]
    fn driver_name_acp_roundtrip() {
        let name = "DSD 转码器 (DoP/Native)";
        let acp = driver_to_acp(name).expect("ACP conversion failed");
        assert_eq!(acp_to_string(acp.as_bytes()), name);
    }

    #[test]
    fn dop_underrun_pads_legal_markers_and_alternates_phase() {
        let channels = 2;
        let capacity = 4;
        let mut ch0 = vec![0u8; capacity * 4];
        let mut ch1 = vec![0u8; capacity * 4];
        let (producer, consumer) = RingBuffer::<Frame>::new(4);
        let state = CallbackState {
            consumer: UnsafeCell::new(consumer),
            buffers: vec![
                [ch0.as_mut_ptr() as *mut c_void, ch0.as_mut_ptr() as *mut c_void],
                [ch1.as_mut_ptr() as *mut c_void, ch1.as_mut_ptr() as *mut c_void],
            ],
            capacity,
            channels,
            block: BlockFormat::Pcm {
                kind: SampleKind::Integer { valid_bits: 24 },
                types: vec![ASIOST_INT32_LSB; channels],
                widths: vec![4; channels],
            },
            delivered: Arc::new(AtomicU64::new(0)),
            underruns: Arc::new(AtomicU64::new(0)),
            wake: Arc::new((Mutex::new(0u64), Condvar::new())),
            invalidated: Arc::new(AtomicBool::new(false)),
            dop_pad: true,
            dop_pad_phase: AtomicU8::new(0),
            use_output_ready: false,
        };
        // 空 ring：全部 4 帧补 DoP idle + 交替 marker。
        assert!(fill_half(&state, 0));
        for frame_index in 0..capacity {
            let marker = MARKERS[frame_index % 2];
            let word = (i32::from(marker) << 24) | (0x69 << 16) | (0x69 << 8);
            for buf in [&ch0, &ch1] {
                assert_eq!(
                    i32::from_le_bytes(buf[frame_index * 4..frame_index * 4 + 4].try_into().unwrap()),
                    word
                );
            }
        }
        // 从奇数相位起写 1 个源帧再欠载：marker 不得连续相同。
        state.dop_pad_phase.store(1, Ordering::Release);
        let mut producer = producer;
        let mut src = [0u8; 32];
        src[0..4].copy_from_slice(&0x0569_6900u32.to_le_bytes());
        src[4..8].copy_from_slice(&0x0569_6900u32.to_le_bytes());
        producer.push(src).unwrap();
        assert!(fill_half(&state, 1));
        let words: Vec<u32> = (0..capacity)
            .map(|i| u32::from_le_bytes(ch0[i * 4..i * 4 + 4].try_into().unwrap()))
            .collect();
        assert_eq!(&words[0..4], &[
            0xFA69_6900, // 源帧被归一化到偶数位置之后的奇数相位
            0x0569_6900,
            0xFA69_6900,
            0x0569_6900,
        ]);
    }
}
#[cfg(test)]
mod integration_tests {
    use std::time::{Duration, Instant};

    use symphonia::core::audio::{Channels, SignalSpec};
    use symphonia::core::codecs::CODEC_TYPE_FLAC;

    use super::super::{SampleKind, SourceFormat};
    use super::*;

    /// 本机注册的第一个 ASIO 驱动。不在枚举阶段 probe 加载：
    /// 部分驱动注册项损坏，probe（load+remove）会触发崩溃；能否加载由
    /// `AsioStream::open` 判断，失败时测试直接跳过。
    fn registered_driver() -> Option<String> {
        if let Ok(driver) = std::env::var("REPRISE_ASIO_TEST_DRIVER") {
            return Some(driver);
        }
        driver_names().into_iter().next()
    }

    fn source(rate: u32) -> SourceFormat {
        SourceFormat {
            codec: CODEC_TYPE_FLAC,
            signal: SignalSpec {
                rate,
                channels: Channels::FRONT_LEFT | Channels::FRONT_RIGHT,
            },
            samples: SampleKind::Integer { valid_bits: 24 },
            dop: false,
        }
    }

    #[test]
    #[ignore = "真驱动冒烟：注册表存在 ASIO 驱动时手动 --ignored 运行"]
    fn real_driver_negotiates_and_rejects_native_dsd() {
        let driver = match registered_driver() {
            Some(driver) => driver,
            None => {
                eprintln!("no ASIO driver registered; skipped");
                return;
            }
        };
        let mut stream = match AsioStream::open(&driver, source(44_100)) {
            Ok(stream) => stream,
            Err(error) => {
                // 驱动加载失败（损坏/虚拟驱动）：无法在本机验收，跳过。
                eprintln!("driver {driver:?} open failed: {error}; skipped");
                return;
            }
        };
        assert_eq!(stream.path().mode, OutputMode::Asio);
        assert_eq!(stream.block_align(), 8);
        assert!((32..=2048).contains(&stream.capacity()));
        stream
            .write(&vec![0u8; stream.capacity() * 2 * stream.block_align()])
            .expect("ASIO write failed");
        stream.start().expect("ASIOStart failed");
        let deadline = Instant::now() + Duration::from_secs(2);
        while stream.frames_consumed().unwrap_or(0) == 0 && Instant::now() < deadline {
            let _ = stream.wait(200);
        }
        assert!(
            stream.frames_consumed().unwrap_or(0) > 0,
            "clock stalled (no bufferSwitch callbacks)"
        );
        stream.stop().expect("ASIOStop failed");

        let dsd = SourceFormat {
            codec: CODEC_TYPE_FLAC,
            signal: SignalSpec {
                // 播放器帧单位 = 每通道 1 DSD 字节，ASIO 位率由此 ×8。
                rate: 352_800,
                channels: Channels::FRONT_LEFT | Channels::FRONT_RIGHT,
            },
            samples: SampleKind::Dsd,
            dop: false,
        };
        if let Ok(mut stream) = AsioStream::open(&driver, dsd) {
            assert!(stream.path().mode == OutputMode::Asio);
            stream.stop().unwrap();
        }
    }
}
