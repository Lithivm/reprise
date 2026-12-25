// 最小 C shim：ASIO SDK 的 host 侧函数在 Windows 上是 C++ 链接（asio.cpp 的
// extern "C" 块仅覆盖 macOS），Rust FFI 需要 C 链接入口与 C++ 类管理（驱动枚举）。
// 许可证：随 SDK 按 GPLv3 使用（见 third_party/asio-sdk/LICENSE.txt）。
#include <stddef.h>
#include "asiodrivers.h"
#include "asio.h"

extern AsioDrivers* asioDrivers;
bool loadAsioDriver(char* name);

extern "C" {

long reprise_asio_driver_names(char** names, long max_drivers) {
    AsioDrivers drivers;
    return drivers.getDriverNames(names, max_drivers);
}

long reprise_asio_driver_count() {
    AsioDrivers drivers;
    return drivers.asioGetNumDev();
}

bool reprise_asio_load_driver(char* name) { return loadAsioDriver(name); }

void reprise_asio_remove_driver() {
    if (asioDrivers) asioDrivers->removeCurrentDriver();
}

long reprise_asio_init(void* info) { return ASIOInit((ASIODriverInfo*)info); }
long reprise_asio_exit(void) { return ASIOExit(); }
long reprise_asio_start(void) { return ASIOStart(); }
long reprise_asio_stop(void) { return ASIOStop(); }
long reprise_asio_get_channels(long* ins, long* outs) { return ASIOGetChannels(ins, outs); }
long reprise_asio_set_sample_rate(double rate) { return ASIOSetSampleRate(rate); }
long reprise_asio_get_sample_rate(double* rate) { return ASIOGetSampleRate(rate); }
long reprise_asio_can_sample_rate(double rate) { return ASIOCanSampleRate(rate); }

long reprise_asio_get_buffer_size(long* min_size, long* max_size, long* preferred,
                                  long* granularity) {
    return ASIOGetBufferSize(min_size, max_size, preferred, granularity);
}

long reprise_asio_get_channel_info(void* info) { return ASIOGetChannelInfo((ASIOChannelInfo*)info); }

long reprise_asio_create_buffers(void* infos, long num_channels, long buffer_size,
                                 void* callbacks) {
    return ASIOCreateBuffers((ASIOBufferInfo*)infos, num_channels, buffer_size,
                             (ASIOCallbacks*)callbacks);
}

long reprise_asio_dispose_buffers(void) { return ASIODisposeBuffers(); }
long reprise_asio_output_ready(void) { return ASIOOutputReady(); }
long reprise_asio_control_panel(void) { return ASIOControlPanel(); }
long reprise_asio_future(long selector, void* opt) { return ASIOFuture(selector, opt); }

/// 供 Rust 单元测试核对 #[repr(C)] 布局：依次写入 size/offset。
/// 顺序：DriverInfo(size,name,errorMessage,sysRef), BufferInfo(size,channelNum,buffers),
/// ChannelInfo(size,isInput,channelGroup,type,name), Callbacks(size), IoFormat(size),
/// ASIOSamples(size), ASIOTimeStamp(size)。
void reprise_asio_layout(long long* out) {
    long long values[] = {
        (long long)sizeof(ASIODriverInfo),
        (long long)offsetof(ASIODriverInfo, name),
        (long long)offsetof(ASIODriverInfo, errorMessage),
        (long long)offsetof(ASIODriverInfo, sysRef),
        (long long)sizeof(ASIOBufferInfo),
        (long long)offsetof(ASIOBufferInfo, channelNum),
        (long long)offsetof(ASIOBufferInfo, buffers),
        (long long)sizeof(ASIOChannelInfo),
        (long long)offsetof(ASIOChannelInfo, isInput),
        (long long)offsetof(ASIOChannelInfo, channelGroup),
        (long long)offsetof(ASIOChannelInfo, type),
        (long long)offsetof(ASIOChannelInfo, name),
        (long long)sizeof(ASIOCallbacks),
        (long long)sizeof(ASIOIoFormat),
        (long long)sizeof(ASIOSamples),
        (long long)sizeof(ASIOTimeStamp),
    };
    for (size_t i = 0; i < sizeof(values) / sizeof(values[0]); i++) out[i] = values[i];
}

}  // extern "C"
