import { useCallback, useEffect, useMemo, useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { History, Home, Settings as SettingsIcon, X } from "lucide-react";
import vibevoiceIcon from "./assets/vibevoice-icon.png";
import { describeStatus, isBusy } from "./status";
import type { FixAction } from "./status";
import { call, errorMessage, inTauri } from "./tauri";
import type { HistoryItem, InsertionReport, TabKey } from "./types";
import { useAppState } from "./useAppState";
import { useAppUpdate } from "./useAppUpdate";
import { useEngineUpdate } from "./useEngineUpdate";
import { DiagnosticsView } from "./views/DiagnosticsView";
import { HistoryView } from "./views/HistoryView";
import { HomeView } from "./views/HomeView";
import { SettingsView } from "./views/SettingsView";
import { SetupView } from "./views/SetupView";
import { WordList } from "./views/WordList";
import { EngineProgress, WhisperUpdatePanel } from "./WhisperUpdatePanel";
import "./App.css";
import "./window.css";

type Notice = { text: string; tone: "info" | "error" };

const tabs = [
  { key: "home", label: "Home", icon: Home },
  { key: "history", label: "History", icon: History },
  { key: "settings", label: "Settings", icon: SettingsIcon },
] satisfies Array<{ key: TabKey; label: string; icon: typeof Home }>;

/** Pasting goes to whichever window has focus, so ours has to get out of the way first. */
async function returnToPreviousApp() {
  await getCurrentWindow().minimize();
  for (let waited = 0; document.hasFocus() && waited < 800; waited += 50) {
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
  await new Promise((resolve) => setTimeout(resolve, 150));
}

export default function App() {
  const [tab, setTab] = useState<TabKey>("home");
  const [notice, setNotice] = useState<Notice | null>(null);
  const [setupMessage, setSetupMessage] = useState("");
  const [setupOverride, setSetupOverride] = useState<boolean | null>(null);
  const showError = useCallback((text: string) => setNotice({ text, tone: "error" }), []);
  const { state, loaded, loadError, load, refresh, updateSettings, replaceHistoryItem } = useAppState(showError);
  const engine = useEngineUpdate(() => refresh(true), showError);
  const appUpdate = useAppUpdate(state.app_version);
  const busy = isBusy(state);
  const status = useMemo(() => describeStatus(state), [state]);

  useEffect(() => {
    if (notice?.tone !== "info") return;
    const timer = window.setTimeout(() => setNotice(null), Math.max(4000, notice.text.length * 90));
    return () => window.clearTimeout(timer);
  }, [notice]);

  /** Runs a command, refreshes, and reports the outcome. Resolves to false when it failed. */
  async function act(task: () => Promise<unknown>, done?: string) {
    try {
      await task();
      if (done) setNotice({ text: done, tone: "info" });
      return true;
    } catch (error) {
      showError(errorMessage(error));
      return false;
    } finally {
      await refresh().catch(() => undefined);
    }
  }

  function handlePrimary() {
    const command = state.voice_state === "Processing" ? "cancel_transcription"
      : state.voice_state === "Recording" || state.voice_state === "Preparing" ? "stop_recording" : "start_recording";
    setNotice(null);
    void act(() => call(command));
  }

  const copy = (text: string | null, done?: string) => text?.trim() && void act(() => call("copy_text", { text: text.trim() }), done);

  async function paste(text: string | null) {
    const value = text?.trim();
    if (!value) return;
    try {
      if (inTauri()) await returnToPreviousApp();
      const report = await call<InsertionReport>("insert_text", { text: value });
      if (report.outcome === "inserted") {
        setNotice({ text: report.warning || "Pasted.", tone: "info" });
      } else {
        showError(report.error || "That was not pasted. Use Copy instead.");
        await call("show_main_window");
      }
    } catch (error) {
      showError(errorMessage(error));
      await call("show_main_window").catch(() => undefined);
    }
    await refresh().catch(() => undefined);
  }

  async function runSetup() {
    setSetupMessage(`Running ${state.diagnostics.setup_command || "setup"}.`);
    try {
      setSetupMessage((await call<string>("run_setup_script")).trim() || "Setup finished.");
    } catch (error) {
      setSetupMessage(errorMessage(error));
    }
    await refresh(true).catch(() => undefined);
  }

  function handleFix(action: FixAction) {
    switch (action) {
      case "recheck": return void act(() => refresh(true));
      case "install_engine": return void engine.update("engine");
      case "install_model": return void engine.update("model");
      case "run_setup": return void runSetup();
      case "open_guide": return void act(appUpdate.openReleasePage);
      case "allow_paste": return void act(() => call("request_paste_permission"));
      case "copy_instead": return void updateSettings({ auto_paste: false, clipboard_fallback: true });
      case "change_shortcut": return setTab("settings");
    }
  }

  async function changeHistoryItem(command: string, args: Record<string, unknown>, done: string) {
    try {
      replaceHistoryItem(await call<HistoryItem>(command, args));
      setNotice({ text: done, tone: "info" });
      return true;
    } catch (error) {
      showError(errorMessage(error));
      return false;
    }
  }

  const toast = notice && (
    <div className={`toast is-${notice.tone}`} role={notice.tone === "error" ? "alert" : "status"}>
      <span>{notice.text}</span>
      <button type="button" className="icon-button" aria-label="Dismiss" onClick={() => setNotice(null)}><X size={15} /></button>
    </div>
  );

  if (!loaded) {
    return (
      <div className="desktop-frame">
        {loadError && (
          <main className="setup">
            <h1>VibeVoice could not start</h1>
            <p role="alert">{loadError}</p>
            <div><button type="button" className="primary-action" onClick={load}>Try again</button></div>
          </main>
        )}
      </div>
    );
  }

  const announcement = <p className="sr-only" role="status" aria-label="Dictation status">{status.title}</p>;
  const primaryDisabled = engine.pending || Boolean(state.whisper_update?.busy);

  if (setupOverride ?? !state.settings.onboarding_complete) {
    return (
      <div className="desktop-frame">
        {announcement}
        <SetupView state={state} setupMessage={setupMessage} onFix={handleFix} onHotkey={(hotkey) => void updateSettings({ hotkey })}
          onPrimary={handlePrimary} onRecheck={() => void refresh(true).catch(() => undefined)}
          progress={<EngineProgress progress={engine.progress} busy={primaryDisabled} onCancel={engine.cancel} />}
          onDone={() => { setSetupOverride(false); if (!state.settings.onboarding_complete) void updateSettings({ onboarding_complete: true }); }} />
        {toast}
      </div>
    );
  }

  return (
    <div className="desktop-frame">
      {announcement}
      <div className="app-shell">
        <nav className="sidebar" aria-label="Views">
          <img className="brand-mark" src={vibevoiceIcon} alt="" />
          {tabs.map(({ key, label, icon: Icon }) => (
            <button key={key} type="button" className="tab" aria-current={tab === key ? "page" : undefined} onClick={() => setTab(key)}>
              <Icon size={18} aria-hidden="true" /><span>{label}</span>
            </button>
          ))}
        </nav>

        <main className="content" key={tab}>
          {tab === "home" && (
            <HomeView state={state} primaryDisabled={primaryDisabled} onPrimary={handlePrimary} onDiscard={() => void act(() => call("cancel_recording"))}
              onCopy={() => copy(state.last_transcript)} onPaste={() => void paste(state.last_transcript)} onFix={handleFix}
              onModeChange={(output_mode) => void updateSettings({ output_mode })} />
          )}
          {tab === "history" && (
            <HistoryView history={state.history} enabled={state.settings.history_enabled} busy={busy} defaultMode={state.settings.output_mode}
              onEnable={() => void updateSettings({ history_enabled: true })}
              onCopy={(text) => copy(text, "Copied.")} onPaste={(text) => void paste(text)}
              onEdit={(id, text) => changeHistoryItem("update_history_item", { id, text }, "Saved.")}
              onRewrite={(id, outputMode) => changeHistoryItem("reprocess_history_item", { id, outputMode }, "Rewritten.")}
              onDelete={(id) => void act(() => call("delete_history_item", { id }), "Deleted.")}
              onClear={() => void act(() => call("clear_history"), "History deleted.")}
              onExport={(format) => void act(async () => setNotice({ text: `Saved to ${await call<string>("export_history", { format })}`, tone: "info" }))} />
          )}
          {tab === "settings" && (
            <SettingsView state={state} updateStatus={appUpdate.status} onUpdate={updateSettings} onFix={handleFix}
              onCheckUpdates={() => void appUpdate.checkForUpdate()} onInstallUpdate={() => void appUpdate.installUpdate().catch((error) => showError(errorMessage(error)))}
              onOpenReleasePage={() => handleFix("open_guide")} onOpenSetup={() => setSetupOverride(true)}
              words={<WordList rules={state.dictionary}
                onAdd={(spoken, replacement) => act(() => call("add_dictionary_rule", { spoken, replacement }))}
                onToggle={(id, enabled) => void act(() => call("set_dictionary_rule_enabled", { id, enabled }))}
                onRemove={(id) => void act(() => call("delete_dictionary_rule", { id }))} />}
              enginePanel={<WhisperUpdatePanel state={state} progress={engine.progress} pending={engine.pending}
                onUpdate={engine.update} onCancel={engine.cancel} onOpenGuide={() => handleFix("open_guide")} />}
              troubleshooting={<DiagnosticsView state={state} setupMessage={setupMessage} onFix={handleFix}
                onRefresh={() => void act(() => refresh(true), "Checked again.")}
                onCopyCommand={() => void act(() => call("plugin:clipboard-manager|write_text", { text: state.diagnostics.setup_command }), "Copied.")}
                onCopyReport={() => void act(() => call("copy_diagnostics_report", { updaterStatus: appUpdate.status.state }), "Report copied.")} />} />
          )}
        </main>
      </div>
      {toast}
    </div>
  );
}
