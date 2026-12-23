import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { HomeView } from "./HomeView";
import { fallbackState } from "../types";
import type { AppState } from "../types";

vi.mock("@tauri-apps/api/event", () => ({ listen: async () => () => undefined }));
afterEach(cleanup);

const working: AppState = {
  ...fallbackState,
  desktop_integration: { hotkey_backend: "portal", paste_backend: "portal", paste_ready: true, hint: null },
  diagnostics: { ...fallbackState.diagnostics, whisper_found: true, model_found: true, mic_available: true },
};

function show(patch: Partial<AppState> = {}) {
  const callbacks = { onPrimary: vi.fn(), onDiscard: vi.fn(), onCopy: vi.fn(), onPaste: vi.fn(), onFix: vi.fn(), onModeChange: vi.fn() };
  render(<HomeView state={{ ...working, ...patch }} primaryDisabled={false} {...callbacks} />);
  return callbacks;
}
const button = (name: string) => screen.getByRole("button", { name });

describe("home", () => {
  it("does not claim to be ready while something essential is missing, and offers the fix", () => {
    const { onFix } = show({ diagnostics: { ...working.diagnostics, whisper_found: false, setup_available: true } });
    expect(screen.getByRole("heading", { name: "Setup is not finished" })).toBeVisible();
    expect(screen.queryByRole("button", { name: "Start recording" })).not.toBeInTheDocument();
    fireEvent.click(button("Run setup"));
    expect(onFix).toHaveBeenCalledWith("run_setup");
  });
  it("stays usable while pasting still needs permission", () => {
    const { onFix } = show({ desktop_integration: { ...working.desktop_integration!, paste_ready: false, hint: "Allow automatic paste once." } });
    expect(button("Start recording")).toBeEnabled();
    expect(screen.getByText("Your system asks once before VibeVoice may paste.")).toBeVisible();
    fireEvent.click(button("Allow pasting"));
    expect(onFix).toHaveBeenCalledWith("allow_paste");
  });
  it("shows a shortcut hint as a shortcut problem, not a pasting one", () => {
    const { onFix } = show({ desktop_integration: { hotkey_backend: "unavailable", paste_backend: "portal", paste_ready: false, hint: "Another app uses this shortcut." } });
    expect(screen.getByText("Another app uses this shortcut.")).toBeVisible();
    fireEvent.click(button("Change shortcut"));
    expect(onFix).toHaveBeenCalledWith("change_shortcut");
  });
  it.each(["Preparing", "Recording", "Processing"] as const)("protects the %s session from older transcript actions", (voice_state) => {
    show({ voice_state, last_transcript: "Previous words" });
    expect(button("Copy")).toBeDisabled();
    expect(button("Paste")).toBeDisabled();
  });
  it.each([["Preparing", "Cancel start"], ["Recording", "Stop recording"], ["Processing", "Cancel transcription"]] as const)(
    "offers the right action while %s", (voice_state, label) => {
      const { onPrimary } = show({ voice_state });
      fireEvent.click(button(label));
      expect(onPrimary).toHaveBeenCalledOnce();
    });
  it("can discard a recording", () => {
    const { onDiscard } = show({ voice_state: "Recording" });
    fireEvent.click(button("Discard"));
    expect(onDiscard).toHaveBeenCalledOnce();
  });
  it("keeps the words and the exact error after a failed paste", () => {
    const callbacks = show({ voice_state: "Error", last_transcript: "Keep this.", last_error: "wtype failed: no virtual keyboard" });
    expect(screen.getByRole("heading", { name: "Not pasted" })).toBeVisible();
    expect(screen.getByText("Keep this.")).toBeVisible();
    expect(screen.getByText("wtype failed: no virtual keyboard")).toBeInTheDocument();
    fireEvent.click(button("Copy"));
    fireEvent.click(button("Paste"));
    expect(callbacks.onCopy).toHaveBeenCalledOnce();
    expect(callbacks.onPaste).toHaveBeenCalledOnce();
  });
  it("does not blame pasting when the microphone failed after an earlier dictation", () => {
    show({ voice_state: "Error", last_transcript: "Older words.", last_error: "Recording captured no audio frames." });
    expect(screen.getByRole("heading", { name: "That did not work" })).toBeVisible();
    expect(screen.getByText("Recording captured no audio frames.")).toBeVisible();
  });
  it("shows a paste warning so the text is not pasted twice", () => {
    show({ voice_state: "Inserted", last_transcript: "Done", last_error: "Paste completed. Do not retry." });
    expect(screen.getByRole("heading", { name: "Pasted" })).toBeVisible();
    expect(screen.getByText("Paste completed. Do not retry.")).toBeVisible();
  });
  it("explains the selected writing style and switches it", () => {
    const { onModeChange } = show();
    expect(screen.getByRole("radio", { name: "Clean" })).toBeChecked();
    expect(screen.getByRole("radio", { name: "Clean" })).toHaveAccessibleDescription("Your words as one tidy paragraph.");
    fireEvent.click(screen.getByRole("radio", { name: "Prompt" }));
    expect(onModeChange).toHaveBeenCalledWith("prompt");
  });
});
