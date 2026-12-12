# TalkType desktop app shell

Tauri 2 + Svelte 5 + Vite (TypeScript, pnpm). It holds the companion window, the dictation overlay,
the tray, and the JSON data files. On Linux/X11 it runs the real dictation engine (`core/talktype-desktop`
on `core/talktype-engine`): Ctrl+Shift+Space, Right Ctrl and typing into the focused window work as in
`talktype-dictate`. `--demo` and the other `--demo-state` flags do not start the engine and play scripted events.
Models: the app's own `<data>/models` if it holds `silero_vad.onnx`, else the folder `talktype-dictate` uses
(`models/cache` of a checkout); `TALKTYPE_MODELS_DIR` overrides both. Building needs `BERGAMOT_BUILD` as for core.
`tools/e2e.py` drives the whole thing on private Xvfb/PipeWire/AT-SPI (see its docstring); `--test-feed=<file>` and
`TALKTYPE_EVENT_LOG=<file>` are its test hooks. Design: `docs/plan-ui.md` (Option A, "Tactile Studio");
tokens: `design-tokens/tokens.css`, imported as is.

## Run and check

```sh
. ~/.talktype-env/env.sh
cd app
pnpm install
pnpm build                                   # fonts + vite → ui/dist
pnpm check                                   # svelte-check (tsc)
(cd src-tauri && cargo clippy -- -D warnings)
cargo tauri build --debug --no-bundle        # → src-tauri/target/debug/talktype-app
src-tauri/target/debug/talktype-app --demo   # scripted overlay tour
```

Flags (screenshots and demos): `--demo`, `--demo-state=<name>` (hold one overlay state: `loading`, `listening`,
`committed`, `command`, `erased`, `refused`, `not-command`, `no-command`, `finishing`, `rescue`, `error-mic`,
`translation`, `translation-bn`, `translation-command`, `translation-loading`), `--page=<route>` (`home`,
`languages`, `models`, `history`, `words`, `settings`, `onboarding/1..3`), `--hide-main`.
Env: `TALKTYPE_DATA_DIR` (default: the platform app-data dir), `TALKTYPE_MODELS_DIR` (default `<data>/models`).

`tools/shots.py <dir>` runs the app on private Xvfb displays and writes every screen and overlay state in the
light, dark, high-contrast light and high-contrast dark themes, plus 200% zoom. `SHOTS_MODE=focus` runs the focus
check (the focused X window must not change when the overlay appears or its buttons are clicked).
`tools/sheet.py <dir>` stacks the overlay shots into one picture per theme. `tools/xlib.py` is a ctypes Xlib helper
(no xdotool or ImageMagick needed). `tools/gen-icons.py` draws the keycap mark and tray icons.

## Offline test packages

Run these from the repository root with the model cache populated and the project SDK configured.

```sh
. ~/.talktype-env/env.sh
bash engines/bergamot/build.sh
BUNDLES=deb bash app/tools/build-linux-packages.sh
bash app/tools/build-phonetest-apk.sh arm64
(cd app/src-tauri/gen/android && ./gradlew :ime:testDebugUnitTest)
```

Linux packages require the portable Bergamot build. Rebuild any older `-march=native` cache first.
The Android phonetest build uses the local test key and bundles offline English recognition, voice activity detection and punctuation.
Android WebView uses the phone's system fonts for Chinese. Desktop builds include the regional font families listed below.

The keyboard starts recording on tap, queues up to 30 seconds of PCM during model startup and drains through the stop tap.
Changing editors cancels pending audio. To check editor delivery on an emulator, see
`tools/continuous_check.py` for the paused, hold, flap and long scenarios. The debug WAV feed uses the same PCM
transport as the live mic. Check real microphone onset and final words separately on a phone.

## Layout

