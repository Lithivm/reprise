use std::{
    fmt,
    marker::PhantomData,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

use symphonia::core::audio::Channels;
use wasapi::{
    AudioClient, AudioClock, AudioRenderClient, Device, DeviceEnumerator, DeviceEventCallbacks,
    DeviceEventRegistration, DeviceState, Direction, Handle, SampleType, ShareMode, StreamMode,
    WasapiError, WaveFormat, GUID,
};

use super::{OutputPreference, SampleKind, SourceFormat};

const BUFFER_SIZE_NOT_ALIGNED: u32 = 0x8889_0019;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputMode {
    Exclusive,
    Shared,
    Asio,
}

#[derive(Clone, Debug)]
pub struct OutputPath {
    pub mode: OutputMode,
    pub source: SourceFormat,
    pub container_bits: u16,
    pub shared_mix_rate: Option<u32>,
    pub shared_mix_channels: Option<u16>,
    pub shared_mix_mask: Option<u32>,
    pub shared_mix_bits: Option<u16>,
    pub shared_mix_float: Option<bool>,
    /// 源多声道在输出端按 Lo/Ro 矩阵下混（非 bit-perfect）。
    pub downmixed: bool,
    /// ASIO 驱动实际有效位深（整数/浮点样本有效位）；WASAPI 为 None。
    pub output_valid_bits: Option<u32>,
    /// ASIO 实际绑定的输出通道（起始通道，数量）；WASAPI 为 None。
    pub bound_channels: Option<(u16, u16)>,
    /// ASIO 驱动报告的总输出通道数；WASAPI 为 None。
    pub device_channels: Option<u16>,
    /// 本曲目当前是否实际施加了 ReplayGain 增益（位流恒为 false）。
    pub replaygain_applied: bool,
    /// 本曲目当前是否实际施加了淡入淡出包络（非 bit-perfect，SP-SIG-03）。
    pub fade_applied: bool,
    /// 本曲目当前是否实际施加了参数 EQ（非 bit-perfect，SP-SIG-03）。
    pub eq_applied: bool,
    pub fallback: Option<OutputError>,
}

impl OutputPath {
    pub fn bit_perfect(&self, volume: u8) -> bool {
        if self.downmixed || self.replaygain_applied || self.fade_applied || self.eq_applied {
            return false;
        }
        if self.source.dop {
            return self.mode != OutputMode::Shared;
        }
        self.mode != OutputMode::Shared
            && volume == 100
            && self.source.samples != (SampleKind::Float { lossless: false })
    }

    pub fn reasons(&self, volume: u8) -> Vec<OutputReason> {
        let mut reasons = Vec::new();
        if self.downmixed {
            reasons.push(OutputReason::ChannelMapped);
        }
        if self.mode == OutputMode::Shared {
            reasons.push(OutputReason::SharedMode);
        }
        if self.source.samples == (SampleKind::Float { lossless: false }) {
            reasons.push(OutputReason::LossySource);
        }
        let bitstream = self.source.dop || matches!(self.source.samples, SampleKind::Dsd);
        if !bitstream && volume < 100 {
            reasons.push(OutputReason::VolumeApplied);
        }
        if self.replaygain_applied && !bitstream {
            reasons.push(OutputReason::ReplayGainApplied);
        }
        if self.fade_applied && !bitstream {
            reasons.push(OutputReason::FadeApplied);
        }
        if self.eq_applied && !bitstream {
            reasons.push(OutputReason::EqApplied);
        }
        let source_float = matches!(self.source.samples, SampleKind::Float { .. });
        let source_bits = match self.source.samples {
            SampleKind::Integer { valid_bits } => valid_bits,
            SampleKind::Float { .. } => 32,
            SampleKind::Dsd => 1,
        };
        // ASIO 驱动有效位深低于源位深时属于真实精度损失；零扩展不在此列。
        if self.output_valid_bits.is_some_and(|bits| bits < source_bits) {
            reasons.push(OutputReason::BitDepthConverted);
        }
        if self
            .shared_mix_rate
            .is_some_and(|rate| rate != self.source.signal.rate)
        {
            reasons.push(OutputReason::Resampled);
        }
        if self
            .shared_mix_float
            .is_some_and(|float| float != source_float)
        {
            reasons.push(OutputReason::SampleFormatConverted);
        }
        if self
            .shared_mix_bits
            .is_some_and(|bits| u32::from(bits) != source_bits)
        {
            reasons.push(OutputReason::BitDepthConverted);
        }
        if self
            .shared_mix_channels
            .is_some_and(|channels| usize::from(channels) != self.source.signal.channels.count())
            || self
                .shared_mix_mask
                .is_some_and(|mask| mask != 0 && mask != self.source.signal.channels.bits())
        {
            reasons.push(OutputReason::ChannelMapped);
        }
        reasons
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputReason {
    SharedMode,
    LossySource,
    VolumeApplied,
    Resampled,
    SampleFormatConverted,
    BitDepthConverted,
    ChannelMapped,
    ReplayGainApplied,
    FadeApplied,
    EqApplied,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputError {
    MissingDevice,
    DeviceInUse,
    ExclusiveDisabled,
    UnsupportedFormat,
    DeviceInvalidated,
    ServiceStopped,
    EventTimeout,
    Driver(Option<u32>),
    DopExclusiveRequired,
    /// ASIO 驱动调用返回错误码（如 `ASE_NotPresent` = -1000）。
    Asio(i32),
    AsioLoadFailed,
    /// native DSD 需要支持 ASIO 2.2 DSD extension 的驱动。
    NativeDsdUnsupported,
}

impl fmt::Display for OutputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingDevice => f.write_str("播放端点不可用"),
            Self::DeviceInUse => f.write_str("播放端点已被占用"),
            Self::ExclusiveDisabled => f.write_str("播放端点禁用了独占模式"),
            Self::UnsupportedFormat => f.write_str("播放端点不支持该格式"),
            Self::DeviceInvalidated => f.write_str("播放端点已失效"),
            Self::ServiceStopped => f.write_str("Windows 音频服务已停止"),
            Self::EventTimeout => f.write_str("等待音频事件超时"),
            Self::Driver(Some(code)) => write!(f, "音频驱动错误 0x{code:08x}"),
            Self::Driver(None) => f.write_str("音频驱动错误"),
            Self::DopExclusiveRequired => f.write_str(
                "DSD DoP 需要独占 24-bit 输出且设备支持对应 DSD 速率，已拒绝共享回退或重采样",
            ),
            Self::Asio(code) => write!(f, "ASIO 驱动错误（{code}）"),
            Self::AsioLoadFailed => f.write_str("无法加载 ASIO 驱动"),
            Self::NativeDsdUnsupported => {
                f.write_str("当前 ASIO 驱动不支持 native DSD，请改用 DoP 或支持 DSD 的驱动")
            }
        }
    }
}

impl std::error::Error for OutputError {}

impl From<WasapiError> for OutputError {
    fn from(error: WasapiError) -> Self {
        match error {
            WasapiError::DeviceNotFound(_) => Self::MissingDevice,
            WasapiError::UnsupportedFormat | WasapiError::UnsupportedSubformat(_) => {
                Self::UnsupportedFormat
            }
            WasapiError::EventTimeout => Self::EventTimeout,
            WasapiError::Windows(error) => match error.code().0 as u32 {
                0x8007_0490 => Self::MissingDevice,
                0x8889_0004 | 0x8889_0026 => Self::DeviceInvalidated,
                0x8889_0008 => Self::UnsupportedFormat,
                0x8889_000a => Self::DeviceInUse,
                0x8889_000e => Self::ExclusiveDisabled,
                0x8889_0010 => Self::ServiceStopped,
                code => Self::Driver(Some(code)),
            },
            _ => Self::Driver(None),
        }
    }
}

struct Apartment(PhantomData<Rc<()>>);

impl Apartment {
    fn enter() -> Result<Self, OutputError> {
        wasapi::initialize_mta()
            .ok()
            .map_err(|error| OutputError::from(WasapiError::Windows(error)))?;
        Ok(Self(PhantomData))
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { wasapi::deinitialize() }
    }
}

pub fn list_endpoints() -> Result<(Vec<Endpoint>, Option<String>), OutputError> {
    let _apartment = Apartment::enter()?;
    let enumerator = DeviceEnumerator::new()?;
    let default = enumerator
        .get_default_device(Direction::Render)
        .and_then(|device| device.get_id())
        .ok();
    let mut endpoints = Vec::new();
    for device in &enumerator.get_device_collection(Direction::Render)? {
        let device = device?;
        endpoints.push(Endpoint {
            id: device.get_id()?,
            name: device.get_friendlyname()?,
        });
    }
    #[cfg(all(windows, feature = "asio"))]
    endpoints.extend(super::asio::list_endpoints());
    sort_endpoints(&mut endpoints);
    Ok((endpoints, default))
}

fn sort_endpoints(endpoints: &mut [Endpoint]) {
    endpoints.sort_by(|a, b| {
        // ASIO 端点在前，组内按名称不区分大小写字母正序。
        let a_asio = crate::player::is_asio_endpoint(&a.id);
        let b_asio = crate::player::is_asio_endpoint(&b.id);
        b_asio
            .cmp(&a_asio)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.id.cmp(&b.id))
    });
}

