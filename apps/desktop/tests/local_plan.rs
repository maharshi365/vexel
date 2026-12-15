use image::{Rgb, RgbImage, codecs::jpeg::JpegEncoder};
use std::time::Instant;
use vexel_agent::{Action, Session};
use vexel_client::Client;

#[test]
#[ignore = "run with node apps/router/bench-plan.mjs"]
fn loopback_plan() {
    assert!(
        std::env::var("VEXEL_URL")
            .unwrap()
            .strip_prefix("http://127.0.0.1:")
            .and_then(|s| s.parse::<u16>().ok())
            .is_some()
    );
    assert_eq!(std::env::var("VEXEL_TOKEN").unwrap(), "loopback-only");
    // Generate a deterministic synthetic display without reading the user's screen.
    let image = RgbImage::from_fn(1920, 1080, |x, y| {
        let v = ((x / 5).wrapping_mul(113) ^ (y / 9).wrapping_mul(317)) as u8;
        Rgb([v, v.wrapping_add(27), v.wrapping_add(51)])
    });
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, 82)
        .encode_image(&image)
        .unwrap();
    let mut samples = Vec::new();
    for n in 0..31 {
        let start = Instant::now();
        let mut session = Session::new("Click the search field".into(), false);
        let action = Client::from_env()
            .unwrap()
            .plan(session.task(), &jpeg, session.history())
            .unwrap();
        session.propose(action).unwrap();
        let elapsed = start.elapsed().as_micros();
        assert_eq!(session.pending(), Some(&Action::Click { x: 0.5, y: 0.25 }));
        if n == 0 {
            println!("JPEG: {} bytes; cold plan: {elapsed}us", jpeg.len());
        } else {
            samples.push(elapsed);
        }
    }
    samples.sort();
    println!(
        "Warm local plans (30): p50={}us p95={}us",
        samples[14], samples[28]
    );
}
