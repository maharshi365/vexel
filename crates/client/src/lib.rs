use std::{
    io::Cursor,
    sync::{Arc, Mutex},
};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

mod http;
pub use http::Client;

const MAX_SECONDS: usize = 60;
const MAX_SAMPLES: usize = 2_880_000;

pub struct Recording {
    stream: cpal::Stream,
    state: Arc<Mutex<Capture>>,
    sample_rate: u32,
}

struct Capture {
    samples: Vec<i16>,
    limit: usize,
    error: Option<String>,
}

impl Capture {
    fn append<T>(&mut self, input: &[T], channels: usize)
    where
        T: cpal::Sample + Copy,
        f32: cpal::FromSample<T>,
    {
        if self.error.is_some() {
            return;
        }
        for frame in input.chunks_exact(channels) {
            if self.samples.len() == self.limit {
                self.error = Some("Recording reached the audio size or 60-second limit".into());
                break;
            }
            let mono = frame
                .iter()
                .map(|sample| sample.to_sample::<f32>())
                .sum::<f32>()
                / channels as f32;
            let sample = if mono.is_finite() {
                (mono.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16
            } else {
                0
            };
            self.samples.push(sample);
        }
    }
}

impl Recording {
    pub fn speech_ended(&self) -> bool {
        self.state.lock().map_or(true, |capture| {
            capture.error.is_some() || speech_ended(&capture.samples, self.sample_rate)
        })
    }

    pub fn start() -> Result<Self, String> {
        let device = cpal::default_host()
            .default_input_device()
            .ok_or_else(|| "No microphone input device is available".to_string())?;
        let supported = device
            .default_input_config()
            .map_err(|error| format!("Cannot read microphone configuration: {error}"))?;
        let sample_format = supported.sample_format();
        let config: cpal::StreamConfig = supported.into();
        let sample_rate = config.sample_rate.0;
        if config.channels == 0 || sample_rate == 0 {
            return Err("Microphone returned an invalid audio configuration".into());
        }
        let limit = (sample_rate as usize)
            .saturating_mul(MAX_SECONDS)
            .min(MAX_SAMPLES);
        let state = Arc::new(Mutex::new(Capture {
            samples: Vec::with_capacity(limit),
            limit,
            error: None,
        }));
        let stream = match sample_format {
            cpal::SampleFormat::I8 => input_stream::<i8>(&device, &config, &state),
            cpal::SampleFormat::I16 => input_stream::<i16>(&device, &config, &state),
            cpal::SampleFormat::I32 => input_stream::<i32>(&device, &config, &state),
            cpal::SampleFormat::I64 => input_stream::<i64>(&device, &config, &state),
            cpal::SampleFormat::U8 => input_stream::<u8>(&device, &config, &state),
            cpal::SampleFormat::U16 => input_stream::<u16>(&device, &config, &state),
            cpal::SampleFormat::U32 => input_stream::<u32>(&device, &config, &state),
            cpal::SampleFormat::U64 => input_stream::<u64>(&device, &config, &state),
            cpal::SampleFormat::F32 => input_stream::<f32>(&device, &config, &state),
            cpal::SampleFormat::F64 => input_stream::<f64>(&device, &config, &state),
            other => return Err(format!("Unsupported microphone sample format: {other:?}")),
        }?;
        stream
            .play()
            .map_err(|error| format!("Cannot start microphone recording: {error}"))?;
        Ok(Self {
            stream,
            state,
            sample_rate,
        })
    }

