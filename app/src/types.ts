import {
  AlertTriangle,
  CheckCircle2,
  Clipboard,
  Loader2,
  Mic,
  Square,
} from "lucide-react";
import type { LucideIcon } from "lucide-react";

export type TabKey = "home" | "history" | "settings";
export type VoiceState = "Ready" | "Preparing" | "Recording" | "Processing" | "Inserted" | "Copied" | "Error";
export type Phase = "ready" | "preparing" | "recording" | "transcribing" | "inserted" | "copied" | "error";
export type Tone = "good" | "warn" | "bad" | "neutral" | "accent";

export type OutputMode = "verbatim" | "clean" | "polished" | "prompt" | "terminal";

export type Settings = {
  whisper_binary_path: string;
  model_path: string;
  fast_model_path: string;
  model_strategy: "auto" | "base_only";
  output_mode: OutputMode;
  transcription_timeout_seconds: number;
  transcription_threads: number;
  hotkey: string;
  recording_mode: "toggle" | "hold";
  auto_paste: boolean;
  clipboard_fallback: boolean;
  dictionary_cleanup: boolean;
  history_enabled: boolean;
  max_history_entries: number;
  history_retention_days: number;
  pill_always_on_top: boolean;
  start_on_login: boolean;
  live_transcription: boolean;
  onboarding_complete: boolean;
};

export type Diagnostics = {
  whisper_found: boolean;
  model_found: boolean;
  mic_available: boolean;
  clipboard_tool: string | null;
  paste_tool: string | null;
  whisper_path: string | null;
  model_path: string | null;
  recorder: string | null;
  input_device: string | null;
  platform: string;
  setup_available: boolean;
  setup_script_path: string | null;
  setup_command: string | null;
  last_error: string | null;
};

export type InsertionOutcome = "inserted" | "copied_only" | "failed" | "cancelled";

export type InsertionReport = {
  outcome: InsertionOutcome;
  copy_status: string;
  paste_status: string;
  clipboard_restored: boolean;
  error: string | null;
  warning?: string | null;
};

export type HistoryItem = {
  id: string;
  created_at: string;
  raw_transcript: string;
  final_transcript: string;
  duration_ms: number | null;
  insert_status: string;
  error: string | null;
  insertion_report: InsertionReport;
};

export type DictionaryRule = {
  id: string;
  spoken: string;
  replacement: string;
  enabled: boolean;
};

/** How the hotkey and paste reach other apps on this desktop. */
export type DesktopIntegration = {
  hotkey_backend: "portal" | "native" | "unavailable";
  paste_backend: "portal" | "native" | "unavailable";
  /** False when auto-paste still needs a one-time system permission. */
  paste_ready: boolean;
  /** Plain-language next step for the user, or null when nothing is needed. */
  hint: string | null;
};

export type AppState = {
  desktop_integration?: DesktopIntegration;
  whisper_update?: WhisperCatalog;
  app_version: string;
  voice_state: VoiceState;
  settings: Settings;
  diagnostics: Diagnostics;
  history: HistoryItem[];
  dictionary: DictionaryRule[];
  last_transcript: string | null;
  last_error: string | null;
  mic_level: number;
  mic_bands: number[];
  recording_started_at: string | null;
  last_transcription_metrics?: {
    audio_ms: number;
    transcription_ms: number;
    session_ms: number;
    threads: number;
    preprocessing_ms: number;
    postprocess_ms: number;
    insertion_ms: number;
    stop_to_insert_ms: number;
    model_variant: string;
    fast_model_fallback: boolean;
    cpu_time_ms: number | null;
    average_cpu_percent: number | null;
    peak_memory_mb: number | null;
  } | null;
};

export type WhisperCatalog = {
  engine_version: string;
  engine_supported: boolean;
  model_name: string;
  model_bytes: number;
  fast_model_name: string;
  fast_model_bytes: number;
  busy: boolean;
};

export type WhisperProgress = {
  component: "engine" | "model" | "fast_model";
  stage: string;
  downloaded_bytes: number;
  total_bytes: number;
  message: string;
};

export type MeterPayload = {
  mic_level: number;
  mic_bands: number[];
};

export type UpdateStatus = {
  state: "idle" | "checking" | "available" | "current" | "installing" | "installed" | "error";
  latestVersion: string | null;
  releaseUrl: string;
  message: string;
  canInstall: boolean;
};

export const fallbackState: AppState = {
  app_version: "0.2.82",
  voice_state: "Ready",
  settings: {
    whisper_binary_path: "auto",
    model_path: "auto",
    fast_model_path: "auto",
    model_strategy: "base_only",
    output_mode: "clean",
    transcription_timeout_seconds: 900,
    transcription_threads: 0,
    hotkey: "Ctrl+Alt+Space",
    recording_mode: "toggle",
    auto_paste: true,
    clipboard_fallback: true,
    dictionary_cleanup: true,
    history_enabled: false,
    max_history_entries: 100,
    history_retention_days: 0,
    pill_always_on_top: true,
    start_on_login: false,
    live_transcription: true,
    onboarding_complete: false,
  },
  diagnostics: {
    whisper_found: false,
    model_found: false,
    mic_available: false,
    clipboard_tool: null,
    paste_tool: null,
    whisper_path: null,
    model_path: null,
    recorder: null,
    input_device: null,
    platform: "unknown",
    setup_available: false,
    setup_script_path: null,
    setup_command: null,
    last_error: null,
  },
  history: [],
  dictionary: [],
  last_transcript: null,
  last_error: null,
  mic_level: 0,
  mic_bands: [],
  recording_started_at: null,
};

export const stateToPhase: Record<VoiceState, Phase> = {
  Ready: "ready",
  Preparing: "preparing",
  Recording: "recording",
  Processing: "transcribing",
  Inserted: "inserted",
  Copied: "copied",
  Error: "error",
};

export const phaseCopy: Record<Phase, string> = {
  ready: "Ready",
  preparing: "Starting",
  recording: "Recording",
  transcribing: "Transcribing",
  inserted: "Inserted",
  copied: "Copied",
  error: "Error",
};

export const phaseTone: Record<Phase, Tone> = {
  ready: "good",
  preparing: "accent",
  recording: "warn",
  transcribing: "accent",
  inserted: "good",
  copied: "good",
  error: "bad",
};

export const phaseIcons: Record<Phase, LucideIcon> = {
  ready: CheckCircle2,
  preparing: Loader2,
  recording: Mic,
  transcribing: Loader2,
  inserted: CheckCircle2,
  copied: Clipboard,
  error: AlertTriangle,
};

export function formatDuration(duration: number | null) {
  if (!duration) return "";
  if (duration < 1000) return `${duration} ms`;
  return `${(duration / 1000).toFixed(1)} s`;
}

export function actionLabel(state: VoiceState) {
  if (state === "Recording") return "Stop recording";
  if (state === "Preparing") return "Cancel start";
  if (state === "Processing") return "Cancel transcription";
  return "Start recording";
}

export function actionIcon(state: VoiceState): LucideIcon {
  if (state === "Recording") return Square;
  if (state === "Preparing" || state === "Processing") return Loader2;
  return Mic;
}
