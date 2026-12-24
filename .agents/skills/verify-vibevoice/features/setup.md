# Launch and setup

Setup checks the microphone, Whisper engine, model, shortcut, and paste readiness.

## Sub-features

- `bundle-open` checks the universal bundle and launches it.
- `setup-open` opens Setup and displays readiness for dictation.

## How to get to it (user POV)

- Open VibeVoice from its app bundle.
- On a fresh account, Setup opens at launch. Otherwise choose **Settings**, **App**, then **Open setup**.

## Driving it with native accessibility and the smoke script

Preconditions: Use a free desktop session. The bundle check needs an app containing both Mac architectures.

- **Bundle.** Run `SMOKE_DIR="$proof" bash scripts/smoke-macos.sh "$bundle" > "$proof/smoke.log" 2>&1`. Require exit code zero, the message `The Mac app opened and stayed open.`, and a nonempty `VibeVoice-macos.zip`.
- **Setup.** Launch again for inspection. Find the heading **Set up VibeVoice** and the **Try it** text area. If Setup did not open at launch, use **Open setup** under the **App** tab. Record which readiness checks report a problem.

## Gotchas

- The smoke script tests launch and liveness. A microphone usage string is not proof of microphone access.
- The published bundle proves the smoke script against a real package. It does not prove a checkout's Rust changes.
