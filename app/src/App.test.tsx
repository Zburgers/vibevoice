import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import App from "./App";
import { fallbackState } from "./types";
import type { AppState, Settings } from "./types";

const runtime = vi.hoisted(() => ({
  invoke: vi.fn(), minimize: vi.fn(async () => undefined), homeRenders: 0,
  listeners: new Map<string, (event: { payload: unknown }) => void>(),
}));
vi.mock("@tauri-apps/api/core", () => ({ invoke: runtime.invoke, isTauri: () => true }));
vi.mock("@tauri-apps/plugin-updater", () => ({ check: async () => null }));
vi.mock("@tauri-apps/api/window", () => ({ getCurrentWindow: () => ({ label: "main", minimize: runtime.minimize }) }));
vi.mock("@tauri-apps/api/event", () => ({ listen: async (event: string, callback: () => void) => {
  runtime.listeners.set(event, callback);
  return () => runtime.listeners.delete(event);
} }));
vi.mock("./views/HomeView", async (original) => {
  const { HomeView } = await original<typeof import("./views/HomeView")>();
  return { HomeView: (props: Parameters<typeof HomeView>[0]) => { runtime.homeRenders += 1; return HomeView(props); } };
});

let saved: AppState;
const emit = (event: string, payload?: unknown) => act(async () => runtime.listeners.get(event)!({ payload }));

beforeEach(() => {
  window.__TAURI_INTERNALS__ = {};
  runtime.listeners.clear();
  runtime.homeRenders = 0;
  saved = structuredClone(fallbackState);
  saved.settings.onboarding_complete = true;
  Object.assign(saved.diagnostics, { whisper_found: true, model_found: true, mic_available: true, paste_tool: "portal" });
  runtime.invoke.mockReset().mockImplementation(async (command: string, args?: { settings: Settings }) => {
    if (command === "get_app_state") return structuredClone(saved);
    if (command === "save_settings") return (saved.settings = args!.settings);
  });
});
afterEach(() => { cleanup(); delete window.__TAURI_INTERNALS__; });

describe("meter isolation", () => {
  it("draws 100 meter events without rendering the view again", async () => {
    saved.voice_state = "Recording";
    const { container } = render(<App />);
    await waitFor(() => expect(runtime.listeners.has("vibevoice-meter-changed")).toBe(true));
    const before = runtime.homeRenders;
    for (let index = 0; index < 100; index += 1) {
      await emit("vibevoice-meter-changed", { mic_level: 1, mic_bands: Array(12).fill(index % 2) });
    }
    await waitFor(() => expect(container.querySelector<HTMLElement>(".waveform i:nth-child(31)")!.style.transform).not.toBe("scaleY(0.100)"));
    expect(runtime.homeRenders).toBe(before);
  });
  it("stops listening to the meter once recording ends", async () => {
    saved.voice_state = "Recording";
    render(<App />);
    await waitFor(() => expect(runtime.listeners.has("vibevoice-meter-changed")).toBe(true));
    saved.voice_state = "Ready";
    await emit("vibevoice-state-changed");
    await waitFor(() => expect(runtime.listeners.has("vibevoice-meter-changed")).toBe(false));
  });
});

describe("announcements and pasting", () => {
  it("announces state changes from any view", async () => {
    render(<App />);
    fireEvent.click(await screen.findByRole("button", { name: "History" }));
    saved.voice_state = "Recording";
    await emit("vibevoice-state-changed");
    expect(screen.getByRole("status", { name: "Dictation status" })).toHaveTextContent("Listening");
  });
  it("keeps a rejected Mac paste available for explicit copy", async () => {
    saved.diagnostics.platform = "macos";
    saved.voice_state = "Error";
    saved.last_transcript = "Draft phrase";
    saved.last_error = "Auto paste cannot safely restore rich clipboard formats.";
    render(<App />);

    expect(await screen.findByRole("heading", { name: "Not pasted" })).toBeVisible();
    expect(screen.getByText("Draft phrase")).toBeVisible();
    expect(runtime.invoke.mock.calls.some(([command]) => command === "copy_text")).toBe(false);

    fireEvent.click(screen.getByRole("button", { name: "Copy" }));
    await waitFor(() => expect(runtime.invoke).toHaveBeenCalledWith("copy_text", { text: "Draft phrase" }));
  });

  it("gets out of the way before pasting and comes back when it fails", async () => {
    saved.last_transcript = "Hello";
    render(<App />);
    runtime.invoke.mockImplementation(async (command: string) => {
      if (command === "get_app_state") return structuredClone(saved);
      if (command === "insert_text") {
        expect(runtime.minimize).toHaveBeenCalledOnce();
        return { outcome: "failed", error: "No target window" };
      }
    });
    fireEvent.click(await screen.findByRole("button", { name: "Paste" }));
    expect(await screen.findByRole("alert", {}, { timeout: 2000 })).toHaveTextContent("No target window");
    await waitFor(() => expect(runtime.invoke).toHaveBeenCalledWith("show_main_window"));
  });
});

