//! Clipboard staging, paste backends and insertion reporting.
use super::*;

pub(super) fn copy_to_clipboard(app: &AppHandle, text: &str) -> Result<String, String> {
    app.clipboard()
        .write_text(text)
        .map_err(|error| format!("Clipboard write failed: {error}"))?;
    Ok("tauri-clipboard".to_string())
}

/// How long the transcript stays on the clipboard after the paste key. Target
/// apps fetch the clipboard on their own time, busy ones after several hundred
/// milliseconds. The wait runs in the background, so it delays nothing.
const CLIPBOARD_RESTORE_DELAY: Duration = Duration::from_millis(1000);

const CLIPBOARD_NOT_KEPT: &str =
    "Pasted. Your previous clipboard could not be saved, so the transcript is on it now.";

/// The user's clipboard, waiting to be put back after a paste.
pub(super) struct PendingRestore {
    transcript: String,
    #[cfg(target_os = "macos")]
    change_count: isize,
    snapshot: ClipboardSnapshot,
    due: Instant,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum PasteError {
    /// Nothing here can paste yet; the text tells the user what to do.
    #[cfg_attr(windows, allow(dead_code))]
    NotReady(String),
    Failed(String),
}

fn clipboard_holds(app: &AppHandle, staged: &PendingRestore) -> bool {
    let text_matches = app
        .clipboard()
        .read_text()
        .is_ok_and(|current| current == staged.transcript);
    #[cfg(target_os = "macos")]
    return staged.still_owns_clipboard(text_matches, macos_change_count());
    #[cfg(not(target_os = "macos"))]
    text_matches
}

#[cfg(target_os = "macos")]
fn macos_change_count() -> isize {
    objc2_app_kit::NSPasteboard::generalPasteboard().changeCount()
}

#[cfg(target_os = "macos")]
impl PendingRestore {
    fn still_owns_clipboard(&self, text_matches: bool, change_count: isize) -> bool {
        text_matches && self.change_count == change_count
    }
}

/// A second paste may start while the first transcript is still on the
/// clipboard. The user's own contents are then in the pending restore.
fn take_snapshot(
    pending: &mut Option<PendingRestore>,
    still_staged: impl FnOnce(&PendingRestore) -> bool,
    read_clipboard: impl FnOnce() -> Result<ClipboardSnapshot, String>,
) -> Result<ClipboardSnapshot, String> {
    match pending.take() {
        Some(previous) if still_staged(&previous) => Ok(previous.snapshot),
        _ => read_clipboard(),
    }
}

/// Returns the contents to put back, or None when a newer paste owns the
/// restore or the user has copied something in the meantime.
fn due_restore(
    pending: &mut Option<PendingRestore>,
    now: Instant,
    still_staged: impl FnOnce(&PendingRestore) -> bool,
) -> Option<ClipboardSnapshot> {
    pending.as_ref().filter(|restore| restore.due <= now)?;
    let restore = pending.take()?;
    still_staged(&restore).then_some(restore.snapshot)
}

fn schedule_restore(app: &AppHandle) {
    let handle = app.clone();
    let restore =
        thread::spawn(move || {
            thread::sleep(CLIPBOARD_RESTORE_DELAY);
            let result = with_insertion_lock(&handle.state::<AppData>().insertion, |pending| {
                match due_restore(pending, Instant::now(), |text| {
                    clipboard_holds(&handle, text)
                }) {
                    Some(snapshot) => restore_clipboard(&handle, &snapshot),
                    None => Ok(()),
                }
            });
            if let Err(error) = result {
                eprintln!("Could not restore the clipboard: {error}");
            }
        });
    track_thread(&app.state::<AppData>().worker_threads, restore);
}

#[cfg(not(target_os = "windows"))]
fn snapshot_clipboard(app: &AppHandle) -> Result<ClipboardSnapshot, String> {
    platform_clipboard::snapshot(app)
}

#[cfg(target_os = "windows")]
fn snapshot_clipboard(app: &AppHandle) -> Result<ClipboardSnapshot, String> {
    // Inspect formats before choosing a representation. This rejects
    // rich/mixed data before arboard can silently select plain text.
    let empty = platform_clipboard::is_empty()?;
    if empty {
        return Ok(ClipboardSnapshot::Empty);
    }
    snapshot_clipboard_contents(
        || {
            app.clipboard()
                .read_text()
                .map_err(|error| error.to_string())
        },
        || {
            app.clipboard()
                .read_image()
                .map(|image| ClipboardSnapshot::Image {
                    rgba: image.rgba().to_vec(),
                    width: image.width(),
                    height: image.height(),
                })
                .map_err(|error| error.to_string())
        },
        || Ok(false),
    )
}

#[cfg(any(target_os = "windows", test))]
pub(super) fn snapshot_clipboard_contents(
    read_text: impl FnOnce() -> Result<String, String>,
    read_image: impl FnOnce() -> Result<ClipboardSnapshot, String>,
    is_empty: impl FnOnce() -> Result<bool, String>,
) -> Result<ClipboardSnapshot, String> {
    match (read_text(), read_image()) {
        (Ok(_), Ok(_)) => Err("Auto paste cannot restore mixed text and image contents. The clipboard was left untouched. Your transcript is ready; use Copy transcript when you want to replace it.".into()),
        (Ok(text), Err(_)) => Ok(ClipboardSnapshot::Text(text)),
        (Err(_), Ok(image)) => Ok(image),
        (Err(text_error), Err(_)) => match is_empty() {
                Ok(true) => Ok(ClipboardSnapshot::Empty),
                Ok(false) => Err(format!("Auto paste could not preserve the clipboard: {text_error}. Your transcript is ready; use Copy transcript or change the clipboard contents and retry insertion.")),
                Err(error) => Err(format!("Clipboard read failed: {error}. Your transcript is ready; retry insertion or use Copy transcript.")),
        },
    }
}

fn restore_clipboard(app: &AppHandle, snapshot: &ClipboardSnapshot) -> Result<(), String> {
    match snapshot {
        ClipboardSnapshot::Text(text) => copy_to_clipboard(app, text).map(|_| ()),
        ClipboardSnapshot::Image {
            rgba,
            width,
            height,
        } => app
            .clipboard()
            .write_image(&tauri::image::Image::new(rgba, *width, *height))
            .map_err(|error| format!("Clipboard image restore failed: {error}")),
        #[cfg(target_os = "linux")]
        ClipboardSnapshot::Formats(formats) => platform_clipboard::restore(app, formats),
        #[cfg(target_os = "macos")]
        ClipboardSnapshot::Items(items) => platform_clipboard::restore(items),
        ClipboardSnapshot::Empty => app
            .clipboard()
            .clear()
            .map_err(|error| format!("Clipboard clear failed: {error}")),
    }
}

pub(super) fn coordinate_insertion(
    app: &AppHandle,
    data: &AppData,
    text: &str,
    should_copy: bool,
    should_paste: bool,
) -> InsertionReport {
    with_insertion_lock(&data.insertion, |pending| {
        let snapshot = if should_paste {
            take_snapshot(
                pending,
                |staged| clipboard_holds(app, staged),
                || snapshot_clipboard(app),
            )
        } else {
            *pending = None;
            Err("Clipboard snapshot was not requested.".to_string())
        };
        #[cfg(target_os = "windows")]
        if let Err(error) = &snapshot {
            if should_paste
                && error.starts_with(
                    "Auto paste cannot safely restore rich, mixed, or private clipboard formats",
                )
            {
                return insert_with_windows_unicode_input(text);
            }
        }
        #[cfg(target_os = "macos")]
        let staged_change_count = std::cell::Cell::new(0);
        Ok(execute_insertion_transaction(
            should_copy,
            should_paste,
            snapshot,
            || {
                let copied = copy_to_clipboard(app, text)?;
                #[cfg(target_os = "macos")]
                staged_change_count.set(macos_change_count());
                #[cfg(target_os = "linux")]
                if should_paste {
                    platform_clipboard::set_primary_selection(text);
                }
                Ok(copied)
            },
            || paste_from_clipboard(app),
            |snapshot| {
                *pending = Some(PendingRestore {
                    transcript: text.to_string(),
                    #[cfg(target_os = "macos")]
                    change_count: staged_change_count.get(),
                    snapshot,
                    due: Instant::now() + CLIPBOARD_RESTORE_DELAY,
                });
                schedule_restore(app);
            },
        ))
    })
    .unwrap_or_else(|error| InsertionReport {
        outcome: InsertionOutcome::Failed,
        error: Some(format!("Insertion lock failed: {error}")),
        ..InsertionReport::default()
    })
}

#[cfg(target_os = "windows")]
pub(super) fn insert_with_windows_unicode_input(text: &str) -> Result<InsertionReport, String> {
    Ok(match windows_clipboard::type_text(text) {
        Ok(tool) => InsertionReport {
            outcome: InsertionOutcome::Inserted,
            copy_status: "not_attempted".to_string(),
            paste_status: format!("pasted:{tool}"),
            clipboard_restored: true,
            ..InsertionReport::default()
        },
        Err(error) => InsertionReport {
            outcome: InsertionOutcome::Failed,
            copy_status: "not_attempted".to_string(),
            paste_status: "failed".to_string(),
            clipboard_restored: true,
            error: Some(format!(
                "Windows could not type the transcript directly: {}. Your clipboard was left untouched; {}",
                error.message(),
                if error.may_have_inserted_text() {
                    "some text may already be inserted, so do not retry; use Copy transcript to recover the full transcript."
                } else {
                    "no input was inserted, so you can retry insertion or use Copy transcript."
                }
            )),
            ..InsertionReport::default()
        },
    })
}

pub(super) fn with_insertion_lock<L, T>(
    insertion_lock: &Mutex<L>,
    operation: impl FnOnce(&mut L) -> Result<T, String>,
) -> Result<T, String> {
    let mut guard = insertion_lock.lock().map_err(|error| error.to_string())?;
    operation(&mut guard)
}

/// `restore` is called only after a paste went out; otherwise the transcript
/// stays on the clipboard for the user to paste.
pub(super) fn execute_insertion_transaction(
    should_copy: bool,
    should_paste: bool,
    snapshot: Result<ClipboardSnapshot, String>,
    copy: impl FnOnce() -> Result<String, String>,
    paste: impl FnOnce() -> Result<String, PasteError>,
    restore: impl FnOnce(ClipboardSnapshot),
) -> InsertionReport {
    if !should_copy && !should_paste {
        return InsertionReport {
            paste_status: "not_requested".to_string(),
            ..InsertionReport::default()
        };
    }
    #[cfg(target_os = "macos")]
    if should_paste {
        if let Err(error) = &snapshot {
            return InsertionReport {
                outcome: InsertionOutcome::Failed,
                error: Some(error.clone()),
                ..InsertionReport::default()
            };
        }
    }

    let mut report = InsertionReport::default();
    if !should_paste {
        report.paste_status = "not_requested".to_string();
    }
    match copy() {
        Ok(tool) => report.copy_status = format!("copied:{tool}"),
        Err(error) => {
            report.outcome = InsertionOutcome::Failed;
            report.copy_status = "failed".to_string();
            report.error = Some(error);
            return report;
        }
    }
    if !should_paste {
        report.outcome = InsertionOutcome::CopiedOnly;
        return report;
    }
    match paste() {
        Ok(tool) => {
            report.outcome = InsertionOutcome::Inserted;
            report.paste_status = format!("pasted:{tool}");
            match snapshot {
                Ok(snapshot) => {
                    restore(snapshot);
                    report.clipboard_restored = true;
                }
                Err(_) => report.warning = Some(CLIPBOARD_NOT_KEPT.to_string()),
            }
        }
        Err(PasteError::NotReady(hint)) => {
            report.outcome = InsertionOutcome::CopiedOnly;
            report.paste_status = "not_ready".to_string();
            report.warning = Some(hint);
        }
        Err(PasteError::Failed(error)) => {
            report.outcome = InsertionOutcome::Failed;
            report.paste_status = "failed".to_string();
            report.error = Some(format!("{error} Your transcript is on the clipboard."));
        }
    }
    report
}

#[cfg(target_os = "macos")]
fn paste_from_clipboard(_app: &AppHandle) -> Result<String, PasteError> {
    macos_paste::paste().map_err(|refusal| match refusal {
        macos_paste::Refusal::NotAllowed => PasteError::NotReady(
            "Copied. Press Cmd+V to paste, or choose Allow pasting in VibeVoice.".into(),
        ),
        macos_paste::Refusal::NotInThisApp => PasteError::NotReady(
            "Copied. Press Cmd+V. macOS does not let VibeVoice paste in this app yet.".into(),
        ),
        macos_paste::Refusal::Failed(error) => PasteError::Failed(error),
    })
}

#[cfg(target_os = "windows")]
fn paste_from_clipboard(_app: &AppHandle) -> Result<String, PasteError> {
    let mut command = Command::new("powershell");
    configure_command(&mut command);
    command.args([
        "-STA",
        "-NoProfile",
        "-Command",
        "Add-Type -AssemblyName System.Windows.Forms; [System.Windows.Forms.SendKeys]::SendWait('^v')",
    ]);
    run_paste_helper(&mut command, "powershell:SendKeys", PASTE_HELPER_TIMEOUT)
        .map_err(PasteError::Failed)
}

#[cfg(target_os = "linux")]
type PasteTool = (&'static str, &'static [&'static str]);

/// Shift+Insert, for the reason given at `portal::send_paste_keys`. xdotool is
/// X11 only: under Wayland it reports success without reaching native windows.
#[cfg(target_os = "linux")]
fn native_paste_tools(wayland: bool) -> [PasteTool; 2] {
    let first: PasteTool = if wayland {
        ("wtype", &["-M", "shift", "-k", "Insert", "-m", "shift"])
    } else {
        ("xdotool", &["key", "--clearmodifiers", "shift+Insert"])
    };
    [
        first,
        ("ydotool", &["key", "42:1", "110:1", "110:0", "42:0"]),
    ]
}

/// Tries each backend in order. If none works, the first error is the one that
/// matters: it comes from the backend this desktop should be using.
#[cfg(target_os = "linux")]
fn first_working_paste(
    backends: impl IntoIterator<Item = Box<dyn FnOnce() -> Result<String, PasteError>>>,
) -> Result<String, PasteError> {
    let mut first_error = None;
    for backend in backends {
        match backend() {
            Ok(tool) => return Ok(tool),
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }
    }
    Err(first_error.unwrap_or_else(|| PasteError::Failed("No way to paste was found.".into())))
}

#[cfg(target_os = "linux")]
fn paste_from_clipboard(app: &AppHandle) -> Result<String, PasteError> {
    let wayland = portal::is_wayland_session();
    let (use_keyboard, use_portal) = app
        .state::<AppData>()
        .desktop
        .lock()
        .map_or((false, false), |status| {
            (status.virtual_keyboard, status.paste_portal)
        });
    let mut backends: Vec<Box<dyn FnOnce() -> Result<String, PasteError>>> = Vec::new();
    if use_keyboard {
        backends.push(Box::new(virtual_keyboard::paste));
    }
    if wayland && use_portal {
        let app = app.clone();
        backends.push(Box::new(move || portal::paste(&app)));
    }
    for (tool, args) in native_paste_tools(wayland) {
        backends.push(Box::new(move || {
            if !command_exists(tool) {
                return Err(PasteError::NotReady(format!(
                    "Copied. Install {tool} to paste automatically."
                )));
            }
            let mut command = Command::new(tool);
            command.args(args);
            run_paste_helper(&mut command, tool, PASTE_HELPER_TIMEOUT).map_err(PasteError::Failed)
        }));
    }
    first_working_paste(backends)
}

#[cfg(any(not(target_os = "macos"), test))]
pub(super) fn run_paste_helper(
    command: &mut Command,
    tool: &str,
    timeout: Duration,
) -> Result<String, String> {
    let mut child = command
        .spawn()
        .map_err(|error| format!("{tool} failed to start: {error}"))?;
    let deadline = Instant::now() + timeout;
    loop {
        let status = match child.try_wait() {
            Ok(status) => status,
            Err(error) => {
                let cleanup_error = cleanup_paste_helper(&mut child);
                let message = match cleanup_error {
                    Some(cleanup_error) => format!("{tool} failed: {error}; {cleanup_error}"),
                    None => format!("{tool} failed: {error}"),
                };
                return Err(message);
            }
        };
        match status {
            Some(status) if status.success() => return Ok(tool.to_string()),
            Some(_) => return Err(format!("{tool} exited with an error.")),
            None if Instant::now() >= deadline => {
                let timeout_message = format!("{tool} timed out after {} ms.", timeout.as_millis());
                return match cleanup_paste_helper(&mut child) {
                    Some(cleanup_error) => Err(format!("{timeout_message} {cleanup_error}")),
                    None => Err(timeout_message),
                };
            }
            None => thread::sleep(PASTE_HELPER_POLL_INTERVAL),
        }
    }
}

#[cfg(any(not(target_os = "macos"), test))]
pub(super) fn cleanup_paste_helper(child: &mut std::process::Child) -> Option<String> {
    let kill_error = child.kill().err();
    let wait_error = child.wait().err();
    let mut errors = Vec::new();
    if let Some(error) = kill_error {
        errors.push(format!("could not be stopped: {error}"));
    }
    if let Some(error) = wait_error {
        errors.push(format!("could not be reaped: {error}"));
    }
    (!errors.is_empty()).then(|| errors.join("; "))
}

#[cfg(not(target_os = "macos"))]
pub(super) fn command_exists(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|path| command_in_path(name, &path))
}

#[cfg(not(target_os = "macos"))]
fn command_in_path(name: &str, path: &std::ffi::OsStr) -> bool {
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    std::env::split_paths(path).any(|dir| {
        let Ok(metadata) = fs::metadata(dir.join(&file)) else {
            return false;
        };
        #[cfg(unix)]
        let runnable = metadata.permissions().mode() & 0o111 != 0;
        #[cfg(not(unix))]
        let runnable = true;
        metadata.is_file() && runnable
    })
}

pub(super) fn clipboard_tool_name() -> Option<String> {
    Some("tauri-clipboard".to_string())
}

pub(super) fn paste_tool_name(app: &AppHandle) -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        let _ = app;
        Some("macos:Command-V (Accessibility required)".into())
    }
    #[cfg(target_os = "windows")]
    {
        let _ = app;
        command_exists("powershell").then(|| "powershell:SendKeys".to_string())
    }
    #[cfg(target_os = "linux")]
    {
        let wayland = portal::is_wayland_session();
        let data = app.state::<AppData>();
        let status = data.desktop.lock().ok();
        if status
            .as_ref()
            .is_some_and(|status| status.virtual_keyboard)
        {
            return Some("virtual-keyboard".to_string());
        }
        let permitted = status
            .filter(|status| wayland && status.paste_portal)
            .map(|status| status.paste_permitted);
        match permitted {
            Some(true) => Some("xdg-desktop-portal".to_string()),
            Some(false) => Some("xdg-desktop-portal (permission needed)".to_string()),
            None => native_paste_tools(wayland)
                .into_iter()
                .map(|(tool, _)| tool)
                .find(|tool| command_exists(tool))
                .map(str::to_string),
        }
    }
}

