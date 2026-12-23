import { useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { PILL_REGIONS, PillWindow } from "./PillWindow";
import type { PillView } from "./PillWindow";
import { fallbackState } from "./types";
import type { AppState, InsertionReport, MeterPayload, VoiceState } from "./types";
import type { BandSource } from "./Waveform";
import "./pill.css";

const DONE_MS = 1100;
const NOTICE_MS = 5000;
const LEAVE_MS = 260;
const SHRINK_MS = 230;

const isMac = typeof navigator !== "undefined" && /Mac/.test(navigator.userAgent);

type Outcome = { view: "done" | "notice"; text: string };

const COPIED: Outcome = { view: "notice", text: `Copied. Press ${isMac ? "⌘V" : "Ctrl+V"} to paste.` };

/** What to flash when a dictation finishes, or null when nothing needs saying. */
export function outcomeFor(previous: VoiceState, next: AppState): Outcome | null {
  if (previous === next.voice_state) return null;
  switch (next.voice_state) {
    case "Inserted":
      return next.last_error ? { view: "notice", text: next.last_error } : { view: "done", text: "" };
    case "Copied":
      return COPIED;
    case "Error":
      return { view: "notice", text: next.last_error ?? "Something went wrong. Open VibeVoice for details." };
    case "Ready":
      return previous === "Processing" && next.last_error ? { view: "notice", text: next.last_error } : null;
    default:
      return null;
  }
}

export function viewFor(voice: VoiceState, outcome: Outcome | null, hovered: boolean): PillView {
  if (voice === "Preparing" || voice === "Recording") return "recording";
  if (voice === "Processing") return "busy";
  if (outcome) return outcome.view;
  return hovered ? "controls" : "idle";
}

export default function PillApp() {
  const currentWindow = useMemo(() => getCurrentWindow(), []);
  const [state, setState] = useState<AppState>(fallbackState);
  const [outcome, setOutcome] = useState<Outcome | null>(null);
  const [hovered, setHovered] = useState(false);
  const [seconds, setSeconds] = useState(0);
  const [placed, setPlaced] = useState(false);
  const bands = useRef<BandSource>({ values: [], notify: () => undefined });
  const voice = useRef<VoiceState | null>(null);
  const sequence = useRef(0);
  const leaveTimer = useRef(0);
  const region = useRef(PILL_REGIONS.notice);

  async function refresh() {
    const request = ++sequence.current;
    const next = await invoke<AppState>("get_app_state");
    if (request !== sequence.current) return;
    if (voice.current !== null && voice.current !== next.voice_state) setOutcome(outcomeFor(voice.current, next));
    voice.current = next.voice_state;
    setState(next);
  }

  useEffect(() => {
    refresh().catch(() => undefined);
    const subscriptions = [
      listen("vibevoice-state-changed", () => void refresh().catch(() => undefined)),
      listen<MeterPayload>("vibevoice-meter-changed", ({ payload }) => {
        bands.current.values = payload.mic_bands ?? [];
        bands.current.notify();
      }),
    ];
    return () => {
      window.clearTimeout(leaveTimer.current);
      subscriptions.forEach((subscription) => void subscription.then((stop) => stop()).catch(() => undefined));
    };
  }, []);

  useEffect(() => {
    bands.current.values = [];
    const started = state.voice_state === "Recording" && state.recording_started_at ? Date.parse(state.recording_started_at) : NaN;
    const tick = () => setSeconds(Number.isNaN(started) ? 0 : Math.max(0, Math.floor((Date.now() - started) / 1000)));
    tick();
    if (Number.isNaN(started)) return;
    const timer = window.setInterval(tick, 1000);
    return () => window.clearInterval(timer);
  }, [state.voice_state, state.recording_started_at]);

  useEffect(() => {
    if (!outcome || hovered) return;
    const timer = window.setTimeout(() => setOutcome(null), outcome.view === "done" ? DONE_MS : NOTICE_MS);
    return () => window.clearTimeout(timer);
  }, [outcome, hovered]);

  const view = viewFor(state.voice_state, outcome, hovered);

  // Grow the native hit area before the capsule expands, and shrink it only after it has closed.
  useEffect(() => {
    const next = PILL_REGIONS[view];
    const previous = region.current;
    const apply = (size: { width: number; height: number }) => {
      region.current = size;
      invoke("set_pill_region", size).catch(() => undefined).finally(() => setPlaced(true));
    };
    const union = { width: Math.max(next.width, previous.width), height: Math.max(next.height, previous.height) };
    if (!placed) return apply(next);
    if (union.width !== previous.width || union.height !== previous.height) apply(union);
    const timer = window.setTimeout(() => apply(next), SHRINK_MS);
    return () => window.clearTimeout(timer);
  }, [view, placed]);

  function handleHover(inside: boolean) {
    window.clearTimeout(leaveTimer.current);
    if (inside) setHovered(true);
    else leaveTimer.current = window.setTimeout(() => setHovered(false), LEAVE_MS);
  }

  /** `feedback` covers actions that can repeat without any change of voice state. */
  async function run<T>(command: string, args?: Record<string, unknown>, feedback?: (result: T) => Outcome) {
    let result: Outcome | undefined;
    try {
      const value = await invoke<T>(command, args);
      result = feedback?.(value);
    } catch (error) {
      result = { view: "notice", text: error instanceof Error ? error.message : String(error) };
    }
    await refresh().catch(() => undefined);
    if (result) setOutcome(result);
  }

  function pasteFeedback(report: InsertionReport): Outcome {
    if (report.outcome === "inserted") return { view: "done", text: "" };
    if (report.outcome === "copied_only") return COPIED;
    return { view: "notice", text: report.error ?? "Could not paste. Try Copy instead." };
  }

  if (!placed) return null;
  return (
    <PillWindow
      view={view}
      state={state}
      notice={outcome?.text ?? ""}
      seconds={seconds}
      bands={bands}
      onHover={handleHover}
      onDrag={() => void currentWindow.startDragging().catch(() => undefined)}
      onStart={() => void run("start_recording")}
      onStop={() => void run("stop_recording")}
      onCancel={() => void run(state.voice_state === "Processing" ? "cancel_transcription" : "cancel_recording")}
      onCopy={() => void run("copy_text", { text: state.last_transcript }, () => COPIED)}
      onPaste={() => void run("insert_text", { text: state.last_transcript }, pasteFeedback)}
      onOpenMain={() => {
        setOutcome(null);
        void run("show_main_window");
      }}
    />
  );
}
