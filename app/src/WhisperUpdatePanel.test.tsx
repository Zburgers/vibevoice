import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { WhisperUpdatePanel } from "./WhisperUpdatePanel";
import { fallbackState } from "./types";

afterEach(cleanup);
const state = { ...fallbackState, diagnostics: { ...fallbackState.diagnostics, whisper_found: true, model_found: true }, whisper_update: {
  engine_version: "1.9.4", engine_supported: true, model_name: "base.en", model_bytes: 147964211,
  fast_model_name: "tiny.en", fast_model_bytes: 77704715, busy: false,
} };

it("dispatches engine and model updates separately", () => {
  const onUpdate = vi.fn();
  render(<WhisperUpdatePanel state={state} progress={null} pending={false} onUpdate={onUpdate} onCancel={vi.fn()} onOpenGuide={vi.fn()} />);
  fireEvent.click(screen.getByRole("button", { name: "Update engine" }));
  fireEvent.click(screen.getByRole("button", { name: "Check and repair model" }));
  fireEvent.click(screen.getByRole("button", { name: "Download small model" }));
  expect(onUpdate.mock.calls).toEqual([["engine"], ["model"], ["fast_model"]]);
});

it("blocks both actions during recording", () => {
  render(<WhisperUpdatePanel state={{ ...state, voice_state: "Recording" }} progress={null} pending={false} onUpdate={vi.fn()} onCancel={vi.fn()} onOpenGuide={vi.fn()} />);
  expect(screen.getByRole("button", { name: "Update engine" })).toBeDisabled();
  expect(screen.getByRole("button", { name: "Check and repair model" })).toBeDisabled();
  expect(screen.getByRole("button", { name: "Download small model" })).toBeDisabled();
});

it("shows download progress and allows cancellation while busy", () => {
  const onCancel = vi.fn();
  render(<WhisperUpdatePanel state={state} pending progress={{ component: "engine", stage: "downloading", downloaded_bytes: 25, total_bytes: 100, message: "Downloading: 25%" }} onUpdate={vi.fn()} onCancel={onCancel} onOpenGuide={vi.fn()} />);
  expect(screen.getByRole("button", { name: "Update engine" })).toBeDisabled();
  expect(screen.getByRole("progressbar")).toHaveAttribute("value", "25");
  expect(screen.getByRole("status")).toHaveTextContent("Downloading: 25%");
  fireEvent.click(screen.getByRole("button", { name: "Cancel download" }));
  expect(onCancel).toHaveBeenCalledOnce();
});

it("offers the install guide instead of a dead button when engine updates are unsupported", () => {
  render(<WhisperUpdatePanel state={{ ...state, whisper_update: { ...state.whisper_update, engine_supported: false } }} progress={null} pending={false} onUpdate={vi.fn()} onCancel={vi.fn()} onOpenGuide={vi.fn()} />);
  expect(screen.queryByRole("button", { name: "Update engine" })).not.toBeInTheDocument();
  expect(screen.getByRole("button", { name: "Open install guide" })).toBeEnabled();
  expect(screen.getByRole("button", { name: "Check and repair model" })).toBeEnabled();
});
