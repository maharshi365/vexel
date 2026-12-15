use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use enigo::{Axis, Button, Coordinate, Direction, Enigo, Key, Keyboard, Mouse, Settings};
use image::{codecs::jpeg::JpegEncoder, DynamicImage, RgbImage};
use sha2::{Digest, Sha256};
use vexel_agent::Action;
use xcap::Monitor;

const MAX_FRAME_AGE: Duration = Duration::from_secs(60);
static DESKTOP: Mutex<()> = Mutex::new(());

pub struct Frame {
    pub jpeg: Vec<u8>,
    display: Display,
    image_size: (u32, u32),
    content_hash: [u8; 32],
    jpeg_hash: [u8; 32],
    captured_at: Instant,
    used: AtomicBool,
}

#[derive(Debug, Clone, PartialEq)]
struct Display {
    id: u32,
    name: String,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    scale: f32,
    rotation: f32,
}

impl Display {
    fn read(monitor: &Monitor) -> Result<Self, String> {
        let display = Self {
            id: monitor.id().map_err(native_error)?,
            name: monitor.name().map_err(native_error)?,
            x: monitor.x().map_err(native_error)?,
            y: monitor.y().map_err(native_error)?,
            width: monitor.width().map_err(native_error)?,
            height: monitor.height().map_err(native_error)?,
            scale: monitor.scale_factor().map_err(native_error)?,
            rotation: monitor.rotation().map_err(native_error)?,
        };
        display.validate()?;
        Ok(display)
    }

    fn validate(&self) -> Result<(), String> {
        if self.width < 2
            || self.height < 2
            || self.width > i32::MAX as u32
            || self.height > i32::MAX as u32
            || !self.scale.is_finite()
            || self.scale <= 0.0
            || !self.rotation.is_finite()
            || self.x.checked_add((self.width - 1) as i32).is_none()
            || self.y.checked_add((self.height - 1) as i32).is_none()
        {
            return Err("Invalid primary display geometry".into());
        }
        Ok(())
    }

    fn point(&self, x: f64, y: f64) -> Result<(i32, i32), String> {
        self.validate()?;
        Ok((
            map_axis(x, self.x, self.width)?,
            map_axis(y, self.y, self.height)?,
        ))
    }
}

pub fn capture() -> Result<Frame, String> {
    let _guard = DESKTOP.lock().map_err(|_| "Desktop lock poisoned")?;
    ensure_supported_session()?;
    let captured_at = Instant::now();
    let (monitor, display) = primary_display()?;
    let image = capture_rgb(&monitor)?;
    check_display(&display, &primary_display()?.1)?;
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, 85)
        .encode_image(&image)
        .map_err(|error| format!("JPEG encoding failed: {error}"))?;
    Ok(Frame {
        image_size: image.dimensions(),
        content_hash: hash(image.as_raw()),
        jpeg_hash: hash(&jpeg),
        jpeg,
        display,
        captured_at,
        used: AtomicBool::new(false),
    })
}

impl Frame {
    pub fn execute(&self, action: &Action) -> Result<(), String> {
        // Done is a local result, not a desktop action.
        if matches!(action, Action::Done { .. }) {
            return Ok(());
        }
        let prepared = prepare(action, &self.display)?;
        let _guard = DESKTOP.lock().map_err(|_| "Desktop lock poisoned")?;
        ensure_supported_session()?;
        self.check_local()?;

        // Initialize before the final screenshot: permission checks can take time.
        // Do not open a permission dialog that would itself change the desktop.
        let settings = Settings {
            open_prompt_to_get_permissions: false,
            ..Settings::default()
        };
        let mut input = Enigo::new(&settings).map_err(|error| {
            format!(
                "Cannot initialize native input (check Accessibility permission on macOS): {error}"
            )
        })?;
        #[cfg(target_os = "windows")]
        {
            let size = input.main_display().map_err(native_error)?;
            if size != (self.display.width as i32, self.display.height as i32)
                || self.display.x != 0
                || self.display.y != 0
            {
                return Err("Capture and input display coordinates differ; capture again".into());
            }
        }

        let (monitor, display) = primary_display()?;
        check_display(&self.display, &display)?;
        let current = capture_rgb(&monitor)?;
        self.check_content(current.dimensions(), hash(current.as_raw()))?;
        check_display(&self.display, &primary_display()?.1)?;
        self.check_local()?;
        // Never retry this frame after partial input, even if the backend fails.
        self.used.store(true, Ordering::Relaxed);
        match prepared {
            Prepared::Click(x, y) => {
                input
                    .move_mouse(x, y, Coordinate::Abs)
                    .map_err(native_error)?;
                input.button(Button::Left, Direction::Click)
            }
            Prepared::Type(text) => input.text(text),
            // Enigo defines positive vertical wheel steps as down. The OS
            // controls the number of visible text lines per wheel step.
            Prepared::Scroll(lines) => input.scroll(lines, Axis::Vertical),
            Prepared::Press(key) => input.key(key, Direction::Click),
            Prepared::Done => return Ok(()),
        }
        .map_err(|error| format!("Native input failed; capture again before retrying: {error}"))
    }

