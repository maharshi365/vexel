use std::{
    marker::PhantomData,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
};

use global_hotkey::{
    hotkey::{Code, HotKey, Modifiers},
    GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState,
};

use crate::Event;

static ACTIVE: AtomicBool = AtomicBool::new(false);
type Listener = Box<dyn FnMut(GlobalHotKeyEvent) + Send>;
static LISTENER: Mutex<Option<Listener>> = Mutex::new(None);

struct ActiveInstance;

impl Drop for ActiveInstance {
    fn drop(&mut self) {
        ACTIVE.store(false, Ordering::Release);
    }
}

pub struct Shortcuts {
    manager: GlobalHotKeyManager,
    talk: HotKey,
    stop: HotKey,
    // Registration, polling, and destruction must stay on the UI event-loop thread.
    _main_thread: PhantomData<Rc<()>>,
    _active: ActiveInstance,
}

impl Shortcuts {
    pub fn new(notify: impl Fn(Event) + Send + 'static) -> Result<Self, String> {
        check_platform()?;
        ACTIVE
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| "Global shortcuts are already active in this process.".to_string())?;
        let active = ActiveInstance;
        let manager = GlobalHotKeyManager::new()
            .map_err(|err| format!("Cannot initialize global shortcuts: {err}"))?;
        let talk = HotKey::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::Space);
        let stop = HotKey::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), Code::KeyK);

        // The library installs its process-wide callback only once. Keep the
        // current registration separate so dropping/recreating it works.
        GlobalHotKeyEvent::set_event_handler(Some(|event| {
            if let Some(listener) = LISTENER.lock().unwrap().as_mut() {
                listener(event);
            }
        }));

        manager.register(talk).map_err(|err| {
            format!("Cannot register push-to-talk (Ctrl+Alt+Space). Check shortcut conflicts and system permissions: {err}")
        })?;
        if let Err(err) = manager.register(stop) {
            let _ = manager.unregister(talk);
            return Err(format!(
                "Cannot register emergency stop (Ctrl+Shift+K). Check shortcut conflicts and system permissions: {err}"
            ));
        }

        let mut state = State::default();
        *LISTENER.lock().unwrap() = Some(Box::new(move |event| {
            if let Some(event) = state.apply(event, talk.id(), stop.id()) {
                notify(event);
            }
        }));
        Ok(Self {
            manager,
            talk,
            stop,
            _main_thread: PhantomData,
            _active: active,
        })
    }
}

impl Drop for Shortcuts {
    fn drop(&mut self) {
        *LISTENER.lock().unwrap() = None;
        let _ = self.manager.unregister(self.stop);
        let _ = self.manager.unregister(self.talk);
    }
}

#[derive(Clone, Copy, Default)]
struct State {
    talking: bool,
    stopping: bool,
}

impl State {
    fn apply(&mut self, event: GlobalHotKeyEvent, talk: u32, stop: u32) -> Option<Event> {
        let pressed = event.state == HotKeyState::Pressed;
        if event.id == talk {
            if self.talking == pressed {
                return None;
            }
            self.talking = pressed;
            Some(if pressed {
                Event::TalkStart
            } else {
                Event::TalkEnd
            })
        } else if event.id == stop {
            let first_press = pressed && !self.stopping;
            self.stopping = pressed;
            first_press.then_some(Event::Stop)
        } else {
            None
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn check_platform() -> Result<(), String> {
    Ok(())
}

#[cfg(target_os = "linux")]
fn check_platform() -> Result<(), String> {
    use x11rb::{connection::Connection, protocol::xkb, rust_connection::RustConnection};

    if std::env::var_os("WAYLAND_DISPLAY").is_some()
        || std::env::var("XDG_SESSION_TYPE")
            .is_ok_and(|session| session.eq_ignore_ascii_case("wayland"))
    {
        return Err(
            "Global shortcuts are unavailable on Wayland (including XWayland). Use an X11 session."
                .into(),
        );
    }

    // The upstream X11 worker can silently exit on connection/XKB errors.
    // Check these here so new() reports unavailable systems instead of succeeding.
    let check = || -> Result<(), Box<dyn std::error::Error>> {
        let (connection, _) = RustConnection::connect(None)?;
        let extension = xkb::ConnectionExt::xkb_use_extension(&connection, 1, 0)?.reply()?;
        if !extension.supported {
            return Err("The X11 server does not support XKB 1.0.".into());
        }
        let flags = xkb::ConnectionExt::xkb_per_client_flags(
            &connection,
            xkb::ID::USE_CORE_KBD.into(),
            xkb::PerClientFlag::DETECTABLE_AUTO_REPEAT,
            xkb::PerClientFlag::DETECTABLE_AUTO_REPEAT,
            Default::default(),
            Default::default(),
            Default::default(),
        )?
        .reply()?;
        if !flags
            .supported
            .contains(xkb::PerClientFlag::DETECTABLE_AUTO_REPEAT)
        {
            return Err("The X11 server does not support detectable key repeat.".into());
        }
        connection.flush()?;
        Ok(())
    };
    check()
        .map_err(|err| format!("Global shortcuts require an available X11 display with XKB: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(id: u32, state: HotKeyState) -> GlobalHotKeyEvent {
        GlobalHotKeyEvent { id, state }
    }

    #[test]
    fn talk_emits_one_start_and_end_per_hold() {
        let mut state = State::default();
        assert_eq!(state.apply(input(1, HotKeyState::Released), 1, 2), None);
        assert_eq!(
            state.apply(input(1, HotKeyState::Pressed), 1, 2),
            Some(Event::TalkStart)
        );
        assert_eq!(state.apply(input(1, HotKeyState::Pressed), 1, 2), None);
        assert_eq!(
            state.apply(input(1, HotKeyState::Released), 1, 2),
            Some(Event::TalkEnd)
        );
        assert_eq!(state.apply(input(1, HotKeyState::Released), 1, 2), None);
        assert_eq!(
            state.apply(input(1, HotKeyState::Pressed), 1, 2),
            Some(Event::TalkStart)
        );
    }

    #[test]
    fn stop_is_edge_triggered_and_does_not_lose_talk_release() {
        let mut state = State::default();
        assert_eq!(
            state.apply(input(1, HotKeyState::Pressed), 1, 2),
            Some(Event::TalkStart)
        );
        assert_eq!(
            state.apply(input(2, HotKeyState::Pressed), 1, 2),
            Some(Event::Stop)
        );
        assert_eq!(state.apply(input(2, HotKeyState::Pressed), 1, 2), None);
        assert_eq!(state.apply(input(2, HotKeyState::Released), 1, 2), None);
        assert_eq!(
            state.apply(input(1, HotKeyState::Released), 1, 2),
            Some(Event::TalkEnd)
        );
        assert_eq!(
            state.apply(input(2, HotKeyState::Pressed), 1, 2),
            Some(Event::Stop)
        );
    }

    #[test]
    fn unrelated_keys_do_not_change_talk_state() {
        let mut state = State::default();
        assert_eq!(state.apply(input(3, HotKeyState::Pressed), 1, 2), None);
        assert_eq!(
            state.apply(input(1, HotKeyState::Pressed), 1, 2),
            Some(Event::TalkStart)
        );
        assert_eq!(state.apply(input(3, HotKeyState::Released), 1, 2), None);
        assert_eq!(
            state.apply(input(1, HotKeyState::Released), 1, 2),
            Some(Event::TalkEnd)
        );
    }
}
