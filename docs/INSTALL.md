# Install VibeVoice

Download the file for your system from the [latest release](https://github.com/Zburgers/vibevoice/releases/latest). The first time it opens, VibeVoice shows a setup page that checks your microphone, speech engine, model, shortcut and pasting.

## Windows

For 64-bit Intel and AMD PCs.

1. Run the `.exe` or `.msi`. If SmartScreen appears, choose **More info**, then **Run anyway**.
2. In setup, choose **Install engine**, then **Download model**.

Both downloads are checked before they are used. Earlier engine files are kept.

## macOS

For Intel and Apple Silicon Macs with macOS 12 or newer. The app is not notarized by Apple, so macOS asks you to approve it once.

1. Open the `.dmg` and drag VibeVoice to Applications.
2. Open it. macOS says it cannot verify the app.
3. Open **System Settings > Privacy & Security**, scroll down and choose **Open Anyway**.
4. In Terminal, run `brew install whisper-cpp`. VibeVoice finds it by itself.
5. In VibeVoice, choose **Download model**, then allow the microphone when asked.
6. To let it paste, choose **Allow pasting**. The setting is under **Privacy & Security**, and its name depends on your macOS version:

   | macOS | Setting | What to do |
   |---|---|---|
   | 27.3 or newer | **System & App Protection Override** | Click **+** and add VibeVoice. Then choose the apps you dictate into and set each to **At Any Time**. |
   | 27.0 to 27.2 | **Device Control and Data Access** | Turn VibeVoice on. |
   | 26 or older | **Accessibility** | Turn VibeVoice on. |

On macOS 27.3 you can choose **Override System Protections** instead, which allows every app. With **Ask First**, macOS asks when you first dictate into an app, and that first text is only copied.

After an update macOS may stop VibeVoice from pasting even though it still looks allowed. Remove it from that list with the minus button, then choose **Allow pasting** again.

## Linux

Install the package:

```bash
sudo dnf install ./VibeVoice-*.x86_64.rpm      # Fedora
sudo apt install ./VibeVoice_*_amd64.deb       # Debian, Ubuntu
```

Then install the speech engine and model:

```bash
git clone https://github.com/Zburgers/vibevoice.git
bash vibevoice/scripts/install-engine.sh
```

The script installs missing packages on Fedora, Debian and Ubuntu, builds whisper.cpp in `~/.local/share/vibevoice`, and downloads the model. You can delete the cloned folder afterwards. To check the result, run `bash vibevoice/scripts/check-system.sh`.

### Shortcut and pasting on Wayland

Your desktop asks once for the shortcut, and again when you change it.

Pasting needs no permission when your user may write to `/dev/uinput`, which Steam's device rules already allow. Otherwise choose **Allow pasting** in setup, then turn on remote interaction and "Remember This Selection". GNOME then shows its orange sharing icon for a few seconds after each paste. Nothing on your screen is recorded either way.

## Where VibeVoice looks for the engine

1. The paths in **Settings > Speech engine > Advanced**, when set
2. `VIBEVOICE_ENGINE_DIR`, `WHISPER_ROOT` or `WHISPER_CPP_ROOT`
3. The app data folder
   - Windows: `%LOCALAPPDATA%\VibeVoice\engines\whisper.cpp`
   - Linux: `$XDG_DATA_HOME/vibevoice/engines/whisper.cpp` or `~/.local/share/vibevoice/engines/whisper.cpp`
4. `~/tools/whisper.cpp`, used by older versions
5. `whisper-cli` in `/opt/homebrew/bin`, `/usr/local/bin` or `/usr/bin`

The default model is `ggml-base.en.bin`.

## Build from source

Install Node 22, Rust and the [Tauri system packages](https://v2.tauri.app/start/prerequisites/), then:

```bash
cd app
npm install
npm run tauri dev                                 # run it
npm run tauri build                               # Linux or macOS packages
npm run tauri build -- --bundles nsis,msi         # Windows installers
```

On Windows you can also build the engine from source:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\install-windows.ps1
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\check-windows.ps1
```

It installs Git, CMake, FFmpeg and Visual Studio Build Tools with `winget` when they are missing. If PowerShell still says `cmake is not recognized`, open a new window and run it again.

Linux records with `pw-record`, `arecord` or `ffmpeg`, so building needs no ALSA headers.
