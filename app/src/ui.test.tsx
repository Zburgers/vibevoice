import { cleanup, render } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { Waveform } from "./Waveform";
import type { BandSource } from "./Waveform";

afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

/** Runs animation frames on demand; returns how many ran before the lines settled. */
function manualFrames() {
  const queue: FrameRequestCallback[] = [];
  vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => queue.push(callback));
  vi.stubGlobal("cancelAnimationFrame", () => { queue.length = 0; });
  return () => { let ran = 0; while (queue.length && ran < 500) { queue.shift()!(0); ran += 1; } return ran; };
}

describe("waveform", () => {
  it("follows the voice, then stops using the CPU once it settles", () => {
    const settle = manualFrames();
    const bands = { current: { values: [] as number[], notify: () => undefined } as BandSource };
    const view = render(<Waveform bands={bands} count={15} />);
    settle();
    const middle = () => (view.container.querySelectorAll<HTMLElement>(".waveform i")[7]).style.transform;
    expect(middle()).toBe("scaleY(0.100)");
    bands.current.values = Array(12).fill(1);
    bands.current.notify();
    expect(settle()).toBeLessThan(60);
    expect(middle()).toBe("scaleY(1.000)");
    expect(settle()).toBe(0);
  });

  it("leaves the working animation to CSS", () => {
    const settle = manualFrames();
    const bands = { current: { values: [1, 1], notify: () => undefined } as BandSource };
    const view = render(<Waveform bands={bands} count={9} working />);
    expect(settle()).toBe(0);
    expect(view.container.querySelector<HTMLElement>(".waveform i")!.style.transform).toBe("");
  });
});
