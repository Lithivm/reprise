use std::collections::VecDeque;
use std::io::Cursor;

use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::DecoderOptions;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

fn decode_wav(bits: u16, samples: &[i32]) -> Vec<i32> {
    let bytes_per_sample = bits / 8;
    let data_len = samples.len() as u32 * u32::from(bytes_per_sample);
    let padding = data_len % 2;
    let mut wav = b"RIFF".to_vec();
    wav.extend((36 + data_len + padding).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16_u32.to_le_bytes());
    wav.extend(1_u16.to_le_bytes());
    wav.extend(1_u16.to_le_bytes());
    wav.extend(48_000_u32.to_le_bytes());
    wav.extend((48_000 * u32::from(bytes_per_sample)).to_le_bytes());
    wav.extend(bytes_per_sample.to_le_bytes());
    wav.extend(bits.to_le_bytes());
    wav.extend(b"data");
    wav.extend(data_len.to_le_bytes());
    for sample in samples {
        wav.extend(&sample.to_le_bytes()[..usize::from(bytes_per_sample)]);
    }
    wav.resize(wav.len() + padding as usize, 0);
    let stream = MediaSourceStream::new(Box::new(Cursor::new(wav)), Default::default());
    let mut format = symphonia::default::get_probe()
        .format(
            Hint::new().with_extension("wav"),
            stream,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .unwrap()
        .format;
    let track = format.default_track().unwrap();
    assert_eq!(track.codec_params.bits_per_sample, Some(u32::from(bits)));
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .unwrap();
    let mut samples_out = Vec::new();
    while samples_out.len() < samples.len() {
        let packet = format.next_packet().unwrap();
        let decoded = decoder.decode(&packet).unwrap();
        let mut interleaved =
            SampleBuffer::<i32>::new(decoded.capacity() as u64, *decoded.spec());
        interleaved.copy_interleaved_ref(decoded);
        samples_out.extend(interleaved.samples().iter().map(|sample| sample >> (32 - bits)));
    }
    samples_out
}

#[derive(Default)]
struct MockOutput {
    pending: VecDeque<Option<i32>>,
    position: usize,
    active: bool,
}

impl MockOutput {
    fn start(&mut self, pcm: &[i32], block_size: usize) {
        assert!(!self.active);
        self.pending.extend(
            pcm[self.position..]
                .iter()
                .copied()
                .map(Some)
                .chain(std::iter::repeat(None))
                .take(block_size),
        );
        self.active = true;
    }

    fn consume(&mut self, frames: usize) -> Vec<i32> {
        assert!(self.active);
        (0..frames)
            .map(|_| match self.pending.pop_front().unwrap() {
                Some(sample) => {
                    self.position += 1;
                    sample
                }
                None => 0,
            })
            .collect()
    }

    fn stop(&mut self) {
        self.active = false;
        self.pending.clear();
    }

    fn seek(&mut self, position: usize) {
        self.stop();
        self.position = position;
    }

    fn finish_if_drained(&mut self, source_frames: usize) {
        if self.position == source_frames {
            self.stop();
        }
    }
}

#[test]
fn integer_wav_round_trips_through_mock_output() {
    for bits in [16, 24, 32] {
        let min = i32::MIN >> (32 - bits);
        let max = i32::MAX >> (32 - bits);
        let samples = [min, -1, 0, 1, max];
        let pcm = decode_wav(bits, &samples);
        let mut output = MockOutput::default();
        output.start(&pcm, samples.len());
        assert_eq!(output.position, 0);
        assert_eq!(output.consume(samples.len()), samples);
    }
}

#[test]
fn pause_and_seek_discard_pending_frames_before_restarting() {
    let pcm = decode_wav(32, &[1, 2, 3, 4, 5, 6]);
    let mut output = MockOutput::default();
    output.start(&pcm, 4);
    assert_eq!(output.consume(1), [1]);
    output.stop();
    assert_eq!(output.position, 1);
    assert!(output.pending.is_empty());
    output.start(&pcm, 4);
    assert_eq!(output.consume(1), [2]);
    output.seek(4);
    output.start(&pcm, 4);
    assert_eq!(output.consume(4), [5, 6, 0, 0]);
    assert_eq!(output.position, 6);
}

#[test]
fn natural_end_waits_for_the_last_valid_frame() {
    let pcm = decode_wav(24, &[1, 2, 3]);
    let mut output = MockOutput::default();
    output.start(&pcm, 4);
    assert_eq!(output.consume(2), [1, 2]);
    output.finish_if_drained(pcm.len());
    assert!(output.active);
    assert_eq!(output.consume(1), [3]);
    output.finish_if_drained(pcm.len());
    assert!(!output.active);
}