pub enum RenderStream {
    Wasapi(WasapiStream),
    #[cfg(all(windows, feature = "asio"))]
    Asio(crate::player::asio::AsioStream),
}

impl RenderStream {
    pub fn open(id: &str, source: SourceFormat, allow_shared: bool) -> Result<Self, OutputError> {
        Self::open_with_preference(id, source, allow_shared.into(), false)
    }

    pub fn open_with_preference(
        id: &str,
        source: SourceFormat,
        preference: OutputPreference,
        allow_downmix: bool,
    ) -> Result<Self, OutputError> {
        let native = Self::open_native(id, source, preference);
        let stream = match native {
            Ok(stream) => stream,
            Err(error) => {
                reprise_net::log::get_logger("player").warning(&format!(
                    "输出打开失败: device={id:?} mode={preference:?} error={error}"
                ));
                match error {
                    OutputError::UnsupportedFormat if allow_downmix && can_downmix(source) => {
                        let stereo = SourceFormat {
                            signal: symphonia::core::audio::SignalSpec {
                                channels: Channels::FRONT_LEFT | Channels::FRONT_RIGHT,
                                ..source.signal
                            },
                            ..source
                        };
                        reprise_net::log::get_logger("player").warning(
                            "声道数超出设备能力，已下混为立体声（非 bit-perfect）",
                        );
                        let mut fallback = Self::open_native(id, stereo, preference)?;
                        fallback.set_downmixed(source);
                        fallback
                    }
                    _ => return Err(error),
                }
            }
        };
        // 共享模式 negotiate 出的 mix 声道数可能少于源：仅当允许下混时按 Lo/Ro 折叠。
        if !allow_downmix && stream.path().downmixed {
            return Err(OutputError::UnsupportedFormat);
        }
        // 输出打开成功：记录协商结果（模式/格式/位深/回退），排障关键点
        let path = stream.path();
        let log = reprise_net::log::get_logger("player");
        let rate = match path.mode {
            OutputMode::Shared => {
                format!("{}Hz(混音)", path.shared_mix_rate.unwrap_or_default())
            }
            OutputMode::Exclusive => format!("{}Hz", source.signal.rate),
            OutputMode::Asio => format!("{}Hz", source.signal.rate),
        };
        let mut msg = format!(
            "输出已打开: mode={:?} codec={} format={} bits={} downmixed={} dop={}",
            path.mode,
            source.codec_label(),
            rate,
            path.container_bits,
            path.downmixed,
            source.dop,
        );
        if let Some(reason) = &path.fallback {
            msg.push_str(&format!(" fallback={reason}"));
        }
        log.info(&msg);
        Ok(stream)
    }