    pub fn finish(self) -> Result<Vec<u8>, String> {
        let Self {
            stream,
            state,
            sample_rate,
        } = self;
        // Dropping the stream stops capture before reading the final buffer.
        drop(stream);
        let mut capture = state
            .lock()
            .map_err(|_| "Microphone recording state is poisoned".to_string())?;
        if let Some(error) = capture.error.take() {
            return Err(error);
        }
        if capture.samples.is_empty() {
            return Err("Microphone recording contains no audio".into());
        }
        encode_wav(&capture.samples, sample_rate)
    }
}

// Count 20 ms windows to ignore isolated clicks and short pauses.
fn speech_ended(samples: &[i16], rate: u32) -> bool {
    let mut voiced = 0;
    let mut quiet = 0;
    for chunk in samples.chunks_exact((rate as usize / 50).max(1)) {
        let energy: i64 = chunk.iter().map(|&s| i64::from(s).pow(2)).sum();
        if energy > 350 * 350 * chunk.len() as i64 {
            voiced += 1;
            quiet = 0;
        } else {
            quiet += 1;
        }
    }
    voiced >= 8 && quiet >= 50
}

fn input_stream<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    state: &Arc<Mutex<Capture>>,
) -> Result<cpal::Stream, String>
where
    T: cpal::SizedSample + Copy,
    f32: cpal::FromSample<T>,
{
    let samples = Arc::clone(state);
    let errors = Arc::clone(state);
    let channels = usize::from(config.channels);
    device
        .build_input_stream(
            config,
            move |input: &[T], _| {
                if let Ok(mut capture) = samples.lock() {
                    capture.append(input, channels);
                }
            },
            move |error| {
                if let Ok(mut capture) = errors.lock() {
                    capture.error = Some(format!("Microphone recording failed: {error}"));
                }
            },
            None,
        )
        .map_err(|error| format!("Cannot open microphone stream: {error}"))
}

fn encode_wav(samples: &[i16], sample_rate: u32) -> Result<Vec<u8>, String> {
    let mut output = Cursor::new(Vec::with_capacity(68 + samples.len() * 2));
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::new(&mut output, spec)
        .map_err(|error| format!("Cannot create WAV recording: {error}"))?;
    {
        let mut block = writer.get_i16_writer(samples.len() as u32);
        for &sample in samples {
            block.write_sample(sample);
        }
        block
            .flush()
            .map_err(|error| format!("Cannot encode WAV recording: {error}"))?;
    }
    writer
        .finalize()
        .map_err(|error| format!("Cannot finalize WAV recording: {error}"))?;
    Ok(output.into_inner())
}

#[cfg(test)]
mod tests {
    #[test]
    fn waits_for_speech_then_a_full_pause() {
        let mut samples = vec![0; 32000];
        assert!(!super::speech_ended(&samples, 16000));
        samples.extend([900; 8000]);
        samples.extend([50; 8000]);
        assert!(!super::speech_ended(&samples, 16000));
        samples.extend([900; 3200]);
        samples.extend([50; 16000]);
        assert!(super::speech_ended(&samples, 16000));
    }
    use super::*;

    #[test]
    fn capture_downmixes_and_enforces_limit() {
        let mut capture = Capture {
            samples: Vec::with_capacity(2),
            limit: 2,
            error: None,
        };
        capture.append(&[1.0_f32, -1.0, 0.5, 0.5, 1.0, 1.0], 2);
        assert_eq!(capture.samples, [0, 16384]);
        assert!(capture.error.is_some());
        capture.append(&[0.0_f32, 0.0], 2);
        assert_eq!(capture.samples.len(), 2);
    }

    #[test]
    #[ignore = "synthetic audio encoding measurement; never opens a microphone"]
    fn wav_encoding_latency() {
        let samples = vec![123_i16; 48_000 * 10];
        let mut times = Vec::new();
        for iteration in 0..101 {
            let start = std::time::Instant::now();
            let wav = encode_wav(&samples, 48_000).unwrap();
            let elapsed = start.elapsed();
            assert!(wav.len() >= samples.len() * 2);
            if iteration > 0 {
                times.push(elapsed);
            }
        }
        times.sort();
        eprintln!(
            "WAV encoding: seconds=10 runs={} median={:?} min={:?} max={:?}",
            times.len(),
            times[times.len() / 2],
            times[0],
            times[times.len() - 1]
        );
    }

    #[test]
    fn wav_contains_mono_pcm_at_capture_rate() {
        let samples = [i16::MIN, -123_i16, 0, 456, i16::MAX];
        let wav = encode_wav(&samples, 48_000).unwrap();
        let mut reader = hound::WavReader::new(Cursor::new(wav)).unwrap();
        assert_eq!(reader.spec().channels, 1);
        assert_eq!(reader.spec().sample_rate, 48_000);
        assert_eq!(reader.spec().bits_per_sample, 16);
        assert_eq!(
            reader
                .samples::<i16>()
                .collect::<Result<Vec<_>, _>>()
                .unwrap(),
            samples
        );
    }
}