pub(super) fn insert_action_status(report: &InsertionReport) -> InsertActionStatus {
    let insert_status = match report.outcome {
        InsertionOutcome::Inserted => report
            .paste_status
            .strip_prefix("pasted:")
            .map(|tool| format!("inserted:{tool}"))
            .unwrap_or_else(|| "inserted".to_string()),
        InsertionOutcome::CopiedOnly => report
            .copy_status
            .strip_prefix("copied:")
            .map(|tool| format!("copied:{tool}"))
            .unwrap_or_else(|| "copied".to_string()),
        InsertionOutcome::Failed => "failed".to_string(),
        InsertionOutcome::Cancelled => "cancelled".to_string(),
    };
    InsertActionStatus {
        insert_status,
        error: report.error.clone().or(report.warning.clone()),
    }
}

pub(super) fn voice_state_for_insertion_report(report: &InsertionReport) -> VoiceState {
    match report.outcome {
        InsertionOutcome::Inserted => VoiceState::Inserted,
        InsertionOutcome::CopiedOnly => VoiceState::Copied,
        InsertionOutcome::Failed => VoiceState::Error,
        InsertionOutcome::Cancelled => VoiceState::Ready,
    }
}

pub(super) fn update_runtime_after_insertion(
    app: &AppHandle,
    data: &AppData,
    text: &str,
    report: &InsertionReport,
) -> Result<(), String> {
    let mut runtime = data.runtime.lock().map_err(|error| error.to_string())?;
    runtime.voice_state = voice_state_for_insertion_report(report);
    runtime.last_transcript = Some(text.to_string());
    runtime.last_error = report.error.clone().or(report.warning.clone());
    drop(runtime);
    emit_state_changed(app);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_paste_preserves_clipboard_when_snapshot_fails() {
        let reason = "Auto paste cannot safely restore rich clipboard formats. Use Copy transcript to replace the clipboard.";
        let report = execute_insertion_transaction(
            true,
            true,
            Err(reason.into()),
            || panic!("the existing clipboard must not be overwritten"),
            || panic!("no transcript was staged for paste"),
            |_| panic!("there is no snapshot to restore"),
        );
        assert_eq!(report.outcome, InsertionOutcome::Failed);
        assert_eq!(report.copy_status, "not_attempted");
        assert_eq!(report.paste_status, "not_attempted");
        assert_eq!(report.error.as_deref(), Some(reason));
    }

    fn text(value: &str) -> ClipboardSnapshot {
        ClipboardSnapshot::Text(value.to_string())
    }

    fn pending(due: Instant) -> Option<PendingRestore> {
        Some(PendingRestore {
            transcript: "transcript".into(),
            #[cfg(target_os = "macos")]
            change_count: 7,
            snapshot: text("mine"),
            due,
        })
    }

    #[test]
    fn restore_puts_back_the_old_clipboard_only_while_the_transcript_is_on_it() {
        let now = Instant::now();
        let restored = due_restore(&mut pending(now), now, |staged| {
            staged.transcript == "transcript"
        });
        assert_eq!(restored, Some(text("mine")));

        let mut copied_since = pending(now);
        assert_eq!(due_restore(&mut copied_since, now, |_| false), None);
        assert!(copied_since.is_none());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_new_mac_copy_of_identical_text_prevents_restore() {
        let now = Instant::now();
        assert_eq!(
            due_restore(&mut pending(now), now, |staged| staged
                .still_owns_clipboard(true, 8)),
            None
        );
        assert_eq!(
            due_restore(&mut pending(now), now, |staged| staged
                .still_owns_clipboard(true, 7)),
            Some(text("mine"))
        );
    }

    #[test]
    fn a_newer_paste_takes_over_the_restore_of_an_older_one() {
        let now = Instant::now();
        let mut slot = pending(now + Duration::from_millis(500));
        let early = due_restore(&mut slot, now, |_| panic!("not due yet"));
        assert_eq!(early, None);
        assert!(slot.is_some());

        let reused = take_snapshot(&mut slot, |_| true, || panic!("clipboard has our text"));
        assert_eq!(reused, Ok(text("mine")));

        let mut slot = pending(now);
        let fresh = take_snapshot(&mut slot, |_| false, || Ok(text("copied since")));
        assert_eq!(fresh, Ok(text("copied since")));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn paste_falls_through_failing_backends_and_reports_the_first_error() {
        type Step = Box<dyn FnOnce() -> Result<String, PasteError>>;
        let not_ready = || -> Step { Box::new(|| Err(PasteError::NotReady("allow".into()))) };
        let failing = || -> Step { Box::new(|| Err(PasteError::Failed("rejected".into()))) };
        let working: Step = Box::new(|| Ok("ydotool".into()));
        let unused: Step = Box::new(|| panic!("a backend already worked"));

        assert_eq!(
            first_working_paste([not_ready(), failing(), working, unused]),
            Ok("ydotool".into())
        );
        assert_eq!(
            first_working_paste([not_ready(), failing()]),
            Err(PasteError::NotReady("allow".into()))
        );
        assert_eq!(
            first_working_paste([failing(), not_ready()]),
            Err(PasteError::Failed("rejected".into()))
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn command_lookup_needs_an_executable_file() {
        let dir = std::env::temp_dir().join(format!("vibevoice-path-{}", Uuid::new_v4()));
        fs::create_dir_all(dir.join("folder")).unwrap();
        fs::write(dir.join("plain"), "").unwrap();
        fs::write(dir.join("tool"), "").unwrap();
        fs::set_permissions(dir.join("tool"), fs::Permissions::from_mode(0o755)).unwrap();
        for (name, found) in [
            ("tool", true),
            ("plain", false),
            ("folder", false),
            ("none", false),
        ] {
            assert_eq!(command_in_path(name, dir.as_os_str()), found, "{name}");
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn xdotool_is_never_used_on_wayland() {
        assert!(native_paste_tools(true)
            .iter()
            .all(|(tool, _)| *tool != "xdotool"));
        assert_eq!(native_paste_tools(false)[0].0, "xdotool");
    }
}