    fn open_native(
        id: &str,
        source: SourceFormat,
        preference: OutputPreference,
    ) -> Result<Self, OutputError> {
        if super::is_asio_endpoint(id) {
            #[cfg(all(windows, feature = "asio"))]
            {
                let driver = super::asio_endpoint_driver(id).ok_or(OutputError::MissingDevice)?;
                let stream = crate::player::asio::AsioStream::open(driver, source)?;
                return Ok(Self::Asio(stream));
            }
            #[cfg(not(all(windows, feature = "asio")))]
            {
                let _ = (source, preference);
                return Err(OutputError::MissingDevice);
            }
        }
        if matches!(source.samples, SampleKind::Dsd) {
            return Err(OutputError::NativeDsdUnsupported);
        }
        WasapiStream::open_with_preference(id, source, preference).map(Self::Wasapi)
    }

    fn set_downmixed(&mut self, original: SourceFormat) {
        match self {
            Self::Wasapi(stream) => {
                stream.path.source = original;
                stream.path.downmixed = true;
            }
            #[cfg(all(windows, feature = "asio"))]
            Self::Asio(stream) => {
                stream.path_mut().source = original;
                stream.path_mut().downmixed = true;
            }
        }
    }

    pub fn path(&self) -> &OutputPath {
        match self {
            Self::Wasapi(stream) => stream.path(),
            #[cfg(all(windows, feature = "asio"))]
            Self::Asio(stream) => stream.path(),
        }
    }