```
src-tauri/            own cargo project (edition 2024)
  src/lib.rs          commands, launch flags, the single `emit` path for dictation events
  src/events.rs       DictationEvent enum (what the UI consumes)
  src/store.rs        settings.json, words.json, history.json (atomic writes), models folder scan, free space
  src/overlay.rs      overlay window: bottom-centre, X11 override-redirect, show/hide/resize
  src/tray.rs         tray menu and the four icon states
  src/demo.rs         scripted sequence and the held states
  capabilities/       window permissions (events only; data goes through app commands)
  icons/              app icon set and tray-*.png (made by tools/gen-icons.py)
ui/
  index.html, src/main.ts, src/App.svelte        companion window: nav rail (bottom tab bar below 720 px)
  overlay.html, src/overlay.ts, src/Overlay.svelte
  src/pages/          Home, Models, History, Words, Settings, Onboarding
  src/lib/            api (invoke wrappers), app.svelte.ts (state), types.ts, langs.ts, Picker, Icon, Meter, Logo
  src/app.css         shared styles, all from tokens
scripts/fonts.mjs     copies the fonts out of node_modules and renames the families to the token names
```

## Data

JSON in the platform data dir (`~/.local/share/org.talktype.app/` on Linux): `settings.json`, `words.json`,
`history.json`. History is pruned by the retention setting when read. `words-export.txt` is written next to them
on Export. Core will own these (SQLite for history) later; the shell files are a stand-in.

## Dependencies and licences

Rust (`src-tauri/Cargo.toml`): `tauri` 2.11 (MIT or Apache-2.0), `tauri-build` (same), `serde`, `serde_json`
(MIT or Apache-2.0), `gtk` and `gdk` 0.18 (MIT, Linux only: override-redirect), `libc` (MIT or Apache-2.0, free space).
`Cargo.lock` pins `tauri-macros` to 2.6.3: this registry's newest `tauri-macros` 2.8.0 does not match `tauri` 2.11.6
(missing `Error::UnexpectedMenuKind`) and the build fails with it. `@tauri-apps/api` is pinned to `~2.11` to match.

JavaScript (`package.json`): `svelte`, `vite`, `@sveltejs/vite-plugin-svelte`, `svelte-check` (MIT), `typescript`
(Apache-2.0), `@tauri-apps/api` and `@tauri-apps/cli` (Apache-2.0 or MIT), `@phosphor-icons/core` (MIT; only the
icons used are bundled), and the font packages below.

## Fonts (bundled, all SIL Open Font License 1.1)

| Font | Used for | Source package | Licence |
|---|---|---|---|
| IBM Plex Sans 400/500/600 (latin, latin-ext) | UI, English, Spanish | `@fontsource/ibm-plex-sans` | OFL-1.1, © IBM Corp. |
| IBM Plex Mono 400/600 (latin, latin-ext) | badges, hotkeys, sizes | `@fontsource/ibm-plex-mono` | OFL-1.1, © IBM Corp. |
| Noto Sans Bengali (variable) | বাংলা | `@fontsource-variable/noto-sans-bengali` | OFL-1.1, © The Noto Project Authors |
| Noto Sans SC (variable) | 简体中文 | `@fontsource-variable/noto-sans-sc` | OFL-1.1, © Google Inc. |
| Noto Sans TC (variable) | 繁體中文 | `@fontsource-variable/noto-sans-tc` | OFL-1.1, © Google Inc. |
| Noto Sans HK (variable) | 粵語 | `@fontsource-variable/noto-sans-hk` | OFL-1.1, © Google Inc. |

The CJK fonts ship as unicode-range slices, so the webview loads only the slices a page uses. `scripts/fonts.mjs`
keeps only `woff2` and writes the family names the tokens use (`"Noto Sans SC"`, not `"Noto Sans SC Variable"`).
Each package's full licence text sits in `node_modules/<package>/LICENSE`. The Licences section of Settings lists
them. Text is tagged `lang="bn"`, `zh-Hans`, `yue-Hant-HK` and so on; `app.css` maps those to the plan's font stacks
and the 1.60 Bengali line height.

## Known limits

- Overlay transparency needs a compositor. Without one (plain Xvfb, some minimal window managers) the transparent
  margin around the pill paints black. The pill itself is correct.
- Wayland: no override-redirect; the overlay's always-on-top and positioning are up to the compositor. The plan's
  IBus/Fcitx5 popup replaces the overlay there and is a later task.
- Windows `WS_EX_NOACTIVATE` and the macOS non-activating `NSPanel` are not done (`overlay.rs` has a marker).