describe("audit regressions", () => {
  it("copies the setup command without replacing the last dictation", async () => {
    saved.diagnostics.setup_command = "bash install.sh";
    render(<App />);
    fireEvent.click(await screen.findByRole("button", { name: "Settings" }));
    fireEvent.click(screen.getByRole("tab", { name: "Troubleshooting" }));
    fireEvent.click(screen.getByText("Technical details"));
    fireEvent.click(screen.getByRole("button", { name: "Copy setup command" }));
    await waitFor(() => expect(runtime.invoke).toHaveBeenCalledWith("plugin:clipboard-manager|write_text", { text: "bash install.sh" }));
    expect(runtime.invoke.mock.calls.map(([command]) => command)).not.toContain("copy_text");
  });
  it("trusts the signed updater and does not ask GitHub again", async () => {
    const fetchSpy = vi.spyOn(globalThis, "fetch").mockRejectedValue(new Error("GitHub returned 403."));
    render(<App />);
    fireEvent.click(await screen.findByRole("button", { name: "Settings" }));
    fireEvent.click(screen.getByRole("tab", { name: "App" }));
    expect(await screen.findByText("You have the latest version.")).toBeVisible();
    expect(fetchSpy).not.toHaveBeenCalled();
    fetchSpy.mockRestore();
  });
});

describe("first run", () => {
  it("shows setup once, never downloads by itself, and remembers being skipped", async () => {
    saved.settings.onboarding_complete = false;
    saved.diagnostics.model_found = false;
    saved.whisper_update = { engine_version: "1.9.4", engine_supported: false, model_name: "base.en", model_bytes: 148_000_000, fast_model_name: "tiny.en", fast_model_bytes: 78_000_000, busy: false };
    render(<App />);
    expect(await screen.findByText("The speech model is missing. It is a 148 MB download.")).toBeVisible();
    expect(screen.getByRole("textbox", { name: "Try it" })).toBeDisabled();
    expect(runtime.invoke.mock.calls.map(([command]) => command)).not.toContain("update_whisper_component");
    fireEvent.click(screen.getByRole("button", { name: "Download model" }));
    await waitFor(() => expect(runtime.invoke).toHaveBeenCalledWith("update_whisper_component", { component: "model" }));
    fireEvent.click(screen.getByRole("button", { name: "Skip for now" }));
    expect(await screen.findByRole("navigation", { name: "Views" })).toBeVisible();
    await waitFor(() => expect(saved.settings.onboarding_complete).toBe(true));
  });
  it("reports a failed setup retry after an earlier successful dictation", async () => {
    saved.settings.onboarding_complete = false;
    render(<App />);
    const box = await screen.findByRole("textbox", { name: "Try it" });
    saved.voice_state = "Recording";
    await emit("vibevoice-state-changed");
    saved.voice_state = "Copied";
    await emit("vibevoice-state-changed");
    fireEvent.change(box, { target: { value: "First dictation" } });
    expect(screen.getByText(/That works/)).toBeVisible();

    saved.voice_state = "Recording";
    await emit("vibevoice-state-changed");
    saved.voice_state = "Error";
    saved.last_error = "Nothing was heard. Try again.";
    await emit("vibevoice-state-changed");
    expect(screen.getByText(saved.last_error)).toBeVisible();
    expect(screen.queryByText(/That works/)).toBeNull();
  });

  it("explains a failed retry instead of repeating the earlier transcript", async () => {
    saved.settings.onboarding_complete = false;
    render(<App />);
    const box = await screen.findByRole("textbox", { name: "Try it" });
    const finishAs = async (state: Partial<AppState>) => {
      Object.assign(saved, { voice_state: "Recording", last_error: null });
      await emit("vibevoice-state-changed");
      Object.assign(saved, state);
      await emit("vibevoice-state-changed");
    };
    await finishAs({ voice_state: "Inserted", last_transcript: "First dictation" });
    fireEvent.change(box, { target: { value: "First dictation" } });

    for (const [voice_state, last_error] of [["Ready", "No speech was heard."], ["Error", "Could not open microphone stream."]] as const) {
      await finishAs({ voice_state, last_error });
      expect(screen.getByText(last_error)).toBeVisible();
      expect(screen.queryByText(/First dictation/)).toBeNull();
    }
    await finishAs({ voice_state: "Ready" });
    expect(screen.getByText(/Click in the box/)).toBeVisible();

    await finishAs({ voice_state: "Error", last_transcript: "Second dictation", last_error: "Not pasted. The clipboard holds a password." });
    expect(screen.getByText(/Second dictation/)).toBeVisible();
    expect(screen.getByText(/holds a password/)).toBeVisible();
    expect(screen.getByRole("button", { name: "Copy instead" })).toBeVisible();
  });
  it("can be opened again from Settings", async () => {
    render(<App />);
    fireEvent.click(await screen.findByRole("button", { name: "Settings" }));
    fireEvent.click(screen.getByRole("tab", { name: "App" }));
    fireEvent.click(screen.getByRole("button", { name: "Open setup" }));
    expect(screen.getByRole("heading", { name: "Set up VibeVoice" })).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "Finish" }));
    expect(screen.getByRole("navigation", { name: "Views" })).toBeVisible();
  });
});
