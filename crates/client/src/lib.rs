use std::{
    env,
    io::Cursor,
    sync::{Arc, Mutex},
    time::Duration,
};

use base64::{engine::general_purpose::STANDARD, Engine};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use reqwest::{
    blocking::Client as HttpClient,
    header::{HeaderValue, AUTHORIZATION},
    redirect::Policy,
    Url,
};
use serde::{Deserialize, Serialize};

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

pub struct Client {
    http: HttpClient,
    base_url: Url,
}

impl Client {
    pub fn from_env() -> Result<Self, String> {
        let url = match env::var("VEXEL_URL") {
            Ok(url) => url,
            Err(env::VarError::NotPresent) => "http://localhost:3000".into(),
            Err(error) => return Err(format!("Cannot read VEXEL_URL: {error}")),
        };
        let base_url = parse_base_url(&url)?;
        let token = env::var("VEXEL_TOKEN").map_err(|_| "VEXEL_TOKEN must be set".to_string())?;
        if token.trim().is_empty() {
            return Err("VEXEL_TOKEN must not be empty".into());
        }
        let mut authorization = HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| "VEXEL_TOKEN contains invalid header characters".to_string())?;
        authorization.set_sensitive(true);
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(AUTHORIZATION, authorization);
        let http = HttpClient::builder()
            .default_headers(headers)
            .redirect(Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(120))
            .build()
            .map_err(|error| format!("Cannot create HTTP client: {error}"))?;
        Ok(Self { http, base_url })
    }

    pub fn transcribe(&self, wav: Vec<u8>) -> Result<String, String> {
        #[derive(Deserialize)]
        struct Transcript {
            text: String,
        }
        let response = self
            .http
            .post(self.endpoint("api/transcribe")?)
            .header(reqwest::header::CONTENT_TYPE, "audio/wav")
            .body(wav)
            .send()
            .map_err(|error| format!("Transcription request failed: {error}"))?;
        check_response(response)?
            .json::<Transcript>()
            .map(|result| result.text)
            .map_err(|error| format!("Invalid transcription response: {error}"))
    }

    pub fn plan(
        &self,
        task: &str,
        jpeg: &[u8],
        history: &[String],
    ) -> Result<vexel_agent::Action, String> {
        #[derive(Serialize)]
        struct PlanRequest<'a> {
            task: &'a str,
            image: String,
            history: &'a [String],
        }
        let response = self
            .http
            .post(self.endpoint("api/plan")?)
            .json(&PlanRequest {
                task,
                image: STANDARD.encode(jpeg),
                history,
            })
            .send()
            .map_err(|error| format!("Planning request failed: {error}"))?;
        check_response(response)?
            .json()
            .map_err(|error| format!("Invalid planning response: {error}"))
    }

    fn endpoint(&self, path: &str) -> Result<Url, String> {
        self.base_url
            .join(path)
            .map_err(|error| format!("Invalid API endpoint: {error}"))
    }
}

fn parse_base_url(value: &str) -> Result<Url, String> {
    let mut url = Url::parse(value).map_err(|error| format!("Invalid VEXEL_URL: {error}"))?;
    let loopback = match url.host() {
        Some(url::Host::Domain(host)) => host.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => return Err("VEXEL_URL must have a host".into()),
    };
    if url.scheme() != "https" && !(url.scheme() == "http" && loopback) {
        return Err("VEXEL_URL must use HTTPS, except HTTP on loopback addresses".into());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("VEXEL_URL must not contain credentials; use VEXEL_TOKEN".into());
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err("VEXEL_URL must not contain a query or fragment".into());
    }
    if !url.path().ends_with('/') {
        url.set_path(&format!("{}/", url.path()));
    }
    Ok(url)
}

fn check_response(
    response: reqwest::blocking::Response,
) -> Result<reqwest::blocking::Response, String> {
    if !response.status().is_success() {
        return Err(format!("Vexel server returned HTTP {}", response.status()));
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_insecure_remote_urls() {
        for url in [
            "http://example.com",
            "http://192.168.1.1",
            "http://localhost.example.com",
            "ftp://localhost",
            "https://user:password@example.com",
            "https://example.com?token=secret",
        ] {
            assert!(parse_base_url(url).is_err(), "{url}");
        }
    }

    #[test]
    fn accepts_tls_and_loopback_with_base_paths() {
        for url in [
            "https://example.com/vexel",
            "http://localhost:3000/vexel",
            "http://127.0.0.1:3000/vexel",
            "http://[::1]:3000/vexel",
        ] {
            let base = parse_base_url(url).unwrap();
            assert_eq!(
                base.join("api/plan").unwrap().as_str(),
                format!("{url}/api/plan")
            );
        }
    }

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
