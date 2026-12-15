use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use enigo::{Axis, Button, Direction, Enigo, Key, Keyboard, Mouse, Settings};
#[cfg(not(target_os = "windows"))]
use image::codecs::jpeg::JpegEncoder;
use image::DynamicImage;
use image::RgbImage;
use sha2::{Digest, Sha256};
use vexel_agent::Action;
use xcap::Monitor;

const MAX_FRAME_AGE: Duration = Duration::from_secs(60);
const MAX_JPEG_BYTES: usize = 2_000_000;
const MAX_TYPE_BYTES: usize = 4096;
const MAX_SCROLL_STEPS: i32 = 100;
static DESKTOP: Mutex<()> = Mutex::new(());

pub struct Frame {
    original: RgbImage,
    pub jpeg: Vec<u8>,
    display: Display,
    image_size: (u32, u32),
    content_hash: [u8; 32],
    jpeg_hash: [u8; 32],
    captured_at: Instant,
    used: AtomicBool,
    foreground: Foreground,
    #[cfg(windows)]
    input_targets: InputTargets,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Display {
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
    pub fn next(selected: Option<&Self>) -> Result<Option<Self>, String> {
        let _dpi = DpiContext::enter()?;
        ensure_supported_session()?;
        let mut screens = Monitor::all()
            .map_err(native_error)?
            .iter()
            .map(Self::read)
            .collect::<Result<Vec<_>, _>>()?;
        screens.sort_by_key(|d| (d.x, d.y));
        let mut screens = screens.into_iter();
        if let Some(current) = selected {
            screens.find(|d| d == current);
        }
        Ok(screens.next())
    }

    pub fn at_pointer() -> Result<Self, String> {
        let _dpi = DpiContext::enter()?;
        ensure_supported_session()?;
        let (x, y) = pointer()?;
        Self::read(&Monitor::from_point(x, y).map_err(native_error)?)
    }

    pub fn label(&self) -> String {
        if let Some(n) = self.name.strip_prefix(r"\\.\DISPLAY") {
            format!("Display {n}")
        } else {
            self.name.clone()
        }
    }

    fn monitor(&self) -> Result<Monitor, String> {
        let (x, y) = self.point(0.5, 0.5)?;
        let monitor = Monitor::from_point(x, y).map_err(native_error)?;
        check_display(self, &Self::read(&monitor)?)?;
        Ok(monitor)
    }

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
            return Err("Invalid display geometry".into());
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

#[cfg(windows)]
fn pointer() -> Result<(i32, i32), String> {
    let mut point = windows_sys::Win32::Foundation::POINT::default();
    // SAFETY: the output pointer refers to a live POINT.
    if unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut point) } == 0 {
        return Err("Cannot locate the pointer".into());
    }
    Ok((point.x, point.y))
}

#[cfg(not(windows))]
fn pointer() -> Result<(i32, i32), String> {
    Enigo::new(&Settings {
        open_prompt_to_get_permissions: false,
        ..Settings::default()
    })
    .map_err(native_error)?
    .location()
    .map_err(native_error)
}

pub fn capture(display: &Display, for_model: bool) -> Result<Frame, String> {
    let _guard = DESKTOP.lock().map_err(|_| "Desktop lock poisoned")?;
    let _dpi = DpiContext::enter()?;
    ensure_supported_session()?;
    let captured_at = Instant::now();
    let foreground = foreground_identity()?;
    #[cfg(windows)]
    let input_targets = InputTargets::read(&foreground)?;
    let monitor = display.monitor()?;
    let image = capture_rgb(&monitor)?;
    check_display(display, &Display::read(&monitor)?)?;
    check_capture_geometry(display, image.dimensions())?;
    check_foreground(&foreground)?;
    #[cfg(windows)]
    if input_targets != InputTargets::read(&foreground)? {
        return Err("Input target changed during capture; capture again".into());
    }
    let (content_hash, jpeg, jpeg_hash) = if for_model {
        model_frame(&image)?
    } else {
        (hash(image.as_raw()), Vec::new(), hash(&[]))
    };
    Ok(Frame {
        image_size: image.dimensions(),
        original: image,
        content_hash,
        jpeg_hash,
        jpeg,
        display: display.clone(),
        captured_at,
        used: AtomicBool::new(false),
        foreground,
        #[cfg(windows)]
        input_targets,
    })
}

impl Frame {
    pub fn changed(&self) -> Result<bool, String> {
        let _guard = DESKTOP.lock().map_err(|_| "Desktop lock poisoned")?;
        let _dpi = DpiContext::enter()?;
        ensure_supported_session()?;
        let monitor = self.display.monitor()?;
        let current = capture_rgb(&monitor)?;
        check_capture_geometry(&self.display, current.dimensions())?;
        check_display(&self.display, &Display::read(&monitor)?)?;
        Ok(self.image_size != current.dimensions() || self.content_hash != hash(current.as_raw()))
    }

    pub fn execute(&self, action: &Action) -> Result<(), String> {
        self.execute_checked(action, &AtomicBool::new(false))
    }

