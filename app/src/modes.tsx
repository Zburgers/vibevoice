import { useId } from "react";
import type { OutputMode } from "./types";

export const outputModes: Array<{ value: OutputMode; label: string; detail: string }> = [
  { value: "verbatim", label: "Verbatim", detail: "Your words exactly as they were heard." },
  { value: "clean", label: "Clean", detail: "Your words as one tidy paragraph." },
  { value: "polished", label: "Polished", detail: "Takes out ums and repeats, and fixes capitals and full stops." },
  { value: "prompt", label: "Prompt", detail: "Polished text for an AI. Say “new line” or “bullet point” to lay it out." },
  { value: "terminal", label: "Terminal", detail: "One command line. It is only copied, so nothing runs by mistake." },
];

/** `list` shows every explanation; the compact form shows only the selected one. */
export function ModePicker({ value, onChange, list = false }: { value: OutputMode; onChange: (mode: OutputMode) => void; list?: boolean }) {
  const id = useId();
  const selected = outputModes.find((mode) => mode.value === value);
  return (
    <fieldset className={list ? "mode-list" : "mode-picker"}>
      <legend>Writing style</legend>
      <div className="mode-options">
        {outputModes.map((mode) => (
          <label key={mode.value} className="mode-option" title={list ? undefined : mode.detail}>
            <input type="radio" name={id} value={mode.value} checked={mode.value === value}
              aria-describedby={list ? `${id}-${mode.value}` : `${id}-detail`} onChange={() => onChange(mode.value)} />
            <span>{mode.label}</span>
            {list && <small id={`${id}-${mode.value}`}>{mode.detail}</small>}
          </label>
        ))}
      </div>
      {!list && <p id={`${id}-detail`}>{selected?.detail}</p>}
    </fieldset>
  );
}
