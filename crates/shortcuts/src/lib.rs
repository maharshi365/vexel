#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    Stop,
    TalkStart,
    TalkEnd,
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
mod supported;
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
pub use supported::Shortcuts;

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
pub struct Shortcuts;

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
impl Shortcuts {
    pub fn new(_: impl Fn(Event) + Send + 'static) -> Result<Self, String> {
        Err("Global shortcuts require Windows, macOS, or Linux X11.".into())
    }
}
