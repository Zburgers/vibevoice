import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { call, errorMessage, inTauri } from "./tauri";
import { fallbackState } from "./types";
import type { AppState, HistoryItem, Settings } from "./types";

/** Backend snapshot plus ordered settings saves. Meter levels are deliberately not kept here: see VoiceMeter. */
export function useAppState(onError: (message: string) => void) {
  const [state, setState] = useState<AppState>(fallbackState);
  const [loaded, setLoaded] = useState(!inTauri());
  const [loadError, setLoadError] = useState("");
  const saved = useRef(fallbackState.settings);
  const queue = useRef<Promise<unknown>>(Promise.resolve());
  const pendingSaves = useRef(0);
  const sequence = useRef(0);

  const refresh = useCallback(async (forceDiagnostics = false) => {
    if (!inTauri()) return;
    if (forceDiagnostics) await call("refresh_diagnostics");
    const request = ++sequence.current;
    const next = await call<AppState>("get_app_state");
    if (request !== sequence.current) return;
    if (!pendingSaves.current) saved.current = next.settings;
    setState((current) => (pendingSaves.current ? { ...next, settings: current.settings } : next));
    setLoaded(true);
    setLoadError("");
  }, []);

  const load = useCallback(() => {
    refresh().catch((error) => setLoadError(errorMessage(error)));
  }, [refresh]);

  useEffect(() => {
    if (!inTauri()) return;
    load();
    const subscription = listen("vibevoice-state-changed", () => void refresh().catch(() => undefined));
    subscription.catch((error) => onError(errorMessage(error)));
    return () => void subscription.then((stop) => stop()).catch(() => undefined);
  }, [load, onError, refresh]);

  const updateSettings = useCallback(
    (patch: Partial<Settings>): Promise<boolean> => {
      const pathChanged = patch.whisper_binary_path !== undefined || patch.model_path !== undefined;
      const retentionChanged = patch.max_history_entries !== undefined || patch.history_retention_days !== undefined;
      pendingSaves.current += 1;
      // Paths and shortcuts can be rejected by the system, so they only change once accepted.
      if (!pathChanged && patch.hotkey === undefined) {
        setState((current) => ({ ...current, settings: { ...current.settings, ...patch } }));
      }
      const task = queue.current.then(async () => {
        const settings = { ...saved.current, ...patch };
        try {
          saved.current = inTauri() ? await call<Settings>("save_settings", { settings }) : settings;
          // Ignore snapshots started before this save completed.
          sequence.current += 1;
          return true;
        } catch (error) {
          onError(errorMessage(error));
          return false;
        } finally {
          pendingSaves.current -= 1;
          if (!pendingSaves.current) setState((current) => ({ ...current, settings: saved.current }));
        }
      }).then(async (accepted) => {
        if (!accepted || pathChanged || retentionChanged) await refresh(accepted && pathChanged).catch(() => undefined);
        return accepted;
      });
      queue.current = task;
      return task;
    },
    [onError, refresh],
  );

  const replaceHistoryItem = useCallback((item: HistoryItem) => {
    setState((current) => ({ ...current, history: current.history.map((entry) => (entry.id === item.id ? item : entry)) }));
  }, []);

  return { state, loaded, loadError, load, refresh, updateSettings, replaceHistoryItem };
}
