# Requirements: TalkType (speech-to-text keyboard app)

App name: **TalkType** (repo: `talktype`).

Collected from the user on 2026-12-11.

## Purpose
A desktop and mobile app whose main use is **keyboard input**: the user speaks and text is typed into whatever app they are using. Two modes:
1. **Speech to text**: speech in language X is typed in language X.
2. **Speech to text + translation**: speech in language X is typed translated into language Y.

## Platforms (all in version 1)
- Linux desktop
- Windows desktop
- macOS
- Android (system keyboard / IME)
- iOS and iPadOS (keyboard extension)

## Hard constraints
- **Fast**: live, low-latency. Speed is a primary goal.
- **Open-source resources only**: open-source models, libraries and tools (no proprietary APIs or SDKs).
- **Fully on-device**: recognition and translation run locally and offline. No server.
- **Minimum hardware**: mid-range. Phones with ~4-6 GB RAM from the last 3-4 years, laptops with 8 GB RAM, **CPU only** (GPU/NPU can be an optional speed-up, never required).

## Languages
English, Bengali, Spanish, Chinese (Mandarin), Cantonese. Recognition for all five, and translation between any pair of them.
- Translation **into Cantonese** outputs standard written Chinese (HK Traditional characters), not colloquial written Cantonese (decided 2026-12-11).

## Input behaviour
- **Desktop**: system-wide. A hotkey starts or stops dictation and text is typed into the focused window of any app.
- **Mobile**: works as the system keyboard in any app.
- **Live streaming**: words appear while the user speaks and firm up after a pause.
- **Translation mode**: the original speech is shown in the app's preview; **only the translation** is typed into the target app.

## Erasing and voice commands
- Words are erased with **voice commands** (e.g. delete last word, delete that, scratch that).
- Commands must be **unique and triggered**: by default everything spoken is typed as text, including phrases like "delete that". A phrase is a command only when a trigger is used.
- **Both triggers** must work:
  - a spoken **wake word** said before the command (must be distinctive, so it is not normal dictation);
  - holding a **command key/button** while speaking.

## Version 1 extras
- Automatic punctuation and capitalisation.
- Dictation history (searchable list of past dictations).
- Custom words (user adds names or jargon to improve recognition).

## Decided by the planners
- Technology stack: the planner picks, aiming at speed and maximum code sharing across the five platforms.
- UI: a **distinct branded look** that is the same on all platforms (not platform-native styling).

## Out of scope unless the plan argues otherwise
- Cloud processing, accounts, sync.
- Languages beyond the five above.
