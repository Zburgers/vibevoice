import { useEffect, useMemo, useRef } from "react";
import type { CSSProperties, RefObject } from "react";
import "./waveform.css";

export type BandSource = { values: number[]; notify: () => void };

const QUIET = 0.1;

/** Mirrors the voice bands outward from the middle, so speech swells from the centre. */
export function barLevels(bands: readonly number[], count: number) {
  const center = (count - 1) / 2;
  return Array.from({ length: count }, (_, index) => {
    const distance = Math.abs(index - center) / center;
    // Bands 1 to 8 carry speech; read between them so any number of bars looks smooth.
    const position = 1 + distance * 7;
    const low = Math.floor(position);
    const at = (band: number) => (Number.isFinite(bands[band]) ? Math.min(1, Math.max(0, bands[band])) : 0);
    const level = at(low) + (at(low + 1) - at(low)) * (position - low);
    return level * (1 - distance * 0.45);
  });
}

/**
 * Thin lines that follow the voice, or sweep gently while `working`.
 * Animates on the compositor and stops scheduling frames once the lines settle.
 */
export function Waveform({ bands, count, working = false }: { bands: RefObject<BandSource>; count: number; working?: boolean }) {
  const host = useRef<HTMLSpanElement>(null);
  const lines = useMemo(() => Array.from({ length: count }, (_, index) => <i key={index} style={{ "--i": index } as CSSProperties} />), [count]);

  useEffect(() => {
    const source = bands.current;
    const bars = Array.from(host.current!.children) as HTMLElement[];
    if (working) {
      bars.forEach((bar) => bar.style.removeProperty("transform"));
      return;
    }
    const shown = bars.map(() => 0);
    let frame = 0;
    const draw = () => {
      const target = barLevels(source.values, bars.length);
      let moving = false;
      bars.forEach((bar, index) => {
        const delta = target[index] - shown[index];
        shown[index] = Math.abs(delta) < 0.01 ? target[index] : shown[index] + delta * 0.4;
        moving ||= shown[index] !== target[index];
        bar.style.transform = `scaleY(${(QUIET + shown[index] * (1 - QUIET)).toFixed(3)})`;
      });
      frame = moving ? requestAnimationFrame(draw) : 0;
    };
    source.notify = () => {
      frame ||= requestAnimationFrame(draw);
    };
    source.notify();
    return () => {
      cancelAnimationFrame(frame);
      source.notify = () => undefined;
    };
  }, [bands, working, count]);

  return <span className={working ? "waveform is-working" : "waveform"} ref={host} aria-hidden="true">{lines}</span>;
}
