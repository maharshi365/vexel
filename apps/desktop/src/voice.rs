use std::{
    env,
    io::{Read, Write},
    path::PathBuf,
    process::{Command, Stdio},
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
        let start = Instant::now();
        let status = loop {
            if cancel.load(Ordering::Acquire) || start.elapsed() > Duration::from_secs(60) {
                let _ = child.kill();
                let _ = child.wait();
                return Err("Hex transcription stopped or timed out.".into());
            }
            if let Some(status) = child
                .try_wait()
                .map_err(|e| format!("Cannot wait for Hex: {e}"))?
            {
                break status;
            }
            std::thread::sleep(Duration::from_millis(30));
        };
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires a local Hex model and synthetic speech fixture"]
    fn local_speech() {
        let voice = Voice::discover();
        assert!(matches!(voice, Voice::Hex(_)));
        let wav = std::fs::read(env::var_os("VEXEL_TEST_WAV").unwrap()).unwrap();
        let text = voice.transcribe(wav, &AtomicBool::new(false)).unwrap();
        assert_eq!(
            text.trim_end_matches('.').to_lowercase(),
            "find the budget in my project notes"
        );
    }
}
