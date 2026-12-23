//! XDG desktop portals: the global hotkey and paste on Wayland.
use super::*;
use ashpd::{
    desktop::{
        global_shortcuts::{GlobalShortcuts, NewShortcut},
        remote_desktop::{DeviceType, KeyState, RemoteDesktop},
        PersistMode, Session,
    },
    zbus, AppID,
};
use async_runtime::{JoinHandle, Sender};
use futures_util::{
    stream::{select_all, BoxStream},
    StreamExt,
};
use std::collections::HashMap;

/// GNOME ignores shortcut requests from ids without a dot, so the bundler's
/// `VibeVoice.desktop` cannot be the portal identity.
const APP_ID: &str = "dev.zburgers.vibevoice";
const DESKTOP_ENTRY: &str = include_str!("../linux/dev.zburgers.vibevoice.desktop");
const PERMISSION_STORE: &str = "org.freedesktop.impl.portal.PermissionStore";
const PASTE_START_TIMEOUT: Duration = Duration::from_secs(3);
const KEYSYM_SHIFT: i32 = 0xffe1;
const KEYSYM_INSERT: i32 = 0xff63;

const DECLINED_HINT: &str =
    "The desktop shortcut was declined. Choose a different hotkey in Settings to be asked again.";
const NO_KEY_HINT: &str =
    "No key is assigned to dictation. Choose a different hotkey in Settings to assign one.";
const NO_PORTAL_HINT: &str =
    "This desktop has no global shortcut support, so the hotkey may not work in every app.";
const NOT_REMEMBERED: &str =
    "Paste was allowed only once. Try again and turn on \"Remember This Selection\".";

pub(super) fn is_wayland_session() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some_and(|value| !value.is_empty())
}

/// GNOME lets Wayland windows neither position themselves nor stay on top, so
/// the pill needs XWayland there. An explicit GDK_BACKEND always wins.
fn prefers_x11_windows(env: impl Fn(&str) -> Option<String>) -> bool {
    let set = |name: &str| env(name).is_some_and(|value| !value.is_empty());
    let gnome = env("XDG_CURRENT_DESKTOP").is_some_and(|value| {
        value
            .split(':')
            .any(|name| name.eq_ignore_ascii_case("gnome"))
    });
    gnome && set("WAYLAND_DISPLAY") && set("DISPLAY") && env("GDK_BACKEND").is_none()
}

