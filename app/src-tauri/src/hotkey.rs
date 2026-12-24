//! Global shortcut registration and dispatch.
use super::*;

pub(super) fn parse_hotkey(hotkey: &str) -> Result<Shortcut, String> {
    let normalized = hotkey
        .replace("Ctrl", "Control")
        .replace("ctrl", "Control")
        .replace(' ', "");
    Shortcut::from_str(&normalized).or_else(|_| {
        if normalized.eq_ignore_ascii_case("Control+Alt+Space") {
            Ok(Shortcut::new(
                Some(Modifiers::CONTROL | Modifiers::ALT),
                Code::Space,
            ))
        } else {
            Err(format!("Unsupported hotkey: {hotkey}. Try Ctrl+Alt+Space."))
        }
    })
}

/// Key repeats arrive well inside this window; a press after a longer silence
/// is a new one even if the desktop never reported the release.
const KEY_REPEAT_WINDOW: Duration = Duration::from_secs(1);

#[derive(Default)]
pub(super) struct HotkeyGate {
    last_press: Option<Instant>,
}

impl HotkeyGate {
    /// Returns true for a real press, false for a key repeat.
    fn press(&mut self, now: Instant) -> bool {
        let repeat = self
            .last_press
            .is_some_and(|last| now.duration_since(last) < KEY_REPEAT_WINDOW);
        self.last_press = Some(now);
        !repeat
    }

    pub(super) fn release(&mut self) -> bool {
        self.last_press.take().is_some()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HotkeyInput {
    Pressed,
    Released,
    /// Tray item: starts or stops whatever the recording mode is.
    Toggle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HotkeyAction {
    Start,
    Stop,
}

fn hotkey_action(input: HotkeyInput, hold: bool, state: &VoiceState) -> Option<HotkeyAction> {
    // Preparing counts as active: a stop there cancels the start (#50).
    let active = matches!(state, VoiceState::Recording | VoiceState::Preparing);
    match (input, active) {
        (HotkeyInput::Released, true) if hold => Some(HotkeyAction::Stop),
        (HotkeyInput::Released, _) => None,
        (_, true) => Some(HotkeyAction::Stop),
        (_, false) => Some(HotkeyAction::Start),
    }
}

/// Runs hotkey input in order on its own thread, so a quick release can never
/// overtake the press before it.
pub(super) fn start_hotkey_worker(app: &AppHandle) {
    let (sender, receiver) = mpsc::channel();
    if app.state::<AppData>().hotkey_input.set(sender).is_err() {
        return;
    }
    let app = app.clone();
    thread::spawn(move || {
        while let Ok(input) = receiver.recv() {
            let data = app.state::<AppData>();
            let hold = load_settings(&app).is_ok_and(|s| s.recording_mode == "hold");
            let action = match data.runtime.lock() {
                Ok(runtime) => hotkey_action(input, hold, &runtime.voice_state),
                Err(_) => None,
            };
            let _ = match action {
                Some(HotkeyAction::Start) => start_recording_impl(app.clone(), data),
                Some(HotkeyAction::Stop) => {
                    async_runtime::block_on(stop_recording_impl(app.clone(), data, None))
                }
                None => Ok(()),
            };
        }
    });
}

fn send_hotkey_input(app: &AppHandle, input: HotkeyInput) {
    if let Some(sender) = app.state::<AppData>().hotkey_input.get() {
        let _ = sender.send(input);
    }
}

pub(super) fn hotkey_pressed(app: &AppHandle) {
    let data = app.state::<AppData>();
    if data.hotkey_capture.load(Ordering::Acquire) {
        return;
    }
    let is_new = data
        .hotkey_gate
        .lock()
        .is_ok_and(|mut gate| gate.press(Instant::now()));
    if is_new {
        send_hotkey_input(app, HotkeyInput::Pressed);
    }
}

pub(super) fn hotkey_released(app: &AppHandle) {
    let data = app.state::<AppData>();
    if data.hotkey_gate.lock().is_ok_and(|mut gate| gate.release()) {
        send_hotkey_input(app, HotkeyInput::Released);
    }
}

pub(super) fn toggle_recording(app: &AppHandle) {
    send_hotkey_input(app, HotkeyInput::Toggle);
}

fn register_hotkey_handler(app: &AppHandle, shortcut: Shortcut) -> Result<(), String> {
    app.global_shortcut()
        .on_shortcut(shortcut, |app, _shortcut, event| match event.state() {
            ShortcutState::Pressed => hotkey_pressed(app),
            ShortcutState::Released => hotkey_released(app),
        })
        .map_err(|error| format!("Hotkey registration failed: {error}"))
}

pub(super) fn register_native_hotkey(app: &AppHandle, hotkey: &str) -> Result<(), String> {
    register_hotkey_handler(app, parse_hotkey(hotkey)?)
}

pub(super) fn register_global_hotkey(app: &AppHandle, hotkey: &str) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    if portal::is_wayland_session() {
        portal::start(app, hotkey);
        return Ok(());
    }
    register_native_hotkey(app, hotkey)?;
    set_hotkey_status(app, Backend::Native, None);
    Ok(())
}

pub(super) fn replace_global_hotkey(
    app: &AppHandle,
    previous: &str,
    next: &str,
) -> Result<(), String> {
    let previous = parse_hotkey(previous)?;
    let next_shortcut = parse_hotkey(next)?;
    #[cfg(target_os = "linux")]
    if portal::rebind(next) {
        return Ok(());
    }
    let next = next_shortcut;
    if previous == next && app.global_shortcut().is_registered(next) {
        return Ok(());
    }
    // Keep the working shortcut until the OS accepts its replacement.
    if !app.global_shortcut().is_registered(next) {
        register_hotkey_handler(app, next)?;
    }
    if previous != next && app.global_shortcut().is_registered(previous) {
        if let Err(error) = app.global_shortcut().unregister(previous) {
            let _ = app.global_shortcut().unregister(next);
            return Err(format!("Could not remove previous hotkey: {error}"));
        }
    }
    if let Ok(mut gate) = app.state::<AppData>().hotkey_gate.lock() {
        gate.release();
    }
    set_hotkey_status(app, Backend::Native, None);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_repeat_is_one_press_and_a_lost_release_does_not_jam_the_hotkey() {
        let start = Instant::now();
        let mut gate = HotkeyGate::default();
        assert!(gate.press(start));
        assert!(!gate.press(start + Duration::from_millis(500)));
        assert!(!gate.press(start + Duration::from_millis(1400)));
        assert!(gate.release());
        assert!(!gate.release());
        assert!(gate.press(start + Duration::from_millis(1450)));
        assert!(gate.press(start + Duration::from_secs(5)));
    }

    #[test]
    fn hold_stops_on_release_and_toggle_ignores_it() {
        use HotkeyInput::*;
        let active = [VoiceState::Preparing, VoiceState::Recording];
        for hold in [false, true] {
            assert_eq!(
                hotkey_action(Pressed, hold, &VoiceState::Ready),
                Some(HotkeyAction::Start)
            );
            for state in &active {
                assert_eq!(
                    hotkey_action(Pressed, hold, state),
                    Some(HotkeyAction::Stop)
                );
                assert_eq!(hotkey_action(Toggle, hold, state), Some(HotkeyAction::Stop));
                assert_eq!(
                    hotkey_action(Released, hold, state),
                    hold.then_some(HotkeyAction::Stop)
                );
            }
            for state in [VoiceState::Ready, VoiceState::Processing, VoiceState::Error] {
                assert_eq!(hotkey_action(Released, hold, &state), None);
            }
        }
    }
}
