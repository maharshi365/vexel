#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod pacing;
mod pill;
mod view;
mod voice;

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
use vexel_platform::{Frame, capture, capture_for_input};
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
    marker: Option<OverlayHandle<(f64, f64)>>,
    keys: Option<Shortcuts>,
    preview: bool,
    task: TextEdit,
    router: String,
    phase: Phase,
    message: String,
    dry: bool,
    session: Option<Session>,
    frame: Option<Frame>,
    recording: Option<Recording>,
    voice: voice::Voice,
    deadline: Option<Instant>,
    cancel: Arc<AtomicBool>,
}

impl State {
    fn new() -> Self {
        Self {
            window: None,
            hud: None,
            marker: None,
            keys: None,
            preview: false,
            task: TextEdit::new(""),
            router: std::env::var("VEXEL_URL").unwrap_or_else(|_| "http://localhost:3000".into()),
            phase: Phase::Idle,
            message: String::new(),
            dry: true,
            session: None,
            frame: None,
            recording: None,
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
        if let Some(marker) = &self.marker {
            marker.hide();
        }
    }

    fn reset(&mut self, message: impl Into<String>) {
        self.cancel.store(true, Ordering::Release);
        if let Some(mut session) = self.session.take() {
            session.stop();
        }
        self.frame = None;
        self.recording = None;
        self.deadline = None;
        self.phase = Phase::Idle;
        self.message = message.into();
        self.hide_overlays();
        if let Some(window) = &self.window {
            window.show();
        }
    }
    fn stop(&mut self) {
        self.reset("Stopped. No further steps will run.");
    }

    fn listen(&mut self) {
        if matches!(self.phase, Phase::Planning | Phase::Approval) && !self.preview {
            self.revise();
        }
        if self.phase != Phase::Idle || self.preview {
            return;
        }
        if let Err(e) = self.voice.check() {
            return self.reset(e);
        }
        match Recording::start() {
            Err(e) => self.reset(e),
            Ok(recording) => {
                self.hide_overlays();
                self.cancel = Arc::new(AtomicBool::new(false));
                self.recording = Some(recording);
                self.phase = Phase::Listening;
                self.deadline = Some(Instant::now() + Duration::from_secs(35));
                self.pill("Listening…");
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
            Err(e) => return self.reset(e),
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
                        s.reset("Review the transcript before starting.");
                        let previous = s.task.text.trim();
                        s.task = if previous.is_empty() {
                            TextEdit::new(&text)
                        } else {
                            TextEdit::new(&format!("{previous} {text}"))
                        };
                        s.pill(&text);
                        trace.mark("transcript_ui");
                        s.deadline = Some(Instant::now() + Duration::from_secs(5));
                    }
                }
            });
        });
    }

    fn revise(&mut self) {
        self.reset("Previous step cancelled. Edit your task or dictate a correction.");
    }

    fn start(&mut self) {
        if self.phase != Phase::Idle || self.preview {
            return;
        }
        if self.task.text.trim().is_empty() {
            return self.reset("Enter a task or use Dictate.");
        }
        if !self.dry && self.keys.is_none() {
            return self.reset("Control requires a working stop shortcut.");
        }
        if let Some(action) = local_command(&self.task.text) {
            if self.dry {
                return self.reset(format!("Local preview: {}", action.label()));
            }
        } else if let Err(e) = Client::from_env() {
            return self.reset(e);
        }
        self.cancel = Arc::new(AtomicBool::new(false));
        self.session = Some(Session::new(self.task.text.trim().to_string(), self.dry));
        self.turn(None);
    }
    fn approve(&mut self) {
        if self.phase != Phase::Approval || self.dry {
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
                let frame = if local_command(&task).is_some() {
                    capture_for_input()?
                } else {
                    capture()?
                };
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
                    Err(e) => return s.reset(e),
                };
                let Some(session) = &mut s.session else {
                    return;
                };
                if let Some(action) = performed {
                    session.record_success(&action);
                }
                let history = session.history().to_vec();
                s.phase = Phase::Planning;
                let Some(window) = s.window.clone() else {
                    return;
                };
                window.show();
                if let Some(action) = local_command(&task) {
                    if let Err(error) = session.propose(action.clone()) {
                        return s.reset(error);
                    }
                    s.frame = Some(frame);
                    s.message = format!("Local: {}", action.label());
                    s.phase = Phase::Approval;
                    return;
                }
                s.pill(&task);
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
                            Ok(Action::Done { text }) => s.reset(text),
                            Ok(action) => {
                                let Some(session) = &mut s.session else {
                                    return;
                                };
                                if let Err(e) = session.propose(action.clone()) {
                                    return s.reset(e);
                                }
                                if s.dry {
                                    s.reset(format!("Preview: {}", action.label()));
                                    s.deadline = Some(Instant::now() + Duration::from_secs(5));
                                } else {
                                    s.frame = Some(frame);
                                    s.message = action.label();
                                    s.phase = Phase::Approval;
                                    s.pill("Waiting for approval");
                                }
                                if let Action::Click { x, y } = action
                                    && let Some(marker) = &s.marker
                                {
                                    marker.update(move |pos, _| *pos = (x, y));
                                    marker.show();
                                }
                            }
                        }
                    });
                });
            });
        });
    }
}

