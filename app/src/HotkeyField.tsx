import { useEffect, useRef, useState } from "react";
import { isTauri } from "@tauri-apps/api/core";
import { call, errorMessage } from "./tauri";
import { Shortcut } from "./ui";

/** Converts a KeyboardEvent into a canonical hotkey string like "Ctrl+Alt+Space" */
function keyEventToHotkey(event: KeyboardEvent): string {
  if (["Control", "Alt", "Shift", "Meta", "AltGraph"].includes(event.key)) return "";
  const parts: string[] = [];
  if (event.ctrlKey) parts.push("Ctrl");
  if (event.altKey) parts.push("Alt");
  if (event.shiftKey) parts.push("Shift");
  if (event.metaKey) parts.push("Super");
  const key = event.key;
  parts.push(event.code.replace(/^(Key|Digit)/, "") || (key === " " ? "Space" : key.length === 1 ? key.toUpperCase() : key));
  return parts.join("+");
}

export function HotkeyField({ value, onChange }: { value: string; onChange: (value: string) => void }) {
  const [capturing, setCapturing] = useState(false);
  const [preview, setPreview] = useState("");
  const [error, setError] = useState("");
  const button = useRef<HTMLButtonElement>(null);
  const captured = useRef<{ code: string; hotkey: string } | null>(null);
  const save = useRef(onChange);
  useEffect(() => { save.current = onChange; });

  useEffect(() => {
    if (!capturing) return;
    const trigger = button.current;
    const stop = () => { setCapturing(false); setPreview(""); };

    function onKeyDown(event: KeyboardEvent) {
      event.preventDefault();
      event.stopPropagation();
      if (event.key === "Escape") return stop();
      if (event.repeat) return;
      const hotkey = keyEventToHotkey(event);
      if (!hotkey) return;
      captured.current = { code: event.code || event.key, hotkey };
      setPreview(hotkey);
    }
    function onKeyUp(event: KeyboardEvent) {
      event.preventDefault();
      event.stopPropagation();
      if (captured.current?.code !== (event.code || event.key)) return;
      save.current(captured.current.hotkey);
      stop();
    }

    window.addEventListener("keydown", onKeyDown, true);
    window.addEventListener("keyup", onKeyUp, true);
    window.addEventListener("blur", stop);
    trigger?.addEventListener("blur", stop);
    return () => {
      window.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("keyup", onKeyUp, true);
      window.removeEventListener("blur", stop);
      trigger?.removeEventListener("blur", stop);
      if (isTauri()) void call("set_hotkey_capture", { capturing: false }).catch(() => undefined);
    };
  }, [capturing]);

  async function toggle() {
    setError("");
    if (!capturing && isTauri()) {
      try {
        await call("set_hotkey_capture", { capturing: true });
      } catch (failure) {
        setError(errorMessage(failure));
        return;
      }
    }
    captured.current = null;
    setPreview("");
    setCapturing((current) => !current);
  }

  return (
    <span className={`hotkey-field ${capturing ? "is-capturing" : ""}`}>
      <span aria-live="polite">
        {capturing && !preview ? "Press the new shortcut…" : <Shortcut keys={preview || value || "Not set"} />}
      </span>
      <button ref={button} type="button" className="secondary-action" onClick={() => void toggle()}>{capturing ? "Cancel" : "Change"}</button>
      {error && <small role="alert">{error}</small>}
    </span>
  );
}
