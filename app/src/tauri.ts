import { invoke } from "@tauri-apps/api/core";

declare global {
  interface Window {
    __TAURI_INTERNALS__?: unknown;
  }
}

export function inTauri() {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

export async function call<T = void>(command: string, args?: Record<string, unknown>): Promise<T> {
  if (!inTauri()) throw new Error("This only works in the desktop app.");
  return args ? invoke<T>(command, args) : invoke<T>(command);
}

export function errorMessage(error: unknown) {
  return error instanceof Error ? error.message : String(error);
}
