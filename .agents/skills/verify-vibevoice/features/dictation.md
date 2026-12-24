# Record and stop dictation

Record a short phrase and check that VibeVoice produces a transcript or reports why it could not.

## Sub-features

- `dictation-home` starts and stops from the main window.
- `dictation-shortcut` records using the configured toggle or hold shortcut.
- `dictation-pill` uses the floating pill.

## How to get to it (user POV)

- Use **Start recording** in **Home** or under **Try it** in Setup.
- Use the shortcut shown in **Home** while the scratch editor has focus.
- Use **Start recording** and **Stop recording** in the pill.

## Driving it with native accessibility

Preconditions: Setup reports an engine, model, and microphone. Supply a known phrase through a test microphone in a quiet room.

- **Home or Setup.** Activate **Start recording**. Wait for **Listening**. Speak the phrase and activate **Stop recording**. Check **Last dictation** in Home or the result under **Try it**.
- **Shortcut or pill.** Focus the scratch editor first. Start, speak, and stop through the chosen entry point. Check the editor or the app's copy result, according to paste readiness.
- **Stale stop regression.** Run `cargo test --locked --manifest-path app/src-tauri/Cargo.toml stale_interruption` after building the frontend. The tests must exercise a late interruption with a different current session. Use the terminal test for the race and record physical unplug behavior separately.

## Gotchas

- Permission to access the microphone and a detected default microphone are separate checks.
- Do not use ambient conversation as test input. A transcript from a prior attempt does not prove a new attempt worked.
