import { useEffect, useId, useRef, useState } from "react";
import type { KeyboardEvent, ReactNode } from "react";
import { invoke, isTauri } from "@tauri-apps/api/core";
import { HotkeyField } from "../HotkeyField";
import { ModePicker } from "../modes";
import { setupChecks } from "../status";
import type { FixAction } from "../status";
import type { AppState, Settings, UpdateStatus } from "../types";
import { NumberRow, Row, SwitchRow } from "../ui";

const groups = ["Dictation", "Writing", "Speech engine", "Privacy", "App", "Troubleshooting"] as const;
type Group = (typeof groups)[number];

function EnginePathRow({ label, value, model, onSave }: { label: string; value: string; model: boolean; onSave: (value: string) => Promise<boolean> }) {
  const id = useId();
  const [custom, setCustom] = useState(value !== "auto");
  const [draft, setDraft] = useState(value === "auto" ? "" : value);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  useEffect(() => {
    setCustom(value !== "auto");
    setDraft(value === "auto" ? "" : value);
  }, [value]);

  async function attempt(task: () => Promise<void>) {
    setBusy(true);
    setError("");
    try { await task(); } catch (failure) { setError(String(failure)); } finally { setBusy(false); }
  }
  async function save(path: string) {
    if (!(await onSave(path))) throw "That file was not accepted, so the old one is still in use.";
  }
  function choose(mode: string) {
    setError("");
    if (mode === "custom") return setCustom(true);
    if (value === "auto") { setCustom(false); setDraft(""); return; }
    void attempt(() => save("auto"));
  }
  const browse = () => attempt(async () => {
    if (!isTauri()) throw "Choosing a file only works in the desktop app.";
    const path = await invoke<string | null>("pick_engine_file", { model });
    if (!path) return;
    setDraft(path);
    await save(path);
  });

  return (
    <>
      <Row label={label} htmlFor={id}>
        <select id={id} value={custom ? "custom" : "auto"} disabled={busy} onChange={(event) => choose(event.target.value)}>
          <option value="auto">Find it for me</option>
          <option value="custom">Use my own file</option>
        </select>
      </Row>
      {custom && (
        <div className="path-edit">
          <input aria-label={`${label} path`} value={draft} disabled={busy} placeholder={model ? "Full path to a GGML model (.bin)" : "Full path to whisper-cli"}
            onChange={(event) => { setDraft(event.target.value); setError(""); }} />
          <button type="button" className="secondary-action" disabled={busy} onClick={() => void browse()}>Browse…</button>
          <button type="button" className="secondary-action" disabled={busy || !draft.trim() || draft === value} onClick={() => void attempt(() => save(draft))}>Save path</button>
        </div>
      )}
      {error && <p className="note tone-bad" role="alert">{error}</p>}
    </>
  );
}

