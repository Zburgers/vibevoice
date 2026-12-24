---
name: verify-vibevoice
description: Verify VibeVoice on macOS by launching the native Tauri app, driving dictation and clipboard recovery, or running the universal bundle smoke check.
---

# Verify VibeVoice on macOS

## Launch

Use a disposable macOS account for tests that change settings, history, permissions, or clipboard contents. VibeVoice uses a single instance, a global shortcut, and per-account data. An alternate bundle path does not isolate these resources. If another instance is running, leave it alone and use another account or wait until it is closed.

Set `proof=$(mktemp -d "${TMPDIR:-/tmp}/vibevoice-proof.XXXXXX")` from the repository root.

- **Source app.** In `app`, run `npm ci`, then `npm run tauri -- dev -- --locked` in a dedicated terminal. Keep the command session. Vite uses port 1420. Use the prerequisites in [README](../../../README.md).
- **Bundle.** Set `bundle` to the absolute path of the app under test and run `open -n "$bundle"`. For a checkout build, follow the universal macOS bundle command in [CI](../../../.github/workflows/ci.yml). The signed v0.3.0 release bundle also works for testing the smoke script itself.
- **Ready.** Use native accessibility inspection. The VibeVoice window shows either **Set up VibeVoice** or the **Home**, **History**, and **Settings** buttons. A new account can open Setup before it downloads a model. For dictation, finish engine, model, and microphone setup first.

## Doctor

Record `git rev-parse HEAD` and `sw_vers`. Confirm the expected app window with native accessibility inspection. If you started a bundle, read its version with:

```sh
/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$bundle/Contents/Info.plist"
```

For source runs, use `lsof -nP -iTCP:1420 -sTCP:LISTEN` and confirm the listener belongs to the command session you started. Confirm the engine, model, and microphone in Setup before recording.

## Drive

Read the [feature map](features/README.md). Use native accessibility controls for the desktop app. Read the tree after each action and resolve the named control again. Use the real hotkey and a disposable text editor for cross-app tests. Permission prompts need the account holder when the control tool cannot act on them.

## Evidence

Keep the revision, macOS version, tested binary version, and action/result log in `"$proof"`. For UI checks, retain before and after accessibility snapshots or screenshots. Use a synthetic phrase and scratch documents. Save terminal output and exit status for the bundle check. For clipboard preservation, verify both contents and format in a second app. Record any blocked step and its missing prerequisite.

## Cleanup

Quit only the app you launched, or stop the dev command session you started. The bundle smoke script quits its own instance. Close scratch documents and restore any test settings you changed. Keep `"$proof"` and confirm it still contains the evidence.

## Helpers

Run `SMOKE_DIR="$proof" bash scripts/smoke-macos.sh "$bundle"` with the target app closed. The script verifies the bundle, opens it, observes that it stays open, captures a screenshot where supported, and makes a zip. It saves a desktop screenshot, so run it on a disposable desktop or clear private windows first.
