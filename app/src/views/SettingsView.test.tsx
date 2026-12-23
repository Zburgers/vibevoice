import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { SettingsView } from "./SettingsView";
import { DiagnosticsView } from "./DiagnosticsView";
import { fallbackState } from "../types";
import type { AppState } from "../types";

const invoke = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/core", () => ({ isTauri: () => true, invoke }));

function setup(group?: string) {
  const onUpdate = vi.fn().mockResolvedValue(true);
  const onCheckUpdates = vi.fn();
  render(<SettingsView state={fallbackState} onUpdate={onUpdate} onFix={vi.fn()} onCheckUpdates={onCheckUpdates}
    updateStatus={{ state: "idle", latestVersion: null, releaseUrl: "", message: "Not checked yet.", canInstall: false }}
    onInstallUpdate={vi.fn()} onOpenReleasePage={vi.fn()} onOpenSetup={vi.fn()} />);
  if (group) fireEvent.click(screen.getByRole("tab", { name: group }));
  return { onUpdate, onCheckUpdates };
}
beforeEach(() => {
  window.__TAURI_INTERNALS__ = {};
  invoke.mockReset().mockResolvedValue(null);
});
afterEach(() => { cleanup(); delete window.__TAURI_INTERNALS__; });

describe("settings controls", () => {
  it("keeps every saved setting reachable from one of the groups", () => {
    const { onUpdate } = setup();
    const flip = (name: string) => fireEvent.click(screen.getByRole("switch", { name }));
    const open = (name: string) => fireEvent.click(screen.getByRole("tab", { name }));
    const number = (name: string, value: string) => {
      const box = screen.getByRole("spinbutton", { name });
      fireEvent.change(box, { target: { value } });
      fireEvent.blur(box);
    };
    fireEvent.change(screen.getByLabelText("How the shortcut works"), { target: { value: "hold" } });
    flip("Start writing while I talk");
    open("Writing");
    fireEvent.click(screen.getByRole("radio", { name: /Terminal/ }));
    flip("Paste for me"); flip("Copy when not pasting"); flip("Fix names and tech terms");
    open("Speech engine");
    flip("Use the small model for short recordings");
    fireEvent.change(screen.getByLabelText("Processor threads"), { target: { value: "2" } });
    number("Give up after", "120");
    open("Privacy");
    flip("Keep a history"); number("Keep at most", "250"); number("Delete after", "30");
    open("App");
    flip("Keep the pill above other windows"); flip("Start when I log in");
    expect(Object.assign({}, ...onUpdate.mock.calls.map(([patch]) => patch))).toEqual({
      recording_mode: "hold", live_transcription: false, output_mode: "terminal", auto_paste: false, clipboard_fallback: false,
      dictionary_cleanup: false, model_strategy: "auto", transcription_threads: 2, transcription_timeout_seconds: 120,
      history_enabled: true, max_history_entries: 250, history_retention_days: 30, pill_always_on_top: false, start_on_login: true,
    });
  });
  it("does not save a number until it is finished, and keeps it in range", () => {
    const { onUpdate } = setup("Speech engine");
    const box = screen.getByRole("spinbutton", { name: "Give up after" });
    fireEvent.change(box, { target: { value: "" } });
    fireEvent.change(box, { target: { value: "9" } });
    expect(onUpdate).not.toHaveBeenCalled();
    fireEvent.keyDown(box, { key: "Enter" });
    expect(onUpdate).toHaveBeenCalledExactlyOnceWith({ transcription_timeout_seconds: 30 });
  });
  it.each([["Keep at most", "250", { max_history_entries: 250 }], ["Delete after", "30", { history_retention_days: 30 }]])(
    "never prunes history from a half-typed %s", (name, typed, patch) => {
      const { onUpdate } = setup("Privacy");
      const box = screen.getByRole("spinbutton", { name });
      for (const value of ["", typed.slice(0, 1), typed]) fireEvent.change(box, { target: { value } });
      expect(onUpdate).not.toHaveBeenCalled();
      fireEvent.blur(box);
      expect(onUpdate).toHaveBeenCalledExactlyOnceWith(patch);
    });
  it("treats an emptied number as a change of mind", () => {
    const { onUpdate } = setup("Privacy");
    const box = screen.getByRole("spinbutton", { name: "Keep at most" });
    fireEvent.change(box, { target: { value: "" } });
    fireEvent.blur(box);
    expect(onUpdate).not.toHaveBeenCalled();
    expect(box).toHaveValue(100);
  });
  it("moves between groups with the arrow keys", () => {
    setup();
    fireEvent.keyDown(screen.getByRole("tab", { name: "Dictation" }), { key: "ArrowLeft" });
    expect(screen.getByRole("tab", { name: "Troubleshooting" })).toHaveFocus();
    expect(screen.getByRole("tab", { name: "Troubleshooting" })).toHaveAttribute("aria-selected", "true");
  });
  it("looks for app updates only when the App group is opened", () => {
    const { onCheckUpdates } = setup();
    expect(onCheckUpdates).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("tab", { name: "App" }));
    expect(onCheckUpdates).toHaveBeenCalledOnce();
  });
  it("waits for Save before storing a typed path", async () => {
    const { onUpdate } = setup("Speech engine");
    expect(screen.queryByRole("textbox")).not.toBeInTheDocument();
    fireEvent.change(screen.getByLabelText("Engine file"), { target: { value: "custom" } });
    fireEvent.change(screen.getByRole("textbox", { name: "Engine file path" }), { target: { value: "C:\\tools\\whisper-cli.exe" } });
    expect(onUpdate).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Save path" }));
    await waitFor(() => expect(onUpdate).toHaveBeenCalledWith({ whisper_binary_path: "C:\\tools\\whisper-cli.exe" }));
  });
  it("uses the native picker and leaves settings alone on cancellation or invalid selection", async () => {
    const { onUpdate } = setup("Speech engine");
    fireEvent.change(screen.getByLabelText("Model file"), { target: { value: "custom" } });
    fireEvent.click(screen.getByRole("button", { name: "Browse…" }));
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("pick_engine_file", { model: true }));
    await waitFor(() => expect(screen.getByRole("button", { name: "Browse…" })).toBeEnabled());
    expect(onUpdate).not.toHaveBeenCalled();
    invoke.mockRejectedValueOnce("Unsupported model header");
    fireEvent.click(screen.getByRole("button", { name: "Browse…" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Unsupported model header");
    expect(onUpdate).not.toHaveBeenCalled();
    invoke.mockResolvedValueOnce("C:\\models\\ggml-base.en.bin");
    fireEvent.click(screen.getByRole("button", { name: "Browse…" }));
    await waitFor(() => expect(onUpdate).toHaveBeenCalledWith({ model_path: "C:\\models\\ggml-base.en.bin" }));
  });
});

describe("shortcut capture", () => {
  const begin = async () => {
    fireEvent.click(screen.getByRole("button", { name: "Change" }));
    await screen.findByText("Press the new shortcut…");
  };
  it("preserves modifiers even when they are released before the main key", async () => {
    const { onUpdate } = setup();
    await begin();
    fireEvent.keyDown(window, { key: "k", code: "KeyK", ctrlKey: true, altKey: true });
    fireEvent.keyUp(window, { key: "Control", code: "ControlLeft", altKey: true });
    fireEvent.keyUp(window, { key: "k", code: "KeyK" });
    expect(onUpdate).toHaveBeenCalledWith({ hotkey: "Ctrl+Alt+K" });
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("set_hotkey_capture", { capturing: false }));
  });
  it("cancels on Escape without saving Escape as a shortcut", async () => {
    const { onUpdate } = setup();
    await begin();
    fireEvent.keyDown(window, { key: "Escape", code: "Escape" });
    fireEvent.keyUp(window, { key: "Escape", code: "Escape" });
    expect(onUpdate).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: "Change" })).toBeInTheDocument();
  });
  it("records physical punctuation keys rather than unsupported symbol names", async () => {
    const { onUpdate } = setup();
    await begin();
    fireEvent.keyDown(window, { key: "?", code: "Slash", ctrlKey: true, shiftKey: true });
    fireEvent.keyUp(window, { key: "/", code: "Slash" });
    expect(onUpdate).toHaveBeenCalledWith({ hotkey: "Ctrl+Shift+Slash" });
  });
});

