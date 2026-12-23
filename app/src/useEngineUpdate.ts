import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { call, errorMessage, inTauri } from "./tauri";
import type { WhisperProgress } from "./types";

export type EngineComponent = WhisperProgress["component"];

/** Runs a component download only when the user asks for one, and tracks its progress. */
export function useEngineUpdate(onSettled: () => Promise<void>, onError: (message: string) => void) {
  const [progress, setProgress] = useState<WhisperProgress | null>(null);
  const [pending, setPending] = useState(false);

  useEffect(() => {
    if (!inTauri()) return;
    const subscription = listen<WhisperProgress>("vibevoice-whisper-update", (event) => setProgress(event.payload));
    subscription.catch((error) => onError(errorMessage(error)));
    return () => void subscription.then((stop) => stop()).catch(() => undefined);
  }, [onError]);

  async function update(component: EngineComponent) {
    if (pending) return;
    const report = (stage: string, message: string) =>
      setProgress({ component, stage, downloaded_bytes: 0, total_bytes: 0, message });
    setPending(true);
    report("checking", "Checking what is installed.");
    try {
      report("complete", await call<string>("update_whisper_component", { component }));
    } catch (error) {
      report("failed", errorMessage(error));
    } finally {
      setPending(false);
      await onSettled().catch((error) => onError(errorMessage(error)));
    }
  }

  async function cancel() {
    try {
      await call("cancel_whisper_update");
      setProgress((current) => current && { ...current, message: "Stopping the download." });
    } catch (error) {
      onError(errorMessage(error));
    }
  }

  return { progress, pending, update, cancel };
}

export type EngineUpdate = ReturnType<typeof useEngineUpdate>;
