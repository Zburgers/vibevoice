import { useId, useState } from "react";
import type { FormEvent } from "react";
import { Trash2 } from "lucide-react";
import type { DictionaryRule } from "../types";
import { Switch } from "../ui";

/** The user's own replacements. Built-in tech terms are applied by the backend and never listed. */
export function WordList({ rules, onAdd, onToggle, onRemove }: {
  rules: DictionaryRule[];
  onAdd: (spoken: string, replacement: string) => Promise<boolean>;
  onToggle: (id: string, enabled: boolean) => void;
  onRemove: (id: string) => void;
}) {
  const id = useId();
  const [spoken, setSpoken] = useState("");
  const [replacement, setReplacement] = useState("");
  const ready = Boolean(spoken.trim() && replacement.trim());

  async function add(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!ready || !(await onAdd(spoken, replacement))) return;
    setSpoken("");
    setReplacement("");
    document.getElementById(`${id}-spoken`)?.focus();
  }

  return (
    <section className="words" aria-labelledby={`${id}-title`}>
      <h2 id={`${id}-title`}>Your own words</h2>
      <p className="note">Names, jargon, or a phrase that writes a whole block of text.</p>
      <form className="rule-form" onSubmit={(event) => void add(event)}>
        <label>When I say<input id={`${id}-spoken`} value={spoken} placeholder="my sign off" onChange={(event) => setSpoken(event.target.value)} /></label>
        <label>Write<textarea rows={1} value={replacement} placeholder="Several lines are fine" onChange={(event) => setReplacement(event.target.value)} /></label>
        <button type="submit" className="secondary-action" disabled={!ready}>Add</button>
      </form>
      {rules.length > 0 && (
        <ul className="rules">
          {rules.map((rule) => (
            <li key={rule.id} className={rule.enabled ? "" : "is-off"}>
              <span className="rule-spoken">{rule.spoken}</span>
              <span className="rule-replacement">{rule.replacement}</span>
              <Switch checked={rule.enabled} label={`Use ${rule.spoken}`} onChange={(value) => onToggle(rule.id, value)} />
              <button type="button" className="icon-button" onClick={() => onRemove(rule.id)} aria-label={`Delete ${rule.spoken}`} title="Delete"><Trash2 size={15} /></button>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}
