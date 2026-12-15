#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod pacing;
mod pill;
mod view;
mod voice;
#[cfg(test)]
mod workflow;

use rune::{App, AppHandle, AppSpec, OverlayHandle, OverlaySpec, TextEdit, Tx};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use vexel_agent::{Action, Session};
use vexel_client::{Client, Recording};
use vexel_platform::{Display, Frame, capture};
use vexel_shortcuts::{Event, Shortcuts};

#[derive(PartialEq, Eq)]
enum Phase {
    Idle,
    Listening,
    Transcribing,
    Planning,
    Approval,
    Executing,
}

fn local_command(task: &str) -> Option<Action> {
    let task = task.trim().trim_end_matches(['.', '!']).trim_end();
    match task.to_ascii_lowercase().as_str() {
        "scroll down" => Some(Action::Scroll { lines: 3 }),
        "scroll up" => Some(Action::Scroll { lines: -3 }),
        "press enter" | "press escape" | "press tab" | "press backspace" => Some(Action::Press {
            key: task[6..].to_ascii_lowercase(),
        }),
        _ => None,
    }
}

struct State {
    window: Option<AppHandle<Self>>,
    hud: Option<OverlayHandle<pill::Pill>>,
    display: Option<Display>,
    selected: Option<Display>,
    refreshed: bool,
    keys: Option<Shortcuts>,
    fixture: bool,
    task: TextEdit,
    phase: Phase,
    message: String,
    session: Option<Session>,
    frame: Option<Frame>,
    recording: Option<Recording>,
    hands_free: bool,
    voice: voice::Voice,
    deadline: Option<Instant>,
    cancel: Arc<AtomicBool>,
}