describe("troubleshooting", () => {
  it("keeps every measurement and technical fact", () => {
    const state: AppState = { ...fallbackState, last_transcription_metrics: {
      audio_ms: 11000, transcription_ms: 4000, session_ms: 15000, threads: 4,
      preprocessing_ms: 12, postprocess_ms: 2, insertion_ms: 25, stop_to_insert_ms: 4040,
      model_variant: "my-finetuned-whisper.bin", fast_model_fallback: true,
      cpu_time_ms: null, average_cpu_percent: null, peak_memory_mb: null,
    }, diagnostics: { ...fallbackState.diagnostics, recorder: "cpal", clipboard_tool: "wl-copy", paste_tool: "wtype",
      whisper_path: "/opt/whisper-cli", model_path: "/opt/base.bin", input_device: "Desk mic", platform: "linux", setup_command: "bash install.sh" } };
    render(<DiagnosticsView state={state} setupMessage="Setup log line" onRefresh={vi.fn()} onFix={vi.fn()} onCopyCommand={vi.fn()} onCopyReport={vi.fn()} />);
    for (const text of ["11.00 s", "4.00 s (4 threads)", "4.04 s", "12 ms", "2 ms", "25 ms", "my-finetuned-whisper.bin",
      "It failed, so my-finetuned-whisper.bin took over. Repair the small model or restart to try it again.",
      "cpal", "wl-copy", "wtype", "/opt/whisper-cli", "/opt/base.bin", "Desk mic", "linux", "bash install.sh", "Setup log line"]) {
      expect(screen.getAllByText(text)[0]).toBeInTheDocument();
    }
    expect(screen.getAllByText("Not measured after the small model failed")).toHaveLength(3);
    for (const name of ["Check again", "Copy support report", "Copy setup command"]) expect(screen.getByRole("button", { name })).toBeEnabled();
  });
});
