//! How the hotkey and paste reach other apps, as shown to the user.
use super::*;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Backend {
    Portal,
    Native,
    #[default]
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct DesktopIntegration {
    hotkey_backend: Backend,
    paste_backend: Backend,
    paste_ready: bool,
    hint: Option<String>,
}

#[cfg(target_os = "linux")]
pub(super) const PASTE_PERMISSION_HINT: &str =
    "Copied. Press Ctrl+V to paste, or allow automatic paste once in VibeVoice.";

#[derive(Debug, Default)]
pub(super) struct DesktopStatus {
    hotkey_backend: Backend,
    hotkey_hint: Option<String>,
    /// We may press keys ourselves; needs no permission and wins over the portal.
    pub(super) virtual_keyboard: bool,
    /// The desktop can type for us through the RemoteDesktop portal.
    pub(super) paste_portal: bool,
    pub(super) paste_permitted: bool,
}

impl DesktopStatus {
    /// `native_paste` is None without a paste tool, or whether it may be used.
    fn snapshot(&self, native_paste: Option<bool>, auto_paste: bool) -> DesktopIntegration {
        let (paste_backend, paste_ready) = if self.virtual_keyboard {
            (Backend::Native, true)
        } else if self.paste_portal {
            (Backend::Portal, self.paste_permitted)
        } else if let Some(allowed) = native_paste {
            (Backend::Native, allowed)
        } else {
            (Backend::Unavailable, false)
        };
        let paste_hint = match paste_backend {
            _ if paste_ready || !auto_paste => None,
            Backend::Unavailable => {
                Some("Automatic paste is not available here. Text is copied instead.")
            }
            _ => Some("Allow automatic paste once so text lands in your app."),
        };
        DesktopIntegration {
            hotkey_backend: self.hotkey_backend,
            paste_backend,
            paste_ready,
            hint: self
                .hotkey_hint
                .clone()
                .or_else(|| paste_hint.map(str::to_string)),
        }
    }
}

pub(super) fn desktop_integration(
    data: &AppData,
    diagnostics: &Diagnostics,
    settings: &Settings,
) -> Result<DesktopIntegration, String> {
    let status = data.desktop.lock().map_err(|error| error.to_string())?;
    let native_paste = diagnostics.paste_tool.is_some().then(native_paste_allowed);
    Ok(status.snapshot(native_paste, settings.auto_paste))
}

fn native_paste_allowed() -> bool {
    #[cfg(target_os = "macos")]
    return macos_paste::is_allowed();
    #[cfg(not(target_os = "macos"))]
    true
}

pub(super) fn set_hotkey_status(app: &AppHandle, backend: Backend, hint: Option<String>) {
    if let Ok(mut status) = app.state::<AppData>().desktop.lock() {
        status.hotkey_backend = backend;
        status.hotkey_hint = hint;
    }
    emit_state_changed(app);
}

/// Shows the one-time system prompt that lets VibeVoice paste.
#[tauri::command]
pub(super) async fn request_paste_permission(
    app: AppHandle,
    window: WebviewWindow,
) -> Result<(), String> {
    authorize_window(&window, &["main"])?;
    #[cfg(target_os = "linux")]
    {
        let result = portal::request_paste_permission(&app).await;
        invalidate_diagnostics_cache(&app.state::<AppData>())?;
        emit_state_changed(&app);
        result
    }
    #[cfg(not(target_os = "linux"))]
    {
        #[cfg(target_os = "macos")]
        if !macos_paste::ask_permission() {
            app.opener()
                .open_url(macos_paste::SETTINGS_PAGE, None::<&str>)
                .map_err(|error| format!("Could not open System Settings: {error}"))?;
        }
        emit_state_changed(&app);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paste_is_ready_only_with_permission_or_a_native_tool() {
        let mut status = DesktopStatus {
            paste_portal: true,
            ..DesktopStatus::default()
        };
        let waiting = status.snapshot(Some(true), true);
        assert_eq!(waiting.paste_backend, Backend::Portal);
        assert!(!waiting.paste_ready);
        assert!(waiting.hint.unwrap().contains("Allow"));
        assert_eq!(status.snapshot(Some(true), false).hint, None);

        status.paste_permitted = true;
        let ready = status.snapshot(None, true);
        assert!(ready.paste_ready);
        assert_eq!(ready.hint, None);

        status.paste_permitted = false;
        status.virtual_keyboard = true;
        let own_keys = status.snapshot(None, true);
        assert_eq!(own_keys.paste_backend, Backend::Native);
        assert!(own_keys.paste_ready && own_keys.hint.is_none());
        status.virtual_keyboard = false;

        status.paste_portal = false;
        let native = status.snapshot(Some(true), true);
        assert_eq!(native.paste_backend, Backend::Native);
        assert!(native.paste_ready);
        // A Mac without the Accessibility permission.
        let not_allowed = status.snapshot(Some(false), true);
        assert_eq!(not_allowed.paste_backend, Backend::Native);
        assert!(!not_allowed.paste_ready);
        assert!(not_allowed.hint.unwrap().contains("Allow"));
        let missing = status.snapshot(None, true);
        assert_eq!(missing.paste_backend, Backend::Unavailable);
        assert!(!missing.paste_ready);
    }

    #[test]
    fn a_hotkey_problem_is_shown_before_a_paste_problem() {
        let status = DesktopStatus {
            hotkey_hint: Some("hotkey".into()),
            paste_portal: true,
            ..DesktopStatus::default()
        };
        assert_eq!(status.snapshot(None, true).hint.as_deref(), Some("hotkey"));
    }
}
