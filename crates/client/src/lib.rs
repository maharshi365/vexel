use std::{
    collections::VecDeque,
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
    continuous: Option<Continuous>,
}

impl Capture {
    fn new(rate: u32, continuous: bool) -> Self {
        let limit = (rate as usize).saturating_mul(MAX_SECONDS).min(MAX_SAMPLES);
        Self {
            samples: Vec::with_capacity(if continuous { 0 } else { limit }),
            limit,
            error: None,
            continuous: continuous.then(|| Continuous::new(rate)),
        }
    }

    fn speech_started(&self) -> bool {
        self.continuous
            .as_ref()
            .map_or(!self.samples.is_empty(), |vad| vad.started)
    }

    fn speech_ended(&self, rate: u32) -> bool {
        self.error.is_some()
            || self
                .continuous
                .as_ref()
                .map_or_else(|| speech_ended(&self.samples, rate), |vad| vad.ended)
    }

    fn monitor(state: Arc<Mutex<Self>>, rate: u32) -> impl Fn() -> (bool, bool) + Send + 'static {
        move || {
            state.lock().map_or((false, true), |capture| {
                (capture.speech_started(), capture.speech_ended(rate))
            })
        }
    }

    fn finish(&mut self, rate: u32) -> Result<Vec<u8>, String> {
        if let Some(error) = &self.error {
            return Err(error.clone());
        }
        if self.samples.is_empty() {
            return Err("Microphone recording contains no audio".into());
        }
        encode_wav(&self.samples, rate)
    }

    fn append<T>(&mut self, input: &[T], channels: usize)
    where
        T: cpal::Sample + Copy,
        f32: cpal::FromSample<T>,
    {
        if self.error.is_some() {
            return;
        }
        for frame in input.chunks_exact(channels) {
            if self.continuous.as_ref().is_some_and(|vad| vad.ended) {
                break;
            }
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
            if let Some(vad) = self.continuous.as_mut() {
                if vad.started {
                    self.samples.push(sample);
                } else {
                    if vad.pre_roll.len() == vad.pre_roll_limit {
                        vad.pre_roll.pop_front();
                    }
                    vad.pre_roll.push_back(sample);
                }
                let was_started = vad.started;
                vad.push(sample);
                if !was_started && vad.started {
                    self.samples.extend(vad.pre_roll.drain(..));
                }
                if self.samples.len() >= self.limit {
                    self.samples.truncate(self.limit);
                    self.error = Some("Recording reached the audio size or 60-second limit".into());
                    break;
                }
            } else {
                self.samples.push(sample);
            }
        }
    }
}

struct Continuous {
    pre_roll: VecDeque<i16>,
    pre_roll_limit: usize,
    window: usize,
    count: usize,
    energy: f64,
    noise: f64,
    voiced: usize,
    quiet: usize,
    started: bool,
    ended: bool,
}

impl Continuous {
    fn new(rate: u32) -> Self {
        let pre_roll_limit = (rate as usize * 3 / 10).max(1).min(MAX_SAMPLES);
        Self {
            pre_roll: VecDeque::with_capacity(pre_roll_limit),
            pre_roll_limit,
            window: (rate as usize / 50).max(1),
            count: 0,
            energy: 0.0,
            noise: 100.0,
            voiced: 0,
            quiet: 0,
            started: false,
            ended: false,
        }
    }

    fn push(&mut self, sample: i16) {
        self.energy += f64::from(sample).powi(2);
        self.count += 1;
        if self.count < self.window {
            return;
        }
        let rms = (self.energy / self.count as f64).sqrt();
        self.count = 0;
        self.energy = 0.0;
        // Track quiet windows, not speech. This prevents a long utterance from
        // raising the local noise floor and being mistaken for a pause.
        if rms > (self.noise * 3.0).max(350.0) {
            self.voiced += 1;
            self.quiet = 0;
            if self.voiced >= 3 {
                self.started = true;
            }
        } else {
            self.noise += (rms - self.noise) * 0.05;
            self.voiced = 0;
            self.quiet += 1;
            self.ended = self.started && self.quiet >= 45;
        }
    }
}

impl Recording {
    pub fn speech_started(&self) -> bool {
        self.state
            .lock()
            .is_ok_and(|capture| capture.speech_started())
    }