    fn check_local(&self) -> Result<(), String> {
        if self.used.load(Ordering::Relaxed) {
            return Err("Frame already used for input; capture again".into());
        }
        if self.captured_at.elapsed() > MAX_FRAME_AGE {
            return Err("Frame is older than 60 seconds; capture again".into());
        }
        if hash(&self.jpeg) != self.jpeg_hash {
            return Err("Frame JPEG was modified; capture again".into());
        }
        Ok(())
    }

    fn check_content(&self, size: (u32, u32), content_hash: [u8; 32]) -> Result<(), String> {
        // Deliberately fail closed, including animations and blinking cursors.
        // Native desktop APIs cannot make this check atomic with later input.
        if self.image_size != size || self.content_hash != content_hash {
            return Err("Display content changed since capture; capture again".into());
        }
        Ok(())
    }
}

enum Prepared<'a> {
    Click(i32, i32),
    Type(&'a str),
    Scroll(i32),
    Press(Key),
    Done,
}

fn prepare<'a>(action: &'a Action, display: &Display) -> Result<Prepared<'a>, String> {
    match action {
        Action::Click { x, y } => {
            let (x, y) = display.point(*x, *y)?;
            Ok(Prepared::Click(x, y))
        }
        Action::Type { text } => {
            if text.contains('\0') {
                return Err("Text must not contain NUL characters".into());
            }
            Ok(Prepared::Type(text))
        }
        Action::Scroll { lines } => {
            if !(-1000..=1000).contains(lines) {
                return Err("Scroll must be between -1000 and 1000 wheel steps".into());
            }
            Ok(Prepared::Scroll(*lines))
        }
        Action::Press { key } => Ok(Prepared::Press(match key.as_str() {
            "enter" => Key::Return,
            "tab" => Key::Tab,
            "escape" => Key::Escape,
            "backspace" => Key::Backspace,
            _ => return Err(format!("Unsupported key: {key}")),
        })),
        Action::Done { .. } => Ok(Prepared::Done),
    }
}

fn map_axis(value: f64, origin: i32, extent: u32) -> Result<i32, String> {
    if !value.is_finite() || !(0.0..=1.0).contains(&value) {
        return Err("Click coordinates must be finite numbers between 0 and 1".into());
    }
    let offset = (value * f64::from(extent - 1)).round() as i32;
    origin
        .checked_add(offset)
        .ok_or_else(|| "Click coordinate overflow".into())
}

fn primary_display() -> Result<(Monitor, Display), String> {
    for monitor in Monitor::all().map_err(native_error)? {
        if monitor.is_primary().map_err(native_error)? {
            let display = Display::read(&monitor)?;
            return Ok((monitor, display));
        }
    }
    Err("No primary display found in the native desktop session".into())
}

fn capture_rgb(monitor: &Monitor) -> Result<RgbImage, String> {
    let image = monitor.capture_image().map_err(|error| {
        format!(
            "Native display capture failed (check Screen Recording permission on macOS): {error}"
        )
    })?;
    if image.width() == 0 || image.height() == 0 {
        return Err("Native capture returned an empty image".into());
    }
    Ok(DynamicImage::ImageRgba8(image).into_rgb8())
}

fn check_display(expected: &Display, current: &Display) -> Result<(), String> {
    if expected != current {
        return Err("Primary display or its geometry changed; capture again".into());
    }
    Ok(())
}

