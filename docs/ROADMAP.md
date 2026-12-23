# VibeVoice roadmap

One rule decides what gets built: it must make dictation faster, more accurate or more reliable for someone who talks to their editor, terminal or coding agent all day. Everything else waits or is dropped.

This replaces the earlier idea lists and the Context Packs plan.

## In 0.3

| Idea | What was built |
|---|---|
| Faster results | Finished phrases are transcribed while you speak. Measured: 90-second recordings went from 12.1 s to 1.3 s (median). |
| Accuracy | Whisper no longer drops passages of long recordings. |
| Hotkey and paste on Wayland | Hotkey through the desktop portal. Paste through a virtual keyboard where allowed, otherwise the portal. |
| Hold-to-talk, discard, quiet handling of silence | Built. |
| Pill | Small capsule, live waveform, one message at a time. |
| Context Packs | Reduced to one picker with five writing styles. No pack files or editor. |
| Dictionary | Reduced to one switch, "Fix names and tech terms", and a short list of your own words. The tab is gone. |
| Snippets | One of your own words whose replacement has several lines. |
| History workspace | Search, edit, paste again, rewrite in another style. |
| Onboarding | One setup page with a real test dictation. |

## Next, in this order

1. **Use it for two weeks.** Fix what gets in the way before adding anything.
2. **Real speech corpus.** Record 30 to 50 of your own technical dictations. Today's accuracy numbers come from read audiobooks, so every later speech change depends on this.
3. **Vocabulary hints.** Pass your own words to Whisper so names are heard correctly instead of repaired afterwards. Only if the corpus shows a gain.
4. **Suggest your own words from History edits.** Always ask first; never watch typing elsewhere.
5. **A larger model, chosen explicitly.** Live transcription hides much of the extra time, so better accuracy may now be affordable.

## Only with a reason

- Switching style by app: GNOME on Wayland does not tell apps which window is active, so it would not work on the main target.
- Local language model for rewriting: slow on a CPU, and it can change meaning.
- GPU engines: useful, but every platform needs its own build and support.

## Not planned

- Accounts, cloud sync, team features, subscriptions.
- Voice commands and MCP tools. That is a different product with a different security model.
- Usage dashboards, themes, meeting recording, a pack marketplace.
- Resident Whisper, Moonshine and sherpa-onnx: measured and rejected, see [ASR performance](asr-performance.md).