    pub fn speech_events(&self) -> impl Fn() -> (bool, bool) + Send + 'static {
        Capture::monitor(Arc::clone(&self.state), self.sample_rate)
    }

    pub fn speech_ended(&self) -> bool {
        self.state
            .lock()
            .map_or(true, |capture| capture.speech_ended(self.sample_rate))
    }

    pub fn start() -> Result<Self, String> {
        Self::start_mode(false)
    }

    pub fn start_continuous() -> Result<Self, String> {
        Self::start_mode(true)
    }

    fn start_mode(continuous: bool) -> Result<Self, String> {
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
        let state = Arc::new(Mutex::new(Capture::new(sample_rate, continuous)));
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
        capture.finish(sample_rate)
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
    fn continuous_capture(rate: u32) -> Capture {
        Capture::new(rate, true)
    }

    #[test]
    fn continuous_silence_is_bounded_and_preserves_speech_onset() {
        let mut capture = continuous_capture(16000);
        for _ in 0..120 {
            capture.append(&[0_i16; 16000], 1);
        }
        assert!(capture.samples.is_empty());
        assert_eq!(capture.continuous.as_ref().unwrap().pre_roll.len(), 4800);
        assert!(!capture.speech_started());
        assert!(!capture.speech_ended(16000));
        capture.append(&[1000_i16; 960], 1);
        assert!(capture.speech_started());
        assert!(capture.samples.ends_with(&[1000; 960]));
        assert!(capture.error.is_none());
    }

    #[test]
    fn continuous_requires_sustained_speech_and_a_900ms_pause() {
        let mut capture = continuous_capture(16000);
        capture.append(&[2000_i16; 320], 1);
        capture.append(&[0_i16; 1600], 1);
        assert!(!capture.speech_started());
        capture.append(&[1000_i16; 3200], 1);
        capture.append(&[0_i16; 14080], 1);
        assert!(!capture.speech_ended(16000));
        capture.append(&[0_i16; 320], 1);
        assert!(capture.speech_ended(16000));
        let len = capture.samples.len();
        capture.append(&[1000_i16; 16000], 1);
        assert_eq!(capture.samples.len(), len);
    }

    #[test]
    fn continuous_tracks_local_noise_and_handles_partial_stereo_frames() {
        let mut capture = continuous_capture(16000);
        for level in (100..=500).step_by(10) {
            capture.append(&vec![level as i16; 3200], 1);
        }
        assert!(!capture.speech_started());
        assert!(capture.samples.is_empty());
        for _ in 0..960 {
            capture.append(&[2000_i16, 2000], 2);
        }
        assert!(capture.speech_started());
        capture.append(&[500_i16; 14400], 1);
        assert!(capture.speech_ended(16000));
    }

    #[test]
    fn continuous_limit_and_stream_errors_end_capture_and_fail_finish() {
        let mut capture = continuous_capture(16000);
        capture.limit = 6400;
        capture.append(&[1000_i16; 6400], 1);
        assert!(capture.speech_ended(16000));
        assert!(capture.finish(16000).unwrap_err().contains("limit"));

        let mut capture = continuous_capture(16000);
        capture.error = Some("stream failed".into());
        assert!(capture.speech_ended(16000));
        assert_eq!(capture.finish(16000).unwrap_err(), "stream failed");
    }

    #[test]
    fn continuous_finish_rejects_idle_and_encodes_detected_speech() {
        let mut capture = continuous_capture(16000);
        capture.append(&[0_i16; 16000], 1);
        assert!(capture.finish(16000).is_err());
        let mut capture = continuous_capture(16000);
        capture.append(&[1000_i16; 3200], 1);
        let wav = capture.finish(16000).unwrap();
        let mut reader = hound::WavReader::new(Cursor::new(wav)).unwrap();
        assert_eq!(reader.samples::<i16>().count(), 3200);
    }

    #[test]
    fn continuous_monitor_runs_on_worker_and_reports_latched_events() {
        let state = Arc::new(Mutex::new(continuous_capture(16000)));
        let monitor = Capture::monitor(Arc::clone(&state), 16000);
        let monitor = std::thread::spawn(move || {
            assert_eq!(monitor(), (false, false));
            monitor
        })
        .join()
        .unwrap();
        state.lock().unwrap().append(&[1000_i16; 3200], 1);
        assert_eq!(monitor(), (true, false));
        state.lock().unwrap().append(&[0_i16; 14400], 1);
        assert_eq!(monitor(), (true, true));
        drop(state);
        assert_eq!(monitor(), (true, true));

        let state = Arc::new(Mutex::new(continuous_capture(16000)));
        let monitor = Capture::monitor(Arc::clone(&state), 16000);
        state.lock().unwrap().error = Some("stream failed".into());
        assert_eq!(monitor(), (false, true));
        assert_eq!(
            state.lock().unwrap().finish(16000).unwrap_err(),
            "stream failed"
        );
        assert_eq!(monitor(), (false, true));
    }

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
            continuous: None,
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
