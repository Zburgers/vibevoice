import type { EngineComponent } from "./useEngineUpdate";
import { isBusy } from "./status";
import type { AppState, WhisperProgress } from "./types";
import { Row } from "./ui";

const megabytes = (bytes: number) => `${Math.round(bytes / 1_000_000)} MB`;

export function WhisperUpdatePanel({ state, progress, pending, onUpdate, onCancel, onOpenGuide }: {
  state: AppState;
  progress: WhisperProgress | null;
  pending: boolean;
  onUpdate: (component: EngineComponent) => void;
  onCancel: () => void;
  onOpenGuide: () => void;
}) {
  const catalog = state.whisper_update;
  const { whisper_found, model_found } = state.diagnostics;
  const busy = pending || Boolean(catalog?.busy);
  const disabled = busy || isBusy(state) || !catalog;
  const hasFastModel = state.settings.fast_model_path !== "auto";
  return (
    <div className="engine-panel">
      <Row label="Speech engine"
        help={`${whisper_found ? "Installed." : "Not installed."}${catalog ? ` Recommended: Whisper ${catalog.engine_version}.` : ""}`}>
        {catalog && !catalog.engine_supported
          ? <button type="button" className="secondary-action" onClick={onOpenGuide}>Open install guide</button>
          : <button type="button" className="secondary-action" disabled={disabled} onClick={() => onUpdate("engine")}>{whisper_found ? "Update engine" : "Install engine"}</button>}
      </Row>
      <Row label="Speech model"
        help={`${model_found ? "Installed." : "Missing."}${catalog ? ` Default: ${catalog.model_name}, ${megabytes(catalog.model_bytes)}.` : ""}`}>
        <button type="button" className="secondary-action" disabled={disabled} onClick={() => onUpdate("model")}>{model_found ? "Check and repair model" : "Download model"}</button>
      </Row>
      <Row label="Small fast model"
        help={`Optional.${catalog ? ` ${catalog.fast_model_name}, ${megabytes(catalog.fast_model_bytes)}.` : ""} Only used for short recordings.`}>
        <button type="button" className="secondary-action" disabled={disabled} onClick={() => onUpdate("fast_model")}>{hasFastModel ? "Check and repair small model" : "Download small model"}</button>
      </Row>
      {isBusy(state) && <p className="note">Finish this dictation before changing the engine or models.</p>}
      <EngineProgress progress={progress} busy={busy} onCancel={onCancel} />
    </div>
  );
}

export function EngineProgress({ progress, busy, onCancel }: { progress: WhisperProgress | null; busy: boolean; onCancel: () => void }) {
  if (!progress && !busy) return null;
  return (
    <div className={`engine-progress ${progress?.stage === "failed" ? "is-failed" : ""}`}>
      {progress && <p role="status">{progress.message}</p>}
      {busy && progress && progress.total_bytes > 0 && <progress aria-label="Download progress" max={progress.total_bytes} value={progress.downloaded_bytes} />}
      {busy && <button type="button" className="secondary-action" onClick={onCancel}>Cancel download</button>}
    </div>
  );
}
