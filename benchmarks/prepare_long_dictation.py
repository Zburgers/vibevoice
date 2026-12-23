#!/usr/bin/env python3
"""Join consecutive LibriSpeech utterances of one speaker into 15-90 s dictations."""
from __future__ import annotations

import argparse
import json
import random
import wave
from array import array
from pathlib import Path

from prepare_librispeech import SAMPLE_RATE, decode, text_for

TARGETS = (15, 30, 60, 90)
MAX_ADDED_PAUSE_S = 0.8


def room_tone(pcm: array, count: int) -> array:
    """Repeat the quietest 200 ms of a clip, so joins do not contain digital silence."""
    window = SAMPLE_RATE // 5
    starts = range(0, max(1, len(pcm) - window), window // 4)
    quietest = min(starts, key=lambda start: sum(abs(v) for v in pcm[start:start + window]))
    tone = pcm[quietest:quietest + window]
    mirrored = tone + tone[::-1]
    return array("h", (mirrored[i % len(mirrored)] for i in range(count)))


def join_chapter(chapter: Path, target: int, rng: random.Random) -> tuple[array, str, list[str]] | None:
    audio, texts, ids = array("h"), [], []
    for utterance, text in sorted(text_for(chapter).items()):
        pcm = array("h", decode(chapter / f"{utterance}.flac"))
        if audio:
            audio += room_tone(pcm, int(rng.uniform(0, MAX_ADDED_PAUSE_S) * SAMPLE_RATE))
        audio += pcm
        texts.append(text)
        ids.append(utterance)
        seconds = len(audio) / SAMPLE_RATE
        if seconds >= target * 0.9:
            return (audio, " ".join(texts), ids) if seconds <= target * 1.15 else None
    return None


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--split-root", required=True, type=Path, help="extracted test-clean/ or dev-clean/")
    parser.add_argument("--output-dir", required=True, type=Path)
    parser.add_argument("--per-length", type=int, default=8)
    parser.add_argument("--seed", type=int, default=20261223)
    args = parser.parse_args()
    rng = random.Random(args.seed)
    speakers = sorted(path for path in args.split_root.iterdir() if path.is_dir())
    rng.shuffle(speakers)
    args.output_dir.mkdir(parents=True, exist_ok=True)
    samples = []
    for target in TARGETS:
        found = 0
        for speaker in speakers:
            chapter = rng.choice(sorted(speaker.iterdir()))
            joined = join_chapter(chapter, target, rng)
            if joined is None:
                continue
            audio, reference, ids = joined
            path = args.output_dir / f"dictation-{target:02}-{found}.wav"
            with wave.open(str(path), "wb") as output:
                output.setparams((1, 2, SAMPLE_RATE, 0, "NONE", "not compressed"))
                output.writeframes(audio.tobytes())
            samples.append({"id": path.stem, "audio_path": path.name, "reference": reference,
                            "duration_seconds": round(len(audio) / SAMPLE_RATE, 3),
                            "duration_bucket_s": target, "category": "long-dictation", "source_ids": ids})
            found += 1
            if found == args.per_length:
                break
        if found < args.per_length:
            raise RuntimeError(f"only {found} speakers fit {target}s")
        speakers = speakers[found:] + speakers[:found]
    manifest = args.output_dir / "manifest.json"
    manifest.write_text(json.dumps({"dataset": f"LibriSpeech {args.split_root.name}", "license": "CC BY 4.0",
                                    "seed": args.seed, "samples": samples}, indent=2) + "\n", encoding="utf-8")
    print(manifest)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
