import { useRef } from "react";
import { createRoot } from "react-dom/client";
import { PILL_REGIONS, PillWindow } from "./PillWindow";
import type { PillView } from "./PillWindow";
import { fallbackState } from "./types";
import type { VoiceState } from "./types";
import type { BandSource } from "./Waveform";
import "./pill.css";

const noop = () => undefined;
const samples: Array<[PillView, VoiceState, string]> = [
  ["idle", "Ready", ""],
  ["controls", "Ready", ""],
  ["recording", "Recording", ""],
  ["busy", "Processing", ""],
  ["done", "Inserted", ""],
  ["notice", "Copied", "Copied. Press Ctrl+V to paste."],
  ["notice", "Error", "No default microphone input device is available. Connect one and try again."],
];

function Sample({ view, voice, notice }: { view: PillView; voice: VoiceState; notice: string }) {
  const bands = useRef<BandSource>({ values: [0.1, 0.9, 0.75, 0.55, 0.62, 0.3, 0.42, 0.2, 0.1], notify: noop });
  return (
    <div style={{ ...PILL_REGIONS.notice, margin: 14 }}>
      <PillWindow view={view} state={{ ...fallbackState, voice_state: voice, last_transcript: "text" }} notice={notice} seconds={74} bands={bands}
        onHover={noop} onDrag={noop} onStart={noop} onStop={noop} onCancel={noop} onCopy={noop} onPaste={noop} onOpenMain={noop} />
    </div>
  );
}

createRoot(document.getElementById("root")!).render(
  <div style={{ display: "flex" }}>
    {["#f6f5f1", "#1d1f21", "linear-gradient(135deg,#3f6d8a,#c98f5a)"].map((background) => (
      <div key={background} style={{ background, padding: 6 }}>
        {samples.map(([view, voice, notice]) => <Sample key={view + voice} view={view} voice={voice} notice={notice} />)}
      </div>
    ))}
  </div>,
);
