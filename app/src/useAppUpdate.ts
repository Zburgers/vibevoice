import { useCallback, useRef, useState } from "react";
import { relaunch } from "@tauri-apps/plugin-process";
import { check } from "@tauri-apps/plugin-updater";
import type { Update } from "@tauri-apps/plugin-updater";
import { call, errorMessage, inTauri } from "./tauri";
import type { UpdateStatus } from "./types";
import { compareReleaseVersions, normalizeReleaseVersion } from "./version";

const RELEASES_URL = "https://github.com/Zburgers/vibevoice/releases";
const LATEST_RELEASE_API = "https://api.github.com/repos/Zburgers/vibevoice/releases/latest";
const megabytes = (bytes: number) => `${(bytes / 1024 / 1024).toFixed(1)} MB`;

export function useAppUpdate(installedVersion: string) {
  const [status, setStatus] = useState<UpdateStatus>({
    state: "idle",
    latestVersion: null,
    releaseUrl: RELEASES_URL,
    message: "Not checked yet.",
    canInstall: false,
  });
  const pending = useRef<Update | null>(null);
  const patch = (next: Partial<UpdateStatus>) => setStatus((current) => ({ ...current, ...next }));

  const checkForUpdate = useCallback(async () => {
    patch({ state: "checking", message: "Looking for a newer version.", canInstall: false });
    pending.current = null;

    let updaterError = "";
    if (inTauri()) {
      try {
        const update = await check({ timeout: 12000 });
        if (update) {
          const latestVersion = normalizeReleaseVersion(update.version);
          if (!latestVersion) throw new Error("The update has an unreadable version number.");
          pending.current = update;
          setStatus({
            state: "available",
            latestVersion,
            releaseUrl: `${RELEASES_URL}/tag/v${latestVersion}`,
            message: `Version ${latestVersion} is ready to install.`,
            canInstall: true,
          });
          return;
        }
        setStatus({ state: "current", latestVersion: installedVersion, releaseUrl: RELEASES_URL, message: "You have the latest version.", canInstall: false });
        return;
      } catch (error) {
        updaterError = errorMessage(error);
      }
    }

    try {
      const response = await fetch(LATEST_RELEASE_API, { headers: { Accept: "application/vnd.github+json" } });
      if (!response.ok) throw new Error(`GitHub returned ${response.status}.`);
      const release = (await response.json()) as { tag_name?: string; html_url?: string; name?: string };
      const latestVersion = normalizeReleaseVersion(release.tag_name || release.name || "");
      if (!latestVersion) throw new Error("GitHub returned an unreadable version number.");
      const delta = compareReleaseVersions(latestVersion, installedVersion);
      if (delta === null) throw new Error("The installed version number is unreadable, so it cannot be compared.");
      setStatus({
        state: delta > 0 ? "available" : "current",
        latestVersion,
        releaseUrl: release.html_url || `${RELEASES_URL}/tag/v${latestVersion}`,
        message:
          delta > 0
            ? `Version ${latestVersion} is available. Open the release page to install it.`
            : delta < 0
              ? "Your version is newer than the latest release."
              : "You have the latest version.",
        canInstall: false,
      });
    } catch (error) {
      setStatus({
        state: "error",
        latestVersion: null,
        releaseUrl: RELEASES_URL,
        message: updaterError || errorMessage(error),
        canInstall: false,
      });
    }
  }, [installedVersion]);

  async function openReleasePage() {
    const url = status.releaseUrl || RELEASES_URL;
    if (!inTauri()) {
      window.open(url, "_blank", "noopener,noreferrer");
      return;
    }
    await call("open_release_page", { url });
  }

  async function installUpdate() {
    const update = pending.current;
    if (!update) return openReleasePage();
    try {
      patch({ state: "installing", message: "Downloading the update.", canInstall: false });
      let downloaded = 0;
      await update.downloadAndInstall((event) => {
        if (event.event === "Started" && event.data.contentLength) {
          patch({ message: `Downloading ${megabytes(event.data.contentLength)}.` });
        } else if (event.event === "Progress") {
          downloaded += event.data.chunkLength;
          patch({ message: `Downloaded ${megabytes(downloaded)}.` });
        } else if (event.event === "Finished") {
          patch({ message: "Installing the update." });
        }
      });
      patch({ state: "installed", message: "Update installed. Restarting VibeVoice." });
      await relaunch();
    } catch (error) {
      pending.current = null;
      patch({
        state: "error",
        message: `${errorMessage(error)} Open the release page to install it yourself.`,
        canInstall: false,
      });
    }
  }

  return { status, checkForUpdate, installUpdate, openReleasePage };
}
