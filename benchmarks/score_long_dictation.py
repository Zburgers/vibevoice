#!/usr/bin/env python3
"""Compare whole-file and live results written by the long_dictation_benchmark test."""
from __future__ import annotations

import json
import statistics
import sys
from pathlib import Path

from asr_benchmark import word_errors


def main() -> int:
    if len(sys.argv) != 3:
        raise SystemExit("usage: score_long_dictation.py MANIFEST RESULTS.jsonl")
    samples = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))["samples"]
    references = {sample["id"]: sample["reference"] for sample in samples}
    groups: dict[tuple[str, str], list[tuple[float, int, int]]] = {}
    for line in Path(sys.argv[2]).read_text(encoding="utf-8").splitlines():
        run = json.loads(line)
        errors, words = word_errors(references[run["id"]], run["text"])
        for length in (f"{run['length_s']:>3} s", "  all"):
            groups.setdefault((length, run["mode"]), []).append((run["stop_to_text_s"], errors, words))
    print("length  mode   runs  p50 s  max s  WER")
    for (length, mode), runs in sorted(groups.items(), key=lambda item: (item[0][0] == "  all", item[0][0], item[0][1] == "live")):
        seconds = [run[0] for run in runs]
        errors, words = sum(run[1] for run in runs), sum(run[2] for run in runs)
        print(f"{length:<7} {mode:<6} {len(runs):>4} {statistics.median(seconds):>6.2f} {max(seconds):>6.2f}"
              f"  {100 * errors / words:.2f}% ({errors}/{words})")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
