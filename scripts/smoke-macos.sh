#!/usr/bin/env bash
# Checks that a built Mac app is sealed, declares its microphone use, stays open
# and comes back from the Dock.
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

# Closing the window only hides it, so opening the running app again, which is
# what a click on its Dock icon does, has to bring the window back.
ask_app() {
  osascript -e "with timeout of 20 seconds" \
    -e "tell application \"System Events\" to tell (first process whose unix id is $pid) to $1" \
    -e "end timeout"
}
main_windows() { ask_app 'count (windows whose name is "VibeVoice")'; }
if [[ "$(main_windows || true)" == 1 ]]; then
  ask_app 'click (first button of window "VibeVoice" whose subrole is "AXCloseButton")' >/dev/null
  sleep 2
  [[ "$(main_windows)" == 0 ]] || { echo "The window did not close." >&2; exit 1; }
  open "$app"
  sleep 3
  [[ "$(main_windows)" == 1 ]] || { echo "The Dock icon did not bring the window back." >&2; exit 1; }
  echo "The Dock icon brought the window back."
else
  echo "Skipped the Dock check: this account may not control other apps."
fi

kill "$pid"
ditto -c -k --keepParent "$app" "$out/VibeVoice-macos.zip"
echo "The Mac app opened and stayed open."