export function SettingsView({ state, updateStatus, words, enginePanel, troubleshooting, onUpdate, onFix, onCheckUpdates, onInstallUpdate, onOpenReleasePage, onOpenSetup }: {
  state: AppState;
  updateStatus: UpdateStatus;
  words?: ReactNode;
  enginePanel?: ReactNode;
  troubleshooting?: ReactNode;
  onUpdate: (patch: Partial<Settings>) => Promise<boolean>;
  onFix: (action: FixAction) => void;
  onCheckUpdates: () => void;
  onInstallUpdate: () => void;
  onOpenReleasePage: () => void;
  onOpenSetup: () => void;
}) {
  const { settings } = state;
  const id = useId();
  const [group, setGroup] = useState<Group>("Dictation");
  const tabs = useRef<Array<HTMLButtonElement | null>>([]);
  const checkOnce = useRef(onCheckUpdates);
  const paste = setupChecks(state).find((check) => check.key === "paste");
  const updating = updateStatus.state === "checking" || updateStatus.state === "installing";
  const threads = settings.transcription_threads ?? 0;

  useEffect(() => {
    if (group === "App" && updateStatus.state === "idle") checkOnce.current();
  }, [group, updateStatus.state]);

  function moveTab(event: KeyboardEvent) {
    const current = groups.indexOf(group);
    const target = { ArrowRight: current + 1, ArrowLeft: current - 1, Home: 0, End: groups.length - 1 }[event.key];
    if (target === undefined) return;
    event.preventDefault();
    const next = (target + groups.length) % groups.length;
    setGroup(groups[next]);
    tabs.current[next]?.focus();
  }

  return (
    <section className="view settings-view">
      <div className="view-head"><h1>Settings</h1></div>
      <div className="groups" role="tablist" aria-label="Settings groups" onKeyDown={moveTab}>
        {groups.map((name, index) => (
          <button key={name} ref={(element) => { tabs.current[index] = element; }} type="button" role="tab" id={`${id}-tab-${index}`}
            aria-selected={group === name} aria-controls={`${id}-panel`} tabIndex={group === name ? 0 : -1} onClick={() => setGroup(name)}>{name}</button>
        ))}
      </div>

      <div className="group" role="tabpanel" id={`${id}-panel`} aria-labelledby={`${id}-tab-${groups.indexOf(group)}`} key={group}>
        {group === "Dictation" && <>
          <Row label="Shortcut" help="Works in every app."><HotkeyField value={settings.hotkey} onChange={(hotkey) => void onUpdate({ hotkey })} /></Row>
          <Row label="How the shortcut works" htmlFor={`${id}-recording`}>
            <select id={`${id}-recording`} value={settings.recording_mode} onChange={(event) => void onUpdate({ recording_mode: event.target.value as Settings["recording_mode"] })}>
              <option value="toggle">Press to start, press to stop</option>
              <option value="hold">Hold while talking</option>
            </select>
          </Row>
          <SwitchRow label="Start writing while I talk" help="Works on finished phrases early, so long dictations are ready sooner."
            checked={settings.live_transcription} onChange={(live_transcription) => void onUpdate({ live_transcription })} />
        </>}

        {group === "Writing" && <>
          <ModePicker list value={settings.output_mode} onChange={(output_mode) => void onUpdate({ output_mode })} />
          <SwitchRow label="Paste for me" help="Puts your words straight into the app you are using."
            checked={settings.auto_paste} onChange={(auto_paste) => void onUpdate({ auto_paste })} />
          {paste && !paste.ok && paste.fix && (
            <div className="notice"><p>{paste.detail}</p><button type="button" className="secondary-action" onClick={() => onFix(paste.fix!.action)}>{paste.fix.label}</button></div>
          )}
          <SwitchRow label="Copy when not pasting" help="When pasting is off, your words go to the clipboard."
            checked={settings.clipboard_fallback} onChange={(clipboard_fallback) => void onUpdate({ clipboard_fallback })} />
          <SwitchRow label="Fix names and tech terms" help="Writes “fast api” as FastAPI and “github” as GitHub, plus your own words below."
            checked={settings.dictionary_cleanup} onChange={(dictionary_cleanup) => void onUpdate({ dictionary_cleanup })} />
          {settings.dictionary_cleanup && words}
        </>}

        {group === "Speech engine" && <>
          {enginePanel}
          <SwitchRow label="Use the small model for short recordings" help="Faster under 5.5 seconds, but less accurate. If it fails, the main model takes over until you restart."
            checked={settings.model_strategy === "auto"} onChange={(fast) => void onUpdate({ model_strategy: fast ? "auto" : "base_only" })} />
          <details className="more">
            <summary>Advanced</summary>
            <EnginePathRow label="Engine file" value={settings.whisper_binary_path} model={false} onSave={(whisper_binary_path) => onUpdate({ whisper_binary_path })} />
            <EnginePathRow label="Model file" value={settings.model_path} model onSave={(model_path) => onUpdate({ model_path })} />
            <Row label="Processor threads" help="Fewer threads leave more room for other apps, but writing takes longer." htmlFor={`${id}-threads`}>
              <select id={`${id}-threads`} value={threads} onChange={(event) => void onUpdate({ transcription_threads: Number(event.target.value) })}>
                <option value={0}>Automatic (up to 4)</option>
                <option value={1}>1, lightest</option>
                <option value={2}>2, lighter</option>
                <option value={4}>4, fastest</option>
                {![0, 1, 2, 4].includes(threads) && <option value={threads}>{threads}</option>}
              </select>
            </Row>
            <NumberRow label="Give up after" help="Stops a dictation that takes too long to write." unit="seconds" min={30} max={1800}
              value={settings.transcription_timeout_seconds} onSave={(transcription_timeout_seconds) => void onUpdate({ transcription_timeout_seconds })} />
          </details>
        </>}

        {group === "Privacy" && <>
          <p className="note">Your voice and your words stay on this computer.</p>
          <SwitchRow label="Keep a history" help="Saves your words on this computer so you can find them again."
            checked={settings.history_enabled} onChange={(history_enabled) => void onUpdate({ history_enabled })} />
          <NumberRow label="Keep at most" unit="dictations" min={1} max={1000} value={settings.max_history_entries}
            onSave={(max_history_entries) => void onUpdate({ max_history_entries })} />
          <NumberRow label="Delete after" help="0 keeps them until the limit above is reached." unit="days" min={0} max={3650} value={settings.history_retention_days}
            onSave={(history_retention_days) => void onUpdate({ history_retention_days })} />
        </>}

        {group === "App" && <>
          <SwitchRow label="Keep the pill above other windows" checked={settings.pill_always_on_top} onChange={(pill_always_on_top) => void onUpdate({ pill_always_on_top })} />
          <SwitchRow label="Start when I log in" checked={settings.start_on_login} onChange={(start_on_login) => void onUpdate({ start_on_login })} />
          <Row label="Setup" help="Check everything again and do a test dictation."><button type="button" className="secondary-action" onClick={onOpenSetup}>Open setup</button></Row>
          <Row label={`Version ${state.app_version}`} help={<span role="status">{updateStatus.message}</span>}>
            {updateStatus.canInstall && <button type="button" className="primary-action" onClick={onInstallUpdate}>Update now</button>}
            <button type="button" className="secondary-action" disabled={updating} onClick={onCheckUpdates}>Check for updates</button>
            <button type="button" className="ghost-button" onClick={onOpenReleasePage}>Release page</button>
          </Row>
        </>}

        {group === "Troubleshooting" && troubleshooting}
      </div>
    </section>
  );
}
