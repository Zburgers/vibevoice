# Next macOS release

These notes describe proposed fixes following VibeVoice 0.3.0. Include each item in the tagged release notes once its fix has merged.

## Changes for Mac users

- Auto-paste leaves rich clipboard contents intact when VibeVoice cannot restore them. The transcript stays available under **Last dictation** for explicit Copy. [#85](https://github.com/Zburgers/vibevoice/issues/85)
- Delayed clipboard restore respects a newer copy, even when its text matches the dictated phrase. [#88](https://github.com/Zburgers/vibevoice/issues/88)
- A queued microphone interruption applies to the recording that produced it. [#86](https://github.com/Zburgers/vibevoice/issues/86)
- Setup clears the previous test text when a new attempt starts, so a failed retry can report its own error. [#89](https://github.com/Zburgers/vibevoice/issues/89)
- Native pill resizing applies size and placement together so overlapping updates cannot save intermediate geometry as a drag. [#90](https://github.com/Zburgers/vibevoice/issues/90)

The Mac smoke script checks both architectures before opening the universal bundle. Recording and capture also use their existing entry points directly. [#87](https://github.com/Zburgers/vibevoice/issues/87) · [#91](https://github.com/Zburgers/vibevoice/issues/91)

## What we observed

On Apple Silicon running macOS 27.3, the v0.3.0 DMG opened and detected an EarPods microphone, the local Whisper engine, and the model. Dictation produced a transcript that we could paste manually into Setup. Accessibility permission for cross-app paste was pending. The old smoke script failed at the combined `lipo` command. The revised script verified the same bundle, opened it, confirmed it stayed running, and quit it.

## Checks for the release candidate

- Run the macOS CI build and smoke check against the exact candidate. Open the packaged DMG on Apple Silicon and Intel.
- With Accessibility enabled in a test account, verify normal automatic paste and use rich scratch text to verify clipboard preservation and same-text copy behavior.
- Exercise a microphone disconnect during dictation, then start a new recording. Retry the setup test after a failed attempt and resize the pill near a screen edge after dragging it.