fn hash(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

fn native_error(error: impl std::fmt::Display) -> String {
    format!("Native desktop operation failed: {error}")
}

fn ensure_supported_session() -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        let session = std::env::var("XDG_SESSION_TYPE").unwrap_or_default();
        let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|value| !value.is_empty());
        if session.eq_ignore_ascii_case("wayland") || wayland {
            return Err(
                "Wayland capture and global input are not supported by this backend. \
                 Use a native X11 session; XWayland is not sufficient. Wayland needs \
                 compositor-specific capture and authorized remote-desktop portals."
                    .into(),
            );
        }
        if std::env::var_os("DISPLAY").is_none_or(|value| value.is_empty()) {
            return Err("Native X11 capture requires a graphical session with DISPLAY set".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn display() -> Display {
        Display {
            id: 1,
            name: "test".into(),
            x: -1920,
            y: 100,
            width: 1920,
            height: 1080,
            scale: 2.0,
            rotation: 0.0,
        }
    }

    fn frame() -> Frame {
        Frame {
            jpeg: vec![1, 2, 3],
            jpeg_hash: hash(&[1, 2, 3]),
            display: display(),
            image_size: (3840, 2160),
            content_hash: hash(&[10, 20, 30]),
            captured_at: Instant::now(),
            used: AtomicBool::new(false),
        }
    }

    #[test]
    fn maps_normalized_coordinates_to_display_units_not_retina_pixels() {
        let display = display();
        assert_eq!(display.point(0.0, 0.0).unwrap(), (-1920, 100));
        assert_eq!(display.point(1.0, 1.0).unwrap(), (-1, 1179));
        assert_eq!(display.point(0.5, 0.5).unwrap(), (-960, 640));
    }

    #[test]
    fn rejects_invalid_coordinates_and_geometry() {
        for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -0.01, 1.01] {
            assert!(display().point(value, 0.5).is_err());
            assert!(display().point(0.5, value).is_err());
        }
        let mut invalid = display();
        invalid.width = 0;
        assert!(invalid.point(0.0, 0.0).is_err());
        invalid = display();
        invalid.x = i32::MAX;
        assert!(invalid.point(1.0, 0.0).is_err());
    }

    #[test]
    fn rejects_changed_display_and_content() {
        let frame = frame();
        assert!(check_display(&frame.display, &display()).is_ok());
        for field in 0..6 {
            let mut changed = display();
            match field {
                0 => changed.id += 1,
                1 => changed.x += 1,
                2 => changed.width += 1,
                3 => changed.scale = 1.0,
                4 => changed.rotation = 90.0,
                _ => changed.name = "replacement".into(),
            }
            assert!(check_display(&frame.display, &changed).is_err());
        }
        assert!(frame
            .check_content((3840, 2160), hash(&[10, 20, 30]))
            .is_ok());
        assert!(frame
            .check_content((3840, 2160), hash(&[10, 20, 31]))
            .is_err());
        assert!(frame
            .check_content((1920, 1080), frame.content_hash)
            .is_err());
    }

    #[test]
    fn rejects_expired_reused_and_modified_frames_without_native_input() {
        let mut frame = frame();
        assert!(frame.check_local().is_ok());
        frame.captured_at = Instant::now() - MAX_FRAME_AGE - Duration::from_secs(1);
        assert!(frame.check_local().unwrap_err().contains("older"));
        frame.captured_at = Instant::now();
        frame.used.store(true, Ordering::Relaxed);
        assert!(frame.check_local().unwrap_err().contains("already used"));
        frame.used.store(false, Ordering::Relaxed);
        frame.jpeg.push(4);
        assert!(frame.check_local().unwrap_err().contains("modified"));
    }

    #[test]
    fn validates_keys_text_and_scroll_without_native_input() {
        for (name, expected) in [
            ("enter", Key::Return),
            ("tab", Key::Tab),
            ("escape", Key::Escape),
            ("backspace", Key::Backspace),
        ] {
            let action = Action::Press { key: name.into() };
            assert!(matches!(prepare(&action, &display()).unwrap(),
                Prepared::Press(key) if key == expected));
        }
        assert!(prepare(
            &Action::Press {
                key: "delete".into()
            },
            &display()
        )
        .is_err());
        assert!(prepare(
            &Action::Type {
                text: "a\0b".into()
            },
            &display()
        )
        .is_err());
        assert!(matches!(
            prepare(&Action::Scroll { lines: 3 }, &display()).unwrap(),
            Prepared::Scroll(3)
        ));
        assert!(matches!(
            prepare(&Action::Scroll { lines: -3 }, &display()).unwrap(),
            Prepared::Scroll(-3)
        ));
        for lines in [i32::MIN, -1001, 1001, i32::MAX] {
            assert!(prepare(&Action::Scroll { lines }, &display()).is_err());
        }
    }

    #[test]
    fn done_does_not_access_the_desktop_even_for_an_expired_frame() {
        let mut frame = frame();
        frame.captured_at = Instant::now() - MAX_FRAME_AGE - Duration::from_secs(1);
        assert!(frame
            .execute(&Action::Done {
                text: "finished".into()
            })
            .is_ok());
    }
}