    pub fn execute_checked(&self, action: &Action, cancelled: &AtomicBool) -> Result<(), String> {
        check_cancelled(cancelled)?;
        // Done is a local result, not a desktop action.
        if matches!(action, Action::Done { .. }) {
            return Ok(());
        }
        let prepared = prepare(action, &self.display)?;
        let _guard = DESKTOP.lock().map_err(|_| "Desktop lock poisoned")?;
        check_cancelled(cancelled)?;
        let _dpi = DpiContext::enter()?;
        ensure_supported_session()?;
        self.check_local()?;
        check_foreground(&self.foreground)?;

        // Initialize before the final checks: permission checks can take time.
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
        let monitor = self.display.monitor()?;
        if needs_content_capture(&prepared) {
            let current = capture_rgb(&monitor)?;
            check_capture_geometry(&self.display, current.dimensions())?;
            if let Action::Click { x, y } = *action {
                check_target(&self.original, &current, x, y, || {
                    self.before_input(&prepared, cancelled)?;
                    std::thread::sleep(Duration::from_millis(85));
                    self.before_input(&prepared, cancelled)?;
                    capture_rgb(&monitor)
                })?;
            } else {
                self.check_content(&current)?;
            }
        }
        check_display(&self.display, &Display::read(&monitor)?)?;
        #[cfg(windows)]
        if matches!(prepared, Prepared::Type(_) | Prepared::Press(_)) {
            use windows_sys::Win32::Graphics::Gdi::{MonitorFromWindow, MONITOR_DEFAULTTONULL};
            // SAFETY: foreground_identity captured this HWND; an invalid HWND yields null.
            let target =
                unsafe { MonitorFromWindow(self.foreground.window as _, MONITOR_DEFAULTTONULL) };
            if target.is_null() || target as usize as u32 != self.display.id {
                return Err("Focus the app on the selected display and try again.".into());
            }
        }
        self.check_local()?;
        self.before_input(&prepared, cancelled)?;
        // Never retry this frame after partial input, even if the backend fails.
        self.used.store(true, Ordering::Relaxed);
        match prepared {
            Prepared::Click(x, y) => {
                self.before_input(&prepared, cancelled)?;
                // Enigo's Windows absolute path normalizes to the primary screen.
                #[cfg(windows)]
                if unsafe { windows_sys::Win32::UI::WindowsAndMessaging::SetCursorPos(x, y) } == 0 {
                    return Err("Cannot move to click target".into());
                }
                #[cfg(not(windows))]
                input
                    .move_mouse(x, y, enigo::Coordinate::Abs)
                    .map_err(native_error)?;
                self.before_input(&prepared, cancelled)?;
                if input.location().map_err(native_error)? != (x, y) {
                    return Err("Pointer moved away from the click target.".into());
                }
                input.button(Button::Left, Direction::Click)
            }
            Prepared::Type(mut text) => {
                // Small UTF-8-safe batches keep cancellation responsive without
                // splitting characters or issuing one backend call per character.
                while !text.is_empty() {
                    let end = text.char_indices().nth(32).map_or(text.len(), |(i, _)| i);
                    self.before_input(&prepared, cancelled)?;
                    input.text(&text[..end]).map_err(native_error)?;
                    text = &text[end..];
                }
                Ok(())
            }
            // Enigo defines positive vertical wheel steps as down. The OS
            // controls the number of visible text lines per wheel step.
            Prepared::Scroll(lines) => {
                let (x, y) = input.location().map_err(native_error)?;
                check_display(
                    &self.display,
                    &Display::read(&Monitor::from_point(x, y).map_err(native_error)?)?,
                )?;
                for _ in 0..lines.unsigned_abs() {
                    self.before_input(&prepared, cancelled)?;
                    input
                        .scroll(lines.signum(), Axis::Vertical)
                        .map_err(native_error)?;
                }
                Ok(())
            }
            Prepared::Press(key) => {
                self.before_input(&prepared, cancelled)?;
                input.key(key, Direction::Click)
            }
            Prepared::Done => return Ok(()),
        }
        .map_err(|error| format!("Native input failed; capture again before retrying: {error}"))
    }

