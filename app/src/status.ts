import type { AppState, Tone } from "./types";

export type Status = {
  title: string;
  detail: string;
  tone: Tone;
  /** Original error text, for people who want the exact reason. */
  reason?: string;
};

export type FixAction = "recheck" | "install_engine" | "install_model" | "run_setup" | "open_guide" | "allow_paste" | "copy_instead" | "change_shortcut";

export type Check = {
  key: "microphone" | "engine" | "model" | "shortcut" | "paste";
  label: string;
  ok: boolean;
  detail: string;
  fix?: { label: string; action: FixAction };
};

const isMac = (platform: string) => /mac|darwin/i.test(platform);
const pasteKeys = (platform: string) => (isMac(platform) ? "Cmd+V" : "Ctrl+V");
const pasteFailure = /paste|clipboard|insert|virtual keyboard|wtype|ydotool|xdotool|portal/i;

export function isBusy(state: AppState) {
  return ["Preparing", "Recording", "Processing"].includes(state.voice_state);
}

/** The last dictation has text, but it did not reach the app. Other errors leave an older transcript in place. */
export function pasteFailed(state: AppState) {
  return state.voice_state === "Error" && Boolean(state.last_transcript) && pasteFailure.test(state.last_error ?? "");
}

export function describeStatus(state: AppState): Status {
  const error = state.last_error ?? "";
  switch (state.voice_state) {
    case "Preparing":
      return { title: "Opening the microphone", detail: "Start talking when this says Listening.", tone: "accent" };
    case "Recording":
      return {
        title: "Listening",
        detail: state.settings.recording_mode === "hold" ? "Let go of the shortcut when you are done." : "Press the shortcut again when you are done.",
        tone: "warn",
      };
    case "Processing":
      return { title: "Writing it down", detail: "This happens on your computer, not online.", tone: "accent" };
    case "Inserted":
      return { title: "Pasted", detail: error || "Your words went into the window in front.", tone: "good" };
    case "Copied":
      return { title: "Copied", detail: `Press ${pasteKeys(state.diagnostics.platform)} where you want your words.`, tone: "good" };
    case "Error":
      if (pasteFailed(state)) {
        return {
          title: "Not pasted",
          detail: `Your words are safe below. Copy them, then press ${pasteKeys(state.diagnostics.platform)} where you want them.`,
          tone: "bad",
          reason: error,
        };
      }
      return { title: "That did not work", detail: error || "Try recording again.", tone: "bad" };
    default:
      return { title: "Ready", detail: "", tone: "good" };
  }
}

/** The things dictation depends on, each with one sentence and one way to fix it. */
export function setupChecks(state: AppState): Check[] {
  const { diagnostics, settings, whisper_update: catalog, desktop_integration: desktop } = state;
  const modelSize = catalog ? ` It is a ${Math.round(catalog.model_bytes / 1_000_000)} MB download.` : "";
  const manualSetup: Check["fix"] = diagnostics.setup_available
    ? { label: "Run setup", action: "run_setup" }
    : { label: "Open install guide", action: "open_guide" };
  const shortcutWorks = desktop?.hotkey_backend !== "unavailable";
  const canPaste = desktop ? desktop.paste_backend !== "unavailable" : Boolean(diagnostics.paste_tool);
  const pasteReady = canPaste && (desktop?.paste_ready ?? true);
  // The backend sends one hint for both, and the shortcut takes priority, so pasting uses its own words.
  const shortcutHint = !shortcutWorks || pasteReady || !settings.auto_paste ? desktop?.hint : null;

  return [
    {
      key: "microphone",
      label: "Microphone",
      ok: diagnostics.mic_available,
      detail: diagnostics.mic_available
        ? diagnostics.input_device || "Connected."
        : "No microphone found. Plug one in or turn it on in your sound settings.",
      fix: { label: "Check again", action: "recheck" },
    },
    {
      key: "engine",
      label: "Speech engine",
      ok: diagnostics.whisper_found,
      detail: diagnostics.whisper_found ? "Installed."
        : isMac(diagnostics.platform) ? "In Terminal, run: brew install whisper-cpp"
          : "The speech engine is not installed yet.",
      fix: catalog?.engine_supported ? { label: "Install engine", action: "install_engine" }
        : isMac(diagnostics.platform) ? { label: "Check again", action: "recheck" } : manualSetup,
    },
    {
      key: "model",
      label: "Speech model",
      ok: diagnostics.model_found,
      detail: diagnostics.model_found ? "Installed." : `The speech model is missing.${modelSize}`,
      fix: catalog ? { label: "Download model", action: "install_model" } : manualSetup,
    },
    {
      key: "shortcut",
      label: "Shortcut",
      ok: shortcutWorks,
      detail: shortcutHint || (shortcutWorks ? settings.hotkey : "The shortcut does not work on this desktop. Use the floating pill instead."),
      fix: { label: "Change shortcut", action: "change_shortcut" },
    },
    {
      key: "paste",
      label: "Pasting",
      ok: !settings.auto_paste || pasteReady,
      detail: !settings.auto_paste
        ? "Off. Your words are not pasted for you."
        : pasteReady
          ? "Your words go straight into the app you are using."
          : canPaste
            ? "Your system asks once before VibeVoice may paste."
            : "This desktop cannot paste for you. VibeVoice can copy your words instead.",
      fix: canPaste ? { label: "Allow pasting", action: "allow_paste" } : { label: "Copy instead", action: "copy_instead" },
    },
  ];
}

/** Without these there is no dictation at all; the others only make it less convenient. */
export function blocksDictation(check: Check) {
  return !check.ok && (check.key === "microphone" || check.key === "engine" || check.key === "model");
}
