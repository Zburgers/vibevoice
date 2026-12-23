import { setupChecks } from "../status";
import type { FixAction } from "../status";
import type { AppState, Tone } from "../types";
import { CheckRow } from "./SetupView";

type Fact = { label: string; value: string; tone?: Tone; mono?: boolean };

function Facts({ facts }: { facts: Fact[] }) {
  return (
    <dl className="facts">
      {facts.map((fact) => (
        <div key={fact.label}><dt>{fact.label}</dt><dd className={`${fact.tone ? `tone-${fact.tone}` : ""} ${fact.mono ? "mono" : ""}`}>{fact.value}</dd></div>
      ))}
    </dl>
  );
}

function timingFacts(metrics: NonNullable<AppState["last_transcription_metrics"]>): Fact[] {
  const seconds = (ms: number) => `${(ms / 1000).toFixed(2)} s`;
  const missing = metrics.fast_model_fallback ? "Not measured after the small model failed" : "Not measured on this system";
  return [
    { label: "You talked for", value: seconds(metrics.audio_ms) },
    { label: "Wait after you stopped", value: seconds(metrics.stop_to_insert_ms) },
    { label: "Turning speech into text", value: `${seconds(metrics.transcription_ms)} (${metrics.threads} threads)` },
    { label: "Preparing the audio", value: `${metrics.preprocessing_ms} ms` },
    { label: "Tidying the text", value: `${metrics.postprocess_ms} ms` },
    { label: "Pasting or copying", value: `${metrics.insertion_ms} ms` },
    { label: "Model used", value: metrics.model_variant || "Unknown" },
    metrics.fast_model_fallback
      ? { label: "Small model", value: `It failed, so ${metrics.model_variant || "the main model"} took over. Repair the small model or restart to try it again.`, tone: "warn" }
      : { label: "Small model", value: "No failure" },
    { label: "Average processor use", value: metrics.average_cpu_percent == null ? missing : `${metrics.average_cpu_percent.toFixed(1)}%` },
    { label: "Processor time", value: metrics.cpu_time_ms == null ? missing : seconds(metrics.cpu_time_ms) },
    { label: "Most memory used", value: metrics.peak_memory_mb == null ? missing : `${metrics.peak_memory_mb.toFixed(1)} MB` },
  ];
}

export function DiagnosticsView({ state, setupMessage, onRefresh, onFix, onCopyCommand, onCopyReport }: {
  state: AppState;
  setupMessage: string;
  onRefresh: () => void;
  onFix: (action: FixAction) => void;
  onCopyCommand: () => void;
  onCopyReport: () => void;
}) {
  const { diagnostics, desktop_integration: desktop, last_transcription_metrics: metrics } = state;
  const technical: Fact[] = [
    { label: "System", value: diagnostics.platform },
    { label: "Recorder", value: diagnostics.recorder || "Not available", tone: diagnostics.recorder ? undefined : "bad" },
    { label: "Input device", value: diagnostics.input_device || "No default device", tone: diagnostics.input_device ? undefined : "warn" },
    { label: "Clipboard tool", value: diagnostics.clipboard_tool || "Missing", tone: diagnostics.clipboard_tool ? undefined : "bad" },
    { label: "Paste tool", value: diagnostics.paste_tool || "Missing", tone: diagnostics.paste_tool ? undefined : "warn" },
    ...(desktop ? [{ label: "Shortcut method", value: desktop.hotkey_backend }, { label: "Paste method", value: desktop.paste_backend }] : []),
    { label: "Engine file", value: diagnostics.whisper_path || "Not found", mono: true, tone: diagnostics.whisper_path ? undefined : "warn" },
    { label: "Model file", value: diagnostics.model_path || "Not found", mono: true, tone: diagnostics.model_path ? undefined : "warn" },
    ...(diagnostics.last_error ? [{ label: "Last error", value: diagnostics.last_error, mono: true }] : []),
    { label: "Setup command", value: diagnostics.setup_command || "Not used here. This version is set up by its installer.", mono: Boolean(diagnostics.setup_command) },
    { label: "Setup log", value: setupMessage || "Setup has not run since you opened the app.", mono: Boolean(setupMessage) },
  ];

  return (
    <div className="diagnostics">
      <ul className="checks">
        {setupChecks(state).map((check) => (
          <CheckRow key={check.key} check={check}>
            {!check.ok && check.fix && check.fix.action !== "recheck" && <button type="button" className="secondary-action" onClick={() => onFix(check.fix!.action)}>{check.fix.label}</button>}
          </CheckRow>
        ))}
      </ul>
      <div className="actions">
        <button type="button" className="secondary-action" onClick={onRefresh}>Check again</button>
        <button type="button" className="secondary-action" onClick={onCopyReport}>Copy support report</button>
        {diagnostics.setup_available && <button type="button" className="secondary-action" onClick={() => onFix("run_setup")}>Run setup</button>}
      </div>
      <p className="note">The report lists what is installed. It never includes your words or raw error text.</p>
      <details className="more">
        <summary>Last dictation timing</summary>
        {metrics ? <Facts facts={timingFacts(metrics)} /> : <p className="note">Dictate something first, then look here.</p>}
      </details>
      <details className="more">
        <summary>Technical details</summary>
        <Facts facts={technical} />
        {diagnostics.setup_command && <button type="button" className="secondary-action" onClick={onCopyCommand}>Copy setup command</button>}
      </details>
    </div>
  );
}
