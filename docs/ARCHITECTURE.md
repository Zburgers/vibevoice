# VibeVoice Architecture

VibeVoice is a local-first voice input layer for a developer workstation.

## Windows

The Tauri app has two windows:

- `main`: Home, History and Settings, plus the setup page
- `pill`: transparent, undecorated, always-on-top floating widget for recording controls. It never takes keyboard focus. On Linux its window keeps one size and only the clickable area changes; elsewhere the window is resized.

Each window loads its own bundle, and the pill never receives transcript history. A second launch opens the running app.

Only the `pill` window should be always-on-top.

## Pipeline

```text
hotkey or pill -> async startup -> platform mic capture -> local WAV -> whisper-cli per finished phrase while speaking -> whisper-cli for the rest -> text mode + word fixes -> clipboard/paste -> optional history event
```

Recording startup immediately moves the app into `Preparing` and resolves the engine plus microphone session on a worker so the UI stays responsive. Once capture is active, the state changes to `Recording`. Stopping a recording moves the app into `Processing` and schedules transcription plus output insertion on a background worker.

Recording uses Rust CPAL and `hound` on Windows/macOS. Linux uses runtime recorder binaries (`pw-record`, `arecord`, or `ffmpeg`) so the app can build without ALSA development headers. UI windows refresh from the `vibevoice-state-changed` event. Recording meters use `vibevoice-meter-changed` events, and the frontend computes elapsed recording time locally instead of polling the backend every second.

With live transcription on, `live.rs` cuts the growing WAV at real pauses and transcribes finished phrases one at a time. Any failure falls back to transcribing the whole file.

On Wayland the hotkey uses the GlobalShortcuts portal (`portal.rs`). Pasting uses a virtual keyboard (`virtual_keyboard.rs`) when `/dev/uinput` is writable, because GNOME shows a screen-sharing icon for every portal paste. Otherwise it uses the RemoteDesktop portal; that permission is requested only when the user asks for it, never during a dictation. GNOME Wayland lets windows neither position themselves nor stay on top, so the app runs through XWayland there unless `GDK_BACKEND` is set. X11, Windows and macOS keep their native paths.

The transcript stays on the clipboard if pasting fails. After a successful paste the previous clipboard returns about one second later, unless something newer was copied.

Clipboard writes go through Tauri's clipboard manager plugin. Paste simulation remains platform-specific because desktop environments expose it through different native tools, but paste execution runs off the UI command path so a slow paste helper cannot block the frontend.

## Engine Resolution

Settings default to `auto`. The backend resolves `whisper-cli` and `ggml-base.en.bin` from:

- Existing explicit settings paths
- `VIBEVOICE_ENGINE_DIR`, `WHISPER_ROOT`, or `WHISPER_CPP_ROOT`
- User app-data engine directory
- Legacy `~/tools/whisper.cpp`
- `whisper-cli` in `/opt/homebrew/bin`, `/usr/local/bin` or `/usr/bin`

The installer writes to the user app-data engine directory by default:

- Windows: `%LOCALAPPDATA%\VibeVoice\engines\whisper.cpp`
- Linux: `~/.local/share/vibevoice/engines/whisper.cpp`

## Support Scripts

- `scripts/install-windows.ps1`
- `scripts/install-engine.sh`
- `scripts/install-fedora.sh` compatibility wrapper
- `scripts/check-windows.ps1`
- `scripts/check-system.sh`

Production builds do not execute setup scripts from the app. Diagnostics shows the setup command in development and points production users to release installers or documented manual setup.

## Word Fixes

`config/default-dictionary.json` holds the built-in names and tech terms. They are compiled into the app and always current. `dictionary.json` in the app data folder holds only the user's own words, which win over the built-in ones.

## Closing Windows

Closing the main window or the pill hides it. WebKitGTK never ends the web process of a destroyed window, so recreating the window would leak one process per reopen.

## History

Transcript history is local JSON data and is disabled by default for privacy. The latest transcript still remains available in runtime state for copy or reinsert actions. When history is enabled, finished transcripts are saved locally and can be searched, edited, rewritten in another mode or deleted in History. Viewing never changes the files; expired entries are removed at startup, when an entry is added and when a retention setting changes.

## Updates

Settings > App checks the latest public GitHub Release and reports whether a newer installer exists. The app also wires Tauri's signed updater plugin against `latest.json` on GitHub Releases, so releases that include updater metadata can be downloaded and installed from there. If updater metadata is unavailable or the install fails, the same card opens the GitHub release page for manual install.
