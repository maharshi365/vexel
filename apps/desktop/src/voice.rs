use std::{
    env,
    io::{Read, Write},
    path::PathBuf,
    process::{Child, Command, ExitStatus, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

#[derive(Clone)]
pub enum Voice {
    Hex(PathBuf),
    Router,
    Missing,
}

impl Voice {
    pub fn discover() -> Self {
        if env::var("VEXEL_VOICE").as_deref() == Ok("router") {
            return Self::Router;
        }
        if let Some(path) = env::var_os("VEXEL_HEX") {
            let path = PathBuf::from(path);
            return if path.is_absolute() && path.is_file() {
                Self::Hex(path)
            } else {
                Self::Missing
            };
        }
        let mut dirs = Vec::new();
        if let Ok(exe) = env::current_exe() {
            dirs.push(exe.with_file_name("hex"));
        }
        if let Some(path) = env::var_os("PATH") {
            dirs.extend(env::split_paths(&path).filter(|p| p.is_absolute()));
        }
        #[cfg(windows)]
        let names = ["hex.com"];
        #[cfg(not(windows))]
        let names = ["hex"];
        for dir in dirs {
            for name in names {
                let path = dir.join(name);
                if path.is_file() {
                    return Self::Hex(path);
                }
            }
        }
        Self::Missing
    }

    pub fn check(&self) -> Result<(), String> {
        match self {
            Self::Router => vexel_client::Client::from_env().map(drop),
            Self::Hex(_) => Ok(()),
            Self::Missing => Err("Install the Hex CLI or set VEXEL_HEX to its full path. For cloud dictation set VEXEL_VOICE=router.".into()),
        }
    }

    pub fn transcribe(&self, wav: Vec<u8>, cancel: &AtomicBool) -> Result<String, String> {
        let path = match self {
            Self::Router => return vexel_client::Client::from_env()?.transcribe(wav),
            Self::Missing => return Err("Hex CLI unavailable.".into()),
            Self::Hex(path) => path,
        };
        if cancel.load(Ordering::Acquire) {
            return Err("Hex transcription stopped or timed out.".into());
        }
        let mut recording = tempfile::Builder::new()
            .suffix(".wav")
            .tempfile()
            .map_err(|e| format!("Cannot prepare audio: {e}"))?;
        recording
            .write_all(&wav)
            .map_err(|e| format!("Cannot prepare audio: {e}"))?;
        let recording = recording.into_temp_path();
        let mut command = Command::new(path);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000); // CREATE_NO_WINDOW
        }
        let mut child = command
            .arg("transcribe")
            .arg(&recording)
            .env_remove("VEXEL_TOKEN")
            .env_remove("OPENAI_API_KEY")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Cannot start Hex: {e}"))?;
        let stdout = child.stdout.take().unwrap();
        let reader = std::thread::spawn(move || {
            let mut text = String::new();
            stdout
                .take(64 * 1024)
                .read_to_string(&mut text)
                .map(|_| text)
        });
        let status = wait_for_hex(&mut child, cancel, Duration::from_secs(60))?;
        if status.code() == Some(4) {
            return Err("Hex heard no speech. Try again.".into());
        }
        if !status.success() {
            return Err("Hex could not transcribe. Check the selected speech model in Hex.".into());
        }
        let text = reader
            .join()
            .ok()
            .and_then(Result::ok)
            .ok_or("Invalid Hex output")?;
        let text = text.trim();
        if text.is_empty() {
            return Err("Hex heard no speech. Try again.".into());
        }
        Ok(text.to_owned())
    }
}

fn wait_for_hex(
    child: &mut Child,
    cancel: &AtomicBool,
    timeout: Duration,
) -> Result<ExitStatus, String> {
    let start = Instant::now();
    let result = loop {
        if cancel.load(Ordering::Acquire) || start.elapsed() >= timeout {
            break Err("Hex transcription stopped or timed out.".into());
        }
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) => {}
            Err(error) => break Err(format!("Cannot wait for Hex: {error}")),
        }
        let interval = Duration::from_millis(10).min(timeout.saturating_sub(start.elapsed()));
        if let Err(error) = wait_for_process(child, interval) {
            break Err(format!("Cannot wait for Hex: {error}"));
        }
    };
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