    pub fn path_mut(&mut self) -> &mut OutputPath {
        match self {
            Self::Wasapi(stream) => &mut stream.path,
            #[cfg(all(windows, feature = "asio"))]
            Self::Asio(stream) => stream.path_mut(),
        }
    }

    pub fn block_align(&self) -> usize {
        match self {
            Self::Wasapi(stream) => stream.block_align(),
            #[cfg(all(windows, feature = "asio"))]
            Self::Asio(stream) => stream.block_align(),
        }
    }

    pub fn capacity(&self) -> usize {
        match self {
            Self::Wasapi(stream) => stream.capacity(),
            #[cfg(all(windows, feature = "asio"))]
            Self::Asio(stream) => stream.capacity(),
        }
    }

    pub fn write(&mut self, data: &[u8]) -> Result<(), OutputError> {
        match self {
            Self::Wasapi(stream) => stream.write(data),
            #[cfg(all(windows, feature = "asio"))]
            Self::Asio(stream) => stream.write(data),
        }
    }

    pub fn clear(&mut self) {
        match self {
            Self::Wasapi(_) => {}
            #[cfg(all(windows, feature = "asio"))]
            Self::Asio(stream) => stream.clear(),
        }
    }

    pub fn set_dop_phase(&self, frame: u64) {
        #[cfg(all(windows, feature = "asio"))]
        if let Self::Asio(stream) = self {
            stream.set_dop_phase(frame);
        }
    }

    pub fn start(&mut self) -> Result<(), OutputError> {
        match self {
            Self::Wasapi(stream) => stream.start(),
            #[cfg(all(windows, feature = "asio"))]
            Self::Asio(stream) => stream.start(),
        }
    }

    pub fn wait(&mut self, timeout_ms: u32) -> Result<(), OutputError> {
        match self {
            Self::Wasapi(stream) => stream.wait(timeout_ms),
            #[cfg(all(windows, feature = "asio"))]
            Self::Asio(stream) => stream.wait(timeout_ms),
        }
    }

    pub fn available(&self) -> Result<usize, OutputError> {
        match self {
            Self::Wasapi(stream) => stream.available(),
            #[cfg(all(windows, feature = "asio"))]
            Self::Asio(stream) => stream.available(),
        }
    }

