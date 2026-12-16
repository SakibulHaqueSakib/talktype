# TalkType for Windows (test build 0.1.6)

Early Windows test build with the English speech and punctuation models bundled (offline after install, no account).

## Requirements

- Windows 10 (version 21H2 or later) or Windows 11, 64-bit (`x64`).
- **WebView2 Runtime:** pre-installed on Windows 10 21H2+ and Windows 11. If an older Windows 10 system lacks it, install the Microsoft Edge WebView2 Evergreen Runtime before running TalkType.
- A working microphone (captured via Windows WASAPI).

## How to install

1. Download `talktype-0.1.6-x64-setup.exe` from the GitHub release `v0.1.6-test`, and optionally check it against `talktype-0.1.6-x64-setup.exe.sha256`.
2. Double-click the installer to run it.
3. **Windows SmartScreen warning:** Because this test build is **unsigned**, Windows Defender SmartScreen will show *"Windows protected your PC"*. Click **More info**, then click **Run anyway**.
4. Follow the installer prompts (installs for the current user — no Administrator privileges required).
5. Launch **TalkType** from the Start menu. English dictation models are bundled and ready immediately.

## Shortcuts

- **Ctrl+Shift+Space** — start or stop dictation.
- **Hold Right Ctrl** (while dictating) — speak a voice command, then release: **erase** / **delete** (last word), **delete three** (up to 20 words), **delete that** / **scratch that**, **undo**, **new line**, **new paragraph**, **stop**. Holding Right Ctrl together with another key or mouse click keeps working as a normal shortcut. If Windows reports the key late or inconsistently, the command is cancelled and nothing is typed.

## If something goes wrong

- Startup problems (shortcut taken by another app, microphone blocked by Windows privacy settings, missing model) now show a message in the TalkType window with **Retry**.
- A diagnostic log is kept at `%APPDATA%\org.talktype.app\logs\talktype.log` (also via **Settings → Open log folder** or the tray menu). It records errors and crash details, never your dictated text. Please send it along with any bug report.

## Known limits in this test build

- **Unsigned installer:** SmartScreen will warn on first run (see step 3 above).
- **Administrator (elevated) apps are refused:** Windows blocks standard applications from injecting keys into elevated windows (UIPI). TalkType refuses dictation before opening the microphone when an elevated window is focused.
- **Password fields are refused:** When a UI Automation password control (`IsPassword`) has focus, TalkType refuses dictation before opening the microphone.
- **No paste mode yet:** Typing uses `SendInput` with `KEYEVENTF_UNICODE` only. Apps that drop synthetic Unicode key events are not automatically switched to clipboard paste mode yet; if delivery fails or is partial, TalkType stops typing and keeps the undelivered text in the preview for one-click Copy.
- **Verified erase requires UI Automation `TextPattern`:** Voice erases (`delete that`, `delete last word`, `undo`) work only in controls that expose UIA `TextPattern` selection and read-back (such as Notepad). In apps that don't expose it, or if the text or focus changed since TalkType typed it, erase is refused (*"Can't erase in this app; use the app's Undo"* or *"Can't erase here: the text changed"*) — TalkType never sends blind backspaces.
- **Untested on physical Windows hardware in this build:** Automated CI tested `SendInput`, UIA read-back/erase, hotkeys, and password refusal on `windows-latest`, but live microphone capture (WASAPI), Microsoft Word, Chrome/Edge, Electron apps (VS Code, Slack), and active Windows IMEs still need real-PC testing.