    fn before_input(&self, prepared: &Prepared<'_>, cancelled: &AtomicBool) -> Result<(), String> {
        check_foreground(&self.foreground)?;
        #[cfg(windows)]
        {
            self.input_targets
                .check(prepared, &InputTargets::read(&self.foreground)?)?;
            if matches!(prepared, Prepared::Scroll(_)) {
                let (x, y) = pointer()?;
                check_display(
                    &self.display,
                    &Display::read(&Monitor::from_point(x, y).map_err(native_error)?)?,
                )?;
            }
        }
        let _ = prepared;
        // Keep this last: foreground inspection may take time.
        check_cancelled(cancelled)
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

    fn check_content(&self, current: &RgbImage) -> Result<(), String> {
        if current.width() == 0
            || self.image_size != current.dimensions()
            || self.original.dimensions() != current.dimensions()
        {
            return Err("Display dimensions changed; capture again".into());
        }
        // A blinking caret can change one narrow, contiguous vertical strip.
        // Compare unchanged scanlines in bulk, including on high-DPI screens.
        let stride = current.width() as usize * 3;
        let mut caret = None;
        for (y, (old, new)) in self
            .original
            .as_raw()
            .chunks_exact(stride)
            .zip(current.as_raw().chunks_exact(stride))
            .enumerate()
        {
            if old == new {
                continue;
            }
            let left = old.iter().zip(new).position(|(a, b)| a != b).unwrap() / 3;
            let right = old.iter().zip(new).rposition(|(a, b)| a != b).unwrap() / 3;
            if right - left >= 4 {
                return Err(CONTENT_CHANGED.into());
            }
            let (x1, x2, top, last) = caret.get_or_insert((left, right, y, y));
            if (*x1, *x2) != (left, right) || y > *last + 1 || y - *top >= 64 {
                return Err(CONTENT_CHANGED.into());
            }
            *last = y;
        }
        if caret.is_some_and(|(_, _, top, last)| last - top + 1 < 8) {
            return Err(CONTENT_CHANGED.into());
        }
        Ok(())
    }
}

pub const TARGET_CHANGED: &str = "Click target changed; try again.";
pub const CONTENT_CHANGED: &str = "Screen still changing. Wait for it to settle and try again.";

fn check_target(
    before: &RgbImage,
    after: &RgbImage,
    x: f64,
    y: f64,
    resample: impl FnOnce() -> Result<RgbImage, String>,
) -> Result<(), String> {
    let (w, h) = before.dimensions();
    if (w, h) != after.dimensions() || w == 0 || h == 0 {
        return Err("Display dimensions changed; capture again".into());
    }
    let x = map_axis(x, 0, w)? as u32;
    let y = map_axis(y, 0, h)? as u32;
    // Never mask changes at the click itself, even in an animated region.
    let hit = |col: u32, row: u32| col.abs_diff(x) <= 12 && row.abs_diff(y) <= 12;
    let mut changes = Vec::new();
    for row in y.saturating_sub(32)..=(y + 32).min(h - 1) {
        for col in x.saturating_sub(80)..=(x + 80).min(w - 1) {
            if before.get_pixel(col, row) != after.get_pixel(col, row) {
                if hit(col, row) || changes.len() >= 48 * 48 {
                    return Err(TARGET_CHANGED.into());
                }
                changes.push((col, row));
            }
        }
    }
    if changes.len() <= 48 {
        return Ok(());
    }
    // Only sample again on a mismatch. Mask small patches which are still
    // moving, not a static difference left by a scroll or replaced label.
    let later = resample()?;
    if later.dimensions() != (w, h) {
        return Err("Display dimensions changed; capture again".into());
    }
    let mut moving = 0;
    let (mut left, mut right, mut top, mut bottom) = (w, 0, h, 0);
    let mut mask = [[false; 161]; 65];
    for row in y.saturating_sub(32)..=(y + 32).min(h - 1) {
        for col in x.saturating_sub(80)..=(x + 80).min(w - 1) {
            if after.get_pixel(col, row) == later.get_pixel(col, row) {
                continue;
            }
            moving += 1;
            left = left.min(col);
            right = right.max(col);
            top = top.min(row);
            bottom = bottom.max(row);
            if (col.abs_diff(x) <= 16 && row.abs_diff(y) <= 16)
                || moving > 48 * 48
                || right - left >= 56
                || bottom - top >= 56
            {
                return Err(TARGET_CHANGED.into());
            }
            let (i, j) = ((row + 32 - y) as usize, (col + 80 - x) as usize);
            for line in &mut mask[i.saturating_sub(5)..=(i + 5).min(64)] {
                line[j.saturating_sub(5)..=(j + 5).min(160)].fill(true);
            }
        }
    }
    let unexplained = changes
        .iter()
        .filter(|&&(col, row)| !mask[(row + 32 - y) as usize][(col + 80 - x) as usize])
        .count();
    if moving < 8 || unexplained > 48 || unexplained * 4 > changes.len() {
        return Err(TARGET_CHANGED.into());
    }
    Ok(())
}

enum Prepared<'a> {
    Click(i32, i32),
    Type(&'a str),
    Scroll(i32),
    Press(Key),
    Done,
}

fn needs_content_capture(prepared: &Prepared<'_>) -> bool {
    cfg!(not(windows)) || matches!(prepared, Prepared::Click(_, _))
}

#[cfg(windows)]
#[derive(Debug, PartialEq)]
struct InputTargets {
    focus: usize,
    scroll_window: usize,
}

#[cfg(windows)]
impl InputTargets {
    fn read(foreground: &Foreground) -> Result<Self, String> {
        use windows_sys::Win32::Foundation::POINT;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetGUIThreadInfo, WindowFromPoint, GUITHREADINFO,
        };
        let mut info = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: info is a live output buffer with its required size set.
        if unsafe { GetGUIThreadInfo(foreground.thread, &mut info) } == 0 {
            return Err("Cannot identify Windows keyboard focus; capture again".into());
        }
        let (x, y) = pointer()?;
        Ok(Self {
            focus: info.hwndFocus as usize,
            // SAFETY: WindowFromPoint takes a point by value and transfers no ownership.
            scroll_window: unsafe { WindowFromPoint(POINT { x, y }) } as usize,
        })
    }