fn poll(s: &mut State, _: f64, tx: &mut Tx) -> bool {
    if s.preview {
        return false;
    }
    let mut changed = false;
    if s.deadline.is_some_and(|until| Instant::now() >= until) {
        s.deadline = None;
        if s.phase == Phase::Listening {
            s.finish();
        } else {
            s.hide_overlays();
        }
        changed = true;
    }
    if s.phase == Phase::Approval && s.session.as_ref().is_some_and(|v| v.pending().is_none()) {
        s.reset("Approval expired. Start again to check the current screen.");
        changed = true;
    }
    if let Some(until) = s.deadline {
        tx.wake_after(until.saturating_duration_since(Instant::now()));
    } else if s.phase == Phase::Approval {
        tx.wake_after(Duration::from_millis(250));
    }
    changed
}

fn main() {
    if std::env::args().any(|a| a == "--pill-preview") {
        return rune::run(AppSpec::new(
            "Transcription",
            pill::SIZE,
            || pill::Pill {
                message: "Find the budget in my project notes".to_owned(),
                active: true,
                window: None,
            },
            pill::view,
        ));
    }
    let spec = AppSpec {
        min_size: Some((540., 480.)),
        poll: Some(poll),
        scenes: &[
            ("ready", |s: &mut State| s.preview = true),
            ("approval", |s| {
                s.preview = true;
                s.dry = false;
                s.phase = Phase::Approval;
                s.task = TextEdit::new("Find the budget in my project notes");
                s.message = Action::Type {
                    text: "budget".into(),
                }
                .label();
            }),
        ],
        ..AppSpec::new("Vexel", (560., 480.), State::new, view::view)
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
    let marker = app.overlay(
        OverlaySpec::new("Click target", (40., 40.), pill::target).options(rune::OverlayOptions {
            display: rune::DisplayTarget::Primary,
            placement: Some(rune::OverlayPlacement::FullScreen),
            input: rune::OverlayInput::None,
            ..Default::default()
        }),
        (0., 0.),
    );
    marker.hide();
    app.handle().update(move |s, _| {
        s.hud = Some(hud);
        s.marker = Some(marker);
        s.window = Some(window.clone());
        match Shortcuts::new(move |event| {
            window.update(move |s, tx| {
                tx.request_poll();
                match event {
                    Event::Stop => s.stop(),
                    Event::TalkStart => s.listen(),
                    Event::TalkEnd => s.finish(),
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
    fn edit_cancels_the_old_worker_and_discards_approval() {
        let mut s = State::new();
        s.task = TextEdit::new("Scroll down");
        let old = s.cancel.clone();
        let mut session = Session::new(s.task.text.to_string(), false);
        session.propose(Action::Scroll { lines: 3 }).unwrap();
        s.session = Some(session);
        s.phase = Phase::Approval;
        s.revise();
        assert!(old.load(Ordering::Acquire));
        assert!(s.session.is_none());
        assert_eq!(s.task.text, "Scroll down");
        assert!(s.phase == Phase::Idle);
    }
}
