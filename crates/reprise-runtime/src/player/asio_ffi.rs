//! 自研最小 ASIO FFI（A1）：只声明播放所需的结构与 SDK host 侧 shim 入口，
//! 不引入 bindgen/LLVM。布局由 `ffi_layout_matches_sdk` 对照 C++ 侧 `offsetof` 实测。
//!
//! 行为基准：Steinberg ASIO SDK 2.3（`third_party/asio-sdk/common/asio.h`，GPLv3）。

#![allow(non_camel_case_types, dead_code)]

use core::ffi::{c_char, c_double, c_long, c_void};

pub type AsioBool = c_long;
pub type AsioError = c_long;
pub type AsioSampleType = c_long;

pub const ASE_OK: AsioError = 0;
pub const ASE_SUCCESS: AsioError = 0x3f48_47a0;
pub const ASE_NOT_PRESENT: AsioError = -1000;
pub const ASE_HW_MALFUNCTION: AsioError = -999;
pub const ASE_INVALID_PARAMETER: AsioError = -998;
pub const ASE_INVALID_MODE: AsioError = -997;
pub const ASE_SP_NOT_ADVANCING: AsioError = -996;
pub const ASE_NO_CLOCK: AsioError = -995;
pub const ASE_NO_MEMORY: AsioError = -994;

pub const ASIO_TRUE: AsioBool = 1;

pub const K_ASIO_SET_IO_FORMAT: c_long = 0x2311_1961;
pub const K_ASIO_GET_IO_FORMAT: c_long = 0x2311_1983;
pub const K_ASIO_CAN_DO_IO_FORMAT: c_long = 0x2311_2004;

pub const K_ASIO_PCM_FORMAT: c_long = 0;
pub const K_ASIO_DSD_FORMAT: c_long = 1;

pub const K_ASIO_SELECTOR_SUPPORTED: c_long = 1;
pub const K_ASIO_ENGINE_VERSION: c_long = 2;
pub const K_ASIO_RESET_REQUEST: c_long = 3;
pub const K_ASIO_BUFFER_SIZE_CHANGE: c_long = 4;
pub const K_ASIO_RESYNC_REQUEST: c_long = 5;
pub const K_ASIO_LATENCIES_CHANGED: c_long = 6;
pub const K_ASIO_SUPPORTS_TIME_INFO: c_long = 7;
pub const K_ASIO_SUPPORTS_TIME_CODE: c_long = 8;
pub const K_ASIO_OVERLOAD: c_long = 15;

/// host 侧实现的 ASIO 引擎版本（asioMessage 的 kAsioEngineVersion 返回值）。
pub const ASIO_ENGINE_VERSION: c_long = 2;

// PCM sample types（左对齐基础类型 / 右对齐的 32-bit 变体，见 SDK 文档 7. Type definitions）。
pub const ASIOST_INT16_MSB: AsioSampleType = 0;
pub const ASIOST_INT24_MSB: AsioSampleType = 1;
pub const ASIOST_INT32_MSB: AsioSampleType = 2;
pub const ASIOST_FLOAT32_MSB: AsioSampleType = 3;
pub const ASIOST_FLOAT64_MSB: AsioSampleType = 4;
pub const ASIOST_INT32_MSB16: AsioSampleType = 8;
pub const ASIOST_INT32_MSB18: AsioSampleType = 9;
pub const ASIOST_INT32_MSB20: AsioSampleType = 10;
pub const ASIOST_INT32_MSB24: AsioSampleType = 11;
pub const ASIOST_INT16_LSB: AsioSampleType = 16;
pub const ASIOST_INT24_LSB: AsioSampleType = 17;
pub const ASIOST_INT32_LSB: AsioSampleType = 18;
pub const ASIOST_FLOAT32_LSB: AsioSampleType = 19;
pub const ASIOST_FLOAT64_LSB: AsioSampleType = 20;
pub const ASIOST_INT32_LSB16: AsioSampleType = 24;
pub const ASIOST_INT32_LSB18: AsioSampleType = 25;
pub const ASIOST_INT32_LSB20: AsioSampleType = 26;
pub const ASIOST_INT32_LSB24: AsioSampleType = 27;

// DSD sample types（ASIO 2.2 DSD extension）。
pub const ASIOST_DSD_INT8_LSB1: AsioSampleType = 32;
pub const ASIOST_DSD_INT8_MSB1: AsioSampleType = 33;
pub const ASIOST_DSD_INT8_NER8: AsioSampleType = 40;

#[repr(C)]
pub struct AsiODriverInfo {
    pub asio_version: c_long,
    pub driver_version: c_long,
    pub name: [c_char; 32],
    pub error_message: [c_char; 124],
    pub sys_ref: *mut c_void,
}