    fn check(&self, prepared: &Prepared<'_>, current: &Self) -> Result<(), String> {
        match prepared {
            Prepared::Type(_) | Prepared::Press(_)
                if self.focus == 0 || self.focus != current.focus =>
            {
                Err("Keyboard focus changed since capture; capture again".into())
            }
            Prepared::Scroll(_)
                if self.scroll_window == 0 || self.scroll_window != current.scroll_window =>
            {
                Err("Window under pointer changed since capture; capture again".into())
            }
            _ => Ok(()),
        }
    }
}

fn prepare<'a>(action: &'a Action, display: &Display) -> Result<Prepared<'a>, String> {
    match action {
        Action::Click { x, y } => {
            let (x, y) = display.point(*x, *y)?;
            Ok(Prepared::Click(x, y))
        }
        Action::Type { text } => {
            if text.len() > MAX_TYPE_BYTES {
                return Err(format!("Text must not exceed {MAX_TYPE_BYTES} UTF-8 bytes"));
            }
            if text.chars().any(char::is_control) {
                return Err("Text must not contain control characters; use Press for keys".into());
            }
            Ok(Prepared::Type(text))
        }
        Action::Scroll { lines } => {
            if !(-MAX_SCROLL_STEPS..=MAX_SCROLL_STEPS).contains(lines) {
                return Err(format!(
                    "Scroll must be between -{MAX_SCROLL_STEPS} and {MAX_SCROLL_STEPS} wheel steps"
                ));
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
        return Err("Selected display or its geometry changed; capture again".into());
    }
    Ok(())
}

fn check_cancelled(cancelled: &AtomicBool) -> Result<(), String> {
    if cancelled.load(Ordering::Acquire) {
        return Err("Action cancelled before sending input".into());
    }
    Ok(())
}

type ModelFrame = ([u8; 32], Vec<u8>, [u8; 32]);

fn model_frame(image: &RgbImage) -> Result<ModelFrame, String> {
    std::thread::scope(|scope| {
        let guard = scope.spawn(|| hash(image.as_raw()));
        let jpeg = encode_bounded_jpeg(image, MAX_JPEG_BYTES)?;
        let jpeg_hash = hash(&jpeg);
        let content_hash = guard.join().map_err(|_| "Frame verification failed")?;
        Ok((content_hash, jpeg, jpeg_hash))
    })
}

fn encode_bounded_jpeg(image: &RgbImage, max_bytes: usize) -> Result<Vec<u8>, String> {
    let mut reduced;
    let mut current = image;
    // Bound upload pixels before the first encode. Input coordinates and the
    // guard still refer to the full display, including on Retina monitors.
    if image.width().max(image.height()) > 2048 {
        let (width, height) = fit_dimensions(image.width(), image.height(), 2048);
        reduced = resize_rgb(image, width, height)?;
        current = &reduced;
    }
    loop {
        let mut jpeg = Vec::new();
        #[cfg(target_os = "windows")]
        {
            let width = u16::try_from(current.width())
                .map_err(|_| "JPEG width exceeds the format limit")?;
            let height = u16::try_from(current.height())
                .map_err(|_| "JPEG height exceeds the format limit")?;
            let mut encoder = jpeg_encoder::Encoder::new(&mut jpeg, 85);
            encoder.set_sampling_factor(jpeg_encoder::SamplingFactor::F_1_1);
            encoder
                .encode(
                    current.as_raw(),
                    width,
                    height,
                    jpeg_encoder::ColorType::Rgb,
                )
                .map_err(|error| format!("JPEG encoding failed: {error}"))?;
        }
        #[cfg(not(target_os = "windows"))]
        JpegEncoder::new_with_quality(&mut jpeg, 85)
            .encode_image(current)
            .map_err(|error| format!("JPEG encoding failed: {error}"))?;
        if jpeg.len() <= max_bytes {
            return Ok(jpeg);
        }
        let (width, height) = smaller_dimensions(current.width(), current.height())?;
        reduced = resize_rgb(image, width, height)?;
        current = &reduced;
    }
}

fn resize_rgb(image: &RgbImage, width: u32, height: u32) -> Result<RgbImage, String> {
    #[cfg(target_os = "windows")]
    {
        use fast_image_resize::{FilterType, ResizeAlg, ResizeOptions, Resizer};
        let mut resized = RgbImage::new(width, height);
        Resizer::new()
            .resize(
                image,
                &mut resized,
                &ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Bilinear)),
            )
            .map_err(|error| format!("Image resizing failed: {error}"))?;
        Ok(resized)
    }
    #[cfg(not(target_os = "windows"))]
    Ok(image::imageops::resize(
        image,
        width,
        height,
        image::imageops::FilterType::Triangle,
    ))
}

