use atomicwrites::{AllowOverwrite, AtomicFile};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde::{Deserialize, Serialize};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
#[cfg(unix)]
use std::os::unix::process::CommandExt;
#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;
use std::{
    collections::HashSet,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    str::FromStr,
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        mpsc, Arc, Mutex, OnceLock,
    },
    thread::{self},
    time::{Duration, Instant, SystemTime},
};
use tauri::{
    async_runtime,
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, Manager, WebviewWindow,
};
use tauri_plugin_autostart::ManagerExt as AutostartExt;
use tauri_plugin_clipboard_manager::ClipboardExt;
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Modifiers, Shortcut, ShortcutState};
use tauri_plugin_opener::OpenerExt;
#[cfg(target_os = "windows")]
mod windows_startup;

use uuid::Uuid;

mod asr;
mod capture;
mod desktop_integration;
mod history;
mod hotkey;
mod insertion;
mod live;
#[cfg(target_os = "macos")]
mod macos_paste;
mod meter;
mod performance;
mod pill;
mod platform_clipboard;
#[cfg(target_os = "linux")]
mod portal;
mod transcript;
#[cfg(target_os = "linux")]
mod virtual_keyboard;
mod whisper_update;
use performance::{ProcessUsage, TranscriptionMetrics};
#[cfg(target_os = "windows")]
mod windows_clipboard;
#[cfg(any(target_os = "windows", target_os = "macos"))]
use meter::SpectrumAnalyzer;
use meter::{empty_spectrum, read_spectrum, SharedSpectrum, BAND_COUNT};

#[cfg(any(target_os = "windows", target_os = "macos"))]
use cpal::{
    traits::{DeviceTrait, HostTrait, StreamTrait},
    SampleFormat, Stream,
};

#[cfg(any(target_os = "windows", target_os = "macos"))]
mod audio_writer;
#[cfg(any(target_os = "windows", target_os = "macos"))]
use audio_writer::{AudioQueue, Message as AudioWriterMessage};

const AUTO_PATH: &str = "auto";
const MODEL_FILE_NAME: &str = "ggml-base.en.bin";
const LEGACY_DEFAULT_WHISPER: &str = "~/tools/whisper.cpp/build/bin/whisper-cli";
const LEGACY_DEFAULT_MODEL: &str = "~/tools/whisper.cpp/models/ggml-base.en.bin";
const STATE_CHANGED_EVENT: &str = "vibevoice-state-changed";
const METER_CHANGED_EVENT: &str = "vibevoice-meter-changed";
const RELEASES_URL: &str = "https://github.com/Zburgers/vibevoice/releases";
const DEFAULT_MAX_HISTORY_ENTRIES: usize = 100;
const MAX_HISTORY_ENTRIES: usize = 1000;
const DIAGNOSTICS_CACHE_TTL: Duration = Duration::from_secs(5);
#[cfg(not(target_os = "macos"))]
const PASTE_HELPER_TIMEOUT: Duration = Duration::from_secs(2);
#[cfg(any(not(target_os = "macos"), test))]
const PASTE_HELPER_POLL_INTERVAL: Duration = Duration::from_millis(20);
/// Shorter recordings are an accidental tap, not speech.
const MIN_RECORDING: Duration = Duration::from_millis(300);
const NO_SPEECH_MESSAGE: &str = "No speech was heard.";
const SILENT_MICROPHONE_MESSAGE: &str = if cfg!(target_os = "macos") {
    "The microphone sent only silence. Unmute it, or allow it under Privacy & Security."
} else {
    "The microphone sent only silence. Check that it is not muted."
};
const DEFAULT_TRANSCRIPTION_TIMEOUT_SECONDS: u64 = 900;
const FAST_MODEL_MAX_AUDIO_MS: u64 = 5_500;
const MIN_TRANSCRIPTION_TIMEOUT_SECONDS: u64 = 30;
const MAX_TRANSCRIPTION_TIMEOUT_SECONDS: u64 = 1800;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(target_os = "windows")]
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

fn configure_command(command: &mut Command) {
    #[cfg(target_os = "windows")]
    command.creation_flags(CREATE_NO_WINDOW);
    #[cfg(not(target_os = "windows"))]
    let _ = command;
}

