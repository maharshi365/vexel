use std::{
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

/// Opt-in local timing only: no task bodies, voice data, or display content.
pub struct Trace {
    start: Instant,
    last: Instant,
    enabled: bool,
}

impl Trace {
    pub fn new() -> Self {
        let start = Instant::now();
        Self {
            start,
            last: start,
            enabled: std::env::var_os("VEXEL_TIMINGS").is_some(),
        }
    }

    pub fn mark(&mut self, stage: &'static str) {
        if self.enabled {
            let now = Instant::now();
            eprintln!(
                "vexel {stage}: {:.1}ms (total {:.1}ms)",
                (now - self.last).as_secs_f64() * 1000.,
                (now - self.start).as_secs_f64() * 1000.
            );
            self.last = now;
        }
    }
}

fn check(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        Err("Stopped".into())
    } else {
        Ok(())
    }
}

#[cfg(windows)]
fn compositor_frame() {
    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmFlush() -> i32;
    }
    // SAFETY: DwmFlush has no parameters and is called off the UI thread.
    if unsafe { DwmFlush() } < 0 {
        thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(not(windows))]
fn compositor_frame() {
    // Allow a pair of frames at 60 Hz after the native window is hidden.
    thread::sleep(Duration::from_millis(35));
}

pub fn after_hide(visible: impl Fn() -> bool, cancel: &AtomicBool) -> Result<(), String> {
    let start = Instant::now();
    while visible() {
        check(cancel)?;
        if start.elapsed() >= Duration::from_millis(500) {
            return Err("Vexel could not hide its window. Try again.".into());
        }
        thread::sleep(Duration::from_millis(2));
    }
    check(cancel)?;
    compositor_frame();
    check(cancel)?;
    if visible() {
        return Err("Window reopened before capture.".into());
    }
    Ok(())
}

pub fn after_input(
    mut changed: impl FnMut() -> Result<bool, String>,
    cancel: &AtomicBool,
) -> Result<(), String> {
    // A changed frame is a scheduling hint, never proof that input succeeded.
    // Bound the number of raw probes on slow displays and back off for slow apps.
    let start = Instant::now();
    for offset in [32, 100, 220, 360] {
        let due = Duration::from_millis(offset);
        while let Some(left) = due.checked_sub(start.elapsed()) {
            check(cancel)?;
            thread::sleep(left.min(Duration::from_millis(12)));
        }
        check(cancel)?;
        if offset == 360 || start.elapsed() >= Duration::from_millis(310) {
            break;
        }
        if changed()? {
            check(cancel)?;
            compositor_frame();
            break;
        }
    }
    check(cancel)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stop_during_probe_prevents_the_next_observation() {
        let cancel = AtomicBool::new(false);
        let result = after_input(
            || {
                cancel.store(true, Ordering::Release);
                Ok(true)
            },
            &cancel,
        );
        assert!(result.is_err());
    }

    #[test]
    fn cancelled_hide_never_waits_for_the_window() {
        let cancel = AtomicBool::new(true);
        assert_eq!(after_hide(|| true, &cancel), Err("Stopped".into()));
    }

    #[test]
    #[ignore = "local compositor timing; no desktop capture or input"]
    fn pacing_latency() {
        let cancel = AtomicBool::new(false);
        for response in [0, 75, 500] {
            let mut samples = Vec::new();
            for _ in 0..10 {
                let start = Instant::now();
                after_hide(|| false, &cancel).unwrap();
                let sent = Instant::now();
                after_input(
                    || Ok(sent.elapsed() >= Duration::from_millis(response)),
                    &cancel,
                )
                .unwrap();
                samples.push((
                    sent.duration_since(start).as_micros(),
                    start.elapsed().as_micros(),
                ));
            }
            let mut hides: Vec<_> = samples.iter().map(|s| s.0).collect();
            hides.sort();
            samples.sort_by_key(|s| s.1);
            println!(
                "response={response}ms, hide p50={}us, combined p50={}us max={}us",
                hides[5], samples[5].1, samples[9].1
            );
        }
    }
}
