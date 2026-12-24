# Paste and recover a transcript

VibeVoice can paste into the focused app or keep the transcript available for an explicit copy.

## Sub-features

- `paste-plain` inserts a transcript and restores the previous clipboard.
- `paste-rich` leaves an unsupported clipboard intact.
- `copy-recovery` lets the user replace the clipboard with the transcript.

## How to get to it (user POV)

- Dictate with auto-paste enabled and a scratch editor focused.
- For a saved result, choose **Paste** in **Home**, **Paste again** in **History**, or **Paste last transcript** in the pill.
- Use **Copy** in **Last dictation** after an insertion failure.

## Driving it with native accessibility

Preconditions: Use a disposable account and scratch documents. Enable auto-paste and grant VibeVoice Accessibility permission there.

- **Plain text.** Copy a distinct scratch marker. Dictate into a scratch editor. Verify the phrase appeared. After the restore delay, manually paste in a second scratch document and check for the original marker.
- **Rich text.** Copy a bold scratch marker from a rich-text editor. Dictate into a different scratch document. Verify that the new phrase did not appear and VibeVoice reports **Not pasted**. Paste into a second rich-text document and confirm the marker and formatting survive.
- **Recovery.** In **Home**, verify the new phrase under **Last dictation**. Choose **Copy**, then manually paste in a scratch editor and check for the phrase.

## Gotchas

- Run the rich-text check on a build that contains the clipboard fix. Use disposable content when reproducing the old overwrite.
- A copied result with Accessibility disabled proves manual recovery only.
