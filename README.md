<div align="center">

<img src="docs/assets/icon.svg" width="112" alt="VibeVoice icon">

# VibeVoice

**Talk instead of typing. Your words appear in whatever app you are using.**

Private voice dictation for people who talk to their editor, terminal and AI all day.<br>
Everything runs on your computer.

[![Latest release](https://img.shields.io/github/v/release/Zburgers/vibevoice?label=release&color=0d0d0f)](https://github.com/Zburgers/vibevoice/releases/latest)
[![CI](https://github.com/Zburgers/vibevoice/actions/workflows/ci.yml/badge.svg?branch=master)](https://github.com/Zburgers/vibevoice/actions/workflows/ci.yml)
![Linux, Windows and macOS](https://img.shields.io/badge/Linux%20%C2%B7%20Windows%20%C2%B7%20macOS-0d0d0f)

[**Download**](https://github.com/Zburgers/vibevoice/releases/latest) · [Install guide](docs/INSTALL.md) · [What's new](docs/releases/v0.3.0.md) · [Roadmap](docs/ROADMAP.md)

<img src="docs/assets/demo.webp" width="820" alt="The VibeVoice pill listens to a spoken sentence, then the finished text appears in a text box">

</div>

## How it works

1. Press <kbd>Ctrl</kbd> <kbd>Alt</kbd> <kbd>Space</kbd> in any app.
2. Talk. The small pill at the bottom of the screen shows that it hears you.
3. Press it again. Your words are written where your cursor is.

Prefer to hold the key while you talk? That is one setting away.

## Why VibeVoice

- **Private.** Your voice is transcribed on your computer by [whisper.cpp](https://github.com/ggml-org/whisper.cpp). No account, no cloud.
- **Fast on long dictations.** It writes while you are still talking. After a 90-second recording the wait dropped from 12.1 to 1.3 seconds ([how it was measured](docs/asr-performance.md)).
- **Knows developer words.** "fast api" becomes FastAPI, "postgres" becomes PostgreSQL, and you can add your own words.
- **Out of your way.** The pill never takes focus, and your clipboard is put back after each paste.
- **Small.** The Linux package is about 7 MB. The speech model is a separate 148 MB download.

## Five ways to write

| Style | What you get |
|---|---|
| **Verbatim** | Your words exactly as they were heard. |
| **Clean** | Your words as one tidy paragraph. |
| **Polished** | No ums or repeats, with capitals and full stops fixed. |
| **Prompt** | Polished text for an AI. Say "new line" or "bullet point" to lay it out. |
| **Terminal** | One command line. It is only copied, so nothing runs by mistake. |

## A closer look

<table>
<tr>
<td width="50%"><img src="docs/assets/screenshots/recording.png" alt="Home while listening, with a live waveform"><br><b>Home</b>: record, copy or paste again, and switch style.</td>
<td width="50%"><img src="docs/assets/screenshots/history.png" alt="History grouped by day with search"><br><b>History</b>: search, edit, paste again. Off until you turn it on.</td>
</tr>
<tr>
<td width="50%"><img src="docs/assets/screenshots/writing.png" alt="Writing settings with styles and word fixes"><br><b>Writing</b>: styles, tech terms and your own words.</td>
<td width="50%"><img src="docs/assets/screenshots/setup.png" alt="Setup page with checks and a test dictation"><br><b>Setup</b>: one page that checks everything and lets you try it.</td>
</tr>
</table>

## Install

Get the file for your system from the [latest release](https://github.com/Zburgers/vibevoice/releases/latest). VibeVoice opens a setup page the first time and tells you what is missing.

| System | File | Then |
|---|---|---|
| **Windows** 64-bit | `.exe` or `.msi` | In setup, choose **Install engine** and **Download model**. |
| **macOS** 12 or newer, Intel or Apple Silicon | `.dmg` | Run `brew install whisper-cpp`, then choose **Download model**. |
| **Fedora** | `.rpm` | Run the engine script below. |
| **Debian, Ubuntu** | `.deb` | Run the engine script below. |
| **Other Linux** | `.AppImage` | Run the engine script below. |

On Linux, this builds the speech engine and downloads the model. It takes a few minutes and asks for your password if packages are missing:

```bash
git clone https://github.com/Zburgers/vibevoice.git
bash vibevoice/scripts/install-engine.sh
```

> [!NOTE]
> VibeVoice is not signed with a paid Apple or Microsoft certificate. macOS asks you to choose **Open Anyway** once in **System Settings > Privacy & Security**. Windows may show a SmartScreen warning: choose **More info**, then **Run anyway**.

The [install guide](docs/INSTALL.md) has the details for each system, including pasting on Wayland.

## Privacy

- Audio is recorded to a temporary file on your computer and removed after it has been transcribed.
- History is off by default. When it is on, it is saved only on your computer.
- VibeVoice goes online only to check for updates and to download the engine, model or update you ask for.

## Good to know

- Dictation is in English for now. The default model is Whisper `base.en`.
- On GNOME with Wayland, your desktop asks once before the shortcut works everywhere.

## Build it yourself

You need Node 22, Rust, and the [Tauri system packages](https://v2.tauri.app/start/prerequisites/).

```bash
cd app
npm install
npm run tauri dev
```

Before opening a pull request:

```bash
cd app && npm test && npm run build
cd src-tauri && cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
```

Built with [Tauri](https://tauri.app), Rust, React and [whisper.cpp](https://github.com/ggml-org/whisper.cpp). Read more in [Architecture](docs/ARCHITECTURE.md) and [Speech performance](docs/asr-performance.md).