fn smaller_dimensions(width: u32, height: u32) -> Result<(u32, u32), String> {
    let longest = width.max(height);
    if longest <= 1 || width == 0 || height == 0 {
        return Err("Cannot fit JPEG within the byte limit".into());
    }
    let target = (u64::from(longest) * 3 / 4).max(1) as u32;
    Ok(fit_dimensions(width, height, target))
}

fn fit_dimensions(width: u32, height: u32, target: u32) -> (u32, u32) {
    let longest = width.max(height);
    let scaled = |dimension| {
        ((u64::from(dimension) * u64::from(target) + u64::from(longest) / 2) / u64::from(longest))
            .max(1) as u32
    };
    (scaled(width), scaled(height))
}

// xcap uses DEVMODE physical pixels on Windows, but display points on macOS.
// A Windows per-monitor-aware thread keeps GDI capture and Enigo in the same
// physical coordinate space. Never apply scale_factor a second time.
fn check_capture_geometry(display: &Display, size: (u32, u32)) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    if size != (display.width, display.height) {
        return Err("Windows capture does not match physical display dimensions".into());
    }
    let _ = (display, size);
    Ok(())
}

#[cfg(target_os = "windows")]
struct DpiContext(windows_sys::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT);

#[cfg(target_os = "windows")]
impl DpiContext {
    fn enter() -> Result<Self, String> {
        use windows_sys::Win32::UI::HiDpi::{
            SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        };
        // SAFETY: changes only this calling thread; Drop restores its context.
        let previous =
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        if previous.is_null() {
            return Err(format!(
                "Cannot establish physical Windows coordinates: {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(Self(previous))
    }
}

#[cfg(target_os = "windows")]
impl Drop for DpiContext {
    fn drop(&mut self) {
        // SAFETY: the saved context came from this thread on entry.
        unsafe {
            windows_sys::Win32::UI::HiDpi::SetThreadDpiAwarenessContext(self.0);
        }
    }
}

#[cfg(not(target_os = "windows"))]
struct DpiContext;

#[cfg(not(target_os = "windows"))]
impl DpiContext {
    fn enter() -> Result<Self, String> {
        Ok(Self)
    }
}

#[derive(Debug, PartialEq)]
struct Foreground {
    #[cfg(target_os = "windows")]
    window: usize,
    #[cfg(target_os = "windows")]
    process: u32,
    #[cfg(target_os = "windows")]
    thread: u32,
}

fn foreground_identity() -> Result<Foreground, String> {
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetForegroundWindow, GetWindowThreadProcessId,
        };
        // SAFETY: no ownership is taken; process is a valid output pointer.
        let window = unsafe { GetForegroundWindow() };
        if window.is_null() {
            return Err("No Windows foreground window; capture again".into());
        }
        let mut process = 0;
        let thread = unsafe { GetWindowThreadProcessId(window, &mut process) };
        if thread == 0 || process == 0 {
            return Err("Cannot identify Windows foreground window; capture again".into());
        }
        Ok(Foreground {
            window: window as usize,
            process,
            thread,
        })
    }
    #[cfg(not(target_os = "windows"))]
    Ok(Foreground {})
}

fn check_foreground(expected: &Foreground) -> Result<(), String> {
    if &foreground_identity()? != expected {
        return Err("Foreground window changed since capture; capture again".into());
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

    // Run with: cargo test -p vexel-platform --release synthetic_image_benchmark -- --ignored --nocapture
    // No desktop capture or native input is used.
    #[test]
    #[ignore]
    fn synthetic_image_benchmark() {
        use std::hint::black_box;

        // Keep the old CPU pipeline here so before/after results can be
        // reproduced in one binary on the same machine.
        fn baseline_jpeg(image: &RgbImage) -> Vec<u8> {
            let mut reduced;
            let mut current = image;
            loop {
                let mut jpeg = Vec::new();
                image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 85)
                    .encode_image(current)
                    .unwrap();
                if jpeg.len() <= MAX_JPEG_BYTES {
                    return jpeg;
                }
                let (width, height) =
                    smaller_dimensions(current.width(), current.height()).unwrap();
                reduced = image::imageops::resize(
                    image,
                    width,
                    height,
                    image::imageops::FilterType::Triangle,
                );
                current = &reduced;
            }
        }

        fn measure<T>(name: &str, mut run: impl FnMut() -> T) {
            black_box(run());
            let mut samples = Vec::new();
            for _ in 0..7 {
                let start = Instant::now();
                black_box(run());
                samples.push(start.elapsed());
            }
            samples.sort();
            println!("{name}: median {:.3} ms", samples[3].as_secs_f64() * 1000.0);
        }

        for (width, height) in [(1920, 1080), (3840, 2160)] {
            let mut state = 12345u32;
            let rgba = image::RgbaImage::from_fn(width, height, |_, _| {
                let mut pixel = [255; 4];
                for value in &mut pixel[..3] {
                    state ^= state << 13;
                    state ^= state >> 17;
                    state ^= state << 5;
                    *value = state as u8;
                }
                image::Rgba(pixel)
            });
            let rgb = DynamicImage::ImageRgba8(rgba.clone()).into_rgb8();
            println!("Synthetic {width}x{height}, deterministic noise, 7 samples");
            measure("baseline capture CPU pipeline", || {
                let rgb = DynamicImage::ImageRgba8(black_box(rgba.clone())).into_rgb8();
                let content_hash = hash(rgb.as_raw());
                let jpeg = baseline_jpeg(&rgb);
                let jpeg_hash = hash(&jpeg);
                (content_hash, jpeg, jpeg_hash)
            });
            measure("RGBA to RGB (including source clone)", || {
                DynamicImage::ImageRgba8(black_box(rgba.clone())).into_rgb8()
            });
            measure("full-resolution RGB SHA-256", || {
                hash(black_box(rgb.as_raw()))
            });
            measure("bounded JPEG (2 MB)", || {
                let jpeg = encode_bounded_jpeg(black_box(&rgb), MAX_JPEG_BYTES).unwrap();
                assert!(jpeg.len() <= MAX_JPEG_BYTES);
                jpeg
            });
            measure("baseline triangle resize (75%)", || {
                image::imageops::resize(
                    black_box(&rgb),
                    width * 3 / 4,
                    height * 3 / 4,
                    image::imageops::FilterType::Triangle,
                )
            });
            measure("triangle resize (75%)", || {
                resize_rgb(black_box(&rgb), width * 3 / 4, height * 3 / 4).unwrap()
            });
            measure(
                "capture CPU pipeline (clone, conversion, hash, JPEG)",
                || {
                    let rgb = DynamicImage::ImageRgba8(black_box(rgba.clone())).into_rgb8();
                    model_frame(&rgb).unwrap()
                },
            );
        }
    }

    #[test]
    fn model_downscale_keeps_full_size_guard() {
        let mut image = RgbImage::new(540, 2160);
        let (guard, jpeg, _) = model_frame(&image).unwrap();
        let decoded = image::load_from_memory(&jpeg).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (512, 2048));
        assert_eq!(guard, hash(image.as_raw()));
        image.put_pixel(539, 2159, image::Rgb([1, 0, 0]));
        assert_ne!(guard, hash(image.as_raw()));
    }