impl State {
    fn new() -> Self {
        Self {
            window: None,
            hud: None,
            display: None,
            selected: None,
            refreshed: false,
            keys: None,
            fixture: false,
            task: TextEdit::new(""),
            phase: Phase::Idle,
            message: String::new(),
            session: None,
            frame: None,
            recording: None,
            hands_free: false,
            voice: voice::Voice::discover(),
            deadline: None,
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    fn pill(&self, message: &str) {
        if let Some(hud) = &self.hud {
            let mut short = message.chars().take(40).collect::<String>();
            if short.len() < message.len() {
                short.push('…');
            }
            let active = self.phase != Phase::Idle;
            hud.update(move |s, _| {
                s.message = short;
                s.active = active;
            });
            hud.show();
        }
    }

    fn hide_overlays(&self) {
        if let Some(hud) = &self.hud {
            hud.hide();
        }
    }

    fn reset(&mut self, message: impl Into<String>) {
        self.cancel.store(true, Ordering::Release);
        if let Some(mut session) = self.session.take() {
            session.stop();
        }
        self.frame = None;
        self.display = None;
        self.recording = None;
        self.deadline = None;
        self.phase = Phase::Idle;
        self.message = message.into();
        self.hide_overlays();
        if self.hands_free {
            match self.arm_microphone() {
                Ok(()) => return,
                Err(error) => {
                    self.hands_free = false;
                    self.message = error;
                }
            }
        }
        if let Some(window) = &self.window {
            window.show();
        }
        self.pill(&self.message);
        self.deadline = Some(Instant::now() + Duration::from_secs(5));
    }
    fn stop(&mut self) {
        self.hands_free = false;
        self.reset("Stopped. No further steps will run.");
    }

    fn toggle_listening(&mut self) {
        if self.hands_free || self.phase != Phase::Idle {
            self.stop();
        } else if !self.fixture {
            self.hands_free = true;
            self.reset("");
        }
    }

    fn arm_microphone(&mut self) -> Result<(), String> {
        self.voice.check()?;
        let window = self.window.clone().ok_or("Vexel window unavailable.")?;
        let recording = Recording::start_continuous()?;
        let events = recording.speech_events();
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = cancel.clone();
        self.recording = Some(recording);
        self.phase = Phase::Listening;
        if self.message.is_empty() {
            self.pill("Hands-free · Listening…");
        } else {
            self.pill(&format!("Listening · {}", self.message));
        }
        // Rune may suspend frame polling while the main window is hidden.
        // Only wake the UI at speech boundaries, never for silent audio.
        thread::spawn(move || {
            let mut speaking = false;
            while !cancel.load(Ordering::Acquire) {
                let (started, ended) = events();
                if (started && !speaking) || ended {
                    speaking = started;
                    let token = cancel.clone();
                    window.update(move |s, tx| {
                        if token.load(Ordering::Acquire)
                            || !Arc::ptr_eq(&s.cancel, &token)
                            || s.phase != Phase::Listening
                        {
                            return;
                        }
                        tx.request_poll();
                        if started && s.display.is_none() {
                            let display = match s.target_screen() {
                                Ok(d) => d,
                                Err(e) => return s.reset(e),
                            };
                            s.pill(&format!("{} · Hearing you…", display.label()));
                            s.display = Some(display);
                        }
                        if ended {
                            s.finish();
                        }
                    });
                    if ended {
                        break;
                    }
                }
                thread::sleep(Duration::from_millis(60));
            }
        });
        Ok(())
    }

    fn next_screen(&mut self) {
        match Display::next(self.selected.as_ref()) {
            Ok(screen) => {
                self.selected = screen;
                self.message.clear();
            }
            Err(e) => self.reset(e),
        }
    }

    fn target_screen(&self) -> Result<Display, String> {
        self.selected.clone().map_or_else(Display::at_pointer, Ok)
    }

    fn listen(&mut self) {
        if self.fixture || self.phase != Phase::Idle {
            return;
        }
        if let Err(e) = self.voice.check() {
            return self.reset(e);
        }
        let display = match self.target_screen() {
            Ok(d) => d,
            Err(e) => return self.reset(e),
        };
        match Recording::start() {
            Err(e) => self.reset(e),
            Ok(recording) => {
                self.hide_overlays();
                self.task = TextEdit::new("");
                self.cancel = Arc::new(AtomicBool::new(false));
                self.recording = Some(recording);
                self.phase = Phase::Listening;
                self.deadline = Some(Instant::now() + Duration::from_secs(35));
                self.pill(&format!("{} · Listening…", display.label()));
                self.display = Some(display);
                if let Some(window) = &self.window {
                    window.update(|_, tx| tx.request_poll());
                }
            }
        }
    }
    fn finish(&mut self) {
        let (Some(recording), Some(window)) = (self.recording.take(), self.window.clone()) else {
            return;
        };
        self.deadline = None;
        self.phase = Phase::Transcribing;
        let mut trace = pacing::Trace::new();
        self.pill("Transcribing…");
        let wav = match recording.finish() {
            Ok(wav) => wav,
            Err(e) => {
                self.hands_free = false;
                return self.reset(e);
            }
        };
        let cancel = self.cancel.clone();
        let voice = self.voice.clone();
        trace.mark("audio_finish");
        thread::spawn(move || {
            if cancel.load(Ordering::Acquire) {
                return;
            }
            let result = voice.transcribe(wav, &cancel);
            trace.mark("transcribe");
            window.update(move |s, tx| {
                tx.request_poll();
                if cancel.load(Ordering::Acquire) {
                    return;
                }
                match result {
                    Err(e) => s.reset(e),
                    Ok(text) => {
                        s.run_transcript(&text);
                        trace.mark("voice_command");
                    }
                }
            });
        });
    }

    fn run_transcript(&mut self, text: &str) {
        if self.phase != Phase::Transcribing {
            return;
        }
        self.task = TextEdit::new(text.trim());
        self.phase = Phase::Idle;
        self.start();
    }

    fn start(&mut self) {
        if self.phase != Phase::Idle || self.fixture {
            return;
        }
        if self.task.text.trim().is_empty() {
            return self.reset("Speak or type a command.");
        }
        if self.keys.is_none() {
            return self.reset("Control requires a working stop shortcut.");
        }
        if local_command(&self.task.text).is_none()
            && let Err(e) = Client::from_env()
        {
            return self.reset(e);
        }
        if self.display.is_none() {
            self.display = match self.target_screen() {
                Ok(d) => Some(d),
                Err(e) => return self.reset(e),
            };
        }
        self.cancel = Arc::new(AtomicBool::new(false));
        self.refreshed = false;
        self.session = Some(Session::new(self.task.text.trim().to_string()));
        self.turn(None);
    }
    fn approve(&mut self) {
        if self.phase != Phase::Approval || self.fixture {
            return;
        }
        let (Some(session), Some(frame)) = (&mut self.session, self.frame.take()) else {
            return;
        };
        match session.approve() {
            Ok(action) => self.turn(Some((frame, action))),
            Err(e) => self.reset(e),
        }
    }
    fn turn(&mut self, approved: Option<(Frame, Action)>) {
        let (Some(window), Some(session)) = (self.window.clone(), self.session.as_ref()) else {
            return;
        };
        let task = session.task().to_owned();
        let Some(display) = self.display.clone() else {
            return self.reset("No display selected.");
        };
        let cancel = self.cancel.clone();
        self.deadline = None;
        self.phase = if approved.is_some() {
            Phase::Executing
        } else {
            Phase::Planning
        };
        self.hide_overlays();
        let mut trace = pacing::Trace::new();
        window.hide();
        thread::spawn(move || {
            let mut performed = None;
            let result = (|| {
                pacing::after_hide(|| window.is_visible(), &cancel)?;
                trace.mark("hide");
                if let Some((frame, action)) = approved {
                    frame.execute_checked(&action, &cancel)?;
                    trace.mark("verify_and_dispatch");
                    if local_command(&task).is_some() {
                        return Ok(None);
                    }
                    performed = Some(action);
                    pacing::after_input(|| frame.changed(), &cancel)?;
                    trace.mark("wait_for_change");
                }
                if cancel.load(Ordering::Acquire) {
                    return Err("Stopped".to_owned());
                }
                let frame = capture(&display, local_command(&task).is_none())?;
                trace.mark("observe");
                Ok(Some(frame))
            })();
            window.update(move |s, tx| {
                tx.request_poll();
                if cancel.load(Ordering::Acquire) {
                    return;
                }
                let frame = match result {
                    Ok(Some(frame)) => frame,
                    Ok(None) => return s.reset("Local action sent."),
                    Err(e)
                        if !s.refreshed
                            && matches!(
                                e.as_str(),
                                vexel_platform::TARGET_CHANGED | vexel_platform::CONTENT_CHANGED
                            ) =>
                    {
                        // Discard the old coordinates and approval. Plan once from a fresh frame.
                        s.refreshed = true;
                        return s.turn(None);
                    }
                    Err(e) => return s.reset(e),
                };
                let Some(session) = &mut s.session else {
                    return;
                };
                if let Some(action) = performed {
                    s.refreshed = false;
                    session.record_success(&action);
                }
                let history = session.history().to_vec();
                s.phase = Phase::Planning;
                let Some(window) = s.window.clone() else {
                    return;
                };
                if let Some(action) = local_command(&task) {
                    if let Err(error) = session.propose(action.clone()) {
                        return s.reset(error);
                    }
                    s.frame = Some(frame);
                    s.phase = Phase::Approval;
                    s.approve();
                    return;
                }
                let status = if s.refreshed {
                    "Rechecking screen…"
                } else {
                    &task
                };
                s.pill(&format!("{} · {}", display.label(), status));
                trace.mark("prepare_request");
                thread::spawn(move || {
                    if cancel.load(Ordering::Acquire) {
                        return;
                    }
                    let next = Client::from_env()
                        .and_then(|client| client.plan(&task, &frame.jpeg, &history));
                    trace.mark("plan");
                    window.update(move |s, tx| {
                        tx.request_poll();
                        if cancel.load(Ordering::Acquire) {
                            return;
                        }
                        trace.mark("dispatch_result");
                        match next {
                            Err(e) => s.reset(e),
                            Ok((Action::Done { text }, _)) => s.reset(text),
                            Ok((action, review)) => {
                                let Some(session) = &mut s.session else {
                                    return;
                                };
                                if let Err(e) = session.propose(action.clone()) {
                                    return s.reset(e);
                                }
                                s.frame = Some(frame);
                                s.message = action.label();
                                s.phase = Phase::Approval;
                                if !review {
                                    return s.approve();
                                }
                                if let Some(window) = &s.window {
                                    window.open();
                                }
                                s.pill("Review this step in Vexel");
                            }
                        }
                    });
                });
            });
        });
    }
}

fn poll(s: &mut State, _: f64, tx: &mut Tx) -> bool {
    if s.fixture {
        return false;
    }
    let mut changed = false;
    let auto = s.phase == Phase::Listening && !s.hands_free;
    if auto && s.recording.as_ref().is_some_and(Recording::speech_ended) {
        s.finish();
        changed = true;
    } else if s.deadline.is_some_and(|until| Instant::now() >= until) {
        s.deadline = None;
        if s.phase == Phase::Listening {
            s.reset("Recording timed out. Try again or press Run after speaking.");
        } else {
            s.hide_overlays();
        }
        changed = true;
    }
    if s.phase == Phase::Approval && s.session.as_ref().is_some_and(|v| v.pending().is_none()) {
        s.reset("Approval expired. Start again to check the current screen.");
        changed = true;
    }
    if auto && s.phase == Phase::Listening {
        tx.wake_after(Duration::from_millis(100));
    } else if let Some(until) = s.deadline {
        tx.wake_after(until.saturating_duration_since(Instant::now()));
    } else if s.phase == Phase::Approval {
        tx.wake_after(Duration::from_millis(250));
    }
    changed
}

fn main() {
    let spec = AppSpec {
        min_size: Some((520., 320.)),
        poll: Some(poll),
        scenes: &[
            ("ready", |s: &mut State| s.fixture = true),
            ("listening", |s| {
                s.fixture = true;
                s.hands_free = true;
                s.phase = Phase::Listening;
            }),
            ("approval", |s| {
                s.fixture = true;
                s.phase = Phase::Approval;
                s.task = TextEdit::new("Find the budget in my project notes");
                s.message = Action::Type {
                    text: "budget".into(),
                }
                .label();
            }),
        ],
        ..AppSpec::new("Vexel", (540., 360.), State::new, view::view)
    };
    if std::env::args().any(|a| {
        matches!(
            a.as_str(),
            "--snap" | "--tree" | "--script" | "--list-scenes"
        )
    }) {
        return rune::run(spec);
    }
    let mut app = App::new(spec);
    let window = app.handle();
    let hud = app.overlay(
        OverlaySpec::new("Transcript", pill::SIZE, pill::view)
            .edge(rune::ScreenEdge::Top)
            .interactive(true)
            .margin(36.),
        pill::Pill {
            window: Some(window.clone()),
            ..Default::default()
        },
    );
    hud.hide();
    hud.set_display(rune::DisplayTarget::UnderPointer);
    app.handle().update(move |s, _| {
        s.hud = Some(hud);
        s.window = Some(window.clone());
        match Shortcuts::new(move |event| {
            window.update(move |s, tx| {
                tx.request_poll();
                match event {
                    Event::Stop => s.stop(),
                    Event::ToggleListening => s.toggle_listening(),
                }
            });
        }) {
            Ok(keys) => s.keys = Some(keys),
            Err(e) => s.message = e,
        }
    });
    app.run();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_commands_require_the_whole_request() {
        assert_eq!(
            local_command("Scroll down."),
            Some(Action::Scroll { lines: 3 })
        );
        assert_eq!(
            local_command("Press Tab!"),
            Some(Action::Press { key: "tab".into() })
        );
        assert!(local_command("Don't press enter").is_none());
        assert!(local_command("Scroll down and press enter").is_none());
    }

    #[test]
    fn second_tap_disarms_the_mic_and_cancels_late_commands() {
        for phase in [
            Phase::Listening,
            Phase::Transcribing,
            Phase::Planning,
            Phase::Approval,
            Phase::Executing,
        ] {
            let mut s = State::new();
            s.hands_free = true;
            s.phase = phase;
            let worker = s.cancel.clone();
            s.toggle_listening();
            assert!(worker.load(Ordering::Acquire));
            assert!(!s.hands_free);
            assert!(s.phase == Phase::Idle);
            s.run_transcript("Press Enter");
            assert!(s.task.text.is_empty());
        }
    }

    #[test]
    fn stop_cancels_the_old_worker_and_discards_approval() {
        let mut s = State::new();
        s.task = TextEdit::new("Scroll down");
        let old = s.cancel.clone();
        let mut session = Session::new(s.task.text.to_string());
        session.propose(Action::Scroll { lines: 3 }).unwrap();
        s.session = Some(session);
        s.phase = Phase::Approval;
        s.stop();
        assert!(old.load(Ordering::Acquire));
        assert!(s.session.is_none());
        assert_eq!(s.task.text, "Scroll down");
        assert!(s.phase == Phase::Idle);
    }

    #[test]
    fn speech_submits_a_new_command_and_reports_unavailable_stop_shortcut() {
        let mut s = State::new();
        s.task = TextEdit::new("previous task");
        s.phase = Phase::Transcribing;
        s.run_transcript("Open Growth and Partnerships");
        assert_eq!(s.task.text, "Open Growth and Partnerships");
        assert!(s.message.contains("stop shortcut"));
        assert!(s.session.is_none());
        s.run_transcript("late transcript");
        assert_eq!(s.task.text, "Open Growth and Partnerships");
    }
}