    pub fn frames_consumed(&self) -> Result<u64, OutputError> {
        match self {
            Self::Wasapi(stream) => stream.frames_consumed(),
            #[cfg(all(windows, feature = "asio"))]
            Self::Asio(stream) => stream.frames_consumed(),
        }
    }

    /// 驱动侧欠载计数（仅 ASIO 上报，WASAPI 为 0）。
    pub fn take_underruns(&self) -> u64 {
        match self {
            Self::Wasapi(_) => 0,
            #[cfg(all(windows, feature = "asio"))]
            Self::Asio(stream) => stream.take_underruns(),
        }
    }

    pub fn stop(&mut self) -> Result<(), OutputError> {
        match self {
            Self::Wasapi(stream) => stream.stop(),
            #[cfg(all(windows, feature = "asio"))]
            Self::Asio(stream) => stream.stop(),
        }
    }
}

pub struct WasapiStream {
    _notifications: DeviceEventRegistration,
    render: AudioRenderClient,
    clock: AudioClock,
    client: AudioClient,
    event: Handle,
    _apartment: Apartment,
    path: OutputPath,
    frequency: u64,
    block_align: usize,
    capacity: usize,
    started: bool,
    invalidated: Arc<AtomicBool>,
}

impl WasapiStream {
    fn open_with_preference(
        id: &str,
        source: SourceFormat,
        preference: OutputPreference,
    ) -> Result<Self, OutputError> {
        if matches!(source.samples, SampleKind::Dsd) {
            return Err(OutputError::NativeDsdUnsupported);
        }
        let apartment = Apartment::enter()?;
        let enumerator = DeviceEnumerator::new()?;
        let device = if id.is_empty() {
            enumerator.get_default_device(Direction::Render)?
        } else {
            enumerator.get_device(id)?
        };
        if device.get_state()? != DeviceState::Active {
            return Err(OutputError::MissingDevice);
        }
        let invalidated = Arc::new(AtomicBool::new(false));
        let notifications = watch_endpoint(&enumerator, &device.get_id()?, &invalidated)?;
        let format = source_wave_format(source)?;
        let effective = if source.dop {
            // DoP 1.1 强制独占，绝不允许共享回退（SP-DSD-05）。
            OutputPreference::Exclusive
        } else {
            preference
        };
        let open_shared = |fallback| {
            let mut client = device.get_iaudioclient()?;
            let mix = client.get_mixformat()?;
            client.initialize_client(
                &format,
                Direction::Render,
                StreamMode::EventsShared {
                    autoconvert: true,
                    buffer_duration_hns: 0,
                },
                None,
            )?;
            Ok::<_, OutputError>((client, format.clone(), fallback, Some(mix)))
        };
        let (client, selected, fallback, mix) = if effective == OutputPreference::Shared {
            open_shared(None)?
        } else {
            match open_exclusive(&device, &format, source.dop) {
                Ok((client, selected)) => (client, selected, None, None),
                Err(_) if source.dop => return Err(OutputError::DopExclusiveRequired),
                Err(
                    reason @ (OutputError::UnsupportedFormat
                    | OutputError::DeviceInUse
                    | OutputError::ExclusiveDisabled),
                ) if effective == OutputPreference::ExclusiveWithFallback => {
                    open_shared(Some(reason))?
                }
                Err(error) => return Err(error),
            }
        };
        let event = client.set_get_eventhandle()?;
        let render = client.get_audiorenderclient()?;
        let clock = client.get_audioclock()?;
        let capacity = client.get_buffer_size()? as usize;
        let frequency = clock.get_frequency()?;
        if capacity == 0 || frequency == 0 {
            return Err(OutputError::Driver(None));
        }
        let path = OutputPath {
            mode: if mix.is_some() {
                OutputMode::Shared
            } else {
                OutputMode::Exclusive
            },
            source,
            container_bits: selected.get_bitspersample(),
            shared_mix_rate: mix.as_ref().map(WaveFormat::get_samplespersec),
            shared_mix_channels: mix.as_ref().map(WaveFormat::get_nchannels),
            shared_mix_mask: mix.as_ref().map(WaveFormat::get_dwchannelmask),
            shared_mix_bits: mix.as_ref().map(WaveFormat::get_validbitspersample),
            shared_mix_float: mix
                .as_ref()
                .and_then(|format| format.get_subformat().ok())
                .map(|kind| matches!(kind, SampleType::Float)),
            downmixed: false,
            output_valid_bits: None,
            bound_channels: None,
            device_channels: None,
            replaygain_applied: false,
            fade_applied: false,
            eq_applied: false,
            fallback,
        };
        Ok(Self {
            _notifications: notifications,
            render,
            clock,
            client,
            event,
            _apartment: apartment,
            path,
            frequency,
            block_align: selected.get_blockalign() as usize,
            capacity,
            started: false,
            invalidated,
        })
    }

