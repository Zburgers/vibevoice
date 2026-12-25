import { useEffect, useRef, useState } from "react";
import type { ReactNode } from "react";
import { Check as CheckIcon, X } from "lucide-react";
import { HotkeyField } from "../HotkeyField";
import { blocksDictation, isBusy, pasteFailed, setupChecks } from "../status";
import type { Check, FixAction } from "../status";
import type { AppState } from "../types";
import { actionLabel } from "../types";
import { VoiceMeter } from "../ui";

export function CheckRow({ check, children }: { check: Check; children?: ReactNode }) {
  const Icon = check.ok ? CheckIcon : X;
  return (
    <li className={check.ok ? "is-ok" : "is-missing"}>
      <span className="check-icon"><Icon size={14} strokeWidth={3} role="img" aria-label={check.ok ? "Working" : "Needs attention"} /></span>
      <span className="check-text"><strong>{check.label}</strong><span>{check.detail}</span></span>
      {children}
    </li>
  );
}

function TestDictation({ state, disabled, onPrimary, onCopyInstead }: { state: AppState; disabled: boolean; onPrimary: () => void; onCopyInstead: () => void }) {
  const [text, setText] = useState("");
  const [tried, setTried] = useState(false);
  const box = useRef<HTMLTextAreaElement>(null);
  const busy = isBusy(state);
  useEffect(() => {
    if (busy) {
      setTried(true);
      setText("");
    }
  }, [busy]);

  let result: ReactNode = <p>Click in the box, press your shortcut, say something, then press it again.</p>;
  if (state.voice_state === "Recording") result = <p>Listening. {state.settings.recording_mode === "hold" ? "Let go" : "Press the shortcut again"} when you are done.</p>;
  else if (busy) result = <p>Writing it down.</p>;
  else if (tried && text.trim()) result = <p className="tone-good">That works. You can do the same in any app.</p>;
  else if (tried && state.voice_state === "Copied") result = <p>Copied. Paste it into the box to check it.</p>;
  else if (tried && (pasteFailed(state) || (state.voice_state === "Inserted" && state.last_transcript))) {
    result = <>
      <p className="tone-bad">VibeVoice heard “{state.last_transcript}” but could not paste it.</p>
      {state.last_error && <p>{state.last_error}</p>}
      <button type="button" className="secondary-action" onClick={onCopyInstead}>Copy instead</button>
    </>;
  } else if (tried && (state.last_error || state.voice_state === "Error")) result = <p className="tone-bad">{state.last_error || "Nothing was heard. Try again."}</p>;

  return (
    <div className="try-it">
      <h2><label htmlFor="try-box">Try it</label></h2>
      <textarea id="try-box" ref={box} rows={2} value={text} disabled={disabled} placeholder="Your words land here" onChange={(event) => setText(event.target.value)} />
      <div className="try-bar">
        {/* Keep focus in the box: dictated text is pasted wherever the cursor is. */}
        <button type="button" className="secondary-action" disabled={disabled} onMouseDown={(event) => event.preventDefault()}
          onClick={() => { box.current?.focus(); onPrimary(); }}>{actionLabel(state.voice_state)}</button>
        <VoiceMeter active={state.voice_state === "Recording"} working={state.voice_state === "Processing"} />
      </div>
      <div className="try-result" role="status">{result}</div>
    </div>
  );
}

export function SetupView({ state, progress, setupMessage, onFix, onHotkey, onPrimary, onRecheck, onDone }: {
  state: AppState;
  progress: ReactNode;
  setupMessage: string;
  onFix: (action: FixAction) => void;
  onHotkey: (hotkey: string) => void;
  onPrimary: () => void;
  onRecheck: () => void;
  onDone: () => void;
}) {
  const checks = setupChecks(state);
  const blocked = checks.some(blocksDictation);
  const recheck = useRef(onRecheck);
  useEffect(() => { recheck.current = onRecheck; });
  useEffect(() => {
    // People leave to plug in a microphone or follow the guide, so look again when they return.
    const onFocus = () => recheck.current();
    window.addEventListener("focus", onFocus);
    return () => window.removeEventListener("focus", onFocus);
  }, []);

  return (
    <main className="setup">
      <div className="setup-head">
        <h1>Set up VibeVoice</h1>
        <p>Talk, and your words appear in the app you are using. Your voice never leaves this computer.</p>
      </div>
      <ul className="checks">
        {checks.map((check) => (
          <CheckRow key={check.key} check={check.key === "shortcut" && check.detail === state.settings.hotkey ? { ...check, detail: "Works in every app." } : check}>
            {check.key === "shortcut"
              ? <HotkeyField value={state.settings.hotkey} onChange={onHotkey} />
              : !check.ok && check.fix && <button type="button" className="secondary-action" disabled={state.whisper_update?.busy} onClick={() => onFix(check.fix!.action)}>{check.fix.label}</button>}
          </CheckRow>
        ))}
      </ul>
      {progress}
      {setupMessage && <p className="note" role="status">{setupMessage}</p>}
      <TestDictation state={state} disabled={blocked} onPrimary={onPrimary} onCopyInstead={() => onFix("copy_instead")} />
      <div className="setup-foot">
        <button type="button" className={blocked ? "ghost-button" : "primary-action"} onClick={onDone}>{blocked ? "Skip for now" : "Finish"}</button>
        <span>You can open this again from Settings, under App.</span>
      </div>
    </main>
  );
}