impl Default for AsiODriverInfo {
    fn default() -> Self {
        Self {
            asio_version: 0,
            driver_version: 0,
            name: [0; 32],
            error_message: [0; 124],
            sys_ref: std::ptr::null_mut(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AsiOBufferInfo {
    pub is_input: AsioBool,
    pub channel_num: c_long,
    pub buffers: [*mut c_void; 2],
}

#[repr(C)]
pub struct AsiOCallbacks {
    pub buffer_switch: Option<extern "C" fn(c_long, AsioBool)>,
    pub sample_rate_did_change: Option<extern "C" fn(c_double)>,
    pub asio_message: Option<
        extern "C" fn(c_long, c_long, *mut c_void, *mut c_double) -> c_long,
    >,
    pub buffer_switch_time_info:
        Option<extern "C" fn(*mut AsiOTime, c_long, AsioBool) -> *mut AsiOTime>,
}

#[repr(C)]
pub struct AsiOTime {
    _opaque: [u8; 0],
}

#[repr(C)]
pub struct AsiOChannelInfo {
    pub channel: c_long,
    pub is_input: AsioBool,
    pub is_active: AsioBool,
    pub channel_group: c_long,
    pub sample_type: AsioSampleType,
    pub name: [c_char; 32],
}

impl Default for AsiOChannelInfo {
    fn default() -> Self {
        Self {
            channel: 0,
            is_input: 0,
            is_active: 0,
            channel_group: 0,
            sample_type: 0,
            name: [0; 32],
        }
    }
}

#[repr(C)]
pub struct AsiOIoFormat {
    pub format_type: c_long,
    pub future: [u8; 512 - core::mem::size_of::<c_long>()],
}

impl AsiOIoFormat {
    pub fn new(format_type: c_long) -> Self {
        Self {
            format_type,
            future: [0; 512 - core::mem::size_of::<c_long>()],
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct AsiOSamples {
    pub hi: u32,
    pub lo: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct AsiOTimeStamp {
    pub hi: u32,
    pub lo: u32,
}

unsafe extern "C" {
    pub fn reprise_asio_driver_names(names: *mut *mut c_char, max_drivers: c_long) -> c_long;
    pub fn reprise_asio_driver_count() -> c_long;
    pub fn reprise_asio_load_driver(name: *mut c_char) -> bool;
    pub fn reprise_asio_remove_driver();
    pub fn reprise_asio_init(info: *mut AsiODriverInfo) -> AsioError;
    pub fn reprise_asio_exit() -> AsioError;
    pub fn reprise_asio_start() -> AsioError;
    pub fn reprise_asio_stop() -> AsioError;
    pub fn reprise_asio_get_channels(inputs: *mut c_long, outputs: *mut c_long) -> AsioError;
    pub fn reprise_asio_set_sample_rate(rate: c_double) -> AsioError;
    pub fn reprise_asio_get_sample_rate(rate: *mut c_double) -> AsioError;
    pub fn reprise_asio_can_sample_rate(rate: c_double) -> AsioError;
    pub fn reprise_asio_get_buffer_size(
        min_size: *mut c_long,
        max_size: *mut c_long,
        preferred: *mut c_long,
        granularity: *mut c_long,
    ) -> AsioError;
    pub fn reprise_asio_get_channel_info(info: *mut AsiOChannelInfo) -> AsioError;
    pub fn reprise_asio_create_buffers(
        infos: *mut AsiOBufferInfo,
        num_channels: c_long,
        buffer_size: c_long,
        callbacks: *mut AsiOCallbacks,
    ) -> AsioError;
    pub fn reprise_asio_dispose_buffers() -> AsioError;
    pub fn reprise_asio_output_ready() -> AsioError;
    pub fn reprise_asio_control_panel() -> AsioError;
    pub fn reprise_asio_future(selector: c_long, opt: *mut c_void) -> AsioError;
    fn reprise_asio_layout(out: *mut i64);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffi_layout_matches_sdk() {
        let mut values = [0i64; 16];
        unsafe { reprise_asio_layout(values.as_mut_ptr()) };
        let expected = [
            core::mem::size_of::<AsiODriverInfo>() as i64,
            core::mem::offset_of!(AsiODriverInfo, name) as i64,
            core::mem::offset_of!(AsiODriverInfo, error_message) as i64,
            core::mem::offset_of!(AsiODriverInfo, sys_ref) as i64,
            core::mem::size_of::<AsiOBufferInfo>() as i64,
            core::mem::offset_of!(AsiOBufferInfo, channel_num) as i64,
            core::mem::offset_of!(AsiOBufferInfo, buffers) as i64,
            core::mem::size_of::<AsiOChannelInfo>() as i64,
            core::mem::offset_of!(AsiOChannelInfo, is_input) as i64,
            core::mem::offset_of!(AsiOChannelInfo, channel_group) as i64,
            core::mem::offset_of!(AsiOChannelInfo, sample_type) as i64,
            core::mem::offset_of!(AsiOChannelInfo, name) as i64,
            core::mem::size_of::<AsiOCallbacks>() as i64,
            core::mem::size_of::<AsiOIoFormat>() as i64,
            core::mem::size_of::<AsiOSamples>() as i64,
            core::mem::size_of::<AsiOTimeStamp>() as i64,
        ];
        assert_eq!(values, expected, "Rust FFI 布局与 ASIO SDK 不一致");
    }
}
