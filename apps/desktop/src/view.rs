use super::{Phase, State, pill};
use rune::{Color, Cx, El, TextStyle, col, el, row, text, text_input};

const WHITE: u32 = 0xf0f4f3;
const MUTED: u32 = 0xa2afab;
const BORDER: u32 = 0x333b39;
const BASE: u32 = 0x111514;
const CARD: u32 = 0x1b211f;
use pill::MINT;

fn label(value: impl Into<String>, size: f32, weight: f32, color: u32) -> El {
    text(value.into())
        .font(TextStyle::new(size, weight))
        .color(Color::srgb(color))
}

fn button(key: &'static str, title: &'static str, primary: bool, action: fn(&mut State)) -> El {
    row()
        .key(key)
        .role("button")
        .label(title)
        .focusable(true)
        .center()
        .h(36.)
        .px(16.)
        .radius(10.)
        .fill(Color::srgb(if primary { MINT } else { 0x29312f }))
        .hover(Color::srgb(if primary { 0xbaffdf } else { 0x36423f }))
        .on_press(action)
        .child(label(title, 13., 600., if primary { BASE } else { WHITE }))
}

pub fn view(s: &State, _: &mut Cx<State>) -> El {
    let idle = s.phase == Phase::Idle;
    let mut header = row()
        .w_full()
        .center_y()
        .gap(12.)
        .child(pill::wave())
        .child(label("Vexel", 20., 650., WHITE))
        .child(el().grow(1.));
    if s.keys.is_some() || s.preview {
        header = header
            .child(label(
                if idle { "Hold to talk" } else { "Stop" },
                12.,
                450.,
                MUTED,
            ))
            .child(
                row()
                    .center()
                    .h(26.)
                    .px(9.)
                    .radius(7.)
                    .border(1., Color::srgb(BORDER))
                    .child(label(
                        if idle {
                            "Ctrl + Shift + Space"
                        } else {
                            "Ctrl + Shift + K"
                        },
                        12.,
                        500.,
                        WHITE,
                    )),
            );
    }
    let mut composer = col()
        .w_full()
        .padding(16.)
        .gap(16.)
        .radius(17.)
        .fill(Color::srgb(CARD))
        .border(1., Color::srgb(BORDER));
    composer = composer.child(if idle {
        text_input(&s.task, TextStyle::new(17., 450.).lh(26.))
            .key("task")
            .label("Task")
            .single_line()
            .h(32.)
            .w_full()
            .color(Color::srgb(WHITE))
            .placeholder("What should I do on your screen?", Color::srgb(MUTED))
            .on_edit(|s: &mut State| &mut s.task)
            .on_submit(|s: &mut State, _| s.start())
    } else {
        label(&s.task.text, 16., 500., WHITE).w_full().h(32.)
    });
    let mut controls = row().w_full().center_y().gap(9.);
    if idle {
        controls = controls
            .child(button(
                "mode",
                if s.dry { "Dry run" } else { "Control" },
                false,
                |s| s.dry = !s.dry,
            ))
            .child(el().grow(1.))
            .child(button("voice", "Dictate", false, State::listen))
            .child(button(
                "start",
                if s.dry { "Preview" } else { "Start" },
                true,
                State::start,
            ));
    } else {
        controls = controls
            .child(button("stop", "Stop", false, State::stop))
            .child(el().grow(1.));
        if s.phase == Phase::Listening {
            controls = controls.child(button("finish", "Transcribe", true, State::finish));
        } else if matches!(s.phase, Phase::Planning | Phase::Approval) {
            controls = controls.child(button("revise", "Revise task", false, State::revise));
        }
    }
    let mut content = col()
        .w_full()
        .h_full()
        .padding(26.)
        .gap(22.)
        .fill(Color::srgb(BASE))
        .child(header)
        .child(composer.child(controls));
    let (heading, detail) = match s.phase {
        Phase::Idle if s.message.is_empty() => (
            if s.dry {
                "Preview only"
            } else {
                "Approve each step"
            },
            if s.dry {
                "See the first suggested action without clicking or typing."
            } else {
                "Vexel checks the screen again before each approved action."
            },
        ),
        Phase::Idle => ("Activity", s.message.as_str()),
        Phase::Listening => (
            "Listening",
            if matches!(s.voice, super::voice::Voice::Hex(_)) {
                "Finish dictation to transcribe locally with Hex."
            } else {
                "Finish dictation to send your audio for transcription."
            },
        ),
        Phase::Transcribing => (
            "Transcribing",
            "Your text will appear in the task field for review.",
        ),
        Phase::Planning => ("Reviewing screen", "Waiting for the next step."),
        Phase::Approval => ("Approve this action?", s.message.as_str()),
        Phase::Executing => ("Applying action", s.message.as_str()),
    };
    content = content.child(
        col()
            .w_full()
            .gap(8.)
            .child(label(heading, 14., 600., MINT))
            .child(label(detail, 14., 400., WHITE).w_full().wrap()),
    );
    if s.phase == Phase::Approval {
        content =
            content.child(row().child(button("approve", "Approve once", true, State::approve)));
    }
    content.child(el().grow(1.)).child(
        col()
            .gap(9.)
            .w_full()
            .child(el().w_full().h(1.).fill(Color::srgb(BORDER)))
            .child(label(
                match s.voice {
                    super::voice::Voice::Hex(_) => {
                        "Voice: Hex locally. AI tasks share text and the primary display."
                    }
                    super::voice::Voice::Missing => {
                        "Voice: Hex unavailable. Tasks share text and the primary display."
                    }
                    super::voice::Voice::Router => {
                        "Tasks share the primary display. Dictation shares audio."
                    }
                },
                12.,
                450.,
                MUTED,
            ))
            .child(label(
                format!("Router: {}  /  OpenAI", s.router),
                12.,
                450.,
                MUTED,
            )),
    )
}
