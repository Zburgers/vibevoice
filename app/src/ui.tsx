import { useEffect, useId, useRef, useState } from "react";
import type { ReactNode } from "react";
import { listen } from "@tauri-apps/api/event";
import type { MeterPayload } from "./types";
import { Waveform } from "./Waveform";
import type { BandSource } from "./Waveform";

/** Listens to the ~16/s meter events itself and draws them without re-rendering anything. */
export function VoiceMeter({ active, working = false }: { active: boolean; working?: boolean }) {
  const bands = useRef<BandSource>({ values: [], notify: () => undefined });
  useEffect(() => {
    if (!active) return;
    const subscription = listen<MeterPayload>("vibevoice-meter-changed", ({ payload }) => {
      bands.current.values = payload.mic_bands ?? [];
      bands.current.notify();
    });
    subscription.catch(() => undefined);
    return () => {
      void subscription.then((stop) => stop()).catch(() => undefined);
      bands.current.values = [];
      bands.current.notify();
    };
  }, [active]);
  return <div className="voice-meter" aria-hidden="true">{(active || working) && <Waveform bands={bands} count={61} working={working} />}</div>;
}

export function RecordingTimer({ startedAt }: { startedAt: string | null }) {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, []);
  const seconds = startedAt ? Math.max(0, Math.floor((now - new Date(startedAt).getTime()) / 1000)) : 0;
  return <span className="timer" aria-hidden="true">{`${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`}</span>;
}

export function Shortcut({ keys }: { keys: string }) {
  return (
    <span className="shortcut" role="group" aria-label={keys}>
      {keys.split("+").map((key, index) => <kbd key={`${key}-${index}`}>{key.trim()}</kbd>)}
    </span>
  );
}

/** One setting: name and help on the left, control on the right. */
export function Row({ label, help, labelId, htmlFor, children }: { label: string; help?: ReactNode; labelId?: string; htmlFor?: string; children: ReactNode }) {
  const Label = htmlFor ? "label" : "span";
  return (
    <div className="row">
      <div className="row-text">
        <Label className="row-label" id={labelId} htmlFor={htmlFor}>{label}</Label>
        {help && <span className="row-help" id={labelId && `${labelId}-help`}>{help}</span>}
      </div>
      <div className="row-control">{children}</div>
    </div>
  );
}

export function Switch({ checked, label, labelledBy, describedBy, onChange }: {
  checked: boolean; label?: string; labelledBy?: string; describedBy?: string; onChange: (checked: boolean) => void;
}) {
  return (
    <button type="button" role="switch" className="switch" aria-checked={checked} aria-label={label}
      aria-labelledby={labelledBy} aria-describedby={describedBy} onClick={() => onChange(!checked)}>
      <span />
    </button>
  );
}

export function SwitchRow({ label, help, checked, onChange }: { label: string; help?: string; checked: boolean; onChange: (checked: boolean) => void }) {
  const id = useId();
  return (
    <Row label={label} help={help} labelId={id}>
      <Switch checked={checked} labelledBy={id} describedBy={help ? `${id}-help` : undefined} onChange={onChange} />
    </Row>
  );
}

/** Saves on Enter or when leaving the box, so a half-typed number is never stored. */
export function NumberRow({ label, help, unit, value, min, max, onSave }: {
  label: string; help?: string; unit: string; value: number; min: number; max: number; onSave: (value: number) => void;
}) {
  const id = useId();
  const [draft, setDraft] = useState(String(value));
  useEffect(() => setDraft(String(value)), [value]);
  function commit() {
    const typed = Number.parseInt(draft, 10);
    const next = Number.isNaN(typed) ? value : Math.min(max, Math.max(min, typed));
    setDraft(String(next));
    if (next !== value) onSave(next);
  }
  return (
    <Row label={label} help={help} htmlFor={id}>
      <input id={id} type="number" min={min} max={max} value={draft} onChange={(event) => setDraft(event.target.value)}
        onBlur={commit} onKeyDown={(event) => event.key === "Enter" && commit()} />
      <span className="unit">{unit}</span>
    </Row>
  );
}

/** Asks once, in place, before doing something that cannot be undone. */
export function ConfirmButton({ label, question, confirmLabel, disabled, onConfirm }: {
  label: string; question: string; confirmLabel: string; disabled?: boolean; onConfirm: () => void;
}) {
  const [asking, setAsking] = useState(false);
  const trigger = useRef<HTMLButtonElement>(null);
  const wasAsking = useRef(false);
  useEffect(() => {
    if (wasAsking.current && !asking) trigger.current?.focus();
    wasAsking.current = asking;
  }, [asking]);
  if (!asking) {
    return <button ref={trigger} type="button" className="ghost-button danger" disabled={disabled} onClick={() => setAsking(true)}>{label}</button>;
  }
  return (
    <span className="confirm" role="group" aria-label={question} onKeyDown={(event) => event.key === "Escape" && setAsking(false)}>
      <span>{question}</span>
      <button type="button" className="secondary-action danger" onClick={() => { setAsking(false); onConfirm(); }}>{confirmLabel}</button>
      <button type="button" className="ghost-button" autoFocus onClick={() => setAsking(false)}>Keep</button>
    </span>
  );
}