    fn path(&self) -> &OutputPath {
        &self.path
    }
    fn block_align(&self) -> usize {
        self.block_align
    }
    fn capacity(&self) -> usize {
        self.capacity
    }

    fn write(&self, data: &[u8]) -> Result<(), OutputError> {
        Ok(self.render.write_to_device(data, None)?)
    }

    fn start(&mut self) -> Result<(), OutputError> {
        self.check_endpoint()?;
        self.client.start_stream()?;
        self.started = true;
        Ok(())
    }

    fn wait(&mut self, timeout_ms: u32) -> Result<(), OutputError> {
        self.check_endpoint()?;
        let result = self.event.wait_for_event(timeout_ms);
        self.check_endpoint()?;
        Ok(result?)
    }

    fn check_endpoint(&self) -> Result<(), OutputError> {
        if self.invalidated.load(Ordering::Relaxed) {
            return Err(OutputError::DeviceInvalidated);
        }
        Ok(())
    }

    fn available(&self) -> Result<usize, OutputError> {
        match self.path.mode {
            OutputMode::Exclusive | OutputMode::Asio => Ok(self.capacity),
            OutputMode::Shared => Ok(self.client.get_available_space_in_frames()? as usize),
        }
    }

    fn frames_consumed(&self) -> Result<u64, OutputError> {
        let (ticks, _) = self.clock.get_position()?;
        let frames = u128::from(ticks) * u128::from(self.path.source.signal.rate)
            / u128::from(self.frequency);
        Ok(frames.min(u128::from(u64::MAX)) as u64)
    }

    fn stop(&mut self) -> Result<(), OutputError> {
        if self.started {
            self.client.stop_stream()?;
            self.started = false;
        }
        Ok(())
    }
}

fn watch_endpoint(
    enumerator: &DeviceEnumerator,
    id: &str,
    invalidated: &Arc<AtomicBool>,
) -> Result<DeviceEventRegistration, OutputError> {
    let mut callbacks = DeviceEventCallbacks::new();
    let selected = id.to_owned();
    let flag = invalidated.clone();
    callbacks.set_device_removed_callback(move |id| {
        if id == selected {
            flag.store(true, Ordering::Relaxed);
        }
    });
    let selected = id.to_owned();
    let flag = invalidated.clone();
    callbacks.set_device_state_callback(move |id, state| {
        if id == selected && state != DeviceState::Active {
            flag.store(true, Ordering::Relaxed);
        }
    });
    let selected = id.to_owned();
    let flag = invalidated.clone();
    callbacks.set_property_value_callback(move |id, key| {
        if id == selected
            && key.pid == 0
            && key.fmtid == GUID::from_u128(0xf19f064d_082c_4e27_bc73_6882a1bb8e4c)
        {
            flag.store(true, Ordering::Relaxed);
        }
    });
    Ok(enumerator.register_notification_callback(callbacks)?)
}

