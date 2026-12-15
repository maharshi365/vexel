//! Exercise actual Rune window visibility and compositor timing, without capturing the desktop.
#[path = "../src/pacing.rs"]
#[allow(dead_code)]
mod pacing;

use rune::{App, AppSpec, Cx, El, col, text};
use std::{
    sync::atomic::AtomicBool,
    thread,
    time::{Duration, Instant},
};

fn view(_: &(), _: &mut Cx<()>) -> El {
    col()
        .w_full()
        .h_full()
        .center()
        .child(text("Vexel window timing"))
}

fn main() {
    let app = App::new(AppSpec::new("Vexel timing", (420., 400.), || (), view));
    let window = app.handle();
    let worker = thread::spawn(move || {
        let start = Instant::now();
        while !window.is_visible() && start.elapsed() < Duration::from_secs(10) {
            thread::sleep(Duration::from_millis(10));
        }
        let mut result = Err("Window did not open".to_string());
        if window.is_visible() {
            thread::sleep(Duration::from_millis(200));
            let start = Instant::now();
            window.hide();
            result = pacing::after_hide(|| window.is_visible(), &AtomicBool::new(false));
            println!("Hide + compositor: {:?}", start.elapsed());
        }
        window.quit();
        result
    });
    app.run();
    worker.join().unwrap().unwrap();
}
