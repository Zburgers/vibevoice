import { act, cleanup, createEvent, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import PillApp, { outcomeFor, viewFor } from "./PillApp";
import { barLevels } from "./Waveform";
import { fallbackState } from "./types";
import type { AppState, VoiceState } from "./types";

const runtime = vi.hoisted(() => ({ invoke: vi.fn(), startDragging: vi.fn(async () => {}), listeners: new Map<string, (event: unknown) => void>() }));
vi.mock("@tauri-apps/api/core", () => ({ invoke: runtime.invoke }));
vi.mock("@tauri-apps/api/window", () => ({ getCurrentWindow: () => ({ startDragging: runtime.startDragging }) }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async (name: string, callback: (event: unknown) => void) => {
  runtime.listeners.set(name, callback);
  return () => runtime.listeners.delete(name);
}) }));

let backend: AppState;
beforeEach(() => {
  backend = structuredClone(fallbackState);
  runtime.listeners.clear();
  runtime.startDragging.mockClear();
  runtime.invoke.mockReset();
  runtime.invoke.mockImplementation(async (command: string) => (command === "get_app_state" ? structuredClone(backend) : undefined));
});
afterEach(cleanup);

async function moveTo(voice_state: VoiceState, patch: Partial<AppState> = {}) {
  backend = { ...backend, voice_state, ...patch };
  await act(async () => { runtime.listeners.get("vibevoice-state-changed")!({}); });
}
const ready = () => waitFor(() => {
  expect(runtime.listeners.size).toBe(2);
  expect(document.querySelector(".pill-hit")).not.toBeNull();
});
const commands = () => runtime.invoke.mock.calls.map(([name]) => name).filter((name) => name !== "get_app_state" && name !== "set_pill_region");
const hit = (view: ReturnType<typeof render>) => view.container.querySelector(".pill-hit")!;

describe("pill", () => {
  it("rests as a bare capsule and shows controls on hover", async () => {
    const view = render(<PillApp />);
    await ready();
    expect(screen.queryAllByRole("button")).toHaveLength(0);
    fireEvent.mouseEnter(hit(view));
    expect(screen.getByRole("button", { name: "Copy last transcript" })).toBeDisabled();
    fireEvent.click(screen.getByRole("button", { name: "Start dictation" }));
    await waitFor(() => expect(commands()).toEqual(["start_recording"]));
  });

  it("can discard or finish a recording, and cancel a transcription", async () => {
    render(<PillApp />);
    await ready();
    await moveTo("Preparing");
    fireEvent.click(screen.getByRole("button", { name: "Finish dictation" }));
    await moveTo("Recording");
    fireEvent.click(screen.getByRole("button", { name: "Discard recording" }));
    fireEvent.click(screen.getByRole("button", { name: "Finish dictation" }));
    await moveTo("Processing");
    fireEvent.click(screen.getByRole("button", { name: "Cancel transcription" }));
    await waitFor(() => expect(commands()).toEqual(["stop_recording", "cancel_recording", "stop_recording", "cancel_transcription"]));
  });

  it("explains a failure and shows rejected commands instead of hiding them", async () => {
    const view = render(<PillApp />);
    await ready();
    await moveTo("Processing");
    await moveTo("Error", { last_error: "No microphone found." });
    expect(screen.getByRole("button", { name: "No microphone found." })).toBeVisible();
    await moveTo("Ready");
    fireEvent.mouseEnter(hit(view));
    runtime.invoke.mockImplementation(async (command: string) => {
      if (command === "get_app_state") return structuredClone(backend);
      if (command === "start_recording") throw "Whisper is updating.";
    });
    fireEvent.click(screen.getByRole("button", { name: "Start dictation" }));
    expect(await screen.findByRole("button", { name: "Whisper is updating." })).toBeVisible();
  });

  it.each([
    ["Error", "Paste last transcript", /^Paste was refused\.$/],
    ["Copied", "Copy last transcript", /^Copied\./],
  ] as const)("confirms a repeated action while the state stays %s", async (voice_state, action, message) => {
    backend = { ...backend, voice_state, last_transcript: "hello" };
    const view = render(<PillApp />);
    await ready();
    runtime.invoke.mockImplementation(async (command: string) => {
      if (command === "get_app_state") return structuredClone(backend);
      if (command === "insert_text") return { outcome: "failed", error: "Paste was refused." };
    });
    fireEvent.mouseEnter(hit(view));
    fireEvent.click(screen.getByRole("button", { name: action }));
    expect(await screen.findByRole("button", { name: message })).toBeVisible();
  });

  it("drags from anywhere without triggering the button underneath", async () => {
    const view = render(<PillApp />);
    await ready();
    fireEvent.mouseEnter(hit(view));
    const button = screen.getByRole("button", { name: "Start dictation" });
    fireEvent.mouseDown(button, { button: 0, clientX: 10, clientY: 10 });
    fireEvent.mouseMove(button, { buttons: 1, clientX: 12, clientY: 10 });
    expect(runtime.startDragging).not.toHaveBeenCalled();
    fireEvent.mouseMove(button, { buttons: 1, clientX: 24, clientY: 10 });
    expect(runtime.startDragging).toHaveBeenCalledOnce();
    const menu = createEvent.contextMenu(button, { bubbles: true, cancelable: true });
    fireEvent(button, menu);
    expect(menu.defaultPrevented).toBe(true);
  });

  it("grows the native hit area before the capsule opens", async () => {
    const view = render(<PillApp />);
    await waitFor(() => expect(runtime.invoke).toHaveBeenLastCalledWith("set_pill_region", { width: 56, height: 20 }));
    fireEvent.mouseEnter(hit(view));
    expect(runtime.invoke).toHaveBeenLastCalledWith("set_pill_region", { width: 152, height: 46 });
  });
});

describe("pill state rules", () => {
  const state = (voice_state: VoiceState, last_error: string | null = null) => ({ ...fallbackState, voice_state, last_error });
  it("announces only what the user needs to know", () => {
    expect(outcomeFor("Processing", state("Inserted"))).toEqual({ view: "done", text: "" });
    expect(outcomeFor("Processing", state("Copied"))?.text).toMatch(/^Copied\. Press/);
    expect(outcomeFor("Processing", state("Ready", "No speech heard."))?.text).toBe("No speech heard.");
    expect(outcomeFor("Recording", state("Ready", "old error"))).toBeNull();
    expect(outcomeFor("Error", state("Error", "same"))).toBeNull();
  });
  it("never lets hover or an old result cover an active recording", () => {
    expect(viewFor("Recording", { view: "notice", text: "x" }, true)).toBe("recording");
    expect(viewFor("Ready", null, false)).toBe("idle");
  });
  it("mirrors levels around the centre and ignores bad data", () => {
    const levels = barLevels([0, 1, 0.5, Number.NaN, 0.2], 15);
    expect(levels).toEqual([...levels].reverse());
    expect(levels[7]).toBe(1);
    expect(levels[9]).toBe(0);
    expect(levels.every((level) => level >= 0 && level <= 1)).toBe(true);
    expect(barLevels([], 27)).toEqual(Array(27).fill(0));
  });
});
