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

fn button(key: &'static str, title: &str, primary: bool, action: fn(&mut State)) -> El {
    row()
        .key(key)
        .role("button")
        .label(title.to_owned())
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
    if s.keys.is_some() || s.fixture {
        header = header
            .child(label(
                if idle { "Hands-free" } else { "Stop" },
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
                        if idle || s.hands_free {
                            "Ctrl + Alt + Space"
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
    } else if s.phase == Phase::Listening {
        row()
            .h(32.)
            .center_y()
            .gap(12.)
            .child(pill::wave())
            .child(label(
                if s.display.is_some() && s.hands_free {
                    "Hearing you…"
                } else {
                    "Listening for a command…"
                },
                16.,
                500.,
                WHITE,
            ))
    } else {
        label(&s.task.text, 16., 500., WHITE).w_full().h(32.)
    });
    let mut controls = row().w_full().center_y().gap(9.);
    if idle {
        let target = s
            .selected
            .as_ref()
            .map_or_else(|| "Under pointer".to_string(), |d| d.label());
        controls = controls
            .child(button(
                "screen",
                &format!("Screen: {target}"),
                false,
                State::next_screen,
            ))
            .child(el().grow(1.))
            .child(button("voice", "Talk once", false, State::listen))
            .child(button("start", "Run", true, State::start));
    } else {
        controls = controls
            .child(button("stop", "Stop", false, State::stop))
            .child(el().grow(1.));
        if s.phase == Phase::Listening && !s.hands_free {
            controls = controls.child(button("finish", "Run", true, State::finish));
        }
    }
    let mut content = col()
        .w_full()
        .h_full()
        .padding(20.)
        .gap(14.)
        .fill(Color::srgb(BASE))
        .child(header)
        .child(composer.child(controls));
    let (heading, detail) = match s.phase {
        Phase::Idle if s.message.is_empty() => (
            "Ready",
            "Tap Ctrl + Alt + Space to listen for commands. Tap again to stop.",
        ),
        Phase::Idle => ("Activity", s.message.as_str()),
        Phase::Listening if s.hands_free => (
            "Hands-free is on",
            if s.message.is_empty() {
                "Each phrase runs after a pause. No wake word needed."
            } else {
                s.message.as_str()
            },
        ),
        Phase::Listening => ("Listening", "Pause after speaking to run, or press Run."),
        Phase::Transcribing => ("Transcribing", "Starting your command…"),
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
                        "Hex voice · AI tasks share the selected screen via Vercel AI Gateway."
                    }
                    super::voice::Voice::Missing => {
                        "Hex unavailable · AI tasks share the selected screen via Vercel AI Gateway."
                    }
                },
                12.,
                450.,
                MUTED,
            )),
    )
}