    #[test]
    fn jpeg_preserves_full_resolution_when_within_budget() {
        let image = RgbImage::from_pixel(127, 63, image::Rgb([24, 120, 224]));
        let jpeg = encode_bounded_jpeg(&image, MAX_JPEG_BYTES).unwrap();
        assert!(jpeg.len() <= MAX_JPEG_BYTES);
        let decoded = image::load_from_memory(&jpeg).unwrap().into_rgb8();
        assert_eq!(decoded.dimensions(), image.dimensions());
        for (actual, expected) in decoded.get_pixel(60, 30).0.into_iter().zip([24, 120, 224]) {
            assert!(actual.abs_diff(expected) <= 3);
        }
    }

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
            original: RgbImage::new(1, 1),
            jpeg: vec![1, 2, 3],
            jpeg_hash: hash(&[1, 2, 3]),
            display: display(),
            image_size: (3840, 2160),
            content_hash: hash(&[10, 20, 30]),
            captured_at: Instant::now(),
            used: AtomicBool::new(false),
            foreground: Foreground {
                #[cfg(target_os = "windows")]
                window: 1,
                #[cfg(target_os = "windows")]
                process: 1,
                #[cfg(target_os = "windows")]
                thread: 1,
            },
            #[cfg(windows)]
            input_targets: InputTargets {
                focus: 2,
                scroll_window: 3,
            },
        }
    }

    #[test]
    fn animated_avatar_beside_a_stable_label_does_not_block_clicks() {
        let avatar = |offset: u32| {
            let mut image = RgbImage::new(640, 400);
            for row in 184..216 {
                for col in 254 + offset..286 + offset {
                    image.put_pixel(col, row, image::Rgb([40, 140, 210]));
                }
            }
            image
        };
        let before = avatar(0);
        let now = avatar(3);
        let later = avatar(5);
        assert!(check_target(&before, &now, 0.5, 0.5, || Ok(later.clone())).is_ok());
        assert!(check_target(&before, &now, 0.5, 0.5, || Ok(now.clone())).is_err());
        let mut replaced = now.clone();
        let mut still_moving = later.clone();
        for row in 190..210 {
            for col in 340..370 {
                replaced.put_pixel(col, row, image::Rgb([255; 3]));
                still_moving.put_pixel(col, row, image::Rgb([255; 3]));
            }
        }
        assert!(check_target(&before, &replaced, 0.5, 0.5, || Ok(still_moving)).is_err());
        let mut moved_target = later;
        moved_target.put_pixel(320, 200, image::Rgb([255; 3]));
        assert!(check_target(&before, &now, 0.5, 0.5, || Ok(moved_target)).is_err());
        assert!(check_target(&before, &now, 0.5, 0.5, || Ok(RgbImage::new(1, 1))).is_err());
    }

    #[test]
    fn nearby_blink_does_not_block_click_but_replaced_button_does() {
        let before = RgbImage::new(640, 400);
        let mut after = before.clone();
        for y in 190..210 {
            after.put_pixel(380, y, image::Rgb([255; 3]));
        }
        assert!(check_target(&before, &after, 0.5, 0.5, || panic!(
            "blink should not require another capture"
        ))
        .is_ok());
        for y in 190..210 {
            for x in 340..370 {
                after.put_pixel(x, y, image::Rgb([255; 3]));
            }
        }
        assert!(check_target(&before, &after, 0.5, 0.5, || Ok(after.clone())).is_err());
    }

    #[test]
    fn click_guard_ignores_distant_changes_but_rejects_changed_targets() {
        let before = RgbImage::new(640, 400);
        let mut after = before.clone();
        after.put_pixel(639, 399, image::Rgb([1, 2, 3]));
        let no_capture = || panic!("no motion sample expected");
        assert!(check_target(&before, &after, 0.5, 0.5, no_capture).is_ok());
        assert!(check_target(&before, &after, 1., 1., no_capture).is_err());
        after.put_pixel(320, 200, image::Rgb([1, 2, 3]));
        assert!(check_target(&before, &after, 0.5, 0.5, no_capture).is_err());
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
    #[cfg(windows)]
    #[ignore = "opens a temporary Windows edit control and sends it a test character"]
    fn typing_survives_unrelated_display_changes() -> Result<(), String> {
        use std::ptr::null_mut;
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        let _dpi = DpiContext::enter()?;
        let display = Display::at_pointer()?;
        let (x, y) = display.point(0.5, 0.5)?;
        // SAFETY: all strings are terminated, the control lives on this test thread.
        unsafe {
            let edit = CreateWindowExA(
                WS_EX_TOPMOST,
                c"EDIT".as_ptr().cast(),
                c"".as_ptr().cast(),
                WS_POPUP | WS_VISIBLE | WS_BORDER,
                x - 160,
                y - 50,
                320,
                100,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            );
            assert!(!edit.is_null());
            struct Popup(windows_sys::Win32::Foundation::HWND);
            impl Drop for Popup {
                fn drop(&mut self) {
                    // SAFETY: this test owns the window on the creating thread.
                    unsafe { DestroyWindow(self.0) };
                }
            }
            let _popup = Popup(edit);
            SetForegroundWindow(edit);
            let pump = || {
                let mut msg = MSG::default();
                let start = Instant::now();
                while start.elapsed() < Duration::from_millis(140) {
                    while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            };
            pump();
            if GetForegroundWindow() != edit {
                let (ox, oy) = pointer()?;
                assert_eq!(
                    WindowFromPoint(windows_sys::Win32::Foundation::POINT { x, y }),
                    edit
                );
                let mut input = Enigo::new(&Settings::default()).map_err(native_error)?;
                assert_ne!(SetCursorPos(x, y), 0);
                assert_eq!(pointer()?, (x, y));
                assert_eq!(
                    WindowFromPoint(windows_sys::Win32::Foundation::POINT { x, y }),
                    edit
                );
                input
                    .button(Button::Left, Direction::Click)
                    .map_err(native_error)?;
                pump();
                SetCursorPos(ox, oy);
            }
            let mut frame = capture(&display, false)?;
            assert_eq!(frame.foreground.window, edit as usize);
            // Simulate an animation away from the focused control.
            for byte in &mut frame.original.as_mut()[..3000] {
                *byte ^= 255;
            }
            frame.execute(&Action::Type { text: "v".into() })?;
            pump();
            let mut result = [0u8; 8];
            GetWindowTextA(edit, result.as_mut_ptr(), 8);
            assert_eq!(&result[..2], b"v\0");
        }
        Ok(())
    }

    #[test]
    fn content_capture_policy_keeps_click_checks_and_non_windows_fallback() {
        assert!(needs_content_capture(&Prepared::Click(10, 20)));
        for prepared in [
            Prepared::Type("text"),
            Prepared::Press(Key::Return),
            Prepared::Scroll(3),
        ] {
            assert_eq!(needs_content_capture(&prepared), !cfg!(windows));
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_input_guards_reject_redirected_input() {
        let frame = frame();
        let stable = InputTargets {
            focus: 2,
            scroll_window: 3,
        };
        for action in [Prepared::Type("text"), Prepared::Press(Key::Return)] {
            assert!(frame.input_targets.check(&action, &stable).is_ok());
            assert!(frame
                .input_targets
                .check(
                    &action,
                    &InputTargets {
                        focus: 4,
                        scroll_window: 3,
                    },
                )
                .unwrap_err()
                .contains("Keyboard focus"));
            assert!(frame
                .input_targets
                .check(
                    &action,
                    &InputTargets {
                        focus: 2,
                        scroll_window: 4,
                    },
                )
                .is_ok());
        }
        let scroll = Prepared::Scroll(1);
        assert!(frame.input_targets.check(&scroll, &stable).is_ok());
        assert!(frame
            .input_targets
            .check(
                &scroll,
                &InputTargets {
                    focus: 4,
                    scroll_window: 3,
                },
            )
            .is_ok());
        assert!(frame
            .input_targets
            .check(
                &scroll,
                &InputTargets {
                    focus: 2,
                    scroll_window: 4,
                },
            )
            .unwrap_err()
            .contains("Window under pointer"));
        let missing = InputTargets {
            focus: 0,
            scroll_window: 0,
        };
        assert!(missing.check(&Prepared::Type("text"), &missing).is_err());
        assert!(missing.check(&Prepared::Press(Key::Tab), &missing).is_err());
        assert!(missing.check(&scroll, &missing).is_err());
        assert!(missing.check(&Prepared::Click(10, 20), &stable).is_ok());
    }

    #[test]
    fn keyboard_guard_accepts_a_blink_but_rejects_changed_text() {
        let mut frame = frame();
        frame.original = RgbImage::new(640, 400);
        frame.image_size = frame.original.dimensions();
        let mut current = frame.original.clone();
        for y in 180..202 {
            current.put_pixel(120, y, image::Rgb([255; 3]));
        }
        assert!(frame.check_content(&current).is_ok());
        current.put_pixel(135, 190, image::Rgb([255; 3]));
        assert!(frame.check_content(&current).is_err());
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
        let mut frame = frame;
        frame.image_size = frame.original.dimensions();
        assert!(frame.check_content(&frame.original).is_ok());
        assert!(frame
            .check_content(&RgbImage::from_pixel(1, 1, image::Rgb([0, 0, 1])))
            .is_err());
        assert!(frame.check_content(&RgbImage::new(2, 1)).is_err());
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
        for lines in [i32::MIN, -101, 101, i32::MAX] {
            assert!(prepare(&Action::Scroll { lines }, &display()).is_err());
        }
    }

    #[test]
    fn bounds_typing_and_blocks_control_characters() {
        for text in ["\0", "\t", "\n", "\r", "\u{1b}", "\u{7f}", "\u{85}"] {
            assert!(prepare(&Action::Type { text: text.into() }, &display()).is_err());
        }
        for text in [
            "a".repeat(MAX_TYPE_BYTES + 1),
            "é".repeat(MAX_TYPE_BYTES / 2 + 1),
        ] {
            assert!(prepare(&Action::Type { text }, &display()).is_err());
        }
        let action = Action::Type {
            text: "é".repeat(MAX_TYPE_BYTES / 2),
        };
        assert!(
            matches!(prepare(&action, &display()).unwrap(), Prepared::Type(text)
            if text == "é".repeat(MAX_TYPE_BYTES / 2))
        );
        for lines in [-MAX_SCROLL_STEPS, MAX_SCROLL_STEPS] {
            assert!(
                matches!(prepare(&Action::Scroll { lines }, &display()).unwrap(),
                Prepared::Scroll(actual) if actual == lines)
            );
        }
    }

    #[test]
    fn cancelled_action_stops_before_any_desktop_access() {
        let frame = frame();
        let cancelled = AtomicBool::new(true);
        let error = frame
            .execute_checked(&Action::Click { x: 0.5, y: 0.5 }, &cancelled)
            .unwrap_err();
        assert!(error.contains("cancelled"));
        assert!(!frame.used.load(Ordering::Relaxed));
        cancelled.store(false, Ordering::Release);
        assert!(check_cancelled(&cancelled).is_ok());
        cancelled.store(true, Ordering::Release);
        assert!(check_cancelled(&cancelled).is_err());
    }

    #[test]
    fn downsizing_preserves_aspect_ratio_and_always_makes_progress() {
        assert_eq!(smaller_dimensions(400, 200).unwrap(), (300, 150));
        assert_eq!(smaller_dimensions(200, 400).unwrap(), (150, 300));
        assert_eq!(smaller_dimensions(1, 4).unwrap(), (1, 3));
        assert_eq!(smaller_dimensions(2, 1).unwrap(), (1, 1));
        assert!(smaller_dimensions(1, 1).is_err());
        assert!(smaller_dimensions(0, 2).is_err());
    }

    #[test]
    fn jpeg_budget_downsizes_and_preserves_aspect_ratio() {
        let mut state = 12345u32;
        let image = RgbImage::from_fn(128, 64, |_, _| {
            let mut pixel = [0; 3];
            for value in &mut pixel {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                *value = state as u8;
            }
            image::Rgb(pixel)
        });
        let full = encode_bounded_jpeg(&image, MAX_JPEG_BYTES).unwrap();
        assert!(full.len() > 2048);
        let bounded = encode_bounded_jpeg(&image, 2048).unwrap();
        assert!(bounded.len() <= 2048);
        let decoded = image::load_from_memory(&bounded).unwrap();
        assert!(decoded.width() < 128);
        assert!(decoded.height() < 64);
        assert!(decoded.width().abs_diff(decoded.height() * 2) <= 1);
        assert!(encode_bounded_jpeg(&image, 1).is_err());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_mapping_uses_physical_pixels_without_applying_dpi_scale_twice() {
        let mut display = display();
        display.x = 0;
        display.y = 0;
        assert!(check_capture_geometry(&display, (1920, 1080)).is_ok());
        assert!(check_capture_geometry(&display, (960, 540)).is_err());
        assert_eq!(display.point(1.0, 1.0).unwrap(), (1919, 1079));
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
