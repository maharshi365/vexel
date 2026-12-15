use super::*;
use rune::{Color, Cx, El, TextStyle, col, row, text};

const SIZE: (f32, f32) = (640., 400.);
const NOTES: [&str; 3] = ["Launch checklist", "Project budget", "Meeting notes"];

fn notes(selected: &Option<usize>, _: &mut Cx<Option<usize>>) -> El {
    let mut page = col()
        .w_full()
        .h_full()
        .padding(32.)
        .gap(14.)
        .fill(Color::srgb(0x111514))
        .child(
            text("Project notes")
                .font(TextStyle::new(26., 650.))
                .color(Color::WHITE),
        );
    for (i, name) in NOTES.iter().enumerate() {
        let active = *selected == Some(i);
        page = page.child(
            row()
                .w_full()
                .h(60.)
                .px(20.)
                .center_y()
                .radius(12.)
                .fill(Color::srgb(if active { 0x245441 } else { 0x252d2a }))
                .on_press(move |s: &mut Option<usize>| *s = Some(i))
                .child(
                    text(*name)
                        .font(TextStyle::new(18., 500.))
                        .color(Color::WHITE),
                ),
        );
    }
    if *selected == Some(1) {
        page = page.child(
            text("Approved budget: $12,500")
                .font(TextStyle::new(19., 600.))
                .color(Color::srgb(0x94f6cd)),
        );
    }
    page
}

#[test]
#[ignore = "requires Hex and one paid Gateway request; input stays inside the Rune fixture"]
fn live_budget_workflow() -> Result<(), String> {
    let app = App::new(AppSpec::new("Project notes", SIZE, || None, notes));
    let mut ui = app.headless_stepper(Default::default())?;
    let snapshot = |name: &str, bytes: &[u8], width: u32, height: u32| -> Vec<u8> {
        let mut jpeg = Vec::new();
        jpeg_encoder::Encoder::new(&mut jpeg, 90)
            .encode(
                bytes,
                width as u16,
                height as u16,
                jpeg_encoder::ColorType::Rgba,
            )
            .unwrap();
        if let Some(dir) = std::env::var_os("VEXEL_TEST_SHOTS") {
            std::fs::write(std::path::PathBuf::from(dir).join(name), &jpeg).unwrap();
        }
        jpeg
    };
    let (frame, _) = ui.step_and_read_rgba()?;
    let jpeg = snapshot("notes-before.jpg", &frame.bytes, frame.width, frame.height);
    let wav = voice::tests::synthetic_wav();
    let start = Instant::now();
    let task = voice::Voice::discover().transcribe(wav, &AtomicBool::new(false))?;
    let speech = start.elapsed();
    assert_eq!(
        task.trim_end_matches('.').to_lowercase(),
        "find the budget in my project notes"
    );
    let mut session = Session::new(task);
    let (action, review) = Client::from_env()?.plan(session.task(), &jpeg, session.history())?;
    assert!(!review, "Navigation should run without a review prompt");
    let planned = start.elapsed();
    session.propose(action)?;
    assert!(ui.state().is_none());
    let action = session.approve()?;
    let Action::Click { x, y } = action else {
        return Err("Expected a click on the budget note.".into());
    };
    let (x, y) = (x as f32 * SIZE.0, y as f32 * SIZE.1);
    let rt = ui.runtime_mut();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    ui.step_frame()?;
    assert_eq!(*ui.state(), Some(1), "Wrong note at ({x}, {y})");
    session.record_success(&action);
    session.stop();
    assert!(session.approve().is_err());
    eprintln!(
        "Hex {speech:?}, planning {:?}, verified click ({x}, {y}) in {:?}",
        planned - speech,
        start.elapsed()
    );
    ui.step_frames(40)?;
    let frame = ui.read_rgba_buffer()?;
    snapshot("notes-after.jpg", &frame.bytes, frame.width, frame.height);
    ui.finish()
}
