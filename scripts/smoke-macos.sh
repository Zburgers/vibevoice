#!/usr/bin/env bash
# Checks that a built Mac app is sealed, declares its microphone use and stays open.
set -euo pipefail

app="$1"
out="${SMOKE_DIR:-smoke}"
binary="$app/Contents/MacOS/vibevoice"
mkdir -p "$out"

# An unsealed app is reported as "damaged" after a download and never opens.
codesign --verify --deep --strict --verbose=2 "$app"
codesign --display --entitlements - "$app" 2>/dev/null | grep -q audio-input
/usr/libexec/PlistBuddy -c 'Print :NSMicrophoneUsageDescription' "$app/Contents/Info.plist"
lipo "$binary" -verify_arch arm64
lipo "$binary" -verify_arch x86_64

open -n "$app"
for _ in $(seq 1 20); do
  sleep 1
  pid="$(pgrep -f "$binary" | head -n 1 || true)"
  [[ -n "$pid" ]] && break
done
[[ -n "$pid" ]] || { echo "The app did not start." >&2; exit 1; }
sleep 10
if ! kill -0 "$pid" 2>/dev/null; then
  echo "The app closed by itself." >&2
  cat "$HOME"/Library/Logs/DiagnosticReports/vibevoice* 2>/dev/null | head -n 60 >&2 || true
  exit 1
fi
screencapture -x "$out/macos.png" || true
kill "$pid"
ditto -c -k --keepParent "$app" "$out/VibeVoice-macos.zip"
echo "The Mac app opened and stayed open."