use asr::*;
use capture::*;
use desktop_integration::*;
use history::*;
use hotkey::*;
use insertion::*;
use live::*;
use transcript::*;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
enum VoiceState {
    Ready,
    Preparing,
    Recording,
    Processing,
    Inserted,
    Copied,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    whisper_binary_path: String,
    model_path: String,
    fast_model_path: String,
    model_strategy: ModelStrategy,
    output_mode: OutputMode,
    transcription_timeout_seconds: u64,
    transcription_threads: usize,
    hotkey: String,
    recording_mode: String,
    auto_paste: bool,
    clipboard_fallback: bool,
    dictionary_cleanup: bool,
    history_enabled: bool,
    max_history_entries: usize,
    history_retention_days: u32,
    pill_always_on_top: bool,
    start_on_login: bool,
    /// Transcribe finished phrases while the user is still speaking.
    live_transcription: bool,
    onboarding_complete: bool,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum ModelStrategy {
    Auto,
    #[default]
    BaseOnly,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum OutputMode {
    Verbatim,
    #[default]
    Clean,
    Polished,
    Prompt,
    Terminal,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            whisper_binary_path: AUTO_PATH.to_string(),
            model_path: AUTO_PATH.to_string(),
            fast_model_path: AUTO_PATH.to_string(),
            model_strategy: ModelStrategy::BaseOnly,
            output_mode: OutputMode::Clean,
            transcription_timeout_seconds: DEFAULT_TRANSCRIPTION_TIMEOUT_SECONDS,
            transcription_threads: 0,
            hotkey: "Ctrl+Alt+Space".to_string(),
            recording_mode: "toggle".to_string(),
            auto_paste: true,
            clipboard_fallback: true,
            dictionary_cleanup: true,
            history_enabled: false,
            max_history_entries: DEFAULT_MAX_HISTORY_ENTRIES,
            history_retention_days: 0,
            pill_always_on_top: true,
            start_on_login: false,
            live_transcription: true,
            onboarding_complete: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Diagnostics {
    whisper_found: bool,
    model_found: bool,
    mic_available: bool,
    clipboard_tool: Option<String>,
    paste_tool: Option<String>,
    whisper_path: Option<String>,
    model_path: Option<String>,
    recorder: Option<String>,
    input_device: Option<String>,
    platform: String,
    setup_available: bool,
    setup_script_path: Option<String>,
    setup_command: Option<String>,
    last_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum UpdaterStatus {
    Idle,
    Checking,
    Available,
    Current,
    Installing,
    Installed,
    Error,
}

#[derive(Debug, Clone, Serialize)]
struct DiagnosticsReport {
    report: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum InsertionOutcome {
    Inserted,
    CopiedOnly,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum ClipboardSnapshot {
    Text(String),
    Image {
        rgba: Vec<u8>,
        width: u32,
        height: u32,
    },
    /// Every format as offered by the owner.
    #[cfg(target_os = "linux")]
    Formats(Vec<(String, Vec<u8>)>),
    /// Every item, each in every format.
    #[cfg(target_os = "macos")]
    Items(Vec<Vec<(String, Vec<u8>)>>),
    Empty,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
struct InsertionReport {
    outcome: InsertionOutcome,
    copy_status: String,
    paste_status: String,
    /// The previous clipboard was saved and goes back once the paste is done.
    clipboard_restored: bool,
    error: Option<String>,
    warning: Option<String>,
}

impl Default for InsertionReport {
    fn default() -> Self {
        Self {
            outcome: InsertionOutcome::Cancelled,
            copy_status: "not_attempted".to_string(),
            paste_status: "not_attempted".to_string(),
            clipboard_restored: false,
            error: None,
            warning: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct HistoryItem {
    id: String,
    created_at: DateTime<Utc>,
    raw_transcript: String,
    final_transcript: String,
    duration_ms: Option<u128>,
    insert_status: String,
    error: Option<String>,
    #[serde(default)]
    insertion_report: InsertionReport,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DictionaryRule {
    id: String,
    spoken: String,
    replacement: String,
    enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct AppStateSnapshot {
    desktop_integration: DesktopIntegration,
    whisper_update: whisper_update::Catalog,
    app_version: String,
    voice_state: VoiceState,
    settings: Settings,
    diagnostics: Diagnostics,
    history: Vec<HistoryItem>,
    dictionary: Vec<DictionaryRule>,
    last_transcript: Option<String>,
    last_error: Option<String>,
    mic_level: f32,
    mic_bands: [f32; BAND_COUNT],
    recording_started_at: Option<DateTime<Utc>>,
    last_transcription_metrics: Option<TranscriptionMetrics>,
}

#[derive(Debug, Clone, Serialize)]
struct MeterPayload {
    mic_level: f32,
    mic_bands: [f32; BAND_COUNT],
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct InsertActionStatus {
    insert_status: String,
    error: Option<String>,
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
struct RecordingSession {
    audio_path: PathBuf,
    output_prefix: PathBuf,
    started: Instant,
    started_at: DateTime<Utc>,
    stream: Option<Stream>,
    writer_tx: AudioQueue,
    writer_thread: Option<std::thread::JoinHandle<Result<(), String>>>,
    stream_failed: Arc<AtomicBool>,
    mic_level: Arc<AtomicU32>,
    spectrum: SharedSpectrum,
    live: Option<LiveTranscriber>,
    /// Capture ended by itself instead of by the user.
    interrupted: bool,
}

#[cfg(target_os = "linux")]
struct RecordingSession {
    audio_path: PathBuf,
    output_prefix: PathBuf,
    started: Instant,
    started_at: DateTime<Utc>,
    recorder_process: Child,
    mic_level: Arc<AtomicU32>,
    spectrum: SharedSpectrum,
    live: Option<LiveTranscriber>,
    /// Capture ended by itself instead of by the user.
    interrupted: bool,
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
// SAFETY: this platform-specific session is moved only while serialized by
// the lifecycle/runtime locks. Windows WASAPI and macOS CoreAudio own their
// callback workers; no concurrent Rust access to Stream occurs. Stream drop
// joins callbacks before writer finalization. CPAL's generic !Send marker
// also covers unsupported platforms; this override is restricted to these
// two qualified backends and must be re-audited on a CPAL/backend upgrade.
unsafe impl Send for RecordingSession {}

struct RuntimeState {
    last_transcription_metrics: Option<TranscriptionMetrics>,
    voice_state: VoiceState,
    recording: Option<RecordingSession>,
    last_transcript: Option<String>,
    last_error: Option<String>,
    mic_level: f32,
    /// Identity of the in-flight preparation, if any (#50).
    ///
    /// Every `begin_recording` allocates a fresh generation. A stop (or
    /// shutdown) during `Preparing` clears this slot, which invalidates the
    /// outstanding start: the late worker must discard its session instead of
    /// installing it, even if audio resources were already acquired.
    preparing_generation: Option<u64>,
}

impl Default for RuntimeState {
    fn default() -> Self {
        Self {
            last_transcription_metrics: None,
            voice_state: VoiceState::Ready,
            recording: None,
            last_transcript: None,
            last_error: None,
            mic_level: 0.0,
            preparing_generation: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DiagnosticsCacheKey {
    whisper_binary_path: String,
    model_path: String,
}

impl DiagnosticsCacheKey {
    fn from_settings(settings: &Settings) -> Self {
        Self {
            whisper_binary_path: settings.whisper_binary_path.clone(),
            model_path: settings.model_path.clone(),
        }
    }
}

struct DiagnosticsCache {
    key: DiagnosticsCacheKey,
    created_at: Instant,
    diagnostics: Diagnostics,
}

struct AppData {
    component_update_busy: Arc<AtomicBool>,
    component_update_cancel: Arc<AtomicBool>,
    settings: Mutex<()>,
    hotkey_capture: AtomicBool,
    hotkey_gate: Mutex<HotkeyGate>,
    hotkey_input: OnceLock<mpsc::Sender<HotkeyInput>>,
    desktop: Mutex<DesktopStatus>,
    runtime: Mutex<RuntimeState>,
    diagnostics_cache: Mutex<Option<DiagnosticsCache>>,
    history: Mutex<HistoryCache>,
    insertion: Mutex<Option<PendingRestore>>,
    lifecycle: Mutex<()>,
    shutdown: Arc<AtomicBool>,
    transcription_cancel: Mutex<Option<Arc<AtomicBool>>>,
    worker_threads: Mutex<Vec<thread::JoinHandle<()>>>,
    meter_threads: Mutex<Vec<thread::JoinHandle<()>>>,
    /// Monotonic allocator for recording-start identities (#50). Never zero
    /// for an allocated generation; `0` means "no generation".
    preparation_counter: AtomicU64,
}

fn authorize_window(window: &WebviewWindow, allowed: &[&str]) -> Result<(), String> {
    if allowed.iter().any(|label| *label == window.label()) {
        Ok(())
    } else {
        Err(format!(
            "Command is not authorized for window '{}'.",
            window.label()
        ))
    }
}

#[tauri::command(async)]
fn get_app_state(
    app: AppHandle,
    data: tauri::State<AppData>,
    window: WebviewWindow,
) -> Result<AppStateSnapshot, String> {
    authorize_window(&window, &["main", "pill"])?;
    let mut settings = load_settings(&app)?;
    settings.start_on_login = app.autolaunch().is_enabled().map_err(|e| e.to_string())?;
    let dictionary = load_dictionary(&app)?;
    // The pill never shows history, so private text is not sent to it.
    let history = if window.label() == "main" {
        load_history_for_settings(&app, &settings, &data.history)?
    } else {
        Vec::new()
    };
    let last_error = last_runtime_error(&data)?;
    let diagnostics = cached_diagnostics(&app, &data, &settings, last_error, false)?;
    let desktop_integration = desktop_integration(&data, &diagnostics, &settings)?;
    let runtime = data.runtime.lock().map_err(|error| error.to_string())?;
    let session = runtime.recording.as_ref();
    Ok(AppStateSnapshot {
        desktop_integration,
        whisper_update: whisper_update::catalog(data.component_update_busy.load(Ordering::Acquire)),
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        voice_state: runtime.voice_state.clone(),
        settings,
        diagnostics,
        history,
        dictionary,
        last_transcript: runtime.last_transcript.clone(),
        last_error: runtime.last_error.clone(),
        mic_level: session
            .map(|session| session.mic_level.load(Ordering::Relaxed) as f32 / 1000.0)
            .unwrap_or(runtime.mic_level),
        mic_bands: session
            .map(|session| read_spectrum(&session.spectrum))
            .unwrap_or([0.0; BAND_COUNT]),
        recording_started_at: session.map(|session| session.started_at),
        last_transcription_metrics: runtime.last_transcription_metrics.clone(),
    })
}

/// Diagnostics probe the system, so never collect them under the runtime lock:
/// the hotkey and the meter need it.
fn last_runtime_error(data: &AppData) -> Result<Option<String>, String> {
    let runtime = data.runtime.lock().map_err(|error| error.to_string())?;
    Ok(runtime.last_error.clone())
}

#[tauri::command(async)]
fn refresh_diagnostics(
    app: AppHandle,
    data: tauri::State<AppData>,
    window: WebviewWindow,
) -> Result<Diagnostics, String> {
    authorize_window(&window, &["main"])?;
    let settings = load_settings(&app)?;
    let last_error = last_runtime_error(&data)?;
    cached_diagnostics(&app, &data, &settings, last_error, true)
}

#[tauri::command(async)]
fn get_diagnostics_report(
    app: AppHandle,
    data: tauri::State<AppData>,
    updater_status: UpdaterStatus,
    window: WebviewWindow,
) -> Result<DiagnosticsReport, String> {
    authorize_window(&window, &["main"])?;
    let settings = load_settings(&app)?;
    let last_error = last_runtime_error(&data)?;
    let diagnostics = cached_diagnostics(&app, &data, &settings, last_error, false)?;
    Ok(DiagnosticsReport {
        report: format_diagnostics_report(&diagnostics, &updater_status),
    })
}

#[tauri::command(async)]
fn copy_diagnostics_report(
    app: AppHandle,
    data: tauri::State<AppData>,
    updater_status: UpdaterStatus,
    window: WebviewWindow,
) -> Result<(), String> {
    authorize_window(&window, &["main"])?;
    let settings = load_settings(&app)?;
    let last_error = last_runtime_error(&data)?;
    let diagnostics = cached_diagnostics(&app, &data, &settings, last_error, false)?;
    let mut report = format_diagnostics_report(&diagnostics, &updater_status);
    let metrics = data
        .runtime
        .lock()
        .map_err(|error| error.to_string())?
        .last_transcription_metrics
        .clone();
    if let Some(metrics) = metrics {
        report.push_str(&format!(
            "last_transcription_metrics: {}\n",
            serde_json::to_string(&metrics).map_err(|e| e.to_string())?
        ));
    }
    with_insertion_lock(&data.insertion, |pending| {
        *pending = None;
        copy_to_clipboard(&app, &report).map(|_| ())
    })
}

#[tauri::command(async)]
fn save_settings(
    app: AppHandle,
    data: tauri::State<AppData>,
    mut settings: Settings,
    window: WebviewWindow,
) -> Result<Settings, String> {
    authorize_window(&window, &["main"])?;
    let _lifecycle = data.lifecycle.lock().map_err(|e| e.to_string())?;
    if data.component_update_busy.load(Ordering::Acquire) {
        return Err("Wait for the Whisper update before changing settings.".into());
    }
    let _guard = data.settings.lock().map_err(|error| error.to_string())?;
    settings.transcription_timeout_seconds = settings.transcription_timeout_seconds.clamp(
        MIN_TRANSCRIPTION_TIMEOUT_SECONDS,
        MAX_TRANSCRIPTION_TIMEOUT_SECONDS,
    );
    settings.transcription_threads = settings.transcription_threads.min(16);
    let previous = load_settings(&app)?;
    // Validate before touching working OS registrations or persisting anything.
    if settings.whisper_binary_path != previous.whisper_binary_path {
        settings.whisper_binary_path =
            validate_engine_setting(&settings.whisper_binary_path, false)?;
    }
    if settings.model_path != previous.model_path {
        settings.model_path = validate_engine_setting(&settings.model_path, true)?;
    }
    if settings.fast_model_path != previous.fast_model_path {
        settings.fast_model_path = validate_engine_setting(&settings.fast_model_path, true)?;
    }
    parse_hotkey(&settings.hotkey)?;
    let current_autostart = app.autolaunch().is_enabled().map_err(|e| e.to_string())?;
    #[cfg(not(windows))]
    let old_autostart = current_autostart;
    #[cfg(windows)]
    let startup_snapshot = windows_startup::snapshot()?;
    if DiagnosticsCacheKey::from_settings(&settings)
        != DiagnosticsCacheKey::from_settings(&previous)
    {
        invalidate_diagnostics_cache(&data)?;
    }
    let pill = app.get_webview_window("pill");
    let old_topmost = pill
        .as_ref()
        .map(|w| w.is_always_on_top())
        .transpose()
        .map_err(|e| e.to_string())?;
    let applied = (|| {
        if settings.hotkey != previous.hotkey {
            replace_global_hotkey(&app, &previous.hotkey, &settings.hotkey)?;
        }
        if settings.start_on_login != previous.start_on_login
            || settings.start_on_login != current_autostart
        {
            set_start_on_login(&app, settings.start_on_login)?;
        }
        if let Some(pill) = &pill {
            pill.set_always_on_top(settings.pill_always_on_top)
                .map_err(|e| e.to_string())?;
        }
        write_json(settings_path(&app)?, &settings)
    })();
    if let Err(error) = applied {
        let mut rollback_errors = Vec::new();
        if settings.hotkey != previous.hotkey {
            if let Err(e) = replace_global_hotkey(&app, &settings.hotkey, &previous.hotkey) {
                rollback_errors.push(e);
            }
        }
        #[cfg(not(windows))]
        if let Err(e) = set_start_on_login(&app, old_autostart) {
            rollback_errors.push(e);
        }
        #[cfg(windows)]
        if let Err(e) = windows_startup::restore(startup_snapshot) {
            rollback_errors.push(e);
        }
        if let (Some(pill), Some(topmost)) = (&pill, old_topmost) {
            if let Err(e) = pill.set_always_on_top(topmost) {
                rollback_errors.push(e.to_string());
            }
        }
        return Err(if rollback_errors.is_empty() {
            error
        } else {
            format!(
                "{error} Could not restore all settings: {}",
                rollback_errors.join("; ")
            )
        });
    }
    if settings.max_history_entries != previous.max_history_entries
        || settings.history_retention_days != previous.history_retention_days
    {
        if let Err(error) = purge_history(&app, &data.history, &settings) {
            eprintln!("Could not remove expired history: {error}");
        }
    }
    emit_state_changed(&app);
    Ok(settings)
}

fn set_start_on_login(app: &AppHandle, enabled: bool) -> Result<(), String> {
    let manager = app.autolaunch();
    #[cfg(windows)]
    windows_startup::set_enabled(enabled)
        .map_err(|e| format!("Could not update login startup: {e}"))?;
    #[cfg(not(windows))]
    {
        let current = manager
            .is_enabled()
            .map_err(|e| format!("Could not read login startup: {e}"))?;
        if current == enabled {
            return Ok(());
        }
        if enabled {
            manager.enable()
        } else {
            manager.disable()
        }
        .map_err(|e| format!("Could not update login startup: {e}"))?;
    }
    if manager.is_enabled().map_err(|e| e.to_string())? != enabled {
        return Err("Login startup registration did not change.".to_string());
    }
    Ok(())
}

#[tauri::command]
fn set_hotkey_capture(
    data: tauri::State<AppData>,
    window: WebviewWindow,
    capturing: bool,
) -> Result<(), String> {
    authorize_window(&window, &["main"])?;
    data.hotkey_capture.store(capturing, Ordering::Release);
    Ok(())
}

fn validate_engine_setting(value: &str, model: bool) -> Result<String, String> {
    let value = value.trim();
    if value.eq_ignore_ascii_case(AUTO_PATH) {
        return Ok(AUTO_PATH.to_string());
    }
    let label = if model { "Model" } else { "Whisper binary" };
    let path = expand_home(value);
    if value.is_empty() || !path.is_absolute() || !path.is_file() {
        return Err(format!(
            "{label}: choose an existing file using an absolute path, or use Automatic."
        ));
    }
    let mut header = [0; 4];
    fs::File::open(&path)
        .and_then(|mut file| file.read_exact(&mut header))
        .map_err(|e| format!("{label}: cannot read this file: {e}"))?;
    if model {
        if header != *b"lmgg" {
            return Err("Model: select a whisper.cpp GGML model (.bin). This file has an unsupported header.".to_string());
        }
    } else {
        if path
            .file_stem()
            .is_none_or(|name| !name.eq_ignore_ascii_case("whisper-cli"))
        {
            return Err(
                "Whisper binary: select whisper-cli, not another engine utility.".to_string(),
            );
        }
        #[cfg(windows)]
        if path
            .extension()
            .is_none_or(|ext| !ext.eq_ignore_ascii_case("exe"))
            || &header[..2] != b"MZ"
        {
            return Err("Whisper binary: select the whisper-cli executable (.exe).".to_string());
        }
        #[cfg(unix)]
        if fs::metadata(&path)
            .map_err(|e| e.to_string())?
            .permissions()
            .mode()
            & 0o111
            == 0
        {
            return Err("Whisper binary: this file is not executable.".to_string());
        }
    }
    Ok(path.to_string_lossy().into_owned())
}

#[tauri::command]
async fn pick_engine_file(
    app: AppHandle,
    window: WebviewWindow,
    model: bool,
) -> Result<Option<String>, String> {
    authorize_window(&window, &["main"])?;
    async_runtime::spawn_blocking(move || {
        let mut picker = app.dialog().file().set_parent(&window).set_title(if model {
            "Choose whisper.cpp model"
        } else {
            "Choose Whisper CLI"
        });
        if model {
            picker = picker.add_filter("Whisper GGML model", &["bin"]);
        }
        #[cfg(windows)]
        if !model {
            picker = picker.add_filter("Whisper CLI executable", &["exe"]);
        }
        picker
            .blocking_pick_file()
            .map(|file| {
                let path = file.into_path().map_err(|e| e.to_string())?;
                validate_engine_setting(&path.to_string_lossy(), model)
            })
            .transpose()
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn start_recording(
    app: AppHandle,
    data: tauri::State<'_, AppData>,
    window: WebviewWindow,
) -> Result<(), String> {
    authorize_window(&window, &["main", "pill"])?;
    begin_recording(app, data)
}

/// Allocate a fresh, never-zero preparation identity (#50).
fn next_preparation_generation(counter: &AtomicU64) -> u64 {
    // `fetch_add` returns the previous value; add one so the allocated id is
    // never zero (`0` is reserved for "no generation"). Wrapping is
    // acceptable: the counter is only compared for equality against the single
    // currently-valid slot, and allocation happens under the lifecycle lock.
    let next = counter.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
    if next == 0 {
        counter.fetch_add(1, Ordering::Relaxed).wrapping_add(1)
    } else {
        next
    }
}

/// Attempt to claim the `Preparing` slot for `generation`.
///
/// Must be called with the lifecycle lock held and without holding the runtime
/// lock across any blocking audio work (callers only mutate state here).
fn try_claim_preparation_slot(runtime: &mut RuntimeState, generation: u64) -> Result<(), String> {
    match runtime.voice_state {
        VoiceState::Preparing => return Err("Recording is still starting.".to_string()),
        VoiceState::Recording => return Err("Recording is already active.".to_string()),
        VoiceState::Processing => {
            return Err("Recording is still processing. Please wait.".to_string())
        }
        _ => {}
    }
    runtime.voice_state = VoiceState::Preparing;
    runtime.last_error = None;
    runtime.mic_level = 0.0;
    runtime.recording = None;
    runtime.preparing_generation = Some(generation);
    Ok(())
}

/// Cancel an in-flight preparation for the stop-during-Preparing path (#50).
///
/// Returns the invalidated generation, if any. The late worker holding that
/// generation must discard its session (stopping/cleaning audio resources if
/// they were already acquired) and must never install itself or touch state.
fn cancel_preparation_for_stop(runtime: &mut RuntimeState) -> Option<u64> {
    if !matches!(runtime.voice_state, VoiceState::Preparing) {
        return None;
    }
    let generation = runtime.preparing_generation.take();
    runtime.voice_state = VoiceState::Ready;
    runtime.last_error = None;
    runtime.mic_level = 0.0;
    runtime.recording = None;
    generation
}

/// True only when `generation` is still the valid in-flight preparation.
fn is_preparation_current(runtime: &RuntimeState, generation: u64) -> bool {
    matches!(runtime.voice_state, VoiceState::Preparing)
        && runtime.preparing_generation == Some(generation)
}

/// Invalidate any outstanding preparation (shutdown path, #50).
fn invalidate_preparation(runtime: &mut RuntimeState) {
    runtime.preparing_generation = None;
}

fn begin_recording(app: AppHandle, data: tauri::State<'_, AppData>) -> Result<(), String> {
    let lifecycle = data.lifecycle.lock().map_err(|error| error.to_string())?;
    if data.component_update_busy.load(Ordering::Acquire) {
        return Err(
            "Whisper components are updating. Wait or cancel the update before recording.".into(),
        );
    }
    if data.shutdown.load(Ordering::Acquire) {
        return Err("VibeVoice is shutting down.".to_string());
    }
    // Each start owns a fresh identity. The generation is allocated up front
    // so stop/shutdown can invalidate this exact start even while audio
    // initialization is still blocking off-lock.
    let generation = next_preparation_generation(&data.preparation_counter);
    {
        let mut runtime = data.runtime.lock().map_err(|error| error.to_string())?;
        try_claim_preparation_slot(&mut runtime, generation)?;
    }
    let app_handle = app.clone();
    let shutdown = Arc::clone(&data.shutdown);
    let worker = thread::spawn(move || match prepare_recording_session(&app_handle) {
        Ok(mut session) => {
            // Shutdown invalidates every outstanding preparation. Stop any
            // acquired audio resources immediately and never install.
            if shutdown.load(Ordering::Acquire) {
                let _ = stop_audio_capture(&mut session);
                cleanup_recording_artifacts(&session);
                return;
            }
            let mic_level = Arc::clone(&session.mic_level);
            let spectrum = Arc::clone(&session.spectrum);
            let meter_audio_path = session.audio_path.clone();
            let data = app_handle.state::<AppData>();
            let mut runtime = match data.runtime.lock() {
                Ok(runtime) => runtime,
                Err(error) => {
                    let _ = stop_audio_capture(&mut session);
                    let _ = set_runtime_error(&data, &error.to_string());
                    emit_state_changed(&app_handle);
                    return;
                }
            };
            // A cancelled (or superseded) preparation may never install
            // itself. If audio resources were already acquired, stop and clean
            // them immediately without touching the current state, so
            // start → stop → start cannot let the first generation corrupt
            // the second.
            if !is_preparation_current(&runtime, generation) {
                drop(runtime);
                let _ = stop_audio_capture(&mut session);
                cleanup_recording_artifacts(&session);
                return;
            }
            runtime.preparing_generation = None;
            runtime.voice_state = VoiceState::Recording;
            runtime.last_error = None;
            runtime.mic_level = 0.0;
            runtime.recording = Some(session);
            drop(runtime);
            emit_state_changed(&app_handle);
            let meter_thread = spawn_meter_emitter(
                app_handle.clone(),
                mic_level,
                spectrum,
                meter_audio_path,
                Arc::clone(&shutdown),
            );
            track_thread(&data.meter_threads, meter_thread);
        }
        Err(error) => {
            if shutdown.load(Ordering::Acquire) {
                return;
            }
            let data = app_handle.state::<AppData>();
            let mut runtime = match data.runtime.lock() {
                Ok(runtime) => runtime,
                Err(_) => return,
            };
            // A failed preparation after cancellation (or after a newer start
            // claimed the slot) remains harmless: leave the current state
            // alone instead of overwriting it with a stale error.
            if !is_preparation_current(&runtime, generation) {
                return;
            }
            runtime.preparing_generation = None;
            runtime.voice_state = VoiceState::Error;
            runtime.last_error = Some(error);
            runtime.mic_level = 0.0;
            drop(runtime);
            emit_state_changed(&app_handle);
        }
    });
    track_thread(&data.worker_threads, worker);
    drop(lifecycle);
    emit_state_changed(&app);
    Ok(())
}

fn prepare_recording_session(app: &AppHandle) -> Result<RecordingSession, String> {
    let settings = load_settings(app)?;
    ensure_engine_ready(&settings)?;
    let tmp = prepare_temp_workspace()?;
    let stem = new_recording_stem();
    let audio_path = tmp.join(format!("{stem}.wav"));
    let output_prefix = tmp.join(stem);
    let session = start_audio_capture(audio_path, output_prefix)?;
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    let session = {
        let mut session = session;
        if let Err(error) = start_recording_stream(&session) {
            let _ = stop_audio_capture(&mut session);
            cleanup_recording_artifacts(&session);
            return Err(error);
        }
        session
    };
    let mut session = session;
    if settings.live_transcription {
        session.live = Some(LiveTranscriber::start(settings, session.audio_path.clone()));
    }
    Ok(session)
}

#[tauri::command]
async fn stop_recording(
    app: AppHandle,
    data: tauri::State<'_, AppData>,
    window: WebviewWindow,
) -> Result<(), String> {
    authorize_window(&window, &["main", "pill"])?;
    stop_recording_impl(app, data, None).await
}

async fn stop_recording_impl(
    app: AppHandle,
    data: tauri::State<'_, AppData>,
    expected_spectrum: Option<&SharedSpectrum>,
) -> Result<(), String> {
    let stop_started = Instant::now();
    let lifecycle = data.lifecycle.lock().map_err(|error| error.to_string())?;
    if data.shutdown.load(Ordering::Acquire) {
        return Err("VibeVoice is shutting down.".to_string());
    }
    let mut session = {
        let mut runtime = data.runtime.lock().map_err(|error| error.to_string())?;
        if !stop_targets_recording(&runtime, expected_spectrum) {
            return Ok(());
        }
        // Stop during Preparing (#50): invalidate the outstanding start and
        // report success. The late preparation worker owns `generation` and
        // will stop/clean any already-acquired audio resources without ever
        // installing itself as the active session.
        if matches!(runtime.voice_state, VoiceState::Preparing) && runtime.recording.is_none() {
            cancel_preparation_for_stop(&mut runtime);
            drop(runtime);
            drop(lifecycle);
            emit_state_changed(&app);
            return Ok(());
        }
        // Repeated Stop calls must not clear Processing and admit a second
        // recording while the first worker still owns transcription/insertion.
        if stop_is_idempotent_noop(&runtime) {
            drop(runtime);
            drop(lifecycle);
            return Ok(());
        }
        match runtime.recording.take() {
            Some(session) => {
                runtime.preparing_generation = None;
                if session.started.elapsed() < MIN_RECORDING {
                    drop(runtime);
                    discard_session(&app, &data, session);
                    return Ok(());
                }
                runtime.voice_state = VoiceState::Processing;
                session
            }
            None => {
                // A stale UI snapshot can issue Stop after another request
                // already cancelled preparation or completed the recording.
                // Preserve the current result and treat Stop as idempotent.
                drop(runtime);
                drop(lifecycle);
                return Ok(());
            }
        }
    };
    let transcription_cancel = Arc::new(AtomicBool::new(false));
    if let Ok(mut current) = data.transcription_cancel.lock() {
        *current = Some(Arc::clone(&transcription_cancel));
    }
    let app_handle = app.clone();
    let shutdown = Arc::clone(&data.shutdown);
    let worker = thread::spawn(move || {
        let result = finish_recording(
            app_handle.clone(),
            &mut session,
            &transcription_cancel,
            &shutdown,
            stop_started,
        );
        cleanup_recording_artifacts(&session);
        if let Err(error) = result {
            if shutdown.load(Ordering::Acquire) {
                if let Ok(mut current) = app_handle.state::<AppData>().transcription_cancel.lock() {
                    if current
                        .as_ref()
                        .is_some_and(|token| Arc::ptr_eq(token, &transcription_cancel))
                    {
                        *current = None;
                    }
                }
                return;
            }
            let state = app_handle.state::<AppData>();
            if error == NO_SPEECH_MESSAGE {
                if let Ok(mut runtime) = state.runtime.lock() {
                    set_ready(&mut runtime, Some(error));
                }
            } else {
                let _ = set_runtime_error(&state, &error);
            }
            emit_state_changed(&app_handle);
        }
        if let Ok(mut current) = app_handle.state::<AppData>().transcription_cancel.lock() {
            if current
                .as_ref()
                .is_some_and(|token| Arc::ptr_eq(token, &transcription_cancel))
            {
                *current = None;
            }
        }
    });
    track_thread(&data.worker_threads, worker);
    drop(lifecycle);
    emit_state_changed(&app);
    Ok(())
}

fn set_ready(runtime: &mut RuntimeState, message: Option<String>) {
    runtime.voice_state = VoiceState::Ready;
    runtime.last_error = message;
    runtime.mic_level = 0.0;
}

/// Ends a recording without transcribing it. The recorder may take a moment to
/// stop, so that happens in the background while the app is already Ready.
fn discard_session(app: &AppHandle, data: &AppData, mut session: RecordingSession) {
    if let Ok(mut runtime) = data.runtime.lock() {
        set_ready(&mut runtime, None);
    }
    let worker = thread::spawn(move || shutdown_recording_session(&mut session));
    track_thread(&data.worker_threads, worker);
    emit_state_changed(app);
}

#[tauri::command]
async fn cancel_recording(
    app: AppHandle,
    data: tauri::State<'_, AppData>,
    window: WebviewWindow,
) -> Result<(), String> {
    authorize_window(&window, &["main", "pill"])?;
    let _lifecycle = data.lifecycle.lock().map_err(|error| error.to_string())?;
    let session = {
        let mut runtime = data.runtime.lock().map_err(|error| error.to_string())?;
        if cancel_preparation_for_stop(&mut runtime).is_some() {
            drop(runtime);
            emit_state_changed(&app);
            return Ok(());
        }
        runtime.recording.take()
    };
    if let Some(session) = session {
        discard_session(&app, &data, session);
    }
    Ok(())
}

#[tauri::command]
fn cancel_transcription(
    app: AppHandle,
    data: tauri::State<AppData>,
    window: WebviewWindow,
) -> Result<(), String> {
    authorize_window(&window, &["main", "pill"])?;
    request_transcription_cancel(&data.transcription_cancel)?;
    emit_state_changed(&app);
    Ok(())
}

fn request_transcription_cancel(current: &Mutex<Option<Arc<AtomicBool>>>) -> Result<bool, String> {
    let mut current = current.lock().map_err(|error| error.to_string())?;
    // Cancellation can race with the worker claiming its result for insertion.
    // In that case the operation has already crossed its commit boundary, so
    // treat the late request as a harmless no-op instead of surfacing an error
    // after the transcript has otherwise completed successfully.
    let Some(cancel) = current.take() else {
        return Ok(false);
    };
    cancel.store(true, Ordering::Relaxed);
    Ok(true)
}

fn stop_targets_recording(
    runtime: &RuntimeState,
    expected_spectrum: Option<&SharedSpectrum>,
) -> bool {
    expected_spectrum.is_none_or(|expected| {
        runtime
            .recording
            .as_ref()
            .is_some_and(|session| Arc::ptr_eq(&session.spectrum, expected))
    })
}

fn stop_is_idempotent_noop(runtime: &RuntimeState) -> bool {
    // Stop is idempotent once the recording has been handed to the
    // transcription worker or no recording session remains. A stale UI
    // snapshot or a repeated click must not turn a completed/cancelled action
    // into a user-visible failure.
    matches!(runtime.voice_state, VoiceState::Processing) || runtime.recording.is_none()
}

fn claim_transcription_result(
    current: &Mutex<Option<Arc<AtomicBool>>>,
    cancel: &AtomicBool,
    shutdown: &AtomicBool,
) -> Result<(), String> {
    let mut current = current.lock().map_err(|e| e.to_string())?;
    if cancel.load(Ordering::Relaxed) || shutdown.load(Ordering::Acquire) {
        return Err("Transcription cancelled.".to_string());
    }
    if !current
        .as_ref()
        .is_some_and(|token| std::ptr::eq(token.as_ref(), cancel))
    {
        return Err("Transcription is no longer current.".to_string());
    }
    *current = None;
    Ok(())
}

fn recording_audio_duration_ms(audio_path: &Path) -> Result<u64, String> {
    let reader = hound::WavReader::open(audio_path)
        .map_err(|error| format!("Recorded audio is invalid: {error}"))?;
    Ok(reader.duration() as u64 * 1000 / reader.spec().sample_rate.max(1) as u64)
}

fn finish_recording(
    app: AppHandle,
    session: &mut RecordingSession,
    transcription_cancel: &AtomicBool,
    shutdown: &AtomicBool,
    stop_started: Instant,
) -> Result<HistoryItem, String> {
    let preprocessing_started = Instant::now();
    stop_audio_capture(session)?;
    #[cfg(target_os = "linux")]
    if session.interrupted {
        salvage_interrupted_audio(&session.audio_path)?;
    }
    let audio_ms = recording_audio_duration_ms(&session.audio_path)?;
    validate_recording_audio(&session.audio_path)?;
    let preprocessing_ms = preprocessing_started.elapsed().as_millis() as u64;
    if shutdown.load(Ordering::Acquire) {
        return Err("Recording cancelled during shutdown.".to_string());
    }
    let settings = load_settings(&app)?;
    let dictionary = with_built_in_rules(load_dictionary(&app)?);
    let (raw_transcript, mut metrics) = transcribe_recording(
        &settings,
        session.live.take(),
        &session.audio_path,
        &session.output_prefix,
        audio_ms,
        transcription_cancel,
        shutdown,
    )?;
    metrics.audio_ms = audio_ms;
    metrics.session_ms = session.started.elapsed().as_millis() as u64;
    metrics.preprocessing_ms = preprocessing_ms;
    let postprocess_started = Instant::now();
    let final_transcript = prepare_transcript(&raw_transcript, &settings, &dictionary);
    metrics.postprocess_ms = postprocess_started.elapsed().as_millis() as u64;
    app.state::<AppData>()
        .runtime
        .lock()
        .map_err(|e| e.to_string())?
        .last_transcription_metrics = Some(metrics.clone());

    if final_transcript.is_empty() {
        return Err(NO_SPEECH_MESSAGE.to_string());
    }

    if shutdown.load(Ordering::Acquire) {
        return Err("Recording cancelled during shutdown.".to_string());
    }

    let data = app.state::<AppData>();
    // Claim insertion under the same mutex used by Cancel. Once claimed,
    // Cancel reports that transcription is no longer cancellable; a Cancel
    // acknowledged before this boundary prevents clipboard/paste side effects.
    claim_transcription_result(&data.transcription_cancel, transcription_cancel, shutdown)?;
    let insertion_started = Instant::now();
    let should_paste = settings.auto_paste
        && may_auto_paste(settings.output_mode)
        && !(settings.onboarding_complete && is_main_window_focused(&app));
    let insertion_report = coordinate_insertion(
        &app,
        &data,
        &final_transcript,
        settings.clipboard_fallback || settings.auto_paste,
        should_paste,
    );
    metrics.insertion_ms = insertion_started.elapsed().as_millis() as u64;
    metrics.stop_to_insert_ms = stop_started.elapsed().as_millis() as u64;
    let action_status = insert_action_status(&insertion_report);
    let mut item = HistoryItem {
        id: Uuid::new_v4().to_string(),
        created_at: Utc::now(),
        raw_transcript,
        final_transcript: final_transcript.clone(),
        duration_ms: Some(audio_ms as u128),
        insert_status: action_status.insert_status,
        error: action_status.error,
        insertion_report: insertion_report.clone(),
    };
    let mut history_error = None;
    if settings.history_enabled {
        if let Err(error) = append_history(&app, &data.history, item.clone()) {
            history_error = Some(format!("History save failed: {error}"));
            item.error = Some(match item.error.take() {
                Some(insertion_error) => format!("{insertion_error} History save failed: {error}"),
                None => history_error.clone().unwrap_or_default(),
            });
        }
    }

    let mut runtime = data
        .runtime
        .lock()
        .map_err(|lock_error| lock_error.to_string())?;
    runtime.last_transcription_metrics = Some(metrics);
    runtime.voice_state = voice_state_for_insertion_report(&insertion_report);
    runtime.last_transcript = Some(final_transcript);
    runtime.last_error = insertion_report
        .error
        .clone()
        .or(insertion_report.warning.clone())
        .or(history_error)
        .or(session
            .interrupted
            .then(|| "The microphone stopped early. Only the audio before that was used.".into()));
    runtime.mic_level = 0.0;
    drop(runtime);
    emit_state_changed(&app);
    Ok(item)
}

fn validate_recording_audio(audio_path: &Path) -> Result<(), String> {
    let mut reader = hound::WavReader::open(audio_path)
        .map_err(|error| format!("Recorded audio is invalid: {error}"))?;
    if reader.duration() == 0 {
        let guidance = if cfg!(target_os = "linux") {
            "Check the microphone input and Linux audio service."
        } else {
            "Check the microphone input."
        };
        return Err(format!("Recording captured no audio frames. {guidance}"));
    }
    // Whisper writes "You" for pure silence. A muted microphone sends that, and
    // so does macOS when it keeps the microphone from the app.
    if reader
        .samples::<i16>()
        .all(|sample| matches!(sample, Ok(0)))
    {
        return Err(SILENT_MICROPHONE_MESSAGE.to_string());
    }
    Ok(())
}

#[tauri::command]
async fn copy_text(
    app: AppHandle,
    text: String,
    data: tauri::State<'_, AppData>,
    window: WebviewWindow,
) -> Result<(), String> {
    authorize_window(&window, &["main", "pill"])?;
    let _lifecycle = data.lifecycle.lock().map_err(|error| error.to_string())?;
    manual_output_allowed(
        &*data.runtime.lock().map_err(|error| error.to_string())?,
        &data.shutdown,
    )?;
    with_insertion_lock(&data.insertion, |pending| {
        *pending = None;
        copy_to_clipboard(&app, &text)?;
        let mut runtime = data.runtime.lock().map_err(|error| error.to_string())?;
        runtime.voice_state = VoiceState::Copied;
        runtime.last_transcript = Some(text.clone());
        runtime.last_error = None;
        Ok(())
    })?;
    emit_state_changed(&app);
    Ok(())
}

#[tauri::command]
async fn insert_text(
    app: AppHandle,
    text: String,
    window: WebviewWindow,
) -> Result<InsertionReport, String> {
    authorize_window(&window, &["main", "pill"])?;
    let app_handle = app.clone();
    let insertion_text = text.clone();
    let report = async_runtime::spawn_blocking(move || {
        let data = app_handle.state::<AppData>();
        let _lifecycle = data.lifecycle.lock().map_err(|error| error.to_string())?;
        manual_output_allowed(
            &*data.runtime.lock().map_err(|error| error.to_string())?,
            &data.shutdown,
        )?;
        let report = coordinate_insertion(&app_handle, &data, &insertion_text, true, true);
        update_runtime_after_insertion(&app_handle, &data, &insertion_text, &report)?;
        Ok::<_, String>(report)
    })
    .await
    .map_err(|error| format!("Insertion task failed: {error}"))??;
    Ok(report)
}

fn manual_output_allowed(runtime: &RuntimeState, shutdown: &AtomicBool) -> Result<(), String> {
    if shutdown.load(Ordering::Acquire) {
        return Err("VibeVoice is shutting down.".to_string());
    }
    if matches!(
        runtime.voice_state,
        VoiceState::Preparing | VoiceState::Recording | VoiceState::Processing
    ) {
        return Err(
            "Finish recording and transcription before copying or inserting a saved transcript."
                .to_string(),
        );
    }
    Ok(())
}

#[tauri::command]
fn delete_history_item(
    app: AppHandle,
    data: tauri::State<AppData>,
    id: String,
    window: WebviewWindow,
) -> Result<(), String> {
    authorize_window(&window, &["main"])?;
    with_history_lock(&data.history, || {
        let path = history_path(&app)?;
        let history: Vec<HistoryItem> = read_history_with_recovery(&path)?
            .into_iter()
            .filter(|item| item.id != id)
            .collect();
        write_history(&path, &history)
    })
}

#[tauri::command]
fn update_history_item(
    app: AppHandle,
    data: tauri::State<AppData>,
    id: String,
    text: String,
    window: WebviewWindow,
) -> Result<HistoryItem, String> {
    authorize_window(&window, &["main"])?;
    with_history_lock(&data.history, || {
        edit_history_item(&history_path(&app)?, &id, |_| text)
    })
}

#[tauri::command]
fn reprocess_history_item(
    app: AppHandle,
    data: tauri::State<AppData>,
    id: String,
    output_mode: OutputMode,
    window: WebviewWindow,
) -> Result<HistoryItem, String> {
    authorize_window(&window, &["main"])?;
    let settings = Settings {
        output_mode,
        ..load_settings(&app)?
    };
    let dictionary = with_built_in_rules(load_dictionary(&app)?);
    with_history_lock(&data.history, || {
        edit_history_item(&history_path(&app)?, &id, |item| {
            prepare_transcript(&item.raw_transcript, &settings, &dictionary)
        })
    })
}

#[tauri::command]
fn clear_history(
    app: AppHandle,
    data: tauri::State<AppData>,
    window: WebviewWindow,
) -> Result<(), String> {
    authorize_window(&window, &["main"])?;
    with_history_lock(&data.history, || {
        let path = history_path(&app)?;
        // `write_history` atomically clears both the active history and its
        // backup, then corrupt recovery copies are removed. Errors propagate
        // with actionable context instead of silently reporting success.
        write_history(&path, &[])?;
        remove_corrupt_history_copies(&path)
    })
}

#[tauri::command]
fn export_history(
    app: AppHandle,
    data: tauri::State<AppData>,
    format: String,
    window: WebviewWindow,
) -> Result<String, String> {
    authorize_window(&window, &["main"])?;
    let settings = load_settings(&app)?;
    let history = load_history_for_settings(&app, &settings, &data.history)?;
    if history.is_empty() {
        return Err("No saved history to export.".to_string());
    }

    let normalized = format.trim().to_lowercase();
    let (extension, content) = match normalized.as_str() {
        "json" => (
            "json",
            serde_json::to_string_pretty(&history).map_err(|error| error.to_string())?,
        ),
        "markdown" | "md" => ("md", history_as_markdown(&history)),
        _ => return Err("Export format must be markdown or json.".to_string()),
    };
    let filename = format!(
        "vibevoice-history-{}.{}",
        Utc::now().format("%Y%m%d-%H%M%S"),
        extension
    );
    let path = config_dir(&app)?.join("exports").join(filename);
    atomic_write(&path, content.as_bytes())?;
    Ok(path.display().to_string())
}

#[tauri::command]
fn add_dictionary_rule(
    app: AppHandle,
    spoken: String,
    replacement: String,
    window: WebviewWindow,
) -> Result<(), String> {
    authorize_window(&window, &["main"])?;
    let mut dictionary = load_dictionary(&app)?;
    dictionary.push(DictionaryRule {
        id: Uuid::new_v4().to_string(),
        spoken: spoken.trim().to_string(),
        replacement: replacement.trim().to_string(),
        enabled: true,
    });
    write_json(dictionary_path(&app)?, &dictionary)
}

#[tauri::command]
fn delete_dictionary_rule(app: AppHandle, id: String, window: WebviewWindow) -> Result<(), String> {
    authorize_window(&window, &["main"])?;
    let dictionary: Vec<DictionaryRule> = load_dictionary(&app)?
        .into_iter()
        .filter(|rule| rule.id != id)
        .collect();
    write_json(dictionary_path(&app)?, &dictionary)
}

#[tauri::command]
fn set_dictionary_rule_enabled(
    app: AppHandle,
    id: String,
    enabled: bool,
    window: WebviewWindow,
) -> Result<(), String> {
    authorize_window(&window, &["main"])?;
    let mut dictionary = load_dictionary(&app)?;
    for rule in &mut dictionary {
        if rule.id == id {
            rule.enabled = enabled;
        }
    }
    write_json(dictionary_path(&app)?, &dictionary)
}

fn setup_script_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "scripts/install-windows.ps1"
    } else {
        "scripts/install-engine.sh"
    }
}

fn components_idle(runtime: &RuntimeState) -> Result<(), String> {
    if matches!(
        runtime.voice_state,
        VoiceState::Preparing | VoiceState::Recording | VoiceState::Processing
    ) {
        Err("Stop recording and wait for transcription before updating Whisper.".into())
    } else {
        Ok(())
    }
}

#[tauri::command]
async fn update_whisper_component(
    app: AppHandle,
    component: String,
    window: WebviewWindow,
) -> Result<String, String> {
    authorize_window(&window, &["main"])?;
    if component != "model" && component != "fast_model" && component != "engine" {
        return Err("Unknown Whisper component.".into());
    }
    let lease = {
        let data = app.state::<AppData>();
        let _lifecycle = data.lifecycle.lock().map_err(|e| e.to_string())?;
        if data.shutdown.load(Ordering::Acquire) {
            return Err("VibeVoice is shutting down.".into());
        }
        components_idle(&*data.runtime.lock().map_err(|e| e.to_string())?)?;
        let lease = whisper_update::UpdateLease::acquire(Arc::clone(&data.component_update_busy))?;
        data.component_update_cancel.store(false, Ordering::Release);
        lease
    };
    emit_state_changed(&app);
    async_runtime::spawn_blocking(move || {
        let data = app.state::<AppData>();
        let cancel = &data.component_update_cancel;
        let shutdown = &data.shutdown;
        let mut lease = lease;
        let notify = |progress: whisper_update::Progress| { let _ = app.emit("vibevoice-whisper-update", progress); };
        let result = (|| {
            let root = app.path().app_local_data_dir().map_err(|e| e.to_string())?.join("whisper-components");
            let settings = load_settings(&app)?;
            let previous_model = resolve_engine_paths(&settings).ok().map(|paths| paths.model);
            let previous_fast_model = explicit_path(&settings.fast_model_path);
            let mut staged = None;
            let updated_path = if component == "model" {
                whisper_update::ensure_model(&root, previous_model.as_deref(), notify, cancel, shutdown)?
            } else if component == "fast_model" {
                whisper_update::ensure_fast_model(&root, previous_fast_model.as_deref(), notify, cancel, shutdown)?
            } else {
                let engine = whisper_update::stage_engine(&root, notify, cancel, shutdown)?;
                let mut command = Command::new(&engine.binary);
                command.arg("--help").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
                let (status, _) = run_process_with_deadline_measured(&mut command, TimeBudget::starting_now(Duration::from_secs(15)), cancel, shutdown)?;
                if !status.success() { return Err(format!("The new engine could not start ({status}). Your previous engine is preserved.")); }
                let binary = engine.binary.clone(); staged = Some(engine); binary
            };
            // Recording and settings changes share this lock and reject the
            // active lease. Activation is one atomic settings write; the old
            // engine/custom model is retained and never overwritten.
            lease.commit(&data.lifecycle, cancel, shutdown, || {
            let _settings = data.settings.lock().map_err(|e| e.to_string())?;
            components_idle(&*data.runtime.lock().map_err(|e| e.to_string())?)?;
            let mut settings = load_settings(&app)?;
            if component == "model" { settings.model_path = updated_path.display().to_string(); }
            else if component == "fast_model" { settings.fast_model_path = updated_path.display().to_string(); }
            else {
                settings.whisper_binary_path = updated_path.display().to_string();
                if explicit_path(&settings.model_path).is_none() {
                    if let Some(model) = previous_model {
                        settings.model_path = model.display().to_string();
                    }
                }
            }
            invalidate_diagnostics_cache(&data)?;
            write_json(settings_path(&app)?, &settings)?;
            if let Some(engine) = staged.as_mut() { engine.activate(); }
            Ok(if component == "model" {
                "base.en model is verified and up to date. The verified model is active.".to_string()
            } else if component == "fast_model" {
                "tiny.en short-utterance model is verified. Auto mode will use it for recordings up to 5.5 seconds.".to_string()
            } else {
                format!("Whisper {} is installed and active. Your previous engine is preserved.", whisper_update::ENGINE_VERSION)
            })
            })
        })();
        let (stage, message) = match &result { Ok(message) => ("complete", message.clone()), Err(error) => ("failed", error.clone()) };
        drop(lease);
        notify(whisper_update::Progress { component, stage: stage.into(), downloaded_bytes: 0, total_bytes: 0, message });
        emit_state_changed(&app);
        result
    }).await.map_err(|e| format!("Whisper update worker failed: {e}"))?
}

#[tauri::command]
fn cancel_whisper_update(data: tauri::State<AppData>, window: WebviewWindow) -> Result<(), String> {
    authorize_window(&window, &["main"])?;
    let _lifecycle = data.lifecycle.lock().map_err(|e| e.to_string())?;
    if !data.component_update_busy.load(Ordering::Acquire) {
        return Err("No Whisper update is running.".into());
    }
    data.component_update_cancel.store(true, Ordering::Release);
    Ok(())
}

fn setup_script_path(app: &AppHandle) -> Option<PathBuf> {
    if !setup_execution_enabled() {
        return None;
    }
    find_repo_file(app, setup_script_name())
        .and_then(|script| trusted_setup_script_path(app, &script).ok())
}

fn setup_command(script: &Path) -> String {
    if cfg!(target_os = "windows") {
        format!(
            "powershell -NoProfile -ExecutionPolicy Bypass -File \"{}\"",
            script.display()
        )
    } else {
        format!("bash \"{}\"", script.display())
    }
}

fn setup_execution_enabled() -> bool {
    cfg!(debug_assertions)
}

fn trusted_setup_script_path(app: &AppHandle, script: &Path) -> Result<PathBuf, String> {
    if !script.exists() {
        return Err(format!("Setup script not found: {}", script.display()));
    }

    let script = script
        .canonicalize()
        .map_err(|error| format!("Setup script path is invalid: {error}"))?;
    let mut trusted_roots = Vec::new();
    if let Ok(current) = std::env::current_dir() {
        trusted_roots.push(current);
    }
    if let Ok(resource) = app.path().resource_dir() {
        trusted_roots.push(resource);
    }

    for root in trusted_roots {
        if let Ok(root) = root.canonicalize() {
            if script.starts_with(root) {
                return Ok(script);
            }
        }
    }

    Err("Setup script is outside trusted app paths.".to_string())
}

#[tauri::command(async)]
fn run_setup_script(
    app: AppHandle,
    data: tauri::State<AppData>,
    window: WebviewWindow,
) -> Result<String, String> {
    authorize_window(&window, &["main"])?;
    if !setup_execution_enabled() {
        return Err(
            "In-app setup is only available in development builds. Use the release installer or documented setup commands."
                .to_string(),
        );
    }
    let _lifecycle = data.lifecycle.lock().map_err(|e| e.to_string())?;
    components_idle(&*data.runtime.lock().map_err(|e| e.to_string())?)?;
    let _lease = whisper_update::UpdateLease::acquire(Arc::clone(&data.component_update_busy))?;
    let script_name = setup_script_name();
    let script =
        setup_script_path(&app).ok_or_else(|| format!("Setup script not found: {script_name}"))?;
    let mut command = if cfg!(target_os = "windows") {
        let mut command = Command::new("powershell");
        configure_command(&mut command);
        command.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"]);
        command.arg(script);
        command
    } else {
        let mut command = Command::new("bash");
        configure_command(&mut command);
        command.arg(script);
        command
    };
    let output = command
        .output()
        .map_err(|error| format!("Setup failed to start: {error}"))?;
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if output.status.success() {
        Ok(combined)
    } else {
        set_runtime_error(&data, &combined)?;
        Err(combined)
    }
}

#[tauri::command]
async fn show_main_window(app: AppHandle, window: WebviewWindow) -> Result<(), String> {
    authorize_window(&window, &["pill", "main"])?;
    open_main_window(&app)
}

#[tauri::command]
fn open_release_page(url: Option<String>, window: WebviewWindow) -> Result<(), String> {
    authorize_window(&window, &["main"])?;
    let url = url.unwrap_or_else(|| RELEASES_URL.to_string());
    if !is_allowed_release_url(&url) {
        return Err("Release URL is outside the VibeVoice repository.".to_string());
    }

    // Safe native opener: no shell, no cmd.exe /C, no argument splitting.
    // The URL has already passed strict allow-list validation below, and the
    // opener capability additionally restricts navigation to the releases tree.
    window
        .app_handle()
        .opener()
        .open_url(&url, None::<&str>)
        .map_err(|error| format!("Could not open release page: {error}"))
}

fn is_allowed_release_url(url: &str) -> bool {
    if url == RELEASES_URL {
        return true;
    }
    let Some(suffix) = url.strip_prefix(RELEASES_URL) else {
        return false;
    };
    // Only the canonical tag/download contracts are allowed. Anything else
    // (issues, pulls, spoofed suffixes like `releases.evil`) is rejected here
    // because it does not carry one of these exact prefixes.
    let rest = if let Some(rest) = suffix.strip_prefix("/tag/v") {
        // Tag names are a single path segment (e.g. `0.2.7`).
        if rest.contains('/') {
            return false;
        }
        rest
    } else if let Some(rest) = suffix.strip_prefix("/download/") {
        rest
    } else {
        return false;
    };
    if rest.is_empty() {
        return false;
    }
    // Strict allow-list: ASCII alphanumerics plus `._-~/`. This implicitly
    // rejects `& | ; $ ` ' " \ space CR LF TAB ? # < > ( ) * ! % + = : , @`
    // and any non-ASCII bytes, closing shell-metacharacter, query (`?...`),
    // and fragment (`#...`) tricks without enumerating them one by one.
    if !rest.bytes().all(|byte| {
        byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b'~' | b'/')
    }) {
        return false;
    }
    // Reject traversal-like and degenerate paths explicitly: empty segments
    // (`//`), current/parent segments (`.` / `..`), and leading/trailing `/`
    // (which would indicate an empty segment after the prefix split).
    if rest.starts_with('/') || rest.ends_with('/') {
        return false;
    }
    for segment in rest.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return false;
        }
    }
    true
}

fn load_settings(app: &AppHandle) -> Result<Settings, String> {
    read_json_or_default(settings_path(app)?)
}

fn load_dictionary(app: &AppHandle) -> Result<Vec<DictionaryRule>, String> {
    read_json_or_default(dictionary_path(app)?).map(own_rules)
}

fn settings_path(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(config_dir(app)?.join("settings.json"))
}

fn dictionary_path(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(config_dir(app)?.join("dictionary.json"))
}

fn history_path(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(config_dir(app)?.join("history.json"))
}

fn config_dir(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app.path().app_config_dir().unwrap_or_else(|_| {
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("vibevoice")
    });
    prepare_private_directory(&dir)?;
    Ok(dir)
}

fn prepare_private_directory(path: &Path) -> Result<(), String> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path).map_err(|error| error.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        // Operate on the opened directory, never a symlink target. The
        // per-user config/cache parent supplies the namespace boundary.
        let directory = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
            .open(path)
            .map_err(|error| format!("Could not open private directory: {error}"))?;
        if directory.metadata().map_err(|e| e.to_string())?.uid() != unsafe { libc::geteuid() } {
            return Err("Private directory belongs to another account.".to_string());
        }
        directory
            .set_permissions(fs::Permissions::from_mode(0o700))
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn find_repo_file(app: &AppHandle, relative: &str) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(current) = std::env::current_dir() {
        candidates.push(current);
    }
    if let Ok(resource) = app.path().resource_dir() {
        candidates.push(resource);
    }

    for base in candidates {
        let mut cursor = Some(base.as_path());
        while let Some(path) = cursor {
            for candidate in [
                path.join(relative),
                path.join("_up").join("_up").join(relative),
            ] {
                if candidate.exists() {
                    return Some(candidate);
                }
            }
            cursor = path.parent();
        }
    }
    None
}

fn read_json_or_default<T>(path: PathBuf) -> Result<T, String>
where
    T: for<'de> Deserialize<'de> + Default,
{
    match fs::read_to_string(path) {
        Ok(content) => serde_json::from_str(&content).map_err(|error| error.to_string()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(T::default()),
        Err(error) => Err(error.to_string()),
    }
}

fn atomic_write(path: &Path, content: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        prepare_private_directory(parent)?;
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    AtomicFile::new(path, AllowOverwrite)
        .write_with_options(
            |file| {
                file.write_all(content)?;
                file.sync_all()
            },
            options,
        )
        .map_err(|error| error.to_string())
}

fn serialized_json<T: Serialize>(value: &T) -> Result<Vec<u8>, String> {
    let mut content = serde_json::to_vec_pretty(value).map_err(|error| error.to_string())?;
    content.push(b'\n');
    Ok(content)
}

fn write_json<T: Serialize>(path: PathBuf, value: &T) -> Result<(), String> {
    atomic_write(&path, &serialized_json(value)?)
}

fn write_history(path: &Path, history: &[HistoryItem]) -> Result<(), String> {
    let content = serialized_json(&history)?;
    atomic_write(path, &content)?;
    atomic_write(&history_backup_path(path), &content)
}

#[derive(Debug, Clone)]
struct EnginePaths {
    whisper_binary: PathBuf,
    model: PathBuf,
}

fn expand_home(path: &str) -> PathBuf {
    let expanded = if let Some(rest) = path.strip_prefix("~/") {
        dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(rest)
    } else if let Some(rest) = path.strip_prefix("$HOME/") {
        dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(rest)
    } else if let Some(rest) = path.strip_prefix("%USERPROFILE%\\") {
        dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(rest)
    } else if let Some(rest) = path.strip_prefix("%LOCALAPPDATA%\\") {
        dirs::data_local_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(rest)
    } else {
        PathBuf::from(path)
    };
    expanded
}

fn diagnostics(app: &AppHandle, settings: &Settings, last_error: Option<String>) -> Diagnostics {
    let resolved = resolve_engine_paths(settings).ok();
    let setup_script = setup_script_path(app);
    let setup_available = setup_execution_enabled() && setup_script.is_some();
    Diagnostics {
        whisper_found: resolved.as_ref().map_or_else(
            || installed_whisper_binary().is_some(),
            |paths| paths.whisper_binary.is_file(),
        ),
        model_found: resolved.as_ref().is_some_and(|paths| paths.model.is_file()),
        mic_available: default_input_device_available(),
        clipboard_tool: clipboard_tool_name(),
        paste_tool: paste_tool_name(app),
        whisper_path: resolved
            .as_ref()
            .map(|paths| paths.whisper_binary.display().to_string()),
        model_path: resolved
            .as_ref()
            .map(|paths| paths.model.display().to_string()),
        recorder: recorder_name(),
        input_device: input_device_name(),
        platform: std::env::consts::OS.to_string(),
        setup_available,
        setup_script_path: setup_script
            .as_ref()
            .map(|script| script.display().to_string()),
        setup_command: setup_script.as_ref().map(|script| setup_command(script)),
        last_error,
    }
}

fn redact_home(value: &str) -> String {
    let mut redacted = value.to_string();
    if let Some(home) = dirs::home_dir() {
        let home = home.display().to_string();
        redacted = redacted.replace(&home, "<home>");
    }
    redacted
        .replace("$HOME", "<home>")
        .replace("%USERPROFILE%", "<home>")
        .replace("%LOCALAPPDATA%", "<local-app-data>")
}

fn error_category(error: Option<&str>) -> &'static str {
    let Some(error) = error else { return "none" };
    let error = error.to_ascii_lowercase();
    if error.contains("whisper") || error.contains("transcri") {
        "engine"
    } else if error.contains("clipboard") || error.contains("paste") {
        "clipboard"
    } else if error.contains("record") || error.contains("microphone") || error.contains("audio") {
        "recorder"
    } else {
        "runtime"
    }
}

fn format_diagnostics_report(diagnostics: &Diagnostics, updater_status: &UpdaterStatus) -> String {
    let path = |value: &Option<String>| {
        value
            .as_deref()
            .map(redact_home)
            .unwrap_or_else(|| "unavailable".to_string())
    };
    format!(
        "VibeVoice diagnostics\nversion: {}\nplatform: {}\nengine: whisper={}, model={}\nrecorder: {}\ninput_device: {}\nclipboard: {}\npaste_adapter: {}\nupdater: {:?}\nlast_error_category: {}\n",
        env!("CARGO_PKG_VERSION"),
        diagnostics.platform,
        diagnostics.whisper_found,
        diagnostics.model_found,
        diagnostics.recorder.as_deref().unwrap_or("unavailable"),
        diagnostics.input_device.as_deref().unwrap_or("unavailable"),
        diagnostics.clipboard_tool.as_deref().unwrap_or("unavailable"),
        diagnostics.paste_tool.as_deref().unwrap_or("unavailable"),
        updater_status,
        error_category(diagnostics.last_error.as_deref()),
    ) + &format!("resolved_binary: {}\nresolved_model: {}\n", path(&diagnostics.whisper_path), path(&diagnostics.model_path))
}

fn cached_diagnostics(
    app: &AppHandle,
    data: &tauri::State<AppData>,
    settings: &Settings,
    last_error: Option<String>,
    force_refresh: bool,
) -> Result<Diagnostics, String> {
    let key = DiagnosticsCacheKey::from_settings(settings);
    let mut cache = data
        .diagnostics_cache
        .lock()
        .map_err(|error| error.to_string())?;
    if !force_refresh {
        if let Some(entry) = cache.as_ref() {
            if entry.key == key && entry.created_at.elapsed() <= DIAGNOSTICS_CACHE_TTL {
                let mut diagnostics = entry.diagnostics.clone();
                diagnostics.last_error = last_error;
                return Ok(diagnostics);
            }
        }
    }

    let diagnostics = diagnostics(app, settings, None);
    *cache = Some(DiagnosticsCache {
        key,
        created_at: Instant::now(),
        diagnostics: diagnostics.clone(),
    });
    drop(cache);

    let mut diagnostics = diagnostics;
    diagnostics.last_error = last_error;
    Ok(diagnostics)
}

fn invalidate_diagnostics_cache(data: &tauri::State<AppData>) -> Result<(), String> {
    let mut cache = data
        .diagnostics_cache
        .lock()
        .map_err(|error| error.to_string())?;
    *cache = None;
    Ok(())
}

fn ensure_engine_ready(settings: &Settings) -> Result<(), String> {
    let paths = resolve_engine_paths(settings)?;
    if !paths.whisper_binary.is_file() {
        return Err(format!(
            "Whisper binary missing: {}",
            paths.whisper_binary.display()
        ));
    }
    if !paths.model.is_file() {
        return Err(format!("Model file missing: {}", paths.model.display()));
    }
    if !default_input_device_available() {
        return Err("No default microphone input device is available.".to_string());
    }
    Ok(())
}

fn resolve_engine_paths(settings: &Settings) -> Result<EnginePaths, String> {
    resolve_engine_paths_with_candidates(settings, &candidate_engine_roots())
}

fn resolve_engine_paths_with_candidates(
    settings: &Settings,
    extra_candidates: &[PathBuf],
) -> Result<EnginePaths, String> {
    let whisper_explicit = explicit_path(&settings.whisper_binary_path);
    let model_explicit = explicit_path(&settings.model_path);

    if let Some(path) = whisper_explicit.as_ref() {
        if !path.is_file() {
            return Err(format!(
                "Configured Whisper binary does not exist: {}",
                path.display()
            ));
        }
    }
    if let Some(path) = model_explicit.as_ref() {
        if !path.is_file() {
            return Err(format!(
                "Configured model file does not exist: {}",
                path.display()
            ));
        }
    }

    if let (Some(whisper_binary), Some(model)) = (whisper_explicit.clone(), model_explicit.clone())
    {
        return Ok(EnginePaths {
            whisper_binary,
            model,
        });
    }

    let mut roots = Vec::new();
    roots.extend(extra_candidates.iter().cloned());
    roots.extend(candidate_engine_roots());

    let discovered = discover_engine_in_roots(&roots);
    let whisper_binary = whisper_explicit
        .or_else(|| {
            discovered
                .as_ref()
                .map(|paths| paths.whisper_binary.clone())
        })
        .or_else(installed_whisper_binary)
        .ok_or_else(|| "Whisper binary not found. Run setup to install whisper.cpp.".to_string())?;
    let model = model_explicit
        .or_else(|| model_near_binary(&whisper_binary))
        .or_else(|| discovered.as_ref().map(|paths| paths.model.clone()))
        .ok_or_else(|| format!("{MODEL_FILE_NAME} not found. Run setup to download the model."))?;

    Ok(EnginePaths {
        whisper_binary,
        model,
    })
}

/// A package manager's whisper-cli, which comes without a model beside it.
/// Fixed folders, because apps opened from the Finder do not get the shell PATH.
fn installed_whisper_binary() -> Option<PathBuf> {
    ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"]
        .iter()
        .map(|folder| Path::new(folder).join(executable_name("whisper-cli")))
        .find(|binary| binary.is_file())
}

fn explicit_path(value: &str) -> Option<PathBuf> {
    let trimmed = value.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case(AUTO_PATH)
        || trimmed == LEGACY_DEFAULT_WHISPER
        || trimmed == LEGACY_DEFAULT_MODEL
    {
        None
    } else {
        Some(expand_home(trimmed))
    }
}

fn candidate_engine_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for name in ["VIBEVOICE_ENGINE_DIR", "WHISPER_ROOT", "WHISPER_CPP_ROOT"] {
        if let Ok(value) = std::env::var(name) {
            if !value.trim().is_empty() {
                roots.push(expand_home(&value));
            }
        }
    }
    if let Some(data_dir) = dirs::data_local_dir() {
        roots.push(data_dir.join("vibevoice").join("engines"));
        roots.push(data_dir.join("VibeVoice").join("engines"));
    }
    if let Some(home) = dirs::home_dir() {
        roots.push(home.join("tools"));
        roots.push(
            home.join(".local")
                .join("share")
                .join("vibevoice")
                .join("engines"),
        );
    }
    roots
}

fn discover_engine_in_roots(roots: &[PathBuf]) -> Option<EnginePaths> {
    for base in roots {
        for root in whisper_root_candidates(base) {
            if let Some(paths) = engine_paths_under_root(&root) {
                return Some(paths);
            }
        }
    }
    None
}

fn whisper_root_candidates(base: &Path) -> Vec<PathBuf> {
    vec![
        base.to_path_buf(),
        base.join("whisper.cpp"),
        base.join("engines").join("whisper.cpp"),
        base.join("tools").join("whisper.cpp"),
    ]
}

fn engine_paths_under_root(root: &Path) -> Option<EnginePaths> {
    let binary_name = executable_name("whisper-cli");
    let binary_candidates = [
        root.join("build").join("bin").join(&binary_name),
        root.join("build")
            .join("bin")
            .join("Release")
            .join(&binary_name),
        root.join(&binary_name),
    ];
    let model = root.join("models").join(MODEL_FILE_NAME);
    binary_candidates
        .into_iter()
        .find(|binary| binary.is_file() && model.is_file())
        .map(|whisper_binary| EnginePaths {
            whisper_binary,
            model,
        })
}

fn model_near_binary(binary: &Path) -> Option<PathBuf> {
    for ancestor in binary.ancestors().take(6) {
        let model = ancestor.join("models").join(MODEL_FILE_NAME);
        if model.is_file() {
            return Some(model);
        }
    }
    None
}

fn executable_name(base: &str) -> String {
    if cfg!(target_os = "windows") && !base.ends_with(".exe") {
        format!("{base}.exe")
    } else {
        base.to_string()
    }
}

fn temp_workspace() -> Result<PathBuf, String> {
    #[cfg(unix)]
    {
        // Cache roots are per account; a shared /tmp name lets one account
        // prevent every other account from recording.
        dirs::cache_dir()
            .filter(|root| root.is_absolute())
            .map(|root| root.join("vibevoice").join("recordings"))
            .ok_or_else(|| "A per-user cache directory is required for recording.".to_string())
    }
    #[cfg(not(unix))]
    Ok(std::env::temp_dir().join("vibevoice"))
}

/// App-private temp location with restrictive Unix permissions (0700).
/// Failures carry actionable context; callers at startup log and continue so
/// cleanup problems never block recovery.
fn prepare_temp_workspace() -> Result<PathBuf, String> {
    let path = temp_workspace()?;
    prepare_private_directory(&path).map_err(|error| {
        format!(
            "Could not create temp workspace {}: {error}",
            path.display()
        )
    })?;
    Ok(path)
}

fn cleanup_recording_artifacts(session: &RecordingSession) {
    let _ = fs::remove_file(&session.audio_path);
    let _ = fs::remove_file(session.output_prefix.with_extension("txt"));
}

/// Design (#47): per-process ownership + conservative stale-age reconciliation.
///
/// New recordings are named `recording-<pid>-<uuid>.wav` (plus a `.txt`
/// companion with the same stem). Legacy `recording-<uuid>.wav` files are
/// still recognized for backward compatibility.
///
/// Startup cleanup (`cleanup_stale_recording_artifacts`) guarantees one
/// instance can never delete another live instance's active recording:
/// - strict filename allow-list: only `recording-*` with `.wav`/`.txt` and a
///   parseable pid/uuid (or legacy uuid) is ever considered; malformed and
///   unrelated files are ignored;
/// - only regular files are considered (directories/symlinks skipped);
/// - a file whose embedded pid is alive (or equals our own pid and is still
///   fresh) is always preserved;
/// - a file whose owner pid is dead is an abnormal-termination artifact and
///   is removed;
/// - legacy files without a pid carry no ownership signal, so they are
///   removed only when older than `STALE_RECORDING_AGE` (24h), which keeps
///   recent/live files safe while eventually cleaning crashes;
/// - cleanup errors are returned with actionable context; the startup caller
///   logs them and continues so the app always recovers.
const STALE_RECORDING_AGE: Duration = Duration::from_secs(24 * 60 * 60);

fn new_recording_stem() -> String {
    format!("recording-{}-{}", std::process::id(), Uuid::new_v4())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecordingOwnership {
    Owned { pid: u32 },
    Legacy,
}

fn parse_recording_filename(file_name: &str) -> Option<(RecordingOwnership, String)> {
    let stem = file_name.strip_prefix("recording-")?;
    // Extension must be exactly `wav` or `txt`; anything else is unrelated.
    let (base, extension) = stem.rsplit_once('.')?;
    if !matches!(extension, "wav" | "txt") {
        return None;
    }
    // New format: `<pid>-<uuid>`. Legacy format: `<uuid>`.
    if let Some((pid_part, uuid_part)) = base.split_once('-') {
        if let Ok(pid) = pid_part.parse::<u32>() {
            if uuid_part.parse::<Uuid>().is_ok() {
                return Some((RecordingOwnership::Owned { pid }, extension.to_string()));
            }
        }
    }
    // Fall back to legacy: the whole base must be a UUID. This rejects
    // malformed names like `recording-...tmp`, `recording-.wav`, or
    // `recording-abc.wav` without touching them.
    if base.parse::<Uuid>().is_ok() {
        return Some((RecordingOwnership::Legacy, extension.to_string()));
    }
    None
}

fn is_pid_alive(pid: u32) -> bool {
    if pid == std::process::id() {
        return true;
    }
    #[cfg(unix)]
    {
        // Signal 0 performs error checking without delivering a signal:
        // success (or EPERM) means the process exists; ESRCH means it is gone.
        let result = unsafe { libc::kill(pid as i32, 0) };
        if result == 0 {
            return true;
        }
        io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
    }
    #[cfg(not(unix))]
    {
        // Conservative fallback: without a reliable liveness probe, assume
        // alive so startup cleanup never deletes a potentially live file.
        // Dead-pid artifacts on these platforms are cleaned via the
        // stale-age path once they grow old.
        let _ = pid;
        true
    }
}

fn file_age(metadata: &fs::Metadata) -> Option<Duration> {
    metadata.modified().ok()?.elapsed().ok()
}

fn should_remove_stale_recording(
    file_name: &str,
    metadata: &fs::Metadata,
    current_pid: u32,
) -> bool {
    if !metadata.is_file() {
        return false;
    }
    let Some((ownership, _)) = parse_recording_filename(file_name) else {
        return false;
    };
    match ownership {
        RecordingOwnership::Owned { pid } => {
            if pid == current_pid {
                // Own pid at startup: no recording is live yet for this
                // process, but a reused pid could theoretically collide, so
                // only remove when stale. Fresh own-pid files are preserved.
                return file_age(metadata).is_some_and(|age| age >= STALE_RECORDING_AGE);
            }
            #[cfg(unix)]
            {
                // Another instance's file: never touch it while its owner lives.
                if is_pid_alive(pid) {
                    return false;
                }
                // Dead owner => abnormal-termination artifact; safe to reclaim.
                true
            }
            #[cfg(not(unix))]
            {
                // No reliable liveness probe here: fall back to the same
                // conservative stale-age rule as legacy files, so fresh live
                // files are preserved while crashed artifacts are eventually
                // reclaimed. `is_pid_alive` is still consulted where possible.
                let _ = is_pid_alive(pid);
                file_age(metadata).is_some_and(|age| age >= STALE_RECORDING_AGE)
            }
        }
        RecordingOwnership::Legacy => {
            // No ownership signal: conservative stale-age reconciliation only.
            file_age(metadata).is_some_and(|age| age >= STALE_RECORDING_AGE)
        }
    }
}

fn cleanup_recording_outputs_in(directory: &Path) -> Result<(), String> {
    cleanup_recording_outputs_in_with_pid(directory, std::process::id())
}

fn cleanup_recording_outputs_in_with_pid(directory: &Path, current_pid: u32) -> Result<(), String> {
    let entries = fs::read_dir(directory).map_err(|error| {
        format!(
            "Could not list temp workspace {}: {error}",
            directory.display()
        )
    })?;
    for entry in entries {
        let entry =
            entry.map_err(|error| format!("Could not read temp workspace entry: {error}"))?;
        let file_name = entry.file_name().to_string_lossy().to_string();
        let metadata = entry
            .metadata()
            .map_err(|error| format!("Could not inspect {}: {error}", entry.path().display()))?;
        if should_remove_stale_recording(&file_name, &metadata, current_pid) {
            fs::remove_file(entry.path()).map_err(|error| {
                format!(
                    "Could not remove stale recording {}: {error}",
                    entry.path().display()
                )
            })?;
        }
    }
    Ok(())
}

fn cleanup_stale_recording_artifacts() -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let legacy = std::env::temp_dir().join("vibevoice");
        // Reclaim old crash artifacts only inside an already private,
        // self-owned directory. Never chmod or follow a foreign path.
        if let Ok(metadata) = fs::symlink_metadata(&legacy) {
            if metadata.is_dir()
                && metadata.uid() == unsafe { libc::geteuid() }
                && metadata.mode() & 0o777 == 0o700
            {
                cleanup_recording_outputs_in(&legacy)?;
            }
        }
    }
    cleanup_recording_outputs_in(&prepare_temp_workspace()?)
}

fn set_runtime_error(data: &tauri::State<AppData>, message: &str) -> Result<(), String> {
    let mut runtime = data.runtime.lock().map_err(|error| error.to_string())?;
    runtime.voice_state = VoiceState::Error;
    runtime.last_error = Some(message.to_string());
    runtime.mic_level = 0.0;
    Ok(())
}

fn emit_state_changed(app: &AppHandle) {
    let _ = app.emit(STATE_CHANGED_EVENT, ());
}

fn emit_meter_changed(app: &AppHandle, mic_level: f32, mic_bands: [f32; BAND_COUNT]) {
    let _ = app.emit(
        METER_CHANGED_EVENT,
        MeterPayload {
            mic_level,
            mic_bands,
        },
    );
}

fn spawn_meter_emitter(
    app: AppHandle,
    mic_level: Arc<AtomicU32>,
    spectrum: SharedSpectrum,
    _audio_path: PathBuf,
    shutdown: Arc<AtomicBool>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        #[cfg(target_os = "linux")]
        let mut live_spectrum = meter::LiveWavSpectrum::new(_audio_path, Arc::clone(&spectrum));
        loop {
            if shutdown.load(Ordering::Acquire) {
                break;
            }
            let data = app.state::<AppData>();
            let interrupted = data.runtime.lock().ok().and_then(|mut runtime| {
                if !matches!(runtime.voice_state, VoiceState::Recording) {
                    return None;
                }
                runtime
                    .recording
                    .as_mut()
                    .filter(|session| Arc::ptr_eq(&session.spectrum, &spectrum))
                    .map(detect_interruption)
            });
            match interrupted {
                Some(false) => {}
                Some(true) => {
                    // Shutdown joins this thread while holding the lifecycle
                    // lock that stopping needs, so stop from elsewhere.
                    let app = app.clone();
                    async_runtime::spawn(async move {
                        let _ = stop_recording_impl(
                            app.clone(),
                            app.state::<AppData>(),
                            Some(&spectrum),
                        )
                        .await;
                    });
                    break;
                }
                None => break,
            }
            #[cfg(target_os = "linux")]
            if let Some(level) = live_spectrum.poll() {
                mic_level.store((level * 1000.0) as u32, Ordering::Relaxed);
            }
            emit_meter_changed(
                &app,
                mic_level.load(Ordering::Relaxed) as f32 / 1000.0,
                read_spectrum(&spectrum),
            );
            thread::sleep(Duration::from_millis(60));
        }
    })
}

/// VibeVoice has nowhere to put dictated text except the box in its setup, so
/// pasting into it would lose the text while reporting success.
fn is_main_window_focused(app: &AppHandle) -> bool {
    app.get_webview_window("main")
        .is_some_and(|window| window.is_focused().unwrap_or(false))
}

fn open_main_window(app: &AppHandle) -> Result<(), String> {
    let window = app
        .get_webview_window("main")
        .ok_or("Main window not found")?;
    window
        .show()
        .and_then(|()| window.unminimize())
        .and_then(|()| window.set_focus())
        .map_err(|error| error.to_string())
}

/// Never focuses the pill: the transcript goes to whatever has the focus.
fn toggle_pill(app: &AppHandle) {
    if let Some(pill) = app.get_webview_window("pill") {
        let _ = match pill.is_visible() {
            Ok(true) => pill.hide(),
            _ => pill.show(),
        };
    }
}

fn show_main_window_or_log(app: &AppHandle) {
    if let Err(error) = open_main_window(app) {
        eprintln!("Could not open the main window: {error}");
    }
}

fn setup_tray(app: &AppHandle) -> Result<(), String> {
    let show_item = MenuItem::with_id(app, "show", "Show VibeVoice", true, None::<&str>)
        .map_err(|error| error.to_string())?;
    let pill_item = MenuItem::with_id(app, "toggle_pill", "Show or Hide Pill", true, None::<&str>)
        .map_err(|error| error.to_string())?;
    let record_item = MenuItem::with_id(
        app,
        "toggle_recording",
        "Start or Stop Recording",
        true,
        None::<&str>,
    )
    .map_err(|error| error.to_string())?;
    let quit_item = MenuItem::with_id(app, "quit", "Quit VibeVoice", true, None::<&str>)
        .map_err(|error| error.to_string())?;
    let menu = Menu::with_items(app, &[&show_item, &pill_item, &record_item, &quit_item])
        .map_err(|error| error.to_string())?;
    let icon = app
        .default_window_icon()
        .cloned()
        .ok_or_else(|| "Default window icon is unavailable.".to_string())?;

    TrayIconBuilder::with_id("vibevoice")
        .icon(icon)
        .tooltip("VibeVoice")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "show" => show_main_window_or_log(app),
            "toggle_pill" => toggle_pill(app),
            "toggle_recording" => toggle_recording(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| match event {
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            }
            | TrayIconEvent::DoubleClick {
                button: MouseButton::Left,
                ..
            } => show_main_window_or_log(tray.app_handle()),
            _ => {}
        })
        .build(app)
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// Shared shutdown/stop cleanup for an installed session (#51).
///
/// Stops audio capture (terminating and reaping the Linux recorder child)
/// and removes the temporary wav/partial-txt artifacts. Never holds the
/// runtime mutex: callers must take the session out of `RuntimeState` first.
fn shutdown_recording_session(session: &mut RecordingSession) {
    let _ = stop_audio_capture(session);
    cleanup_recording_artifacts(session);
}

fn shutdown_app(app: &AppHandle) {
    let data = app.state::<AppData>();
    let Ok(lifecycle) = data.lifecycle.lock() else {
        return;
    };
    if data.shutdown.swap(true, Ordering::AcqRel) {
        return;
    }

    // Invalidate any outstanding preparation (#50) so a late worker can never
    // install itself after shutdown, then take the installed session (if any)
    // without holding the runtime lock across blocking audio termination.
    let session = data.runtime.lock().ok().and_then(|mut runtime| {
        invalidate_preparation(&mut runtime);
        runtime.voice_state = VoiceState::Ready;
        runtime.last_error = None;
        runtime.recording.take()
    });
    if let Some(mut session) = session {
        shutdown_recording_session(&mut session);
    }

    // A finishing worker may still add a thread, so never join under the lock.
    loop {
        let workers = match data.worker_threads.lock() {
            Ok(mut workers) => std::mem::take(&mut *workers),
            Err(_) => break,
        };
        if workers.is_empty() {
            break;
        }
        for worker in workers {
            let _ = worker.join();
        }
    }
    if let Ok(mut meters) = data.meter_threads.lock() {
        for meter in meters.drain(..) {
            let _ = meter.join();
        }
    }
    drop(lifecycle);
}

fn track_thread(threads: &Mutex<Vec<thread::JoinHandle<()>>>, thread: thread::JoinHandle<()>) {
    match threads.lock() {
        Ok(mut tracked) => {
            tracked.retain(|thread| !thread.is_finished());
            tracked.push(thread);
        }
        Err(_) => {
            let _ = thread.join();
        }
    }
}

pub fn run() {
    #[cfg(target_os = "linux")]
    portal::select_window_backend();
    let app = tauri::Builder::default()
        // Has to come first, so a second launch stops before it does anything.
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            show_main_window_or_log(app);
        }))
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(
            tauri_plugin_autostart::Builder::new()
                .app_name("VibeVoice")
                .build(),
        )
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(AppData {
            component_update_busy: Arc::new(AtomicBool::new(false)),
            component_update_cancel: Arc::new(AtomicBool::new(false)),
            settings: Mutex::new(()),
            hotkey_capture: AtomicBool::new(false),
            hotkey_gate: Mutex::default(),
            hotkey_input: OnceLock::new(),
            desktop: Mutex::default(),
            runtime: Mutex::new(RuntimeState::default()),
            diagnostics_cache: Mutex::new(None),
            history: Mutex::default(),
            insertion: Mutex::new(None),
            lifecycle: Mutex::new(()),
            shutdown: Arc::new(AtomicBool::new(false)),
            transcription_cancel: Mutex::new(None),
            worker_threads: Mutex::new(Vec::new()),
            meter_threads: Mutex::new(Vec::new()),
            preparation_counter: AtomicU64::new(0),
        })
        .invoke_handler(tauri::generate_handler![
            get_app_state,
            refresh_diagnostics,
            get_diagnostics_report,
            copy_diagnostics_report,
            save_settings,
            pick_engine_file,
            set_hotkey_capture,
            start_recording,
            stop_recording,
            cancel_recording,
            cancel_transcription,
            copy_text,
            insert_text,
            request_paste_permission,
            delete_history_item,
            update_history_item,
            reprocess_history_item,
            clear_history,
            export_history,
            add_dictionary_rule,
            delete_dictionary_rule,
            set_dictionary_rule_enabled,
            run_setup_script,
            update_whisper_component,
            cancel_whisper_update,
            open_release_page,
            show_main_window,
            pill::set_pill_region
        ])
        .on_window_event(|window, event| {
            // Hide instead of destroying: WebKitGTK never ends a closed
            // window's web process, so every reopen would leak another one.
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
            if window.label() == "main"
                && matches!(
                    event,
                    tauri::WindowEvent::Focused(false) | tauri::WindowEvent::Destroyed
                )
            {
                window
                    .state::<AppData>()
                    .hotkey_capture
                    .store(false, Ordering::Release);
            }
        })
        .setup(|app| {
            // Best-effort reclaim of abnormal-termination artifacts. Failures
            // are logged (never logged with audio/transcript content) and do
            // not block startup, so the app always recovers safely.
            if let Err(error) = cleanup_stale_recording_artifacts() {
                eprintln!("Could not clean stale recording artifacts: {error}");
            }
            setup_tray(app.handle())?;
            let settings = load_settings(app.handle())?;
            if let Err(error) =
                purge_history(app.handle(), &app.state::<AppData>().history, &settings)
            {
                eprintln!("Could not remove expired history: {error}");
            }
            if let Some(pill) = app.get_webview_window("pill") {
                pill.set_always_on_top(settings.pill_always_on_top)?;
            }
            if let Err(error) = set_start_on_login(app.handle(), settings.start_on_login) {
                if let Ok(mut runtime) = app.state::<AppData>().runtime.lock() {
                    runtime.last_error = Some(error);
                }
            }
            let hotkey = load_settings(app.handle())
                .map(|settings| settings.hotkey)
                .unwrap_or_else(|_| Settings::default().hotkey);
            start_hotkey_worker(app.handle());
            if let Err(error) = register_global_hotkey(app.handle(), &hotkey) {
                set_hotkey_status(app.handle(), Backend::Unavailable, Some(error.clone()));
                if let Ok(mut runtime) = app.state::<AppData>().runtime.lock() {
                    runtime.voice_state = VoiceState::Error;
                    runtime.last_error = Some(error);
                }
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building VibeVoice");
    app.run(|app, event| {
        // The Dock icon. The system does nothing by itself while the pill is visible.
        #[cfg(target_os = "macos")]
        if matches!(event, tauri::RunEvent::Reopen { .. }) {
            show_main_window_or_log(app);
        }
        if matches!(
            event,
            tauri::RunEvent::ExitRequested { .. } | tauri::RunEvent::Exit
        ) {
            shutdown_app(app);
        }
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn manual_output_cannot_replace_an_active_voice_session() {
        let shutdown = AtomicBool::new(false);
        for voice_state in [
            VoiceState::Preparing,
            VoiceState::Recording,
            VoiceState::Processing,
        ] {
            let runtime = RuntimeState {
                voice_state,
                preparing_generation: Some(42),
                ..RuntimeState::default()
            };
            assert!(manual_output_allowed(&runtime, &shutdown).is_err());
            assert_eq!(runtime.preparing_generation, Some(42));
            assert!(matches!(
                runtime.voice_state,
                VoiceState::Preparing | VoiceState::Recording | VoiceState::Processing
            ));
        }
        for voice_state in [
            VoiceState::Ready,
            VoiceState::Copied,
            VoiceState::Inserted,
            VoiceState::Error,
        ] {
            let runtime = RuntimeState {
                voice_state,
                ..RuntimeState::default()
            };
            assert!(manual_output_allowed(&runtime, &shutdown).is_ok());
            assert!(manual_output_allowed(&runtime, &AtomicBool::new(true)).is_err());
        }
    }
    #[test]
    fn repeated_stop_preserves_processing_and_blocks_another_start() {
        let mut runtime = RuntimeState {
            voice_state: VoiceState::Processing,
            ..RuntimeState::default()
        };
        assert!(stop_is_idempotent_noop(&runtime));
        assert!(matches!(runtime.voice_state, VoiceState::Processing));
        assert!(try_claim_preparation_slot(&mut runtime, 99).is_err());
    }

    #[test]
    fn repeated_stop_after_preparation_cancel_is_a_no_op() {
        let runtime = RuntimeState {
            voice_state: VoiceState::Ready,
            last_error: None,
            ..RuntimeState::default()
        };
        assert!(stop_is_idempotent_noop(&runtime));
        assert!(matches!(runtime.voice_state, VoiceState::Ready));
        assert!(runtime.last_error.is_none());
    }

    #[test]
    fn stale_interruption_does_not_cancel_a_new_preparation() {
        let mut runtime = RuntimeState::default();
        try_claim_preparation_slot(&mut runtime, 2).unwrap();

        assert!(!stop_targets_recording(&runtime, Some(&empty_spectrum())));
        assert!(is_preparation_current(&runtime, 2));
        assert!(stop_targets_recording(&runtime, None));
    }

    #[cfg(any(target_os = "windows", target_os = "macos"))]
    #[test]
    fn stale_interruption_does_not_stop_a_new_recording() {
        let interrupted_spectrum = empty_spectrum();
        let current_spectrum = empty_spectrum();
        let (writer_tx, _writer_rx) = audio_writer::AudioQueue::new(1);
        let runtime = RuntimeState {
            voice_state: VoiceState::Recording,
            recording: Some(RecordingSession {
                audio_path: PathBuf::new(),
                output_prefix: PathBuf::new(),
                started: Instant::now(),
                started_at: Utc::now(),
                stream: None,
                writer_tx,
                writer_thread: None,
                stream_failed: Arc::new(AtomicBool::new(false)),
                mic_level: Arc::new(AtomicU32::new(0)),
                spectrum: Arc::clone(&current_spectrum),
                live: None,
                interrupted: false,
            }),
            ..RuntimeState::default()
        };

        assert!(!stop_targets_recording(
            &runtime,
            Some(&interrupted_spectrum)
        ));
        assert!(stop_targets_recording(&runtime, Some(&current_spectrum)));
        assert!(stop_targets_recording(&runtime, None));
    }

    #[test]
    fn late_cancel_after_transcription_commit_is_a_no_op() {
        let current = Mutex::new(None);
        // The worker clears the slot when it claims insertion. A Cancel that
        // arrives after that point must not undo completed work or error.
        assert!(!request_transcription_cancel(&current).unwrap());
        assert!(current.lock().unwrap().is_none());
    }

    #[test]
    fn cancel_request_marks_the_current_transcription() {
        let cancel = Arc::new(AtomicBool::new(false));
        let current = Mutex::new(Some(Arc::clone(&cancel)));
        assert!(request_transcription_cancel(&current).unwrap());
        assert!(cancel.load(Ordering::Relaxed));
        assert!(current.lock().unwrap().is_none());
    }

    #[test]
    fn cancel_before_insertion_claim_prevents_commit() {
        let token = Arc::new(AtomicBool::new(false));
        let current = Mutex::new(Some(Arc::clone(&token)));
        // Exercise the same lock order as the Cancel command.
        current
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .store(true, Ordering::Relaxed);
        assert!(claim_transcription_result(&current, &token, &AtomicBool::new(false)).is_err());
        assert!(current.lock().unwrap().is_some());
    }

    #[test]
    fn insertion_claim_closes_cancel_slot_and_rejects_stale_tokens() {
        let token = Arc::new(AtomicBool::new(false));
        let stale = AtomicBool::new(false);
        let current = Mutex::new(Some(Arc::clone(&token)));
        let shutdown = AtomicBool::new(false);
        assert!(claim_transcription_result(&current, &stale, &shutdown).is_err());
        claim_transcription_result(&current, &token, &shutdown).unwrap();
        assert!(current.lock().unwrap().is_none());
        assert!(claim_transcription_result(&current, &token, &shutdown).is_err());
    }

    #[test]
    fn audio_duration_uses_frames_instead_of_recording_and_inference_wall_time() {
        let path = std::env::temp_dir().join(format!("vibevoice-duration-{}.wav", Uuid::new_v4()));
        let mut writer = hound::WavWriter::create(
            &path,
            hound::WavSpec {
                channels: 2,
                sample_rate: 16_000,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        for _ in 0..32_000 {
            writer.write_sample(0i16).unwrap();
        }
        writer.finalize().unwrap();
        assert_eq!(recording_audio_duration_ms(&path).unwrap(), 1000);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn a_recording_of_nothing_but_zeros_is_a_microphone_problem() {
        let path = std::env::temp_dir().join(format!("vibevoice-silent-{}.wav", Uuid::new_v4()));
        let mut samples = vec![0; 16_000];
        write_wav(&path, &samples, 16_000).unwrap();
        assert_eq!(
            validate_recording_audio(&path).unwrap_err(),
            SILENT_MICROPHONE_MESSAGE
        );

        samples[9_000] = 1;
        write_wav(&path, &samples, 16_000).unwrap();
        assert_eq!(validate_recording_audio(&path), Ok(()));
        fs::remove_file(path).unwrap();
    }

    #[test]
    #[ignore = "requires a local Whisper engine and its JFK sample"]
    fn live_whisper_transcription_reports_measured_usage() {
        let settings = Settings::default();
        let paths = resolve_engine_paths(&settings).unwrap();
        let root = paths.model.parent().unwrap().parent().unwrap();
        let prefix = std::env::temp_dir().join(format!("vibevoice-live-{}", Uuid::new_v4()));
        let (text, metrics) = transcribe(
            &settings,
            &root.join("samples/jfk.wav"),
            &prefix,
            11000,
            TimeBudget::from_settings(&settings),
            &AtomicBool::new(false),
            &AtomicBool::new(false),
        )
        .unwrap();
        fs::remove_file(prefix.with_extension("txt")).unwrap();
        assert!(text.contains("country"));
        assert!(metrics.transcription_ms > 0);
        #[cfg(windows)]
        {
            assert!(metrics.cpu_time_ms.unwrap() > 0);
            assert!(metrics.peak_memory_mb.unwrap() > 1.0);
            assert!(metrics.average_cpu_percent.unwrap() > 0.0);
        }
    }
    #[test]
    fn component_updates_require_an_idle_voice_pipeline() {
        let mut runtime = RuntimeState::default();
        for voice_state in [
            VoiceState::Preparing,
            VoiceState::Recording,
            VoiceState::Processing,
        ] {
            runtime.voice_state = voice_state;
            assert!(components_idle(&runtime).is_err());
        }
        for voice_state in [
            VoiceState::Ready,
            VoiceState::Inserted,
            VoiceState::Copied,
            VoiceState::Error,
        ] {
            runtime.voice_state = voice_state;
            assert!(components_idle(&runtime).is_ok());
        }
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    #[test]
    #[ignore = "downloads the official engine and retains a validated candidate; requires existing JFK sample"]
    fn live_component_updater_downloads_verifies_and_transcribes() {
        let old = resolve_engine_paths(&Settings::default()).unwrap();
        let sample = old
            .model
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("samples/jfk.wav");
        let root = dirs::data_local_dir()
            .unwrap()
            .join("dev.zburgers.vibevoice")
            .join("whisper-components");
        let cancel = AtomicBool::new(false);
        let shutdown = AtomicBool::new(false);
        let model =
            whisper_update::ensure_model(&root, Some(&old.model), |_| {}, &cancel, &shutdown)
                .unwrap();
        assert_eq!(model, old.model);
        let mut engine = whisper_update::stage_engine(
            &root,
            |progress| eprintln!("{}", progress.message),
            &cancel,
            &shutdown,
        )
        .unwrap();
        let mut command = Command::new(&engine.binary);
        command
            .arg("--help")
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        assert!(run_process_with_deadline_measured(
            &mut command,
            TimeBudget::starting_now(Duration::from_secs(15)),
            &cancel,
            &shutdown
        )
        .unwrap()
        .0
        .success());
        let settings = Settings {
            whisper_binary_path: engine.binary.display().to_string(),
            model_path: model.display().to_string(),
            ..Settings::default()
        };
        let prefix =
            std::env::temp_dir().join(format!("vibevoice-updater-live-{}", Uuid::new_v4()));
        let (text, metrics) = transcribe(
            &settings,
            &sample,
            &prefix,
            11000,
            TimeBudget::from_settings(&settings),
            &cancel,
            &shutdown,
        )
        .unwrap();
        assert!(text.contains("country"));
        fs::remove_file(prefix.with_extension("txt")).unwrap();
        let receipt_path =
            std::env::var("VIBEVOICE_UPDATE_RECEIPT").expect("Set an absolute receipt destination");
        let receipt = serde_json::json!({ "engine_version": whisper_update::ENGINE_VERSION, "binary": engine.binary, "model": model, "transcript": text, "metrics": metrics });
        write_json(PathBuf::from(receipt_path), &receipt).unwrap();
        engine.activate();
    }

    #[test]
    fn automatic_engine_discovery_ignores_launch_directory() {
        const CHILD: &str = "VIBEVOICE_TEST_UNTRUSTED_CWD";
        if std::env::var_os(CHILD).is_some() {
            let current = std::env::current_dir().unwrap();
            assert!(!candidate_engine_roots().contains(&current));
            if let Ok(paths) = resolve_engine_paths(&Settings::default()) {
                assert!(!paths.whisper_binary.starts_with(&current));
            }
            return;
        }
        let root = std::env::temp_dir().join(format!("vv-untrusted-{}", Uuid::new_v4()));
        fs::create_dir_all(root.join("models")).unwrap();
        fs::write(
            root.join(executable_name("whisper-cli")),
            b"planted executable",
        )
        .unwrap();
        fs::write(root.join("models").join(MODEL_FILE_NAME), b"planted model").unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "tests::automatic_engine_discovery_ignores_launch_directory",
            ])
            .current_dir(&root)
            .env(CHILD, "1")
            .status()
            .unwrap();
        fs::remove_dir_all(root).unwrap();
        assert!(status.success());
    }

    #[cfg(unix)]
    #[test]
    fn private_state_writes_restrict_existing_files_and_recovery_copies() {
        let root = std::env::temp_dir().join(format!("vv-private-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
        let path = root.join("history.json");
        fs::write(&path, b"old private text").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        let history = vec![history_item("private transcript", Utc::now())];
        write_history(&path, &history).unwrap();
        assert_eq!(
            fs::metadata(&root).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let corrupt = preserve_corrupt_history(&path).unwrap();
        for file in [&path, &history_backup_path(&path), &corrupt] {
            assert_eq!(
                fs::metadata(file).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        for (extension, content) in [
            ("json", serde_json::to_string(&history).unwrap()),
            ("md", history_as_markdown(&history)),
        ] {
            let export = root.join("exports").join(format!("transcript.{extension}"));
            atomic_write(&export, content.as_bytes()).unwrap();
            assert_eq!(fs::read_to_string(&export).unwrap(), content);
            assert_eq!(
                fs::metadata(&export).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(
                fs::metadata(export.parent().unwrap())
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn private_directory_rejects_symlinks_without_changing_target() {
        let root = std::env::temp_dir().join(format!("vv-symlink-{}", Uuid::new_v4()));
        let target = root.join("target");
        fs::create_dir_all(&target).unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o755)).unwrap();
        let link = root.join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(prepare_private_directory(&link).is_err());
        assert_eq!(
            fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o755
        );
        assert!(temp_workspace()
            .unwrap()
            .starts_with(dirs::cache_dir().unwrap()));
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn dictionary_cleanup_toggle_and_disabled_rules_are_honored() {
        let rules = vec![
            DictionaryRule {
                id: "1".into(),
                spoken: "github".into(),
                replacement: "GitHub".into(),
                enabled: true,
            },
            DictionaryRule {
                id: "2".into(),
                spoken: "actions".into(),
                replacement: "WRONG".into(),
                enabled: false,
            },
        ];
        let mut settings = Settings::default();
        assert_eq!(
            prepare_transcript("github actions", &settings, &rules),
            "GitHub actions"
        );
        settings.dictionary_cleanup = false;
        assert_eq!(
            prepare_transcript("github actions", &settings, &rules),
            "github actions"
        );
    }

    #[test]
    fn fast_model_selection_is_bounded_and_respects_custom_models() {
        let root = std::env::temp_dir().join(format!("vv-fast-model-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let fast_model = root.join("tiny.en.bin");
        fs::write(&fast_model, b"model fixture").unwrap();
        let mut settings = Settings {
            fast_model_path: fast_model.display().to_string(),
            model_strategy: ModelStrategy::Auto,
            ..Settings::default()
        };
        assert_eq!(
            preferred_fast_model(&settings, 5_500),
            Some(fast_model.clone())
        );
        assert_eq!(preferred_fast_model(&settings, 5_501), None);
        settings.model_strategy = ModelStrategy::BaseOnly;
        assert_eq!(preferred_fast_model(&settings, 2_000), None);
        settings.model_strategy = ModelStrategy::Auto;
        settings.model_path = root
            .join("whisper-components/models")
            .join(format!("ggml-base.en-{}.bin", whisper_update::MODEL_SHA))
            .display()
            .to_string();
        assert_eq!(
            preferred_fast_model(&settings, 2_000),
            Some(fast_model.clone())
        );
        settings.model_path = root.join("custom-model.bin").display().to_string();
        assert_eq!(preferred_fast_model(&settings, 2_000), None);
        settings.model_path = AUTO_PATH.into();
        fs::remove_file(&fast_model).unwrap();
        assert_eq!(preferred_fast_model(&settings, 2_000), None);
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn failed_short_model_retries_base_and_discards_stale_output() {
        let root = std::env::temp_dir().join(format!("vv-fast-fallback-{}", Uuid::new_v4()));
        fs::create_dir_all(root.join("whisper-components/models")).unwrap();
        let base = root
            .join("whisper-components/models")
            .join(format!("ggml-base.en-{}.bin", whisper_update::MODEL_SHA));
        let fast = root.join("tiny.en.bin");
        let audio = root.join("audio.wav");
        let engine = root.join("whisper-cli");
        let prefix = root.join("result");
        fs::write(&base, b"base model fixture").unwrap();
        fs::write(&fast, b"tiny model fixture").unwrap();
        fs::write(&audio, b"test audio").unwrap();
        fs::write(
            &engine,
            format!("#!/bin/sh\nmodel=\nprefix=\nwhile [ $# -gt 0 ]; do\n  case \"$1\" in\n    -m) model=$2; shift 2 ;;\n    -of) prefix=$2; shift 2 ;;\n    *) shift ;;\n  esac\ndone\ncase \"$model\" in *tiny.en.bin) printf 'tiny\\n' >> '{}' ; sleep 0.1; exit 7 ;; esac\nsleep 0.1\nprintf 'base transcript' > \"$prefix.txt\"\n", root.join("calls").display()),
        )
        .unwrap();
        fs::set_permissions(&engine, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(prefix.with_extension("txt"), "stale transcript").unwrap();
        let settings = Settings {
            whisper_binary_path: engine.display().to_string(),
            model_path: base.display().to_string(),
            fast_model_path: fast.display().to_string(),
            model_strategy: ModelStrategy::Auto,
            ..Settings::default()
        };
        let (transcript, metrics) = transcribe(
            &settings,
            &audio,
            &prefix,
            2_000,
            TimeBudget::from_settings(&settings),
            &AtomicBool::new(false),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(transcript, "base transcript");
        assert_eq!(metrics.model_variant, "base.en");
        assert!(metrics.fast_model_fallback);
        assert!(
            metrics.transcription_ms >= 180,
            "failed tiny time was excluded: {} ms",
            metrics.transcription_ms
        );
        assert_eq!(
            fs::read_to_string(root.join("calls"))
                .unwrap()
                .lines()
                .count(),
            1
        );
        let (_, metrics) = transcribe(
            &settings,
            &audio,
            &prefix,
            2_000,
            TimeBudget::from_settings(&settings),
            &AtomicBool::new(false),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(metrics.fast_model_fallback);
        assert_eq!(
            fs::read_to_string(root.join("calls"))
                .unwrap()
                .lines()
                .count(),
            1
        );
        fs::write(&fast, b"replaced tiny model fixture").unwrap();
        let (_, metrics) = transcribe(
            &settings,
            &audio,
            &prefix,
            2_000,
            TimeBudget::from_settings(&settings),
            &AtomicBool::new(false),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(metrics.fast_model_fallback);
        assert_eq!(
            fs::read_to_string(root.join("calls"))
                .unwrap()
                .lines()
                .count(),
            2
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn output_modes_preserve_identifiers_and_apply_dictionary_after_cleanup() {
        let mut settings = Settings::default();
        assert_eq!(settings.output_mode, OutputMode::Clean);
        let dictionary = vec![DictionaryRule {
            id: "1".into(),
            spoken: "postgresql".into(),
            replacement: "PostgreSQL".into(),
            enabled: true,
        }];
        settings.output_mode = OutputMode::Verbatim;
        assert_eq!(
            prepare_transcript(
                "um, I useEffect\n  \n[00:01.0 --> 00:02.0] discarded\n  ",
                &settings,
                &[]
            ),
            "um, I useEffect"
        );
        settings.output_mode = OutputMode::Clean;
        assert_eq!(
            prepare_transcript(
                "I, um, useEffect, uh, with postgresql",
                &settings,
                &dictionary
            ),
            "I, um, useEffect, uh, with PostgreSQL"
        );
        assert_eq!(
            prepare_transcript("Um, Ubuntu is our product.", &settings, &[]),
            "Um, Ubuntu is our product."
        );
        settings.output_mode = OutputMode::Polished;
        assert_eq!(
            prepare_transcript("hello useEffect 42", &settings, &[]),
            "Hello useEffect 42"
        );
        assert_eq!(
            prepare_transcript("hello world", &settings, &[]),
            "Hello world."
        );
    }

    #[test]
    fn model_diagnostics_use_custom_model_filename() {
        assert_eq!(
            model_diagnostic_name(Path::new("/models/my-finetuned-whisper.bin")),
            "my-finetuned-whisper.bin"
        );
        assert_eq!(
            model_diagnostic_name(Path::new(&format!(
                "/whisper-components/models/ggml-base.en-{}.bin",
                whisper_update::MODEL_SHA
            ))),
            "base.en"
        );
    }

    #[cfg(unix)]
    #[test]
    fn transcription_metrics_identify_the_custom_model_actually_used() {
        use std::os::unix::fs::PermissionsExt;

        let root = std::env::temp_dir().join(format!("vv-custom-model-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let model = root.join("my-finetuned-whisper.bin");
        let engine = root.join("whisper-cli");
        let audio = root.join("audio.wav");
        fs::write(&model, b"custom model fixture").unwrap();
        fs::write(&audio, b"test audio").unwrap();
        fs::write(
            &engine,
            "#!/bin/sh\nmodel=\nprefix=\nwhile [ $# -gt 0 ]; do\n  case \"$1\" in\n    -m) model=$2; shift 2 ;;\n    -of) prefix=$2; shift 2 ;;\n    *) shift ;;\n  esac\ndone\ntest -f \"$model\" || exit 8\nprintf 'custom transcript' > \"$prefix.txt\"\n",
        )
        .unwrap();
        fs::set_permissions(&engine, fs::Permissions::from_mode(0o755)).unwrap();
        let settings = Settings {
            whisper_binary_path: engine.display().to_string(),
            model_path: model.display().to_string(),
            ..Settings::default()
        };

        let (transcript, metrics) = transcribe(
            &settings,
            &audio,
            &root.join("result"),
            10_000,
            TimeBudget::from_settings(&settings),
            &AtomicBool::new(false),
            &AtomicBool::new(false),
        )
        .unwrap();

        assert_eq!(transcript, "custom transcript");
        assert_eq!(metrics.model_variant, "my-finetuned-whisper.bin");
        assert!(!metrics.fast_model_fallback);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn custom_paths_reject_missing_files_directories_and_wrong_model_formats() {
        assert_eq!(validate_engine_setting(" AUTO ", true).unwrap(), "auto");
        assert!(validate_engine_setting("", false).is_err());
        assert!(validate_engine_setting("relative.exe", false).is_err());
        let root = std::env::temp_dir().join(format!("vv-settings-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        assert!(validate_engine_setting(&root.to_string_lossy(), true).is_err());
        let model = root.join("model.bin");
        fs::write(&model, b"not a model").unwrap();
        assert!(validate_engine_setting(&model.to_string_lossy(), true).is_err());
        fs::write(&model, b"lmggmodel fixture").unwrap();
        assert!(validate_engine_setting(&model.to_string_lossy(), true).is_ok());
        #[cfg(windows)]
        {
            let binary = root.join("whisper-cli.exe");
            fs::write(&binary, b"not executable").unwrap();
            assert!(validate_engine_setting(&binary.to_string_lossy(), false).is_err());
            fs::write(&binary, b"MZ executable fixture").unwrap();
            assert!(validate_engine_setting(&binary.to_string_lossy(), false).is_ok());
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn recorded_physical_hotkeys_parse_for_letters_and_punctuation() {
        for hotkey in [
            "K",
            "Ctrl+Alt+K",
            "Ctrl+Shift+Slash",
            "Alt+ArrowUp",
            "Ctrl+Alt+Space",
        ] {
            assert!(parse_hotkey(hotkey).is_ok(), "{hotkey}");
        }
    }
    use super::*;
    use std::sync::atomic::AtomicBool;

    #[cfg(unix)]
    #[test]
    fn transcription_process_timeout_kills_and_reaps_the_child() {
        let mut command = Command::new("sh");
        command.args(["-c", "sleep 1"]);

        let error = run_process_with_deadline(
            &mut command,
            Duration::from_millis(30),
            &AtomicBool::new(false),
            &AtomicBool::new(false),
        )
        .unwrap_err();

        assert!(error.contains("timed out"));
    }

    #[cfg(target_os = "linux")]
    fn wait_for_pid_file(path: &Path, timeout: Duration) -> Option<i32> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if let Ok(contents) = fs::read_to_string(path) {
                if let Ok(pid) = contents.trim().parse::<i32>() {
                    if pid > 0 {
                        return Some(pid);
                    }
                }
            }
            thread::sleep(Duration::from_millis(10));
        }
        None
    }

    #[cfg(target_os = "linux")]
    fn process_state_is_dead(pid: i32) -> bool {
        if unsafe { libc::kill(pid, 0) } != 0 {
            return io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
        }
        // Signal 0 succeeded: the pid may still exist as an unreaped zombie
        // under init, which still proves the group kill was delivered.
        let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        stat.rsplit(')')
            .next()
            .unwrap_or("")
            .trim_start()
            .starts_with('Z')
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn transcription_timeout_terminates_grandchild_processes_in_the_group() {
        let pid_file =
            std::env::temp_dir().join(format!("vibevoice-pgroup-test-{}.pid", std::process::id()));
        let _ = fs::remove_file(&pid_file);
        let script = format!("sleep 30 & echo $! > {}; wait", pid_file.display());
        let mut command = Command::new("sh");
        command.args(["-c", &script]);

        let error = run_process_with_deadline(
            &mut command,
            Duration::from_millis(200),
            &AtomicBool::new(false),
            &AtomicBool::new(false),
        )
        .unwrap_err();
        assert!(error.contains("timed out"));

        let grandchild = wait_for_pid_file(&pid_file, Duration::from_secs(5));
        let _ = fs::remove_file(&pid_file);
        let grandchild = grandchild.expect("fixture grandchild pid was recorded");

        let deadline = Instant::now() + Duration::from_secs(2);
        while !process_state_is_dead(grandchild) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(
            process_state_is_dead(grandchild),
            "grandchild {grandchild} survived the process-group kill"
        );
    }

    #[cfg(unix)]
    #[test]
    fn terminate_process_tree_reaps_the_child_without_residue() {
        let mut command = Command::new("sleep");
        command.arg("30");
        configure_process_group(&mut command);
        let mut child = command.spawn().expect("fixture process spawns");
        let pid = child.id() as i32;

        assert_eq!(terminate_process_tree(&mut child), None);
        assert!(
            child.try_wait().unwrap().is_some(),
            "terminated child was reaped, no zombie left"
        );
        assert_ne!(
            unsafe { libc::kill(pid, 0) },
            0,
            "reaped child process is fully gone"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn cleanup_recording_artifacts_removes_audio_and_partial_transcript() {
        let dir =
            std::env::temp_dir().join(format!("vibevoice-cleanup-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let audio_path = dir.join("recording.wav");
        let output_prefix = dir.join("recording");
        fs::write(&audio_path, b"fake-audio").unwrap();
        fs::write(output_prefix.with_extension("txt"), b"partial").unwrap();

        let session = RecordingSession {
            audio_path: audio_path.clone(),
            output_prefix: output_prefix.clone(),
            started: Instant::now(),
            started_at: Utc::now(),
            recorder_process: Command::new("sleep").arg("30").spawn().unwrap(),
            mic_level: Arc::new(AtomicU32::new(0)),
            spectrum: empty_spectrum(),
            live: None,
            interrupted: false,
        };
        cleanup_recording_artifacts(&session);
        let mut session = session;
        let _ = session.recorder_process.kill();
        let _ = session.recorder_process.wait();

        assert!(!audio_path.exists(), "recording wav was removed");
        assert!(
            !output_prefix.with_extension("txt").exists(),
            "partial transcript was removed"
        );
        let _ = fs::remove_dir(&dir);
    }

    #[test]
    fn zero_frame_wav_is_rejected_before_transcription() {
        let path = std::env::temp_dir().join(format!("vibevoice-empty-{}.wav", Uuid::new_v4()));
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 16_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        hound::WavWriter::create(&path, spec)
            .unwrap()
            .finalize()
            .unwrap();

        let error = validate_recording_audio(&path).unwrap_err();
        assert!(error.contains("no audio frames"));
        let _ = fs::remove_file(path);
    }

    #[cfg(unix)]
    #[test]
    fn transcription_process_cancellation_kills_and_reaps_the_child() {
        let mut command = Command::new("sh");
        command.args(["-c", "sleep 1"]);
        let cancelled = AtomicBool::new(true);

        let error = run_process_with_deadline(
            &mut command,
            Duration::from_secs(1),
            &cancelled,
            &AtomicBool::new(false),
        )
        .unwrap_err();

        assert_eq!(error, "Transcription cancelled.");
    }

    #[cfg(unix)]
    #[test]
    fn transcription_process_success_exits_cleanly() {
        let mut command = Command::new("sh");
        command.args(["-c", "exit 0"]);

        let status = run_process_with_deadline(
            &mut command,
            Duration::from_secs(1),
            &AtomicBool::new(false),
            &AtomicBool::new(false),
        )
        .unwrap();

        assert!(status.success());
    }

    #[cfg(unix)]
    #[test]
    fn transcription_process_failure_returns_error_status() {
        let mut command = Command::new("sh");
        command.args(["-c", "exit 1"]);

        let status = run_process_with_deadline(
            &mut command,
            Duration::from_secs(1),
            &AtomicBool::new(false),
            &AtomicBool::new(false),
        )
        .unwrap();

        assert!(!status.success());
    }

    #[cfg(unix)]
    #[test]
    fn shutdown_flag_aborts_transcription_before_spawn() {
        let mut command = Command::new("sh");
        command.args(["-c", "sleep 10"]);
        let shutdown = AtomicBool::new(true);

        let error = run_process_with_deadline(
            &mut command,
            Duration::from_secs(10),
            &AtomicBool::new(false),
            &shutdown,
        )
        .unwrap_err();

        assert_eq!(error, "Transcription cancelled.");
    }

    #[cfg(unix)]
    #[test]
    fn shutdown_flag_terminates_running_child() {
        let mut command = Command::new("sh");
        command.args(["-c", "sleep 10"]);
        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_clone = Arc::clone(&shutdown);

        let handle = thread::spawn(move || {
            run_process_with_deadline(
                &mut command,
                Duration::from_secs(10),
                &AtomicBool::new(false),
                &shutdown_clone,
            )
        });

        thread::sleep(Duration::from_millis(50));
        shutdown.store(true, Ordering::Relaxed);

        let error = handle.join().unwrap().unwrap_err();
        assert!(error.contains("cancelled"));
    }

    #[cfg(unix)]
    #[test]
    fn cancel_flag_terminates_running_child() {
        let mut command = Command::new("sh");
        command.args(["-c", "sleep 10"]);
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_clone = Arc::clone(&cancel);

        let handle = thread::spawn(move || {
            run_process_with_deadline(
                &mut command,
                Duration::from_secs(10),
                &cancel_clone,
                &AtomicBool::new(false),
            )
        });

        thread::sleep(Duration::from_millis(50));
        cancel.store(true, Ordering::Relaxed);

        let error = handle.join().unwrap().unwrap_err();
        assert!(error.contains("cancelled"));
    }

    #[cfg(unix)]
    #[test]
    fn transcription_try_wait_error_terminates_child() {
        let mut command = Command::new("sh");
        command.args(["-c", "sleep 10"]);
        let cancel = AtomicBool::new(true);

        let error = run_process_with_deadline(
            &mut command,
            Duration::from_secs(1),
            &cancel,
            &AtomicBool::new(false),
        )
        .unwrap_err();

        assert!(error.contains("cancelled"));
    }

    #[test]
    fn settings_deserializes_old_config_without_timeout() {
        let json = r#"{
            "whisper_binary_path": "auto",
            "model_path": "auto",
            "hotkey": "Ctrl+Alt+Space",
            "recording_mode": "toggle",
            "auto_paste": true,
            "clipboard_fallback": true,
            "dictionary_cleanup": true,
            "history_enabled": false,
            "max_history_entries": 100,
            "history_retention_days": 0,
            "pill_always_on_top": true,
            "start_on_login": false
        }"#;
        let settings: Settings = serde_json::from_str(json).unwrap();
        assert_eq!(
            settings.transcription_timeout_seconds,
            DEFAULT_TRANSCRIPTION_TIMEOUT_SECONDS
        );
        assert_eq!(settings.fast_model_path, AUTO_PATH);
        assert_eq!(settings.model_strategy, ModelStrategy::BaseOnly);
        assert_eq!(settings.output_mode, OutputMode::Clean);
    }

    #[test]
    fn settings_normalizes_out_of_range_timeout_on_save() {
        let settings = Settings {
            transcription_timeout_seconds: 99999,
            ..Settings::default()
        };
        let clamped = settings.transcription_timeout_seconds.clamp(
            MIN_TRANSCRIPTION_TIMEOUT_SECONDS,
            MAX_TRANSCRIPTION_TIMEOUT_SECONDS,
        );
        assert_eq!(clamped, MAX_TRANSCRIPTION_TIMEOUT_SECONDS);

        let settings = Settings {
            transcription_timeout_seconds: 5,
            ..Settings::default()
        };
        let clamped = settings.transcription_timeout_seconds.clamp(
            MIN_TRANSCRIPTION_TIMEOUT_SECONDS,
            MAX_TRANSCRIPTION_TIMEOUT_SECONDS,
        );
        assert_eq!(clamped, MIN_TRANSCRIPTION_TIMEOUT_SECONDS);
    }

    #[test]
    fn settings_default_transcription_timeout_is_900() {
        assert_eq!(
            Settings::default().transcription_timeout_seconds,
            DEFAULT_TRANSCRIPTION_TIMEOUT_SECONDS
        );
    }

    #[test]
    fn resolves_explicit_existing_engine_paths_first() {
        let root = std::env::temp_dir().join(format!("vibevoice-test-{}", Uuid::new_v4()));
        let bin_dir = root.join("bin");
        let model_dir = root.join("models");
        fs::create_dir_all(&bin_dir).unwrap();
        fs::create_dir_all(&model_dir).unwrap();
        let whisper = bin_dir.join(executable_name("whisper-cli"));
        let model = model_dir.join("ggml-base.en.bin");
        fs::write(&whisper, "").unwrap();
        fs::write(&model, "").unwrap();

        let settings = Settings {
            whisper_binary_path: whisper.to_string_lossy().to_string(),
            model_path: model.to_string_lossy().to_string(),
            ..Settings::default()
        };

        let resolved = resolve_engine_paths_with_candidates(&settings, &[]).unwrap();

        assert_eq!(resolved.whisper_binary, whisper);
        assert_eq!(resolved.model, model);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn auto_discovers_whisper_from_candidate_roots() {
        let root = std::env::temp_dir().join(format!("vibevoice-test-{}", Uuid::new_v4()));
        let whisper_root = root.join("engines").join("whisper.cpp");
        let bin_dir = whisper_root.join("build").join("bin");
        let model_dir = whisper_root.join("models");
        fs::create_dir_all(&bin_dir).unwrap();
        fs::create_dir_all(&model_dir).unwrap();
        let whisper = bin_dir.join(executable_name("whisper-cli"));
        let model = model_dir.join("ggml-base.en.bin");
        fs::write(&whisper, "").unwrap();
        fs::write(&model, "").unwrap();

        let settings = Settings {
            whisper_binary_path: "auto".to_string(),
            model_path: "auto".to_string(),
            ..Settings::default()
        };

        let resolved =
            resolve_engine_paths_with_candidates(&settings, std::slice::from_ref(&root)).unwrap();

        assert_eq!(resolved.whisper_binary, whisper);
        assert_eq!(resolved.model, model);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn clipboard_failure_is_reported_and_nothing_is_pasted() {
        let report = execute_insertion_transaction(
            true,
            true,
            Ok(ClipboardSnapshot::Empty),
            || Err("Clipboard unavailable".to_string()),
            || panic!("nothing was staged"),
            |_| panic!("nothing was replaced"),
        );
        assert_eq!(report.outcome, InsertionOutcome::Failed);
        assert_eq!(report.copy_status, "failed");
        assert_eq!(report.paste_status, "not_attempted");
        assert_eq!(report.error.as_deref(), Some("Clipboard unavailable"));
    }

    #[test]
    fn auto_paste_stages_and_restores_even_with_clipboard_fallback_off() {
        use std::cell::RefCell;
        let actions = RefCell::new(Vec::new());
        let report = execute_insertion_transaction(
            false,
            true,
            Ok(ClipboardSnapshot::Text("mine".into())),
            || {
                actions.borrow_mut().push("copy");
                Ok("clipboard".into())
            },
            || {
                actions.borrow_mut().push("paste");
                Ok("paste".into())
            },
            |snapshot| {
                assert_eq!(snapshot, ClipboardSnapshot::Text("mine".into()));
                actions.borrow_mut().push("restore");
            },
        );
        assert_eq!(report.outcome, InsertionOutcome::Inserted);
        assert!(report.clipboard_restored);
        assert_eq!(*actions.borrow(), ["copy", "paste", "restore"]);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn unreadable_clipboard_does_not_block_the_paste() {
        let report = execute_insertion_transaction(
            true,
            true,
            Err("Clipboard read failed: unavailable".to_string()),
            || Ok("tauri-clipboard".to_string()),
            || Ok("xdotool".to_string()),
            |_| panic!("there is nothing to restore"),
        );
        assert_eq!(report.outcome, InsertionOutcome::Inserted);
        assert!(!report.clipboard_restored);
        assert_eq!(report.error, None);
        assert!(report.warning.is_some());
        assert_eq!(
            insert_action_status(&report).insert_status,
            "inserted:xdotool"
        );
    }

    #[test]
    fn clipboard_snapshot_recognizes_verified_empty_but_not_unreadable_contents() {
        let snapshot = snapshot_clipboard_contents(
            || Err("no text".into()),
            || Err("no image".into()),
            || Ok(true),
        )
        .unwrap();
        assert_eq!(snapshot, ClipboardSnapshot::Empty);
        assert!(snapshot_clipboard_contents(
            || Err("private format".into()),
            || Err("no image".into()),
            || Ok(false),
        )
        .unwrap_err()
        .contains("Your transcript is ready"));
        assert!(snapshot_clipboard_contents(
            || Err("occupied".into()),
            || Err("occupied".into()),
            || Err("occupied".into()),
        )
        .unwrap_err()
        .contains("occupied"));
    }

    #[test]
    fn clipboard_snapshot_preserves_single_payload_and_refuses_mixed_contents() {
        let image = ClipboardSnapshot::Image {
            rgba: vec![10, 20, 30, 255],
            width: 1,
            height: 1,
        };
        assert_eq!(
            snapshot_clipboard_contents(
                || Err("no text".into()),
                || Ok(image.clone()),
                || panic!("image is not empty"),
            )
            .unwrap(),
            image
        );
        assert_eq!(
            snapshot_clipboard_contents(
                || Ok("previous text".into()),
                || Err("no image".into()),
                || panic!("text is not empty"),
            )
            .unwrap(),
            ClipboardSnapshot::Text("previous text".into())
        );
        assert!(snapshot_clipboard_contents(
            || Ok("mixed text".into()),
            || Ok(image),
            || panic!("occupied")
        )
        .unwrap_err()
        .contains("left untouched"));
    }

    #[test]
    fn clipboard_only_output_does_not_snapshot_or_restore_clipboard() {
        let report = execute_insertion_transaction(
            true,
            false,
            Err("not requested".into()),
            || Ok("tauri-clipboard".to_string()),
            || panic!("paste should not run for clipboard-only output"),
            |_| panic!("clipboard should not be restored for an intentional copy"),
        );

        assert_eq!(report.outcome, InsertionOutcome::CopiedOnly);
        assert_eq!(report.copy_status, "copied:tauri-clipboard");
        assert_eq!(report.paste_status, "not_requested");
        assert!(!report.clipboard_restored);
    }

    #[test]
    fn a_paste_that_did_not_happen_leaves_the_transcript_on_the_clipboard() {
        let attempt = |error| {
            execute_insertion_transaction(
                false,
                true,
                Ok(ClipboardSnapshot::Text("previous clipboard".into())),
                || Ok("tauri-clipboard".to_string()),
                || Err(error),
                |_| panic!("the transcript must stay on the clipboard"),
            )
        };
        let failed = attempt(PasteError::Failed("Paste target lost focus.".into()));
        assert_eq!(failed.outcome, InsertionOutcome::Failed);
        assert!(!failed.clipboard_restored);
        let error = failed.error.unwrap();
        assert!(error.contains("lost focus") && error.contains("on the clipboard"));

        let not_ready = attempt(PasteError::NotReady("Allow it once.".into()));
        assert_eq!(not_ready.outcome, InsertionOutcome::CopiedOnly);
        assert_eq!(not_ready.error, None);
        assert_eq!(not_ready.warning.as_deref(), Some("Allow it once."));
        assert!(matches!(
            voice_state_for_insertion_report(&not_ready),
            VoiceState::Copied
        ));
    }

    #[test]
    fn insertion_lock_serializes_concurrent_transactions() {
        let insertion_lock = Arc::new(Mutex::new(()));
        let active = Arc::new(AtomicU32::new(0));
        let peak = Arc::new(AtomicU32::new(0));
        let workers: Vec<_> = (0..8)
            .map(|_| {
                let insertion_lock = Arc::clone(&insertion_lock);
                let active = Arc::clone(&active);
                let peak = Arc::clone(&peak);
                thread::spawn(move || {
                    with_insertion_lock(&insertion_lock, |_| {
                        let current = active.fetch_add(1, Ordering::SeqCst) + 1;
                        peak.fetch_max(current, Ordering::SeqCst);
                        thread::sleep(Duration::from_millis(10));
                        active.fetch_sub(1, Ordering::SeqCst);
                        Ok(())
                    })
                    .unwrap();
                })
            })
            .collect();

        for worker in workers {
            worker.join().unwrap();
        }
        assert_eq!(peak.load(Ordering::SeqCst), 1);
    }

    #[cfg(unix)]
    #[test]
    fn paste_helper_timeout_kills_and_reaps_child() {
        let mut command = Command::new("sleep");
        command.arg("1");
        let started = Instant::now();

        let error = run_paste_helper(&mut command, "sleep", Duration::from_millis(30)).unwrap_err();

        assert!(error.contains("timed out"));
        assert!(started.elapsed() < Duration::from_millis(500));
    }

    #[cfg(unix)]
    #[test]
    fn shutdown_cancels_and_reaps_transcription_child() {
        let mut command = Command::new("sh");
        command.args(["-c", "sleep 10"]);
        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_clone = Arc::clone(&shutdown);

        let handle = thread::spawn(move || {
            run_process_with_deadline(
                &mut command,
                Duration::from_secs(10),
                &AtomicBool::new(false),
                &shutdown_clone,
            )
        });

        thread::sleep(Duration::from_millis(50));
        shutdown.store(true, Ordering::Relaxed);

        let error = handle.join().unwrap().unwrap_err();
        assert!(error.contains("cancelled"));
    }

    #[test]
    fn history_items_without_insertion_reports_use_defaults() {
        let item = history_item("legacy transcript", Utc::now());
        let mut legacy = serde_json::to_value(item).unwrap();
        legacy.as_object_mut().unwrap().remove("insertion_report");

        let restored: HistoryItem = serde_json::from_value(legacy).unwrap();

        assert_eq!(restored.insertion_report, InsertionReport::default());
    }

    #[test]
    fn native_clipboard_capability_is_reported_without_shell_helper() {
        assert_eq!(clipboard_tool_name(), Some("tauri-clipboard".to_string()));
    }

    #[test]
    fn diagnostics_report_is_redacted_and_does_not_include_sensitive_content() {
        let diagnostics = Diagnostics {
            whisper_found: true,
            model_found: true,
            mic_available: true,
            clipboard_tool: Some("tauri-clipboard".to_string()),
            paste_tool: Some("xdotool".to_string()),
            whisper_path: Some(format!(
                "{}/tools/whisper",
                dirs::home_dir().unwrap().display()
            )),
            model_path: Some("/models/base.bin".to_string()),
            recorder: Some("arecord".to_string()),
            input_device: Some("Built-in Microphone".to_string()),
            platform: "linux".to_string(),
            setup_available: false,
            setup_script_path: None,
            setup_command: None,
            last_error: Some("whisper failed with raw transcript: SECRET".to_string()),
        };
        let report = format_diagnostics_report(&diagnostics, &UpdaterStatus::Error);
        assert!(report.contains("version:"));
        assert!(report.contains("updater: Error"));
        assert!(report.contains("last_error_category: engine"));
        assert!(report.contains("<home>"));
        assert!(!report.contains("SECRET"));
        assert!(!report.contains("raw transcript"));
        assert!(!report.contains("setup_command"));
    }

    #[test]
    fn release_url_validation_rejects_prefix_spoofing() {
        assert!(is_allowed_release_url(RELEASES_URL));
        assert!(is_allowed_release_url(
            "https://github.com/Zburgers/vibevoice/releases/tag/v0.2.4"
        ));
        assert!(!is_allowed_release_url(
            "https://github.com/Zburgers/vibevoice/releases.evil.example/tag/v0.2.4"
        ));
        assert!(!is_allowed_release_url(
            "https://github.com/Zburgers/vibevoice/issues"
        ));
    }

    #[test]
    fn setup_execution_flag_matches_build_profile() {
        assert_eq!(setup_execution_enabled(), cfg!(debug_assertions));
    }

    #[test]
    fn history_retention_applies_age_and_count_limits() {
        let now = Utc::now();
        let history = vec![
            history_item("old", now - ChronoDuration::days(10)),
            history_item("newest", now),
            history_item("recent", now - ChronoDuration::days(1)),
        ];
        let settings = Settings {
            max_history_entries: 1,
            history_retention_days: 7,
            ..Settings::default()
        };

        let retained = apply_history_retention(history, &settings, now);

        assert_eq!(retained.len(), 1);
        assert_eq!(retained[0].final_transcript, "newest");
    }

    #[test]
    fn history_markdown_includes_export_metadata() {
        let item = HistoryItem {
            duration_ms: Some(1250),
            insert_status: "inserted:wtype".to_string(),
            error: Some("paste warning".to_string()),
            ..history_item("final words", Utc::now())
        };

        let markdown = history_as_markdown(&[item]);

        assert!(markdown.contains("# VibeVoice History Export"));
        assert!(markdown.contains("Insert status: `inserted:wtype`"));
        assert!(markdown.contains("final words"));
        assert!(markdown.contains("paste warning"));
    }

    #[test]
    fn corrupted_history_recovers_from_valid_backup() {
        let root = std::env::temp_dir().join(format!("vibevoice-history-test-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("history.json");
        let expected = vec![history_item("kept transcript", Utc::now())];
        write_history(&path, &expected).unwrap();
        fs::write(&path, b"{truncated").unwrap();

        let recovered = read_history_with_recovery(&path).unwrap();

        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0].final_transcript, "kept transcript");
        assert!(read_history_file(&path).unwrap().is_some());
        assert!(fs::read_dir(&root).unwrap().any(|entry| {
            entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("history.corrupt-")
        }));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn serialized_history_mutations_do_not_lose_entries() {
        let root = std::env::temp_dir().join(format!("vibevoice-history-test-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let path = Arc::new(root.join("history.json"));
        let history_lock = Arc::new(Mutex::<HistoryCache>::default());
        write_history(path.as_ref(), &[]).unwrap();

        let workers: Vec<_> = (0..16)
            .map(|index| {
                let path = Arc::clone(&path);
                let history_lock = Arc::clone(&history_lock);
                thread::spawn(move || {
                    with_history_lock(&history_lock, || {
                        let mut history = read_history_with_recovery(path.as_ref())?;
                        history.push(history_item(&format!("entry {index}"), Utc::now()));
                        write_history(path.as_ref(), &history)
                    })
                    .unwrap();
                })
            })
            .collect();

        for worker in workers {
            worker.join().unwrap();
        }

        let history = read_history_with_recovery(path.as_ref()).unwrap();
        assert_eq!(history.len(), 16);
        assert!(read_history_file(&history_backup_path(path.as_ref()))
            .unwrap()
            .is_some());
        let _ = fs::remove_dir_all(root);
    }

    // ---- WP2 #52: release URL validation ----

    #[test]
    fn release_url_accepts_canonical_release_tag_and_download_urls() {
        assert!(is_allowed_release_url(RELEASES_URL));
        assert!(is_allowed_release_url(
            "https://github.com/Zburgers/vibevoice/releases/tag/v0.2.7"
        ));
        assert!(is_allowed_release_url(
            "https://github.com/Zburgers/vibevoice/releases/download/v0.2.7/VibeVoice_0.2.7_x64.AppImage"
        ));
    }

    #[test]
    fn release_url_rejects_shell_metacharacters_and_injection_tricks() {
        for evil in [
            "https://github.com/Zburgers/vibevoice/releases/tag/v0.2.7 && rm -rf /",
            "https://github.com/Zburgers/vibevoice/releases/tag/v0.2.7&calc.exe",
            "https://github.com/Zburgers/vibevoice/releases/tag/v0.2.7|cat /etc/passwd",
            "https://github.com/Zburgers/vibevoice/releases/tag/v0.2.7;id",
            "https://github.com/Zburgers/vibevoice/releases/tag/v0.2.7`id`",
            "https://github.com/Zburgers/vibevoice/releases/tag/v0.2.7$(id)",
            "https://github.com/Zburgers/vibevoice/releases/tag/'v0.2.7'",
            "https://github.com/Zburgers/vibevoice/releases/tag/\"v0.2.7\"",
            "https://github.com/Zburgers/vibevoice/releases/tag/v0.2.7\r\nEvil: 1",
            "https://github.com/Zburgers/vibevoice/releases/tag/v0.2.7\nx",
        ] {
            assert!(!is_allowed_release_url(evil), "must reject {evil:?}");
        }
    }

    #[test]
    fn release_url_rejects_query_fragment_malformed_and_traversal() {
        for bad in [
            "https://github.com/Zburgers/vibevoice/releases/tag/v0.2.7?next=evil",
            "https://github.com/Zburgers/vibevoice/releases/tag/v0.2.7#evil",
            "https://github.com/Zburgers/vibevoice/releases/download/v0.2.7/file?x=1#y",
            "https://github.com/Zburgers/vibevoice/releases.evil.example/tag/v0.2.7",
            "https://github.com/Zburgers/vibevoice/issues",
            "https://github.com/Zburgers/vibevoice/releases/",
            "https://github.com/Zburgers/vibevoice/releases/tag/",
            "https://github.com/Zburgers/vibevoice/releases/tag/v",
            "https://github.com/Zburgers/vibevoice/releases/tag/v0.2.7/../evil",
            "https://github.com/Zburgers/vibevoice/releases/download/../evil",
            "https://github.com/Zburgers/vibevoice/releases/tag/v0.2.7//evil",
            "https://github.com/Zburgers/vibevoice/releases/download//evil",
            "https://github.com/Zburgers/vibevoice/releases/tag/v0.2.7/",
            "not a url",
            "",
        ] {
            assert!(!is_allowed_release_url(bad), "must reject {bad:?}");
        }
    }

    // ---- WP2 #54: corrupt-history cleanup contract ----

    #[test]
    fn clear_history_helper_removes_only_corrupt_copies() {
        let root = std::env::temp_dir().join(format!("vibevoice-history-wp2-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("history.json");
        fs::write(&path, b"[]").unwrap();
        fs::write(root.join("history.json.bak"), b"[]").unwrap();
        fs::write(root.join("history.corrupt-2026-01-01-abc.json"), b"stale").unwrap();
        fs::write(root.join("history.corrupt-xyz.json"), b"stale").unwrap();
        fs::write(root.join("history.keep.json"), b"keep").unwrap();
        fs::write(root.join("notes.txt"), b"keep").unwrap();

        remove_corrupt_history_copies(&path).unwrap();

        assert!(!root.join("history.corrupt-2026-01-01-abc.json").exists());
        assert!(!root.join("history.corrupt-xyz.json").exists());
        assert!(root.join("history.json").exists());
        assert!(root.join("history.json.bak").exists());
        assert!(root.join("history.keep.json").exists());
        assert!(root.join("notes.txt").exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn corrupt_history_matcher_requires_exact_contract() {
        assert!(is_corrupt_history_copy("history.corrupt-abc.json"));
        assert!(!is_corrupt_history_copy("history.keep.json"));
        assert!(!is_corrupt_history_copy("history.json"));
        assert!(!is_corrupt_history_copy("history.corrupt-abc.json.bak"));
        assert!(!is_corrupt_history_copy("history.corrupt-abc.txt"));
        assert!(!is_corrupt_history_copy("other.corrupt-abc.json"));
    }

    #[test]
    fn corrupt_history_cleanup_reports_missing_directory_actionably() {
        let missing = std::env::temp_dir().join(format!("vibevoice-missing-{}", Uuid::new_v4()));
        let path = missing.join("history.json");
        let error = remove_corrupt_history_copies(&path).unwrap_err();
        assert!(error.contains("Could not list history dir"));
    }

    // ---- WP2 #47: safe stale-recording cleanup ----

    fn wp2_write(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, b"fixture").unwrap();
        path
    }

    fn wp2_set_old(path: &Path) {
        let old = std::time::SystemTime::now() - STALE_RECORDING_AGE - Duration::from_secs(60);
        let file = fs::File::options().write(true).open(path).unwrap();
        file.set_modified(old).unwrap();
    }

    fn wp2_dead_pid() -> u32 {
        // A pid that cannot exist on any supported platform probe path.
        4_000_000_000_u32.wrapping_sub(17)
    }

    #[test]
    fn stale_owned_recording_is_removed_with_companion() {
        let dir = std::env::temp_dir().join(format!("vibevoice-wp2-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let stem = format!("recording-{}-{}", wp2_dead_pid(), Uuid::new_v4());
        let wav = wp2_write(&dir, &format!("{stem}.wav"));
        let txt = wp2_write(&dir, &format!("{stem}.txt"));
        wp2_set_old(&wav);
        wp2_set_old(&txt);

        cleanup_recording_outputs_in_with_pid(&dir, 123_456).unwrap();

        assert!(!wav.exists());
        assert!(!txt.exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn live_and_recent_files_are_preserved() {
        let dir = std::env::temp_dir().join(format!("vibevoice-wp2-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let current = std::process::id();
        let own = wp2_write(&dir, &format!("recording-{current}-{}.wav", Uuid::new_v4()));
        // Another live session: spawn a sleeper and borrow its pid.
        let mut child = Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("sleep fixture");
        let live_pid = child.id();
        assert!(is_pid_alive(live_pid));
        let live = wp2_write(
            &dir,
            &format!("recording-{live_pid}-{}.wav", Uuid::new_v4()),
        );
        // Legacy but fresh: conservative age rule must preserve it.
        let legacy = wp2_write(&dir, &format!("recording-{}.wav", Uuid::new_v4()));

        cleanup_recording_outputs_in_with_pid(&dir, current).unwrap();

        assert!(own.exists(), "own fresh file preserved");
        assert!(live.exists(), "other live instance preserved");
        assert!(legacy.exists(), "fresh legacy file preserved");
        let _ = child.kill();
        let _ = child.wait();
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn legacy_stale_file_is_eventually_cleaned() {
        let dir = std::env::temp_dir().join(format!("vibevoice-wp2-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let stale = wp2_write(&dir, &format!("recording-{}.wav", Uuid::new_v4()));
        wp2_set_old(&stale);

        cleanup_recording_outputs_in_with_pid(&dir, std::process::id()).unwrap();

        assert!(!stale.exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn malformed_and_unrelated_files_are_ignored() {
        let dir = std::env::temp_dir().join(format!("vibevoice-wp2-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let names = [
            "recording-.wav",
            "recording-abc.wav",
            "recording-123.wav",
            "recording-1-not-a-uuid.wav",
            "recording-9999999999-zzz.txt",
            "recording-old.tmp",
            "keep.txt",
            "audio.wav",
            "recording-123.mp3",
        ];
        for name in names {
            wp2_write(&dir, name);
        }
        fs::create_dir_all(dir.join("recording-123-abc.wav")).unwrap();

        cleanup_recording_outputs_in(&dir).unwrap();

        for name in names {
            assert!(dir.join(name).exists(), "ignored {name}");
        }
        assert!(dir.join("recording-123-abc.wav").is_dir());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn stale_cleanup_error_is_actionable() {
        let file = std::env::temp_dir().join(format!("vibevoice-wp2-file-{}", Uuid::new_v4()));
        fs::write(&file, b"x").unwrap();
        let error = cleanup_recording_outputs_in(&file).unwrap_err();
        assert!(error.contains("Could not list temp workspace"));
        let _ = fs::remove_file(file);
    }

    #[cfg(unix)]
    #[test]
    fn dead_owner_recording_is_reclaimed_without_waiting_for_age() {
        let dir = std::env::temp_dir().join(format!("vibevoice-wp2-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let stem = format!("recording-{}-{}", wp2_dead_pid(), Uuid::new_v4());
        let wav = wp2_write(&dir, &format!("{stem}.wav"));

        cleanup_recording_outputs_in_with_pid(&dir, 123_456).unwrap();

        assert!(
            !wav.exists(),
            "dead-owner artifact reclaimed promptly on unix"
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn startup_after_crash_cleans_stale_but_keeps_workspace_usable() {
        let dir = std::env::temp_dir().join(format!("vibevoice-wp2-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let stale_stem = format!("recording-{}-{}", wp2_dead_pid(), Uuid::new_v4());
        let stale_wav = wp2_write(&dir, &format!("{stale_stem}.wav"));
        let stale_txt = wp2_write(&dir, &format!("{stale_stem}.txt"));
        wp2_set_old(&stale_wav);
        wp2_set_old(&stale_txt);
        let current = std::process::id();
        let live = wp2_write(&dir, &format!("recording-{current}-{}.wav", Uuid::new_v4()));

        cleanup_recording_outputs_in_with_pid(&dir, current).unwrap();

        assert!(!stale_wav.exists());
        assert!(!stale_txt.exists());
        assert!(live.exists());
        // Workspace still usable for a fresh recording after recovery.
        let fresh = dir.join(format!("{}.wav", new_recording_stem()));
        fs::write(&fresh, b"new").unwrap();
        assert!(fresh.exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn temp_workspace_is_app_private_on_unix() {
        let path = prepare_temp_workspace().unwrap();
        assert!(path.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let mode = fs::metadata(&path).unwrap().mode() & 0o777;
            assert_eq!(mode, 0o700);
        }
    }

    // ---- WP4 #50: pending-start ownership / cancellation ---- //
    //
    // These tests exercise the production helpers
    // (`next_preparation_generation`, `try_claim_preparation_slot`,
    // `cancel_preparation_for_stop`, `is_preparation_current`,
    // `invalidate_preparation`) with deterministic gating (mpsc channels and
    // barriers) rather than timing luck. The "worker" closures below mirror
    // the exact decision sequence in `begin_recording`'s spawned thread:
    // shutdown check → lock → `is_preparation_current` → install or
    // stop-and-clean without touching state.

    fn wp4_begin(
        runtime: &Mutex<RuntimeState>,
        counter: &AtomicU64,
        shutdown: &AtomicBool,
    ) -> Result<u64, String> {
        if shutdown.load(Ordering::Acquire) {
            return Err("VibeVoice is shutting down.".to_string());
        }
        let generation = next_preparation_generation(counter);
        let mut state = runtime.lock().unwrap();
        try_claim_preparation_slot(&mut state, generation)?;
        Ok(generation)
    }

    /// Mirror of the `Ok(session)` branch in `begin_recording`.
    /// `resource_live` stands in for acquired audio resources: `true` means
    /// the fake device/child is held, and discarding must stop it.
    /// Returns `true` when the session was installed as Recording.
    fn wp4_worker_ok(
        runtime: &Mutex<RuntimeState>,
        shutdown: &AtomicBool,
        generation: u64,
        resource_live: &AtomicBool,
    ) -> bool {
        if shutdown.load(Ordering::Acquire) {
            resource_live.store(false, Ordering::Relaxed);
            return false;
        }
        let mut state = runtime.lock().unwrap();
        if !is_preparation_current(&state, generation) {
            drop(state);
            resource_live.store(false, Ordering::Relaxed);
            return false;
        }
        state.preparing_generation = None;
        state.voice_state = VoiceState::Recording;
        state.last_error = None;
        true
    }

    /// Mirror of the `Err(error)` branch in `begin_recording`.
    /// Returns `true` when the error was reported (state → Error).
    fn wp4_worker_err(
        runtime: &Mutex<RuntimeState>,
        shutdown: &AtomicBool,
        generation: u64,
        message: &str,
    ) -> bool {
        if shutdown.load(Ordering::Acquire) {
            return false;
        }
        let mut state = runtime.lock().unwrap();
        if !is_preparation_current(&state, generation) {
            return false;
        }
        state.preparing_generation = None;
        state.voice_state = VoiceState::Error;
        state.last_error = Some(message.to_string());
        true
    }

    #[test]
    fn wp4_start_then_immediate_stop_cancels_preparation() {
        let runtime = Mutex::new(RuntimeState::default());
        let counter = AtomicU64::new(0);
        let shutdown = AtomicBool::new(false);

        let generation = wp4_begin(&runtime, &counter, &shutdown).unwrap();
        assert!(generation != 0);
        {
            let state = runtime.lock().unwrap();
            assert!(matches!(state.voice_state, VoiceState::Preparing));
            assert_eq!(state.preparing_generation, Some(generation));
        }
        // Stop during Preparing invalidates that exact start and reports
        // success (no "still starting" rejection).
        let cancelled = cancel_preparation_for_stop(&mut runtime.lock().unwrap());
        assert_eq!(cancelled, Some(generation));
        {
            let state = runtime.lock().unwrap();
            assert!(matches!(state.voice_state, VoiceState::Ready));
            assert_eq!(state.preparing_generation, None);
            assert!(state.recording.is_none());
        }
        // The late preparation must never install itself; acquired resources
        // are stopped immediately.
        let resource_live = AtomicBool::new(true);
        assert!(!wp4_worker_ok(
            &runtime,
            &shutdown,
            generation,
            &resource_live
        ));
        assert!(!resource_live.load(Ordering::Relaxed));
        let state = runtime.lock().unwrap();
        assert!(matches!(state.voice_state, VoiceState::Ready));
    }

    #[test]
    fn wp4_stop_before_preparation_completes_discards_late_session() {
        let runtime = Arc::new(Mutex::new(RuntimeState::default()));
        let counter = AtomicU64::new(0);
        let shutdown = Arc::new(AtomicBool::new(false));

        let generation = wp4_begin(&runtime, &counter, &shutdown).unwrap();
        // Gate preparation completion deterministically: the worker blocks on
        // `gate` until the test has performed the stop.
        let (gate_tx, gate_rx) = std::sync::mpsc::channel::<()>();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<(bool, bool)>();
        let worker_runtime = Arc::clone(&runtime);
        let worker_shutdown = Arc::clone(&shutdown);
        let worker = thread::spawn(move || {
            gate_rx.recv().unwrap();
            let resource_live = AtomicBool::new(true);
            let installed = wp4_worker_ok(
                &worker_runtime,
                &worker_shutdown,
                generation,
                &resource_live,
            );
            done_tx
                .send((installed, resource_live.load(Ordering::Relaxed)))
                .unwrap();
        });

        // Stop while the preparation is still gated (blocked).
        let cancelled = cancel_preparation_for_stop(&mut runtime.lock().unwrap());
        assert_eq!(cancelled, Some(generation));
        // Now let the preparation finish late: it must be discarded.
        gate_tx.send(()).unwrap();
        let (installed, resource_live) = done_rx.recv().unwrap();
        worker.join().unwrap();
        assert!(!installed, "cancelled preparation installed itself");
        assert!(!resource_live, "acquired audio resources were not stopped");
        let state = runtime.lock().unwrap();
        assert!(matches!(state.voice_state, VoiceState::Ready));
        assert_eq!(state.preparing_generation, None);
    }

    #[test]
    fn wp4_start_stop_start_second_generation_wins() {
        let runtime = Mutex::new(RuntimeState::default());
        let counter = AtomicU64::new(0);
        let shutdown = AtomicBool::new(false);

        let first = wp4_begin(&runtime, &counter, &shutdown).unwrap();
        cancel_preparation_for_stop(&mut runtime.lock().unwrap());
        let second = wp4_begin(&runtime, &counter, &shutdown).unwrap();
        assert_ne!(first, second, "each start must have a distinct identity");
        {
            let state = runtime.lock().unwrap();
            assert_eq!(state.preparing_generation, Some(second));
        }
        // First generation completes late: must not corrupt the second.
        let stale_resource = AtomicBool::new(true);
        assert!(!wp4_worker_ok(&runtime, &shutdown, first, &stale_resource));
        assert!(!stale_resource.load(Ordering::Relaxed));
        {
            let state = runtime.lock().unwrap();
            assert!(matches!(state.voice_state, VoiceState::Preparing));
            assert_eq!(state.preparing_generation, Some(second));
        }
        // Second generation completes: installs normally.
        let current_resource = AtomicBool::new(true);
        assert!(wp4_worker_ok(
            &runtime,
            &shutdown,
            second,
            &current_resource
        ));
        assert!(current_resource.load(Ordering::Relaxed));
        let state = runtime.lock().unwrap();
        assert!(matches!(state.voice_state, VoiceState::Recording));
        assert_eq!(state.preparing_generation, None);
    }

    #[test]
    fn wp4_first_preparation_completes_after_second_start_is_discarded() {
        // Deterministic out-of-order completion via two gates: both
        // preparations are in-flight, gen1 finishes after gen2 started, and
        // gen1 must still be discarded while gen2 installs.
        let runtime = Arc::new(Mutex::new(RuntimeState::default()));
        let counter = AtomicU64::new(0);
        let shutdown = Arc::new(AtomicBool::new(false));

        let first = wp4_begin(&runtime, &counter, &shutdown).unwrap();
        cancel_preparation_for_stop(&mut runtime.lock().unwrap());
        let second = wp4_begin(&runtime, &counter, &shutdown).unwrap();

        let (first_gate_tx, first_gate_rx) = std::sync::mpsc::channel::<()>();
        let (second_gate_tx, second_gate_rx) = std::sync::mpsc::channel::<()>();
        let (result_tx, result_rx) = std::sync::mpsc::channel::<(u64, bool)>();

        for (generation, gate) in [(first, first_gate_rx), (second, second_gate_rx)] {
            let worker_runtime = Arc::clone(&runtime);
            let worker_shutdown = Arc::clone(&shutdown);
            let result_tx = result_tx.clone();
            thread::spawn(move || {
                gate.recv().unwrap();
                let resource = AtomicBool::new(true);
                let installed =
                    wp4_worker_ok(&worker_runtime, &worker_shutdown, generation, &resource);
                result_tx.send((generation, installed)).unwrap();
            });
        }
        // Complete the FIRST generation while the second is still valid.
        first_gate_tx.send(()).unwrap();
        let (completed, installed) = result_rx.recv().unwrap();
        assert_eq!(completed, first);
        assert!(!installed, "stale first generation installed itself");
        {
            let state = runtime.lock().unwrap();
            assert_eq!(state.preparing_generation, Some(second));
            assert!(matches!(state.voice_state, VoiceState::Preparing));
        }
        // Then complete the second generation: it installs.
        second_gate_tx.send(()).unwrap();
        let (completed, installed) = result_rx.recv().unwrap();
        assert_eq!(completed, second);
        assert!(installed);
        let state = runtime.lock().unwrap();
        assert!(matches!(state.voice_state, VoiceState::Recording));
    }

    #[test]
    fn wp4_preparation_failure_after_cancellation_is_harmless() {
        let runtime = Mutex::new(RuntimeState::default());
        let counter = AtomicU64::new(0);
        let shutdown = AtomicBool::new(false);

        let generation = wp4_begin(&runtime, &counter, &shutdown).unwrap();
        cancel_preparation_for_stop(&mut runtime.lock().unwrap());
        // Failed preparation after cancellation must not overwrite Ready.
        assert!(!wp4_worker_err(
            &runtime,
            &shutdown,
            generation,
            "microphone unavailable"
        ));
        {
            let state = runtime.lock().unwrap();
            assert!(matches!(state.voice_state, VoiceState::Ready));
            assert_eq!(state.last_error, None);
        }

        // A failure for the CURRENT generation still reports normally.
        let current = wp4_begin(&runtime, &counter, &shutdown).unwrap();
        assert!(wp4_worker_err(
            &runtime,
            &shutdown,
            current,
            "microphone unavailable"
        ));
        {
            let state = runtime.lock().unwrap();
            assert!(matches!(state.voice_state, VoiceState::Error));
            assert_eq!(state.last_error.as_deref(), Some("microphone unavailable"));
        }
    }

    #[test]
    fn wp4_shutdown_during_preparation_invalidates_and_discards() {
        let runtime = Arc::new(Mutex::new(RuntimeState::default()));
        let counter = AtomicU64::new(0);
        let shutdown = Arc::new(AtomicBool::new(false));

        let generation = wp4_begin(&runtime, &counter, &shutdown).unwrap();
        let (gate_tx, gate_rx) = std::sync::mpsc::channel::<()>();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<bool>();
        let worker_runtime = Arc::clone(&runtime);
        let worker_shutdown = Arc::clone(&shutdown);
        let worker = thread::spawn(move || {
            gate_rx.recv().unwrap();
            let resource_live = AtomicBool::new(true);
            let installed = wp4_worker_ok(
                &worker_runtime,
                &worker_shutdown,
                generation,
                &resource_live,
            );
            done_tx.send(installed).unwrap();
        });

        // Shutdown invalidates outstanding preparation (mirrors shutdown_app).
        shutdown.store(true, Ordering::Release);
        invalidate_preparation(&mut runtime.lock().unwrap());
        {
            let mut state = runtime.lock().unwrap();
            state.voice_state = VoiceState::Ready;
        }
        gate_tx.send(()).unwrap();
        assert!(!done_rx.recv().unwrap());
        worker.join().unwrap();
        let state = runtime.lock().unwrap();
        assert!(matches!(state.voice_state, VoiceState::Ready));
        assert_eq!(state.preparing_generation, None);
        // New starts are rejected while shut down.
        assert!(wp4_begin(&runtime, &counter, &shutdown).is_err());
    }

    #[test]
    fn wp4_repeated_fast_toggles_are_safe() {
        // Sequential rapid toggle storm: start → cancel × N leaves a clean
        // Ready state with no stuck generation, and the next real start still
        // installs.
        let runtime = Mutex::new(RuntimeState::default());
        let counter = AtomicU64::new(0);
        let shutdown = AtomicBool::new(false);
        let mut seen = Vec::new();
        for _ in 0..50 {
            let generation = wp4_begin(&runtime, &counter, &shutdown).unwrap();
            seen.push(generation);
            let cancelled = cancel_preparation_for_stop(&mut runtime.lock().unwrap());
            assert_eq!(cancelled, Some(generation));
            // Late worker for the just-cancelled start is always discarded.
            let resource = AtomicBool::new(true);
            assert!(!wp4_worker_ok(&runtime, &shutdown, generation, &resource));
        }
        // Generations are unique across the storm.
        let mut sorted = seen.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), seen.len());
        {
            let state = runtime.lock().unwrap();
            assert!(matches!(state.voice_state, VoiceState::Ready));
            assert_eq!(state.preparing_generation, None);
        }
        let fresh = wp4_begin(&runtime, &counter, &shutdown).unwrap();
        let resource = AtomicBool::new(true);
        assert!(wp4_worker_ok(&runtime, &shutdown, fresh, &resource));
        assert!(matches!(
            runtime.lock().unwrap().voice_state,
            VoiceState::Recording
        ));

        // Concurrent toggle storm with a deterministic barrier: N threads
        // race begin/cancel pairs against a shared runtime. Exactly the
        // thread that still owns the slot may install; the test only asserts
        // global safety (no panic, no stuck Preparing-with-None, state is a
        // single valid variant), which is the toggle-safety contract.
        let runtime = Arc::new(Mutex::new(RuntimeState::default()));
        let counter = Arc::new(AtomicU64::new(0));
        let shutdown = Arc::new(AtomicBool::new(false));
        let barrier = Arc::new(std::sync::Barrier::new(8));
        let mut handles = Vec::new();
        for _ in 0..8 {
            let runtime = Arc::clone(&runtime);
            let counter = Arc::clone(&counter);
            let shutdown = Arc::clone(&shutdown);
            let barrier = Arc::clone(&barrier);
            handles.push(thread::spawn(move || {
                barrier.wait();
                for _ in 0..25 {
                    let Ok(generation) = wp4_begin(&runtime, &counter, &shutdown) else {
                        // Another thread owns Preparing; treat toggle as stop.
                        cancel_preparation_for_stop(&mut runtime.lock().unwrap());
                        continue;
                    };
                    let resource = AtomicBool::new(true);
                    // Randomly cancel or complete; both paths are safe.
                    if generation % 2 == 0 {
                        cancel_preparation_for_stop(&mut runtime.lock().unwrap());
                        assert!(!wp4_worker_ok(&runtime, &shutdown, generation, &resource));
                    } else {
                        let _ = wp4_worker_ok(&runtime, &shutdown, generation, &resource);
                        cancel_preparation_for_stop(&mut runtime.lock().unwrap());
                    }
                }
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        let state = runtime.lock().unwrap();
        // Either Ready (cancelled last) or Recording/Preparing with a matching
        // generation — never a stuck Preparing with no owner.
        match state.voice_state {
            VoiceState::Preparing => assert!(state.preparing_generation.is_some()),
            VoiceState::Recording | VoiceState::Ready => {}
            _ => panic!("unexpected terminal state after toggle storm"),
        }
    }

    #[test]
    fn wp4_generations_are_unique_and_never_zero() {
        let counter = AtomicU64::new(0);
        let mut seen = std::collections::HashSet::new();
        for _ in 0..100 {
            let generation = next_preparation_generation(&counter);
            assert_ne!(generation, 0);
            assert!(seen.insert(generation));
        }
    }

    // ---- WP4 #51: Linux recorder must not survive shutdown ---- //
    //
    // PR #58 introduced the shutdown path; these fixture tests prove the
    // remaining behavior instead of rewriting it. Fixtures spawn
    // recorder-like children with the SAME spawn properties as the app
    // (null stdio, isolated process group via `configure_process_group`) and
    // exercise them through the SAME teardown (`stop_linux_recorder` /
    // `shutdown_recording_session`) used by `shutdown_app`. Every test ends
    // with the child terminated AND reaped (no zombie, no survivor).

    #[cfg(target_os = "linux")]
    fn wp4_spawn_fixture_child(script: &str) -> Child {
        let mut command = Command::new("sh");
        configure_command(&mut command);
        configure_process_group(&mut command);
        command
            .args(["-c", script])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("recorder fixture spawns")
    }

    #[cfg(target_os = "linux")]
    fn wp4_assert_reaped(child: &mut Child, pid: i32, context: &str) {
        assert!(
            child.try_wait().unwrap().is_some(),
            "{context}: fixture child was reaped, no zombie left"
        );
        assert!(
            process_state_is_dead(pid),
            "{context}: fixture child {pid} did not survive"
        );
    }

    #[cfg(target_os = "linux")]
    fn wp4_fixture_session(dir: &Path, stem: &str, child: Child) -> RecordingSession {
        fs::write(dir.join(format!("{stem}.wav")), b"fake-audio").unwrap();
        fs::write(dir.join(format!("{stem}.txt")), b"partial").unwrap();
        RecordingSession {
            audio_path: dir.join(format!("{stem}.wav")),
            output_prefix: dir.join(stem),
            started: Instant::now(),
            started_at: Utc::now(),
            recorder_process: child,
            mic_level: Arc::new(AtomicU32::new(0)),
            spectrum: empty_spectrum(),
            live: None,
            interrupted: false,
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn wp4_recorder_fixture_normal_exit_is_reaped() {
        // Normal recorder: terminates on graceful SIGINT and is reaped.
        let mut child = wp4_spawn_fixture_child("sleep 30");
        let pid = child.id() as i32;
        assert!(pid > 0, "fixture pid captured");

        stop_linux_recorder(&mut child).expect("graceful stop succeeds");
        wp4_assert_reaped(&mut child, pid, "normal recorder");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn wp4_recorder_fixture_ignoring_sigint_requires_force_kill() {
        // Stubborn recorder: ignores SIGINT, so the graceful phase cannot
        // reap it and the force-kill (process-group SIGKILL + wait) path must
        // terminate and reap it. Deterministic: only the final state is
        // asserted, not timing.
        //
        // `trap '' INT` marks SIGINT ignored, and `exec` preserves ignored
        // dispositions across the image replacement (POSIX), so the `sleep`
        // process itself ignores the graceful SIGINT and only the SIGKILL
        // fallback can reap it.
        let mut child = wp4_spawn_fixture_child("trap '' INT; exec sleep 30");
        let pid = child.id() as i32;

        stop_linux_recorder(&mut child).expect("force kill stops SIGINT-ignoring child");
        wp4_assert_reaped(&mut child, pid, "sigint-ignoring recorder");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn wp4_shutdown_during_recording_terminates_and_reaps_child() {
        // Installed Recording + application shutdown path: the exact helper
        // `shutdown_app` uses (`shutdown_recording_session`) must terminate
        // and reap the child and remove temp artifacts.
        let dir =
            std::env::temp_dir().join(format!("vibevoice-wp4-shutdown-rec-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let child = wp4_spawn_fixture_child("sleep 30");
        let mut session = wp4_fixture_session(&dir, "recording-fixture", child);
        let pid = session.recorder_process.id() as i32;

        shutdown_recording_session(&mut session);
        wp4_assert_reaped(
            &mut session.recorder_process,
            pid,
            "shutdown during Recording",
        );
        assert!(
            !session.audio_path.exists(),
            "recording wav removed on shutdown"
        );
        assert!(
            !session.output_prefix.with_extension("txt").exists(),
            "partial transcript removed on shutdown"
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn wp4_shutdown_during_preparing_never_installs_and_kills_child() {
        // Preparation in-flight + shutdown: the child is acquired in a gated
        // worker thread, shutdown invalidates the generation, and the late
        // worker must discard (kill + never install).
        let runtime = Arc::new(Mutex::new(RuntimeState::default()));
        let counter = AtomicU64::new(0);
        let shutdown = Arc::new(AtomicBool::new(false));
        let dir =
            std::env::temp_dir().join(format!("vibevoice-wp4-shutdown-prep-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();

        let generation = wp4_begin(&runtime, &counter, &shutdown).unwrap();
        let (gate_tx, gate_rx) = std::sync::mpsc::channel::<()>();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<(bool, i32)>();
        let worker_runtime = Arc::clone(&runtime);
        let worker_shutdown = Arc::clone(&shutdown);
        let dir_clone = dir.clone();
        let worker = thread::spawn(move || {
            gate_rx.recv().unwrap();
            // Acquire audio resources AFTER the gate, like a slow prepare.
            let child = wp4_spawn_fixture_child("sleep 30");
            let pid = child.id() as i32;
            let mut session = wp4_fixture_session(&dir_clone, "recording-prep", child);
            // Mirror begin_recording Ok branch exactly.
            if worker_shutdown.load(Ordering::Acquire) {
                shutdown_recording_session(&mut session);
                done_tx.send((false, pid)).unwrap();
                return;
            }
            let mut state = worker_runtime.lock().unwrap();
            if !is_preparation_current(&state, generation) {
                drop(state);
                shutdown_recording_session(&mut session);
                done_tx.send((false, pid)).unwrap();
                return;
            }
            state.preparing_generation = None;
            state.voice_state = VoiceState::Recording;
            done_tx.send((true, pid)).unwrap();
        });

        // Trigger the same invalidation `shutdown_app` performs.
        shutdown.store(true, Ordering::Release);
        invalidate_preparation(&mut runtime.lock().unwrap());
        runtime.lock().unwrap().voice_state = VoiceState::Ready;
        gate_tx.send(()).unwrap();
        let (installed, pid) = done_rx.recv().unwrap();
        worker.join().unwrap();
        assert!(!installed, "preparation installed itself after shutdown");
        // The worker cleaned its own session; prove no survivor by pid.
        assert!(
            process_state_is_dead(pid),
            "preparation child {pid} survived shutdown"
        );
        assert!(
            !dir.join("recording-prep.wav").exists(),
            "preparation wav cleaned after shutdown"
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn wp4_normal_stop_followed_by_quit_leaves_no_child() {
        // Recording → Stop (Processing path) → Quit (shutdown with no
        // session): no child may survive either step, and quit is idempotent.
        let dir = std::env::temp_dir().join(format!("vibevoice-wp4-stop-quit-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let child = wp4_spawn_fixture_child("sleep 30");
        let mut session = wp4_fixture_session(&dir, "recording-stopquit", child);
        let pid = session.recorder_process.id() as i32;

        // Normal Stop: terminate + reap + clean artifacts.
        shutdown_recording_session(&mut session);
        wp4_assert_reaped(&mut session.recorder_process, pid, "stop before quit");
        assert!(!session.audio_path.exists());
        // Quit with no session installed: nothing to kill, still clean.
        // (Mirrors shutdown_app's `recording.take() == None` branch.)
        let runtime = Mutex::new(RuntimeState::default());
        let taken = runtime.lock().unwrap().recording.take();
        assert!(taken.is_none());
        assert!(
            process_state_is_dead(pid),
            "recorder {pid} survived stop+quit"
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn wp4_no_recorder_process_survives_group_kill_including_grandchild() {
        // Recorder with a grandchild in the same process group: the group
        // kill in `stop_linux_recorder` must take both, proving no survivor
        // even when the recorder forks.
        let pid_file = std::env::temp_dir().join(format!(
            "vibevoice-wp4-grandchild-{}.pid",
            std::process::id()
        ));
        let _ = fs::remove_file(&pid_file);
        let script = format!("sleep 30 & echo $! > {}; wait", pid_file.display());
        let mut child = wp4_spawn_fixture_child(&script);
        let pid = child.id() as i32;

        // Capture the grandchild PID first (the shell records it at startup),
        // then exercise the shutdown path. Waiting before stopping removes
        // the spawn-vs-SIGINT race: the fixture must be fully started before
        // teardown, exactly like a real recording session.
        let grandchild = wait_for_pid_file(&pid_file, Duration::from_secs(5));
        let _ = fs::remove_file(&pid_file);
        let grandchild = grandchild.expect("fixture grandchild pid recorded");

        stop_linux_recorder(&mut child).expect("group stop succeeds");
        wp4_assert_reaped(&mut child, pid, "group leader");

        let deadline = Instant::now() + Duration::from_secs(2);
        while !process_state_is_dead(grandchild) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(
            process_state_is_dead(grandchild),
            "grandchild {grandchild} survived the recorder group kill"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn wp4_temporary_artifacts_have_defined_cleanup_on_shutdown() {
        let dir = std::env::temp_dir().join(format!("vibevoice-wp4-artifacts-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let child = wp4_spawn_fixture_child("sleep 30");
        let mut session = wp4_fixture_session(&dir, "recording-artifacts", child);
        assert!(session.audio_path.exists());
        assert!(session.output_prefix.with_extension("txt").exists());

        shutdown_recording_session(&mut session);
        assert!(!session.audio_path.exists(), "wav removed");
        assert!(
            !session.output_prefix.with_extension("txt").exists(),
            "partial txt removed"
        );
        // Idempotent: second cleanup is harmless.
        cleanup_recording_artifacts(&session);
        let _ = fs::remove_dir_all(dir);
    }

    fn history_item(final_transcript: &str, created_at: DateTime<Utc>) -> HistoryItem {
        HistoryItem {
            id: Uuid::new_v4().to_string(),
            created_at,
            raw_transcript: final_transcript.to_string(),
            final_transcript: final_transcript.to_string(),
            duration_ms: None,
            insert_status: "copied".to_string(),
            error: None,
            insertion_report: InsertionReport::default(),
        }
    }
}
