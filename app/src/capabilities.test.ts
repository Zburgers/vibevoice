import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import { PILL_REGIONS } from "./PillWindow";

const capability = (name: string) => JSON.parse(readFileSync(resolve(process.cwd(), "src-tauri/capabilities", name), "utf8")) as { permissions: string[] };

describe("packaged capability policy", () => {
  it("keeps the floating host transparent and removes native window chrome", () => {
    const config = JSON.parse(readFileSync(resolve(process.cwd(), "src-tauri/tauri.conf.json"), "utf8"));
    const pill = config.app.windows.find((window: { label: string }) => window.label === "pill");
    expect(pill).toMatchObject({ transparent: true, decorations: false, shadow: false, resizable: false, focusable: false, focus: false, ...PILL_REGIONS.notice });
  });
  it("gives the main window the system frame and no window powers beyond minimize", () => {
    const config = JSON.parse(readFileSync(resolve(process.cwd(), "src-tauri/tauri.conf.json"), "utf8"));
    const main = config.app.windows.find((window: { label: string }) => window.label === "main");
    expect(main).toMatchObject({ decorations: true, resizable: true });
    expect(capability("main.json").permissions.filter((permission) => String(permission).startsWith("core:window:"))).toEqual(["core:window:allow-minimize"]);
  });
  it("splits audited main and pill permissions", () => {
    const main = capability("main.json");
    const pill = capability("pill.json");
    expect(main.permissions).not.toContain("core:default");
    expect(pill.permissions).not.toContain("core:default");
    expect(main.permissions).toContain("core:event:allow-listen");
    expect(main.permissions).toContain("core:event:allow-unlisten");
    expect(pill.permissions).toContain("core:event:allow-listen");
    expect(pill.permissions).toContain("core:event:allow-unlisten");
    expect(main.permissions).toContain("updater:default");
    expect(main.permissions).toContain("process:allow-restart");
    expect(pill.permissions).not.toContain("updater:default");
    expect(pill.permissions).not.toContain("process:allow-restart");
    expect(pill.permissions).not.toContain("clipboard-manager:allow-write-text");
  });
});
