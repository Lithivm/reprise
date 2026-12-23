#[cfg(windows)]
mod probe {
    use std::error::Error;
    use std::time::{Duration, Instant};

    use wasapi::{
        AudioClient, Device, DeviceEnumerator, Direction, SampleType, ShareMode, StreamMode,
        WasapiError, WaveFormat,
    };

    type Result<T> = std::result::Result<T, Box<dyn Error>>;

    const BUFFER_SIZE_NOT_ALIGNED: u32 = 0x8889_0019;

    pub fn run() -> Result<()> {
        wasapi::initialize_mta().ok()?;
        let result = probe_device();
        unsafe { wasapi::deinitialize() };
        result
    }

    fn probe_device() -> Result<()> {
        let args: Vec<_> = std::env::args().skip(1).collect();
        let enumerator = DeviceEnumerator::new()?;
        if args.as_slice() == ["--list"] {
            for device in &enumerator.get_device_collection(Direction::Render)? {
                let device = device?;
                println!("{}  {}", device.get_id()?, device.get_friendlyname()?);
            }
            return Ok(());
        }
        let [id, rate, bits] = args.as_slice() else {
            return Err("用法：wasapi_probe --list 或 wasapi_probe <端点 ID> <采样率> <位深>".into());
        };
        let rate: u32 = rate.parse()?;
        let bits: usize = bits.parse()?;
        if !(1..=u32::MAX / 8).contains(&rate) || !matches!(bits, 16 | 24 | 32) {
            return Err("采样率越界，或位深不在 16、24、32 范围内".into());
        }
        let device = enumerator.get_device(id)?;
        let format = WaveFormat::new(
            if bits == 24 { 32 } else { bits },
            bits,
            SampleType::Int,
            rate as usize,
            2,
            None,
        );
        println!("{}  {rate} Hz  {bits} bit  双声道", device.get_friendlyname()?);
        run_stream(&device, &format)?;
        println!("已释放独占流，重新申请同一端点");
        run_stream(&device, &format)
    }

    fn open_exclusive(device: &Device, format: &WaveFormat) -> Result<(AudioClient, WaveFormat, i64)> {
        let mut client = device.get_iaudioclient()?;
        let mut selected = format.clone();
        if let Err(error) = client.is_supported(format, ShareMode::Exclusive) {
            selected = format.to_waveformatex().map_err(|_| error)?;
            client.is_supported(&selected, ShareMode::Exclusive)?;
        }
        let (default_period, _) = client.get_device_period()?;
        let mut period = client.calculate_aligned_period_near(default_period, Some(128), &selected)?;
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
                period = wasapi::calculate_period_100ns(
                    i64::from(client.get_buffer_size()?),
                    i64::from(selected.get_samplespersec()),
                );
                drop(client);
                client = device.get_iaudioclient()?;
                init(&mut client, period)?;
            }
            result => result?,
        }
        Ok((client, selected, period))
    }

    fn run_stream(device: &Device, format: &WaveFormat) -> Result<()> {
        let (client, selected, period) = open_exclusive(device, format)?;
        let event = client.set_get_eventhandle()?;
        let render = client.get_audiorenderclient()?;
        let clock = client.get_audioclock()?;
        let frequency = clock.get_frequency()?;
        let block_frames = client.get_buffer_size()?;
        if frequency == 0 || block_frames == 0 {
            return Err("端点返回了零时钟频率或零缓冲帧数".into());
        }

        let silence = vec![0; block_frames as usize * selected.get_blockalign() as usize];
        render.write_to_device(&silence, None)?;
        client.start_stream()?;
        let playback = (|| -> Result<(u64, u64)> {
            let deadline = Instant::now() + Duration::from_secs(2);
            let mut blocks = 1;
            let mut previous = 0;
            while Instant::now() < deadline {
                event.wait_for_event(500)?;
                let (position, _) = clock.get_position()?;
                if position < previous {
                    return Err("端点时钟倒退".into());
                }
                previous = position;
                if position > 0 && blocks >= 3 {
                    let frames = u128::from(position) * u128::from(selected.get_samplespersec())
                        / u128::from(frequency);
                    return Ok((blocks, u64::try_from(frames)?));
                }
                render.write_to_device(&silence, None)?;
                blocks += 1;
            }
            Err("等待端点时钟前进超时".into())
        })();
        let stop = client.stop_stream();
        let (blocks, played_frames) = playback?;
        stop?;
        println!(
            "独占周期 {period} × 100 ns，缓冲 {block_frames} 帧，写入 {blocks} 块，端点进度 {played_frames} 帧"
        );
        Ok(())
    }
}

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    match probe::run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("WASAPI 探针需要 Windows");
}