pub(super) fn select_window_backend() {
    if prefers_x11_windows(|name| std::env::var(name).ok()) {
        // Unlike setting GDK_BACKEND, this does not leak into apps we open.
        gtk::gdk::set_allowed_backends("x11,*");
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct PortalStore {
    restore_token: Option<String>,
    declined_shortcut: Option<String>,
}

static STORE: Mutex<()> = Mutex::new(());

fn store_path(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(config_dir(app)?.join("portal.json"))
}

fn read_store(app: &AppHandle) -> PortalStore {
    store_path(app)
        .and_then(read_json_or_default)
        .unwrap_or_default()
}

fn update_store(app: &AppHandle, change: impl FnOnce(&mut PortalStore)) {
    let _guard = STORE.lock();
    let mut store = read_store(app);
    change(&mut store);
    if let Err(error) = store_path(app).and_then(|path| write_json(path, &store)) {
        eprintln!("Could not save desktop permissions: {error}");
    }
}

fn desktop_entry_for(executable: &Path) -> String {
    let quoted = executable
        .to_string_lossy()
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('`', "\\`")
        .replace('$', "\\$")
        .replace('%', "%%");
    DESKTOP_ENTRY.replace("Exec=vibevoice", &format!("Exec=\"{quoted}\""))
}

/// The portal only accepts an id that has a desktop entry. Packages ship one;
/// AppImage and development builds need their own. Returns true if written.
fn install_desktop_entry() -> bool {
    let name = format!("applications/{APP_ID}.desktop");
    let Some(user_entry) = dirs::data_dir().map(|dir| dir.join(&name)) else {
        return false;
    };
    let system_dirs = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|dirs| !dirs.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let packaged = std::env::split_paths(&system_dirs).any(|dir| dir.join(&name).is_file());
    if packaged && !user_entry.exists() {
        return false;
    }
    let executable = std::env::var_os("APPIMAGE")
        .map(PathBuf::from)
        .or_else(|| std::env::current_exe().ok());
    let Some(entry) = executable.map(|path| desktop_entry_for(&path)) else {
        return false;
    };
    if fs::read_to_string(&user_entry).is_ok_and(|current| current == entry) {
        return false;
    }
    let written = user_entry
        .parent()
        .map_or(Ok(()), fs::create_dir_all)
        .and_then(|()| fs::write(&user_entry, entry));
    if let Err(error) = &written {
        eprintln!("Could not add the VibeVoice desktop entry: {error}");
    }
    written.is_ok()
}

static REGISTERED: OnceLock<async_runtime::Mutex<bool>> = OnceLock::new();

/// Must run before any other portal call on ashpd's shared connection.
async fn register_app() {
    let mut registered = REGISTERED.get_or_init(Default::default).lock().await;
    if *registered {
        return;
    }
    *registered = true;
    // The portal notices a new desktop entry only after a moment.
    let mut retries = if install_desktop_entry() { 15 } else { 0 };
    loop {
        let result = match AppID::try_from(APP_ID) {
            Ok(id) => ashpd::register_host_app(id).await,
            Err(error) => Err(error),
        };
        match result {
            Ok(()) => return,
            Err(_) if retries > 0 => {
                retries -= 1;
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            Err(error) => {
                eprintln!("Could not register with the desktop portal: {error}");
                return;
            }
        }
    }
}

async fn forget_registration() {
    *REGISTERED.get_or_init(Default::default).lock().await = false;
}

fn portal_trigger(hotkey: &str) -> Option<String> {
    let shortcut = parse_hotkey(hotkey).ok()?;
    let code = shortcut.key.to_string();
    let key = match code.as_str() {
        "Enter" => "Return".to_string(),
        "Backspace" => "BackSpace".to_string(),
        "PageUp" => "Page_Up".to_string(),
        "PageDown" => "Page_Down".to_string(),
        "BracketLeft" => "bracketleft".to_string(),
        "BracketRight" => "bracketright".to_string(),
        "Quote" => "apostrophe".to_string(),
        "Backquote" => "grave".to_string(),
        "Space" | "Minus" | "Equal" | "Comma" | "Period" | "Slash" | "Backslash" | "Semicolon" => {
            code.to_lowercase()
        }
        "Escape" | "Tab" | "Delete" | "Insert" | "Home" | "End" => code,
        _ => {
            if let Some(letter) = code.strip_prefix("Key") {
                letter.to_lowercase()
            } else if let Some(rest) = code
                .strip_prefix("Digit")
                .or_else(|| code.strip_prefix("Arrow"))
            {
                rest.to_string()
            } else if code.starts_with('F') && code[1..].parse::<u8>().is_ok() {
                code
            } else {
                return None;
            }
        }
    };
    let mut trigger = String::new();
    for (modifier, name) in [
        (Modifiers::CONTROL, "CTRL+"),
        (Modifiers::ALT, "ALT+"),
        (Modifiers::SHIFT, "SHIFT+"),
        (Modifiers::SUPER, "LOGO+"),
    ] {
        if shortcut.mods.contains(modifier) {
            trigger.push_str(name);
        }
    }
    Some(trigger + &key)
}

/// Desktops remember the key per id and then ignore a new preferred key, so
/// every hotkey gets its own id.
fn shortcut_id(hotkey: &str) -> String {
    let key = hotkey.to_lowercase().replace('+', "-").replace(' ', "");
    format!("dictate-{key}")
}

/// Explains what the desktop assigned when it is not what Settings shows.
fn trigger_hint(description: &str, hotkey: &str) -> Option<String> {
    fn keys(text: &str) -> HashSet<String> {
        text.to_lowercase()
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .filter(|key| !key.is_empty())
            .map(|key| match key {
                "control" | "primary" => "ctrl".to_string(),
                "logo" | "meta" => "super".to_string(),
                key => key.to_string(),
            })
            .collect()
    }
    // GNOME says "Press <ctrl><alt>space", translated.
    let Some(assigned) = description.split_whitespace().last() else {
        return Some(NO_KEY_HINT.to_string());
    };
    let expected = portal_trigger(hotkey)?;
    (keys(assigned) != keys(&expected))
        .then(|| format!("Your desktop assigned its own dictation key: {description}."))
}

enum ShortcutCommand {
    Bind { hotkey: String, startup: bool },
    PortalRestarted,
}

static COMMANDS: OnceLock<Sender<ShortcutCommand>> = OnceLock::new();

fn send_command(command: ShortcutCommand) -> bool {
    COMMANDS
        .get()
        .is_some_and(|sender| sender.try_send(command).is_ok())
}

/// Returns false when the portal does not manage the hotkey.
pub(super) fn rebind(hotkey: &str) -> bool {
    send_command(ShortcutCommand::Bind {
        hotkey: hotkey.to_string(),
        startup: false,
    })
}

type ShortcutSession = Session<'static, GlobalShortcuts<'static>>;

struct ActiveShortcut {
    hotkey: String,
    session: ShortcutSession,
    listener: JoinHandle<()>,
}

impl ActiveShortcut {
    async fn close(self, app: &AppHandle) {
        self.listener.abort();
        let _ = self.session.close().await;
        hotkey_released(app);
    }
}

enum Signal {
    Pressed(String),
    Released(String),
    Changed(String),
    PortalRestarted,
}

enum BindError {
    NoPortal(String),
    Declined,
}

struct BoundShortcut {
    session: ShortcutSession,
    signals: BoxStream<'static, Signal>,
    trigger: String,
}

async fn bind(hotkey: &str) -> Result<BoundShortcut, BindError> {
    let no_portal = |error: ashpd::Error| BindError::NoPortal(error.to_string());
    let portal = GlobalShortcuts::new().await.map_err(no_portal)?;
    let pressed = portal.receive_activated().await.map_err(no_portal)?;
    let released = portal.receive_deactivated().await.map_err(no_portal)?;
    let changed = portal
        .receive_shortcuts_changed()
        .await
        .map_err(no_portal)?;
    let owner = portal
        .receive_owner_changed()
        .await
        .map_err(|error| BindError::NoPortal(error.to_string()))?;
    let session = portal.create_session().await.map_err(no_portal)?;

    let id = shortcut_id(hotkey);
    let changed_id = id.clone();
    let signals = select_all([
        pressed
            .map(|event| Signal::Pressed(event.shortcut_id().to_string()))
            .boxed(),
        released
            .map(|event| Signal::Released(event.shortcut_id().to_string()))
            .boxed(),
        changed
            .filter_map(move |event| {
                let trigger = event
                    .shortcuts()
                    .iter()
                    .find(|shortcut| shortcut.id() == changed_id)
                    .map(|shortcut| Signal::Changed(shortcut.trigger_description().to_string()));
                std::future::ready(trigger)
            })
            .boxed(),
        owner
            .filter_map(|owner| std::future::ready(owner.map(|_| Signal::PortalRestarted)))
            .boxed(),
    ])
    .boxed();

    let trigger = portal_trigger(hotkey);
    let shortcut =
        NewShortcut::new(&id, "Start or stop dictation").preferred_trigger(trigger.as_deref());
    let response = match portal.bind_shortcuts(&session, &[shortcut], None).await {
        Ok(request) => request.response(),
        Err(error) => Err(error),
    };
    let trigger = match response {
        Ok(bound) => bound
            .shortcuts()
            .iter()
            .find(|shortcut| shortcut.id() == id)
            .map(|shortcut| shortcut.trigger_description().to_string())
            .unwrap_or_default(),
        Err(ashpd::Error::Response(_)) => {
            let _ = session.close().await;
            return Err(BindError::Declined);
        }
        Err(error @ (ashpd::Error::Portal(_) | ashpd::Error::PortalNotFound(_))) => {
            let _ = session.close().await;
            return Err(BindError::NoPortal(error.to_string()));
        }
        // GNOME leaves out the description when no key is assigned, which
        // ashpd reports as a malformed reply to an accepted request.
        Err(_) => String::new(),
    };
    Ok(BoundShortcut {
        session,
        signals,
        trigger,
    })
}

async fn listen(app: AppHandle, hotkey: String, mut signals: BoxStream<'static, Signal>) {
    let id = shortcut_id(&hotkey);
    while let Some(signal) = signals.next().await {
        match signal {
            Signal::Pressed(pressed) if pressed == id => hotkey_pressed(&app),
            Signal::Released(released) if released == id => hotkey_released(&app),
            Signal::Changed(trigger) => {
                set_hotkey_status(&app, Backend::Portal, trigger_hint(&trigger, &hotkey))
            }
            Signal::PortalRestarted => {
                send_command(ShortcutCommand::PortalRestarted);
            }
            _ => {}
        }
    }
}

fn restore_hotkey_setting(app: &AppHandle, refused: &str, working: &str) {
    let data = app.state::<AppData>();
    let Ok(_guard) = data.settings.lock() else {
        return;
    };
    let restored = load_settings(app).and_then(|mut settings| {
        if settings.hotkey == refused {
            settings.hotkey = working.to_string();
            write_json(settings_path(app)?, &settings)?;
        }
        Ok(())
    });
    if let Err(error) = restored {
        eprintln!("Could not restore the previous hotkey: {error}");
    }
}

/// Owns the portal hotkey. Requests are handled one at a time because each may
/// wait for the user to answer a system dialog.
pub(super) fn start(app: &AppHandle, hotkey: &str) {
    let (sender, mut commands) = async_runtime::channel(16);
    if COMMANDS.set(sender).is_err() {
        return;
    }
    send_command(ShortcutCommand::Bind {
        hotkey: hotkey.to_string(),
        startup: true,
    });
    let app = app.clone();
    async_runtime::spawn(async move {
        register_app().await;
        refresh_paste_status(&app).await;
        let mut active: Option<ActiveShortcut> = None;
        while let Some(command) = commands.recv().await {
            let (hotkey, startup) = match command {
                ShortcutCommand::Bind { hotkey, startup } => (hotkey, startup),
                ShortcutCommand::PortalRestarted => {
                    let Some(lost) = active.take() else { continue };
                    let hotkey = lost.hotkey.clone();
                    lost.close(&app).await;
                    forget_registration().await;
                    register_app().await;
                    (hotkey, true)
                }
            };
            if active
                .as_ref()
                .is_some_and(|current| current.hotkey == hotkey)
            {
                continue;
            }
            let id = shortcut_id(&hotkey);
            if startup && read_store(&app).declined_shortcut.as_ref() == Some(&id) {
                set_hotkey_status(&app, Backend::Unavailable, Some(DECLINED_HINT.into()));
                continue;
            }
            match bind(&hotkey).await {
                Ok(bound) => {
                    if let Some(previous) = active.take() {
                        previous.close(&app).await;
                    }
                    update_store(&app, |store| store.declined_shortcut = None);
                    let hint = trigger_hint(&bound.trigger, &hotkey);
                    let listener =
                        async_runtime::spawn(listen(app.clone(), hotkey.clone(), bound.signals));
                    active = Some(ActiveShortcut {
                        hotkey,
                        session: bound.session,
                        listener,
                    });
                    set_hotkey_status(&app, Backend::Portal, hint);
                }
                Err(BindError::Declined) => match &active {
                    Some(current) => {
                        restore_hotkey_setting(&app, &hotkey, &current.hotkey);
                        let hint = format!(
                            "The new hotkey was declined. {} still works.",
                            current.hotkey
                        );
                        set_hotkey_status(&app, Backend::Portal, Some(hint));
                    }
                    None => {
                        update_store(&app, |store| store.declined_shortcut = Some(id));
                        set_hotkey_status(&app, Backend::Unavailable, Some(DECLINED_HINT.into()));
                    }
                },
                Err(BindError::NoPortal(error)) => {
                    eprintln!("Global shortcut portal unavailable: {error}");
                    commands.close();
                    if let Some(previous) = active.take() {
                        previous.close(&app).await;
                    }
                    let backend = match register_native_hotkey(&app, &hotkey) {
                        Ok(()) => Backend::Native,
                        Err(_) => Backend::Unavailable,
                    };
                    set_hotkey_status(&app, backend, Some(NO_PORTAL_HINT.into()));
                    return;
                }
            }
        }
    });
}

type PasteSession = Session<'static, RemoteDesktop<'static>>;

async fn keyboard_portal() -> Option<RemoteDesktop<'static>> {
    let portal = RemoteDesktop::new().await.ok()?;
    let devices = portal.available_device_types().await.ok()?;
    devices.contains(DeviceType::Keyboard).then_some(portal)
}

/// The portal answers an unknown restore token with a dialog. Asking the
/// permission store first keeps that dialog out of a dictation.
async fn permission_is_stored(portal: &RemoteDesktop<'_>, token: &str) -> bool {
    let reply = portal
        .connection()
        .call_method(
            Some(PERMISSION_STORE),
            "/org/freedesktop/impl/portal/PermissionStore",
            Some(PERMISSION_STORE),
            "Lookup",
            &("remote-desktop", token),
        )
        .await;
    let Ok(reply) = reply else { return false };
    reply
        .body()
        .deserialize::<(HashMap<String, Vec<String>>, zbus::zvariant::Value<'_>)>()
        .is_ok_and(|(apps, _)| apps.contains_key(APP_ID))
}

async fn stored_token(app: &AppHandle, portal: &RemoteDesktop<'_>) -> Option<String> {
    let token = read_store(app).restore_token?;
    permission_is_stored(portal, &token).await.then_some(token)
}

fn set_paste_status(app: &AppHandle, portal: bool, permitted: bool) {
    if let Ok(mut status) = app.state::<AppData>().desktop.lock() {
        status.paste_portal = portal;
        status.paste_permitted = permitted;
    }
}

async fn refresh_paste_status(app: &AppHandle) {
    let keyboard = async_runtime::spawn_blocking(virtual_keyboard::is_available)
        .await
        .unwrap_or(false);
    if let Ok(mut status) = app.state::<AppData>().desktop.lock() {
        status.virtual_keyboard = keyboard;
    }
    let portal = keyboard_portal().await;
    let permitted = match &portal {
        Some(portal) => stored_token(app, portal).await.is_some(),
        None => false,
    };
    set_paste_status(app, portal.is_some(), permitted);
    let _ = invalidate_diagnostics_cache(&app.state::<AppData>());
    emit_state_changed(app);
}

/// Every start consumes the token and returns its replacement.
async fn start_paste_session(
    portal: &RemoteDesktop<'static>,
    session: &PasteSession,
    token: Option<&str>,
) -> Result<Option<String>, ashpd::Error> {
    portal
        .select_devices(
            session,
            DeviceType::Keyboard.into(),
            token,
            PersistMode::ExplicitlyRevoked,
        )
        .await?
        .response()?;
    let granted = portal.start(session, None).await?.response()?;
    if !granted.devices().contains(DeviceType::Keyboard) {
        return Err(ashpd::desktop::ResponseError::Cancelled.into());
    }
    Ok(granted.restore_token().map(str::to_string))
}

fn save_token(app: &AppHandle, token: Option<String>) {
    set_paste_status(app, true, token.is_some());
    update_store(app, |store| store.restore_token = token);
}

/// Shift+Insert pastes in text fields and in terminals alike, and unlike a
/// letter key it exists on every keyboard layout.
async fn send_paste_keys(
    portal: &RemoteDesktop<'static>,
    session: &PasteSession,
) -> Result<(), ashpd::Error> {
    let key = |keysym, state| portal.notify_keyboard_keysym(session, keysym, state);
    key(KEYSYM_SHIFT, KeyState::Pressed).await?;
    let pressed = key(KEYSYM_INSERT, KeyState::Pressed).await;
    let released = key(KEYSYM_INSERT, KeyState::Released).await;
    key(KEYSYM_SHIFT, KeyState::Released).await?;
    pressed.and(released)
}

/// Pastes without ever showing a dialog.
pub(super) fn paste(app: &AppHandle) -> Result<String, PasteError> {
    async_runtime::block_on(async {
        let failed = |error: ashpd::Error| PasteError::Failed(format!("Paste failed: {error}."));
        register_app().await;
        let portal = RemoteDesktop::new().await.map_err(failed)?;
        let Some(token) = stored_token(app, &portal).await else {
            save_token(app, None);
            return Err(PasteError::NotReady(PASTE_PERMISSION_HINT.into()));
        };
        let session = portal.create_session().await.map_err(failed)?;
        let start = start_paste_session(&portal, &session, Some(&token));
        let result = match tokio::time::timeout(PASTE_START_TIMEOUT, start).await {
            Ok(Ok(token)) => {
                save_token(app, token);
                send_paste_keys(&portal, &session).await.map_err(failed)
            }
            Ok(Err(ashpd::Error::Response(_))) => {
                save_token(app, None);
                Err(PasteError::NotReady(PASTE_PERMISSION_HINT.into()))
            }
            Ok(Err(error)) => Err(failed(error)),
            Err(_) => Err(PasteError::Failed(
                "Paste failed: the desktop did not answer in time.".into(),
            )),
        };
        let _ = session.close().await;
        result.map(|()| "xdg-desktop-portal".to_string())
    })
}

pub(super) async fn request_paste_permission(app: &AppHandle) -> Result<(), String> {
    register_app().await;
    let portal = keyboard_portal()
        .await
        .ok_or("This desktop does not offer automatic paste.")?;
    if stored_token(app, &portal).await.is_some() {
        set_paste_status(app, true, true);
        return Ok(());
    }
    let session = portal
        .create_session()
        .await
        .map_err(|error| format!("Could not ask for paste permission: {error}"))?;
    let result = start_paste_session(&portal, &session, None).await;
    let _ = session.close().await;
    match result {
        Ok(Some(token)) => {
            save_token(app, Some(token));
            Ok(())
        }
        Ok(None) => Err(NOT_REMEMBERED.into()),
        Err(ashpd::Error::Response(_)) => Err("Automatic paste was not allowed.".into()),
        Err(error) => Err(format!("Could not ask for paste permission: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x11_windows_only_on_gnome_wayland_without_a_user_choice() {
        let decide = |vars: &[(&str, &str)]| {
            prefers_x11_windows(|name| {
                vars.iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| value.to_string())
            })
        };
        let gnome = [
            ("XDG_CURRENT_DESKTOP", "ubuntu:GNOME"),
            ("WAYLAND_DISPLAY", "wayland-0"),
            ("DISPLAY", ":0"),
        ];
        assert!(decide(&gnome));
        for choice in ["wayland", "x11", ""] {
            assert!(!decide(&[&gnome[..], &[("GDK_BACKEND", choice)]].concat()));
        }
        assert!(!decide(&gnome[..2]));
        assert!(!decide(&[gnome[0], gnome[2]]));
        assert!(!decide(&[
            ("XDG_CURRENT_DESKTOP", "KDE"),
            gnome[1],
            gnome[2]
        ]));
    }

    #[test]
    fn hotkeys_become_portal_triggers() {
        for (hotkey, trigger) in [
            ("Ctrl+Alt+Space", "CTRL+ALT+space"),
            ("Ctrl+Shift+Slash", "CTRL+SHIFT+slash"),
            ("Alt+ArrowUp", "ALT+Up"),
            ("Super+K", "LOGO+k"),
            ("Ctrl+1", "CTRL+1"),
            ("F9", "F9"),
        ] {
            assert_eq!(portal_trigger(hotkey).as_deref(), Some(trigger), "{hotkey}");
        }
    }

    #[test]
    fn hint_appears_only_when_the_desktop_chose_another_key() {
        for same in [
            "Press <ctrl><alt>space",
            "Ctrl+Alt+Space",
            "<Alt><Control>space",
        ] {
            assert_eq!(trigger_hint(same, "Ctrl+Alt+Space"), None, "{same}");
        }
        assert!(trigger_hint("Press <Super>d", "Ctrl+Alt+Space")
            .unwrap()
            .contains("<Super>d"));
        assert_eq!(trigger_hint("", "Ctrl+Alt+Space").unwrap(), NO_KEY_HINT);
    }

    #[test]
    fn a_new_hotkey_gets_a_new_shortcut_id() {
        assert_eq!(shortcut_id("Ctrl+Alt+Space"), "dictate-ctrl-alt-space");
        assert_ne!(shortcut_id("Ctrl+Alt+Space"), shortcut_id("Ctrl+Alt+K"));
    }

    #[test]
    fn desktop_entry_matches_the_app_id_and_quotes_the_path() {
        assert!(AppID::try_from(APP_ID).is_ok());
        let entry = desktop_entry_for(Path::new("/opt/my apps/100%/vibevoice"));
        assert!(entry.contains("Exec=\"/opt/my apps/100%%/vibevoice\"\n"));
        assert!(entry.contains("NoDisplay=true"));
    }
}
