import { Copy, CornerDownLeft, Mic, Square, X } from "lucide-react";
import { ModePicker } from "../modes";
import { blocksDictation, describeStatus, isBusy, setupChecks } from "../status";
import type { Check, FixAction } from "../status";
import type { AppState, OutputMode } from "../types";
import { actionLabel } from "../types";
import { RecordingTimer, Shortcut, VoiceMeter } from "../ui";

function HowTo({ state }: { state: AppState }) {
  const keys = <Shortcut keys={state.settings.hotkey} />;
  return state.settings.recording_mode === "hold"
    ? <p className="how-to">Hold {keys} in any app while you talk, then let go.</p>
    : <p className="how-to">Press {keys} in any app, talk, then press it again.</p>;
}

function FixButton({ check, className, onFix }: { check: Check; className: string; onFix: (action: FixAction) => void }) {
  const fix = check.fix;
  return fix ? <button type="button" className={className} onClick={() => onFix(fix.action)}>{fix.label}</button> : null;
}

export function HomeView({ state, primaryDisabled, onPrimary, onDiscard, onCopy, onPaste, onFix, onModeChange }: {
  state: AppState;
  primaryDisabled: boolean;
  onPrimary: () => void;
  onDiscard: () => void;
  onCopy: () => void;
  onPaste: () => void;
  onFix: (action: FixAction) => void;
  onModeChange: (mode: OutputMode) => void;
}) {
  const recording = state.voice_state === "Recording";
  const busy = isBusy(state);
  const problems = setupChecks(state).filter((check) => !check.ok);
  const blocker = busy ? undefined : problems.find(blocksDictation);
  const notice = busy || blocker ? undefined : problems[0];
  const status = blocker ? { title: "Setup is not finished", detail: blocker.detail, tone: "warn" as const, reason: undefined } : describeStatus(state);
  const PrimaryIcon = recording ? Square : busy ? X : Mic;

  return (
    <section className="view home-view">
      <div className={`status-card tone-${status.tone} ${recording ? "is-live" : ""}`}>
        <div className="status-text">
          <h1>{status.title}{recording && <RecordingTimer startedAt={state.recording_started_at} />}</h1>
          {status.detail && <p>{status.detail}</p>}
          {status.reason && <details><summary>Show the exact error</summary><p className="mono">{status.reason}</p></details>}
          {!blocker && !busy && !status.reason && <HowTo state={state} />}
        </div>
        <div className="status-actions">
          {recording && <button type="button" className="ghost-button" onClick={onDiscard}>Discard</button>}
          {blocker ? <FixButton check={blocker} className="primary-action" onFix={onFix} /> : (
            <button type="button" className="primary-action" disabled={primaryDisabled} onClick={onPrimary}>
              <PrimaryIcon size={18} aria-hidden="true" />
              <span>{actionLabel(state.voice_state)}</span>
            </button>
          )}
        </div>
        <VoiceMeter active={recording} working={state.voice_state === "Preparing" || state.voice_state === "Processing"} />
      </div>

      {notice && (
        <div className="notice">
          <p>{notice.detail}</p>
          <FixButton check={notice} className="secondary-action" onFix={onFix} />
        </div>
      )}

      <article className="last" aria-labelledby="last-title">
        <div className="last-head">
          <h2 id="last-title">Last dictation</h2>
          {state.last_transcript && (
            <div className="actions">
              <button type="button" className="ghost-button" disabled={busy} onClick={onCopy}><Copy size={15} aria-hidden="true" /><span>Copy</span></button>
              <button type="button" className="ghost-button" disabled={busy} title="Goes back to the app you were using and pastes there" onClick={onPaste}>
                <CornerDownLeft size={15} aria-hidden="true" /><span>Paste</span>
              </button>
            </div>
          )}
        </div>
        <p className={state.last_transcript ? "last-text" : "last-empty"}>{state.last_transcript || "Your words show up here after you dictate."}</p>
      </article>

      <ModePicker value={state.settings.output_mode} onChange={onModeChange} />
    </section>
  );
}
