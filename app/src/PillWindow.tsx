import { AppWindow, Check, ClipboardPaste, Copy, Mic, X } from "lucide-react";
import { useRef } from "react";
import type { MouseEvent, RefObject } from "react";
import { phaseCopy, stateToPhase } from "./types";
import type { AppState } from "./types";
import { Waveform } from "./Waveform";
import type { BandSource } from "./Waveform";

export type PillView = "idle" | "controls" | "recording" | "busy" | "done" | "notice";

/** Hit area of each view in CSS pixels, anchored to the bottom centre of the window. */
export const PILL_REGIONS: Record<PillView, { width: number; height: number }> = {
  idle: { width: 56, height: 20 },
  controls: { width: 152, height: 46 },
  recording: { width: 196, height: 46 },
  busy: { width: 124, height: 46 },
  done: { width: 60, height: 46 },
  notice: { width: 300, height: 56 },
};

function formatClock(seconds: number) {
  return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
}

export function PillWindow({
  view,
  state,
  notice,
  seconds,
  bands,
  onHover,
  onDrag,
  onStart,
  onStop,
  onCancel,
  onCopy,
  onPaste,
  onOpenMain,
}: {
  view: PillView;
  state: Pick<AppState, "voice_state" | "last_transcript">;
  notice: string;
  seconds: number;
  bands: RefObject<BandSource>;
  onHover: (inside: boolean) => void;
  onDrag: () => void;
  onStart: () => void;
  onStop: () => void;
  onCancel: () => void;
  onCopy: () => void;
  onPaste: () => void;
  onOpenMain: () => void;
}) {
  const press = useRef<{ x: number; y: number } | null>(null);
  const noTranscript = !state.last_transcript;

  function handleMove(event: MouseEvent) {
    if (!press.current || event.buttons !== 1) return;
    if (Math.hypot(event.clientX - press.current.x, event.clientY - press.current.y) < 5) return;
    press.current = null;
    onDrag();
  }

  return (
    <main className="pill-stage" onContextMenu={(event) => event.preventDefault()} onDragStart={(event) => event.preventDefault()}>
      <span className="sr-only" role="status">{view === "notice" ? notice : phaseCopy[stateToPhase[state.voice_state]]}</span>
      <div
        className="pill-hit"
        style={PILL_REGIONS[view]}
        onMouseEnter={() => onHover(true)}
        onMouseLeave={() => {
          press.current = null;
          onHover(false);
        }}
        onMouseDown={(event) => {
          press.current = event.button === 0 ? { x: event.clientX, y: event.clientY } : null;
        }}
        onMouseMove={handleMove}
        onMouseUp={() => {
          press.current = null;
        }}
      >
        <div className={`pill is-${view}`}>
          {view === "controls" && (
            <div className="pill-row" key="controls">
              <button type="button" className="pill-button is-primary" onClick={onStart} aria-label="Start dictation">
                <Mic size={14} />
              </button>
              <button type="button" className="pill-button" disabled={noTranscript} onClick={onPaste} aria-label="Paste last transcript">
                <ClipboardPaste size={13} />
              </button>
              <button type="button" className="pill-button" disabled={noTranscript} onClick={onCopy} aria-label="Copy last transcript">
                <Copy size={13} />
              </button>
              <button type="button" className="pill-button" onClick={onOpenMain} aria-label="Open VibeVoice">
                <AppWindow size={13} />
              </button>
            </div>
          )}
          {view === "recording" && (
            <div className="pill-row" key="recording">
              <button type="button" className="pill-button" onClick={onCancel} aria-label="Discard recording">
                <X size={13} />
              </button>
              <Waveform bands={bands} count={27} />
              <time className="pill-clock" aria-hidden="true">{formatClock(seconds)}</time>
              <button type="button" className="pill-button is-confirm" onClick={onStop} aria-label="Finish dictation">
                <Check size={13} strokeWidth={2.5} />
              </button>
            </div>
          )}
          {view === "busy" && (
            <div className="pill-row" key="busy">
              <Waveform bands={bands} count={21} working />
              <button type="button" className="pill-button" onClick={onCancel} aria-label="Cancel transcription">
                <X size={13} />
              </button>
            </div>
          )}
          {view === "done" && <Check className="pill-tick" key="done" size={13} strokeWidth={2.25} aria-hidden="true" />}
          {view === "notice" && (
            <button type="button" className="pill-notice" key="notice" onClick={onOpenMain}>
              <span className={state.voice_state === "Error" ? "pill-flag is-bad" : "pill-flag"} aria-hidden="true" />
              <span>{notice}</span>
            </button>
          )}
        </div>
      </div>
    </main>
  );
}