impl Drop for WasapiStream {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

/// 是否允许按 Lo/Ro 矩阵把源下混到双声道（DSD/DoP 位流不做 PCM 下混）。
fn can_downmix(source: SourceFormat) -> bool {
    source.signal.channels.count() > 2
        && !source.dop
        && matches!(source.samples, SampleKind::Integer { .. } | SampleKind::Float { .. })
}

/// 1–8 声道标准平面布局（WAVEFORMATEXTENSIBLE  speaker mask 位）。
/// 不含高度/对象声道（Atmos 等特殊格式另行评估）。
const PLANAR_SPEAKER_MASK: u32 = 0x73F;

fn is_planar_layout(channels: usize, mask: u32) -> bool {
    (1..=8).contains(&channels)
        && mask & !PLANAR_SPEAKER_MASK == 0
        && mask.count_ones() as usize == channels
        && (mask == 0x1 || mask == 0x4 || (channels >= 2 && mask & 0x3 == 0x3))
}

fn source_wave_format(source: SourceFormat) -> Result<WaveFormat, OutputError> {
    let (container, valid, kind) = match source.samples {
        SampleKind::Integer { valid_bits: 16 } => (16, 16, SampleType::Int),
        SampleKind::Integer { valid_bits: 24 } => (32, 24, SampleType::Int),
        SampleKind::Integer { valid_bits: 32 } => (32, 32, SampleType::Int),
        SampleKind::Float { .. } => (32, 32, SampleType::Float),
        _ => return Err(OutputError::UnsupportedFormat),
    };
    let channels = source.signal.channels.count();
    let mask = source.signal.channels.bits();
    if !is_planar_layout(channels, mask) {
        return Err(OutputError::UnsupportedFormat);
    }
    Ok(WaveFormat::new(
        container,
        valid,
        kind,
        source.signal.rate as usize,
        channels,
        Some(mask),
    ))
}

fn open_exclusive(
    device: &Device,
    format: &WaveFormat,
    strict: bool,
) -> Result<(AudioClient, WaveFormat), OutputError> {
    let mut client = device.get_iaudioclient()?;
    let selected = match client.is_supported(format, ShareMode::Exclusive) {
        Ok(_) => format.clone(),
        Err(error) => {
            let reason = OutputError::from(error);
            if strict
                || reason != OutputError::UnsupportedFormat
                || !matches!(
                    (format.get_nchannels(), format.get_dwchannelmask()),
                    (1, 4) | (2, 3)
                )
            {
                return Err(reason);
            }
            let basic = format.to_waveformatex()?;
            client.is_supported(&basic, ShareMode::Exclusive)?;
            basic
        }
    };
    let (default_period, _) = client.get_device_period()?;
    let period = client.calculate_aligned_period_near(default_period, Some(128), &selected)?;
    let init = |client: &mut AudioClient, period_hns| {
        client.initialize_client(
            &selected,
            Direction::Render,
            StreamMode::EventsExclusive { period_hns },
            None,
        )
    };
    match init(&mut client, period) {
        Err(WasapiError::Windows(error)) if error.code().0 as u32 == BUFFER_SIZE_NOT_ALIGNED => {
            let period = wasapi::calculate_period_100ns(
                i64::from(client.get_buffer_size()?),
                i64::from(selected.get_samplespersec()),
            );
            drop(client);
            client = device.get_iaudioclient()?;
            init(&mut client, period)?;
        }
        result => result?,
    }
    Ok((client, selected))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoints_sorted_alphabetically_case_insensitive() {
        let mut endpoints = vec![
            Endpoint { id: "b".into(), name: "Realtek ASIO".into() },
            Endpoint { id: "asio:YULONG".into(), name: "YULONG Audio DSD DAC".into() },
            Endpoint { id: "a".into(), name: "DSD 转码器 (DoP/Native)".into() },
            Endpoint { id: "asio:realtek".into(), name: "Realtek ASIO Driver".into() },
            Endpoint { id: "c".into(), name: "alsa".into() },
        ];
        sort_endpoints(&mut endpoints);
        let names: Vec<&str> = endpoints.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "Realtek ASIO Driver",
                "YULONG Audio DSD DAC",
                "alsa",
                "DSD 转码器 (DoP/Native)",
                "Realtek ASIO",
            ]
        );
    }

    #[test]
    fn planar_multichannel_layouts_accepted_and_atmos_rejected() {
        let make = |mask: u32| SourceFormat {
            codec: symphonia::core::codecs::CODEC_TYPE_PCM_S16LE,
            signal: symphonia::core::audio::SignalSpec {
                rate: 48_000,
                channels: Channels::from_bits_truncate(mask),
            },
            samples: SampleKind::Integer { valid_bits: 24 },
            dop: false,
        };
        for mask in [0x4, 0x3, 0x7, 0x33, 0x37, 0x3F, 0x603, 0x13F, 0x63F] {
            let fmt = source_wave_format(make(mask)).unwrap();
            assert_eq!(fmt.get_nchannels(), mask.count_ones() as u16);
            assert_eq!(fmt.get_dwchannelmask(), mask);
        }
        // 9+ 声道、高度/对象声道、缺少左右主声道均拒绝。
        for mask in [0, 0x2, 0x8, 0x7FF, 0x2F63F, 0xFFFF] {
            assert!(source_wave_format(make(mask)).is_err(), "mask={mask:#x}");
        }
    }

    #[test]
    fn downmixed_path_is_not_bit_perfect() {
        let source = SourceFormat {
            codec: symphonia::core::codecs::CODEC_TYPE_PCM_S16LE,
            signal: symphonia::core::audio::SignalSpec {
                rate: 48_000,
                channels: Channels::from_bits_truncate(0x3F),
            },
            samples: SampleKind::Integer { valid_bits: 24 },
            dop: false,
        };
        let mut path = OutputPath {
            mode: OutputMode::Asio,
            source,
            container_bits: 32,
            shared_mix_rate: None,
            shared_mix_channels: None,
            shared_mix_mask: None,
            shared_mix_bits: None,
            shared_mix_float: None,
            downmixed: false,
            output_valid_bits: None,
            bound_channels: None,
            device_channels: None,
            replaygain_applied: false,
            fade_applied: false,
            eq_applied: false,
            fallback: None,
        };
        assert!(path.bit_perfect(100));
        path.downmixed = true;
        assert!(!path.bit_perfect(100));
        assert_eq!(path.reasons(100), vec![OutputReason::ChannelMapped]);
    }

    #[test]
    fn asio_reasons_cover_replaygain_and_real_bit_depth_loss_only() {
        let source = SourceFormat {
            codec: symphonia::core::codecs::CODEC_TYPE_PCM_S16LE,
            signal: symphonia::core::audio::SignalSpec {
                rate: 48_000,
                channels: Channels::FRONT_LEFT | Channels::FRONT_RIGHT,
            },
            samples: SampleKind::Integer { valid_bits: 16 },
            dop: false,
        };
        let mut path = OutputPath {
            mode: OutputMode::Asio,
            source,
            container_bits: 32,
            shared_mix_rate: None,
            shared_mix_channels: None,
            shared_mix_mask: None,
            shared_mix_bits: None,
            shared_mix_float: None,
            downmixed: false,
            // 16-in-32 零扩展：无损，不报 BitDepthConverted。
            output_valid_bits: Some(24),
            bound_channels: Some((0, 2)),
            device_channels: Some(2),
            replaygain_applied: false,
            fade_applied: false,
            eq_applied: false,
            fallback: None,
        };
        assert!(path.bit_perfect(100));
        assert!(path.reasons(100).is_empty());
        path.replaygain_applied = true;
        assert!(!path.bit_perfect(100));
        assert_eq!(path.reasons(100), vec![OutputReason::ReplayGainApplied]);
        // 真实精度损失（驱动有效位低于源有效位）才报 BitDepthConverted。
        path.replaygain_applied = false;
        path.output_valid_bits = Some(14);
        assert_eq!(path.reasons(100), vec![OutputReason::BitDepthConverted]);
    }
}