#[cfg(windows)]
fn wait_for_process(child: &Child, interval: Duration) -> std::io::Result<()> {
    use std::os::windows::io::AsRawHandle;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn WaitForSingleObject(handle: *mut std::ffi::c_void, milliseconds: u32) -> u32;
    }
    // The borrowed Child owns a valid process handle for the entire wait.
    // Unlike sleeping, this wakes immediately when Hex exits.
    let result = unsafe { WaitForSingleObject(child.as_raw_handle(), interval.as_millis() as u32) };
    if result == u32::MAX {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
fn wait_for_process(_child: &Child, interval: Duration) -> std::io::Result<()> {
    std::thread::sleep(interval);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_wav() -> Vec<u8> {
        if let Some(path) = env::var_os("VEXEL_TEST_WAV") {
            return std::fs::read(path).unwrap();
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let wav = tempfile::Builder::new()
                .suffix(".wav")
                .tempfile()
                .unwrap()
                .into_temp_path();
            let status = Command::new("powershell.exe")
                .creation_flags(0x08000000)
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    "$ErrorActionPreference = 'Stop'; Add-Type -AssemblyName System.Speech; \
                     $speech = New-Object System.Speech.Synthesis.SpeechSynthesizer; \
                     try { $speech.SetOutputToWaveFile($env:VEXEL_SYNTHETIC_WAV); \
                     $speech.Speak('Find the budget in my project notes') } \
                     finally { $speech.Dispose() }",
                ])
                .env("VEXEL_SYNTHETIC_WAV", &wav)
                .status()
                .unwrap();
            assert!(
                status.success(),
                "Cannot synthesize the local speech fixture"
            );
            std::fs::read(&wav).unwrap()
        }
        #[cfg(not(windows))]
        panic!("Set VEXEL_TEST_WAV to a synthetic WAV fixture");
    }

    #[test]
    fn cancelled_transcription_does_not_start_hex() {
        let voice = Voice::Hex(PathBuf::from("nonexistent-hex-executable"));
        assert_eq!(
            voice.transcribe(Vec::new(), &AtomicBool::new(true)),
            Err("Hex transcription stopped or timed out.".into())
        );
    }

    fn child_fixture() -> Child {
        Command::new(env::current_exe().unwrap())
            .args(["--exact", "voice::tests::sleeping_child", "--ignored"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    }

    #[test]
    #[ignore = "subprocess fixture for cancellation and timeout tests"]
    fn sleeping_child() {
        std::thread::sleep(Duration::from_secs(30));
    }

    #[test]
    fn timeout_kills_and_reaps_hex() {
        let mut child = child_fixture();
        let start = Instant::now();
        assert_eq!(
            wait_for_hex(
                &mut child,
                &AtomicBool::new(false),
                Duration::from_millis(40)
            ),
            Err("Hex transcription stopped or timed out.".into())
        );
        assert!(start.elapsed() < Duration::from_secs(2));
        assert!(!child.try_wait().unwrap().unwrap().success());
    }

    #[test]
    fn cancellation_kills_and_reaps_hex() {
        let mut child = child_fixture();
        let cancel = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(40));
                cancel.store(true, Ordering::Release);
            });
            let start = Instant::now();
            assert_eq!(
                wait_for_hex(&mut child, &cancel, Duration::from_secs(10)),
                Err("Hex transcription stopped or timed out.".into())
            );
            assert!(start.elapsed() < Duration::from_secs(2));
        });
        assert!(!child.try_wait().unwrap().unwrap().success());
    }
    // Windows synthesizes speech locally; elsewhere set VEXEL_TEST_WAV.
    // cargo test -p vexel --locked local_latency -- --ignored --nocapture
    #[test]
    #[ignore = "requires installed Hex and a synthetic WAV; never opens a microphone"]
    fn local_latency() {
        let voice = Voice::discover();
        assert!(matches!(voice, Voice::Hex(_)));
        let wav = synthetic_wav();
        let mut times = Vec::new();
        for iteration in 0..11 {
            let start = Instant::now();
            let text = voice
                .transcribe(wav.clone(), &AtomicBool::new(false))
                .unwrap();
            let elapsed = start.elapsed();
            assert!(!text.is_empty());
            if iteration > 0 {
                times.push(elapsed);
            }
        }
        times.sort();
        eprintln!(
            "Hex local: warmup=1 runs={} median={:?} min={:?} max={:?}",
            times.len(),
            times[times.len() / 2],
            times[0],
            times[times.len() - 1]
        );
    }

    #[test]
    #[ignore = "requires a local Hex model and synthetic speech fixture"]
    fn local_speech() {
        let voice = Voice::discover();
        assert!(matches!(voice, Voice::Hex(_)));
        let wav = synthetic_wav();
        let text = voice.transcribe(wav, &AtomicBool::new(false)).unwrap();
        assert_eq!(
            text.trim_end_matches('.').to_lowercase(),
            "find the budget in my project notes"
        );
    }
}
