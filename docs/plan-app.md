# TalkType: technical plan (app)

**Draft 2**, 2026-12-11. This draft revises Draft 1 after the review in `.agents/results/03.md`. Input: `docs/requirements.md`. The UI plan is in `docs/plan-ui.md`; this plan only includes the UI detail the architecture needs.

**How to read the numbers.** "docs" means a figure published by the model's project; sherpa-onnx's docs use an unnamed desktop x86 CPU with 1 thread. "est." means my estimate. Every est. figure is measured against a pass bar in M0 (§8) before any model or route is locked.

---

## 0. Decisions at a glance

| Area | Decision |
|---|---|
| Core | One **Rust** library, `talktype-core`, on all 5 platforms. It holds the audio pipeline, VAD, ASR, punctuation, translation, wake word, commands, commit policy, edit ledger, history, custom words, settings and the model catalogue. |
| Engines | **sherpa-onnx** for ASR and VAD, on ONNX Runtime. **Bergamot** (the Firefox Translations engine) for translation. One **47-language punctuation/casing** model. Our own **"Hey TalkType"** wake-word model. All run on the CPU, int8. |
| App UI | **Tauri 2** with **one web UI** (TypeScript) on all 5 platforms. It covers settings, history, custom words, models, onboarding and the desktop overlay. |
| Keyboards | Native and thin: a **Kotlin IME** on Android and a **Swift keyboard extension** on iOS/iPadOS, both styled from shared design tokens. |
| iOS | The user **opens TalkType and starts a session**, then switches back by hand. The host app runs audio and models. The keyboard is a thin client over an App Group mailbox. iOS counts as covered only after the flow passes a real App Review (G6). |
| Typing | One core **commit policy** with an owned tentative span (§3.2). Tentative text appears inline where the platform allows (Android composing text, iOS marked text, IBus/Fcitx5 preedit). Elsewhere it appears in the overlay. |
| Commands | Two triggers: **"Hey TalkType"** or holding the **command key/button**. Only exact localized phrases count. Erase runs **only when the edit can be verified**; otherwise it is refused (§4.5). |
| Gates | Eleven M0 gates (§8). Each has a pass bar and a stated fallback or scope cut. Cantonese translation directions show as **unavailable** until their route passes. |
| Order | M0 vertical slices and gates → desktop English → Android English → five languages → commands → translation → iOS → history, polish and release (§11). |

---

## 1. Architecture

### 1.1 Layers and data flow

```
                ┌──────────────────────── talktype-core (Rust, all platforms) ────────────────────────┐
 mic frames ──► │ AudioIn ─► ring buffer ─► VAD ─┬─► ASR stream ─► hypotheses (+word times)          │
 (pushed by     │                                └─► Wake-word detector                              │
  shell)        │  Router: CMD held / wake fired? ─yes─► Command parser ─► verified edit ops          │
                │                                 └no──► Commit policy ─► Punct+casing ─► Custom words│
                │                                         ─► [MT + script convert] ─► Edit ledger     │
                │                                         ─► TextOps (seq, editor id) ───────────────┼──► platform sink ─► acks
                │  Preview events (tentative, original, translation draft, command feedback) ───────┼──► UI / overlay / keyboard
                │  History (SQLite) · Custom words · Settings · Model catalogue/installer            │
                └─────────────────────────────────────────────────────────────────────────────────────┘
```

Each platform shell does three things: capture audio, apply `TextOps` and acknowledge them, and draw the UI.

### 1.2 Stack

| Layer | Choice | Licence | Why |
|---|---|---|---|
| Core | Rust (stable) | MIT/Apache | One implementation of the latency-critical logic. It has a C ABI to the C++ engines, memory safety in a process that injects keys, and cargo cross-builds for all 5 targets. |
| ASR, VAD | sherpa-onnx (C API) on ONNX Runtime | Apache-2.0 / MIT | Streaming transducer, CTC and paraformer models, offline models, VAD, endpointing and hotwords. Runs on Android, iOS and all desktops. |
| Punctuation, wake word, Dolphin | ONNX Runtime via the `ort` crate, loading the same shared ORT library that sherpa-onnx uses | MIT | Avoids two copies of ORT. |
| Translation | Bergamot inference engine from `mozilla/translations` (`inference/`), pinned to a commit, behind a small C shim | MPL-2.0 | Tiny int8 models that run on the CPU. |
| Chinese script | OpenCC dictionaries | Apache-2.0 | |
| Word boundaries | ICU4X segmenter (dictionary-based for Chinese) | Unicode-3.0 | Needed for "delete N words" in zh/yue. |
| Storage | SQLite (rusqlite, bundled) plus one JSON settings file | PD / MIT | |
| Bindings | UniFFI for Kotlin/Swift; Tauri commands for the web UI | MPL-2.0 / MIT | |
| App shell | Tauri 2 with a TypeScript web UI (Svelte) | MIT/Apache | One branded UI everywhere, with multi-window and tray support. |
| Android keyboard | Kotlin `InputMethodService` + Jetpack Compose | Apache-2.0 | |
| iOS keyboard | Swift `UIInputViewController` + SwiftUI | – | |
| Linux input | IBus engine (Rust + zbus); Fcitx5 addon (C++) | Links LGPL libraries dynamically | |
| Audio | Desktop: `cpal` in core. Android: `AudioRecord` (VOICE_RECOGNITION). iOS: `AVAudioEngine`. The mobile shells push frames into core. | Apache | |

GPU/NPU acceleration through ORT execution providers is not in v1; it can come later as an option. v1 is CPU-only.

**How "open-source only" applies (pending the user's confirmation, Q4).** The rule covers everything TalkType chooses and ships: models, libraries and tools. Two things count as part of the operating system, like Win32 or UIKit:
- the SDKs each platform requires (Android SDK/NDK, Xcode/iOS SDK, Windows SDK);
- web views supplied by the OS (WKWebView, Android System WebView, WebKitGTK, and Microsoft's WebView2 on Windows).

WebView2 is the only closed one of these. If the user rejects it, the Windows UI needs a non-webview toolkit, which grows the scope.

### 1.3 How much code is shared

| Part | Runs on | Share (est.) |
|---|---|---|
| `talktype-core` (Rust) | all 5 | ~55% |
| App UI (TypeScript) | all 5 | ~20% |
| Desktop glue: hotkeys, injection, tray, window flags (Rust, one module per OS) | 3 desktops | ~10% |
| Linux IM add-ons | Linux | ~3% |
| Android IME (Kotlin) | Android | ~6% |
| iOS keyboard + host audio/mailbox (Swift) | iOS, iPadOS | ~6% |

About **75% is shared by all five platforms**. The rest is OS glue that no framework abstracts. The keyboards are native for three reasons:
- the iOS extension has a memory cap of about 48 MB;
- the Android IME must draw instantly every time it appears;
- both need direct access to the system's text APIs.

Rejected alternatives:
- **Flutter:** the keyboards would still have to be native, and it adds a Dart FFI layer.
- **Compose Multiplatform:** JVM memory cost on desktop, and the iOS extension fit is unproven.
- **Electron:** about 150 MB at idle, and no mobile.
- **C++ core:** viable, but Rust wins on safety, builds and UniFFI/Tauri integration.

### 1.4 Repository layout (`talktype`)

```
core/            talktype-core, talktype-ffi (UniFFI), talktype-desktop, talktype-cli (bench, golden tests, gate runners)
engines/         pinned sherpa-onnx, onnxruntime, mozilla/translations inference
app/             Tauri: src-tauri/, ui/, gen/android (+ ime/), gen/apple (+ keyboard extension, host audio/mailbox)
linux-im/        ibus-engine/, fcitx5-addon/
design-tokens/   tokens.json → CSS vars, Kotlin, Swift
commands/        <lang>.toml (exact command phrases)
models/          catalog.json (signed), licences.toml (licence ledger, §2.1)
tools/           export/quantise, wake-word training, translation test sets, bench scripts
```

### 1.5 Threads and speed

- **Audio callback:** writes to a lock-free SPSC ring buffer and never allocates or locks.
- **ASR worker:** runs VAD, wake word and ASR, with 2 ORT threads on phones.
- **Text worker:** runs the commit policy, punctuation, translation and the ledger. TextOps go to the sink and acks come back. Translation and punctuation never stall ASR.
- **Feeding:** ASR is fed only while VAD detects speech, plus 300 ms of pre-roll, and resets after each endpoint. Between utterances only VAD and the wake word run.
- **Model lifetime:** models load at session start or are pre-warmed (Android on `onStartInputView`; desktop at launch). Desktop keeps them loaded; mobile unloads after 5 minutes idle.
- **Switching language:** the old model unloads **before** the new one loads. This caps peak memory and costs about one cold load.
- **Endpointing:** VAD silence ends the utterance; the sherpa-onnx trailing-silence rule stays as a fallback. Streaming models close after the pause minus ~0.1 s VAD lag (0.5 s at the default 600 ms) and carry 0.4 s of trailing silence into the next utterance; Canary uses the full pause and reuses its lull decode as the final result. An utterance is capped at 20 s. (Changed in task 23: the recognizer rule fired 0.9–1.1 s late.)

---

## 2. Models

### 2.1 Licence policy and licence ledger

- **Code:** OSI licences (MIT, Apache-2.0, BSD, MPL-2.0, LGPL when dynamically linked).
- **Weights accepted:** Apache-2.0, MIT, MPL-2.0, CC0, CC-BY-4.0, CC-BY-SA-4.0.
- **Weights rejected:**
  - Non-commercial (NC) licences: NLLB-200, SeamlessM4T, MMS, Bookbot es, openWakeWord's pre-trained models, and CantonMT, which is built on NLLB.
  - Paid or "community" licences: Kroko, Moonshine non-English.
  - Unstated licences.
  - The FunASR model licence (SenseVoice).

**Licence ledger** (`models/licences.toml`, filled in during M0; gate G10). Every shipped artifact (weights, tokenizers, feature front ends, engines) gets one entry with:
- its exact source and revision (URL + commit or sha256);
- the weight licence;
- the code and front-end licence;
- training-data provenance as the model card states it;
- redistribution duties (NOTICE file, attribution text, share-alike).

An artifact without a complete, reviewed entry does not ship.

### 2.2 Hardware

- **Phone:** 4–6 GB RAM, 2021–23 mid-range (Cortex-A76/A78 class: Snapdragon 778G or 7 Gen 1, Dimensity 900–1080, Exynos 1280/1380). iPhone with A14/A15 and 4 GB.
- **iPad:** the reference is the iPad 10th gen (A14, 4 GB). 3 GB iPads are best-effort.
- **Laptop:** 8 GB, a 4-core x86 from about 2019 or later, or an 8 GB Apple M1.

### 2.3 Speech recognition, per language (candidates; G2–G4 pick the default)

| Lang | Candidates (in order) | Licence | Disk, int8 | RTF desktop 1 thread (docs) | RAM (est.) | Notes |
|---|---|---|---|---|---|---|
| English | `sherpa-onnx-streaming-zipformer-en-2023-06-21` (LibriSpeech + GigaSpeech); challenger: NeMo FastConformer cache-aware streaming en | Apache-2.0; CC-BY-4.0 | ~181 MB | 0.062 | ~230 MB | |
| Bengali | `sherpa-onnx-streaming-zipformer-bn-vosk-2026-02-09` | Apache-2.0 | ~25–30 MB after our int8 quantisation (90 MB fp32) | 0.04 | ~60–110 MB | Accuracy unpublished. If it misses G2: AI4Bharat IndicConformer (MIT, non-streaming, VAD + re-decode). |
| Spanish | (a) `surus-ai/zipformer-30m-es-rioplatense-streaming`: real streaming, but its card shows a WER loss outside Rioplatense Spanish. (b) `sherpa-onnx-nemo-canary-180m-flash-en-es-de-fr-int8`: offline, outputs punctuation and casing, run as VAD + re-decode. | Apache-2.0; CC-BY-4.0 | 35 MB; ~200 MB est. | (a) 0.083 at 4 threads (card); (b) n/a | ~60 MB; ~280 MB | With (b), a word can take re-decode cadence (300–500 ms) + compute (150–400 ms est.) before it appears. G3 decides. Custom training only if both miss. |
| Mandarin | `sherpa-onnx-streaming-zipformer-multi-zh-hans-2023-12-12`; challenger for Chinese–English code-switching: `small-bilingual-zh-en-2023-02-16` | Apache-2.0 (G10 audits the training data) | ~70 MB; ~48 MB | 0.088; 0.069 | ~110 MB | |
| Cantonese | (a) Dolphin-CN-Dialect base, streaming mode: **our int8 ONNX export**, with chunked encoder state plus a CTC decode loop in core. (b) `sherpa-onnx-streaming-paraformer-trilingual-zh-cantonese-en`: ready to use, no timestamps. | (a) Apache-2.0; (b) **unstated** | (a) ~120 MB est.; (b) ~228 MB | (b) 0.14 | ~170 MB; ~300 MB | (b) is usable only if the redistribution rights are confirmed in writing (G4). Its missing timestamps are handled by the emission-time rule in §3.2. |

Deferred until the required paths pass: alternative model tiers (compact or "enhanced" variants as user options).

Chinese output is converted with OpenCC to the user's script. Mandarin defaults by system locale; Cantonese defaults to Traditional (HK).

### 2.4 Punctuation and capitalisation

- **One model for all five languages:** `1-800-BAD-CODE/punct_cap_seg_47_language` (Apache-2.0). It does punctuation, true-casing and sentence boundaries in one pass. ~60 MB int8 (est., from 233 MB fp32); RAM ~90 MB est.
- **Canary output** already has punctuation and casing, so the model doesn't run on it.
- **It needs right context.** It runs on a window that ends at the newest stable word. A word's trailing punctuation is decided once, when the word commits, using 2 words of lookahead, and is never edited afterwards (§3.2).
- **Acceptance check:** G11, per language. If a language misses the bar, we fine-tune this model for that language on open text and re-test. **Punctuation is never skipped for a language.**

### 2.5 Translation

- **Engine:** Bergamot, pinned to a commit of `mozilla/translations` `inference/`. G10 must show signed arm64 builds for Android and iOS. Fallback engine: CTranslate2 (MIT) with OPUS-MT (CC-BY-4.0). That fallback also needs its own mobile build and a check that its models cover the language pairs.
- **Models:** Firefox Translations models (MPL-2.0) for **en↔es, en↔bn, en↔zh-Hans, en↔zh-Hant**, about 17 MB each. Confirmed in Mozilla's public model list, 2026-12-11.
- **Routes for the 20 directed pairs:**
  - If one side is English: direct.
  - Between non-English languages (Cantonese excluded): through English, X→en→Y.
  - **Directions involving Cantonese (8 of the 20): no proven route yet.** They show as **unavailable** in the picker until G5 passes for them. G5 tests two routes:
    - **(R-a)** Bergamot zh-Hant + OpenCC + a colloquial-Cantonese lexicon (佢→他, 嘅→的, 唔→不, 咗→了 …). Mandarin↔Cantonese becomes OpenCC + lexicon only.
    - **(R-b)** A small Cantonese-capable instruct LLM, Qwen3 (Apache-2.0): 0.6B on phones, 1.7B on desktop, int4 through llama.cpp (MIT). Used only for the Cantonese directions. It probably breaks the phone memory bar, so the likely outcome is Cantonese translation on desktop only. G5 decides.
  - **If neither route passes:** those directions stay unavailable in v1, and the user is told "any pair" is not yet met. A later track would train Cantonese↔en and Cantonese↔zh Bergamot students with Mozilla's training pipeline, using an Apache-2.0 LLM as teacher.
- **Cantonese output form: standard written Chinese (decided by the user, 2026-12-11; Q1).** Translation into Cantonese outputs standard written Chinese in HK Traditional characters, labelled that way in the UI. Colloquial written Cantonese (嘅/咗/佢) is out of scope for v1. This makes route R-a (Bergamot zh-Hant + OpenCC) the natural fit for Cantonese as the target; Cantonese as the source still needs the colloquial lexicon or R-b.
- **Latency (est.):** 10–30 ms per sentence per Bergamot direction on desktop, 30–80 ms on a phone. A pivot doubles it. RAM ~30–40 MB per loaded direction.

### 2.6 Other models

- **VAD:** Silero VAD (MIT, ~2 MB).
- **Wake word:** our own classifier, trained with the openWakeWord training code (Apache-2.0). The licence of openWakeWord's distributed front-end files (melspectrogram and embedding ONNX) is disputed. So we **regenerate the front end from Google's original speech-embedding model** (Apache-2.0; G10 confirms the licence) instead of shipping those files.
- **OpenCC tables:** under 2 MB.

### 2.7 Memory budget (whole process, peak)

| Configuration | Est. | Bar (G1) |
|---|---|---|
| Phone, dictation, 1 language: VAD 10 + wake 20 + ASR 60–280 + punct 90 + runtime 40 | 220–440 MB | ≤500 MB |
| Phone, translation mode (Bergamot pivot) | +40–80 MB, so 260–520 MB | ≤500 MB, including during a language switch |
| iOS keyboard extension (no models) | <30 MB | ≤30 MB |
| Desktop, anything in v1 | | ≤700 MB |

The worst case is Canary + translation (~520 MB est.), which is over the bar. G1 decides. If it fails, the smaller passing candidate becomes that language's default; if none fits, that language's translation mode is desktop-only.

---

## 3. Typing into other apps

### 3.1 TextOps contract

Every op carries a sequence number `seq` and the `editor` id that was current when core emitted it (how editors are identified: §4.5). A sink **drops any op whose editor id doesn't match the current editor**, and acknowledges every op:
- `Ack(seq, delivered)` when the op was applied;
- `Fail(seq, delivered_prefix, reason)` when it wasn't, or only partly.

| Op | Meaning |
|---|---|
| `Tentative(text)` | Replace the contents of the **owned span**: the one tentative region TalkType owns at the caret. Created if absent. |
| `Commit(stable, rest)` | One batch. Replace the owned span with `stable` as final text, then make `rest` the new owned span. This never duplicates or loses text. |
| `Clear` | Remove the owned span, leaving no text. |
| `Erase{range, expected}` / `Reinsert{text, after}` | Verified edits (§4.5). |
| `Key(ShiftEnter)` | Line break. |

The **ledger records only acknowledged text.** If a commit fails or is partly delivered, TalkType stops typing in that session. The undelivered text stays in the preview with **Copy**, and history stores it with a delivery status (§6.1).

### 3.2 Commit policy and boundaries (core; one set of golden tests for all platforms)

**When a word is stable:**
1. it is unchanged in the last 2 hypotheses;
2. at least 2 words follow it (lookahead for punctuation), or an endpoint was reached;
3. it has passed **wake clearance**.

Stable words go through punctuation, casing and custom words, then `Commit`. The rest of the hypothesis stays as the tentative tail. Committed text is never revised by later hypotheses.

**Wake clearance.** A fixed 700 ms holdback (Draft 1) can't guarantee a multiword wake phrase stays uncommitted, so it is replaced by this rule:
- A word may commit only after the wake detector has processed audio up to `word_end + W + D`.
  - `word_end` is the word's timestamp end when the recognizer gives timestamps. Otherwise it is the time the word **first appeared in a hypothesis**, which is never earlier than its true end. That makes the rule safe for timestamp-free and re-decode recognizers.
  - `W` is the longest wake-phrase duration the detector accepts (p99 from training data, about 1.2 s).
  - `D` is the detector's p99 latency (measured in G9).
- Endpoint commits wait for the same clearance.
- With the wake word switched off, the rule is skipped.
- **Cost:** on overlay routes (key injection), typed text lags by about 1.5–2 s while the wake word is on. On inline routes, tentative words show immediately anyway. Settings states this trade-off.

| Event | Core | Sink |
|---|---|---|
| New hypothesis | `Tentative(tail)` | Replace the owned span |
| Words become stable | `Commit(stable, rest)` | **Android:** `commitText(stable)` (replaces the composing region) then `setComposingText(rest)`, inside a batch edit. **iOS:** `setMarkedText(stable)`, `unmarkText()`, `setMarkedText(rest)`. **IBus/Fcitx5:** `commit_text` then update the preedit. **Overlay routes:** inject `stable`; the overlay shows `rest`. |
| Pause (endpoint) | `Commit(all, "")` after clearance | as above |
| Stop (tap, hotkey, `stop` command) | Finish clearance, then `Commit(all, "")` | |
| Cancel | `Clear`; nothing is committed and the ledger is unchanged | Remove the owned span |
| Editor change (focus, field, document) | Drop pending ops for the old editor. The uncommitted text moves to the preview with Copy. | **Android:** `setComposingText("")` + `finishComposingText()` on the old connection if it is still valid. **iOS:** ops tagged with the old `documentIdentifier` are ignored. **IBus/Fcitx5:** preedit focus mode CLEAR. |
| Partial or failed delivery | Stop typing in this session; keep the undelivered text (§3.1) | Report the delivered prefix |
| CMD key down | `Commit` everything up to the key-down audio time, then capture the command | |
| Wake fired | Words from the wake start onward leave the owned span; capture the command | Replace the owned span |
| Translation mode | **No `Tentative` ops go to the target app.** Only `Commit(translation, "")` | The original text appears only in the preview |

**"Type at pause only" setting:** commits only at endpoints. Spaces between segments follow the language (none for zh/yue).

**Golden tests** (`talktype-cli`): recognizers with and without timestamps, re-decode (Canary), short utterances ("Yes."), punctuation across a commit boundary, wake phrases at the start, middle and end of an utterance, stop, cancel and editor change mid-span, and the translation preview-only rule.

### 3.3 Android

- **Ops:** applied as in §3.2.
- **Editors that reject composing text:** detected from `onUpdateSelection` (no composing span after `setComposingText`), not only from `TYPE_NULL`. That editor then gets commit-only ops.
- **Password fields** (every `*PASSWORD` variation): the mic is disabled and the keyboard shows the typing fallback.
- **Voice subtype:** declared (`imeSubtypeMode="voice"`) so other keyboards' mic keys can switch to TalkType.
- **Process:** core runs in the IME process. `AudioRecord` pushes frames through UniFFI.
- **Keyboard contents:** mic, a hold command button, a language/mode chip, a preview strip, a basic typing layer, and a switch-keyboard key.

### 3.4 iOS and iPadOS: a manual session flow

The keyboard extension **never launches the app.** Guideline 4.4.1 forbids a keyboard from launching any app other than Settings.

1. **Start.** The user opens TalkType and taps **Start session**. The host starts an `AVAudioSession` (record, background audio mode) and loads the models; the system mic indicator turns on. The app then says "Switch back to your app".
2. **No session.** When no session is live, the keyboard shows a text instruction: "Open TalkType and tap Start session". It contains no launch link.
3. **Capture.** Speech goes to the recogniser only between the keyboard's mic Start and Stop. Outside capture, audio frames are dropped in memory immediately: never processed or stored. The wake word runs only during capture.
4. **Capture stops** on any of these:
   - Stop is tapped;
   - the `stop` command;
   - the keyboard is dismissed (`viewWillDisappear`);
   - the `documentIdentifier` changes, in which case pending ops are discarded;
   - an audio interruption (call, Siri, alarm, another app taking audio);
   - the session ends.
5. **The session ends** on any of these:
   - **End session**, from the keyboard or the app;
   - the idle timeout (default 5 min without capture);
   - an interruption that doesn't resume;
   - the host app being killed (jetsam), which the keyboard detects from a missed heartbeat.

   The mic indicator turns off **only when the session ends**, and the keyboard's wording says so. It shows distinct states for expired, interrupted and unavailable sessions.
6. **IPC (keep it simple first).** An App Group **mailbox**:
   - `preview.json` holds the latest preview and is overwritten each time;
   - a small **acknowledged op queue**: each op carries `seq` and `documentIdentifier`, and the keyboard writes back the last applied `seq`;
   - a host heartbeat;
   - Darwin notifications as doorbells.

   A memory-mapped ring is added only if G1 shows the mailbox is too slow.
7. **Full Access.** It is needed for App Group communication. Without it the keyboard is the typing layer only, with dictation shown as unavailable and why. The typing layer always works without Full Access, as guideline 4.4.1 requires.
8. **Applying ops:** `setMarkedText`, `unmarkText` and `insertText`. Edits are verified (§4.5).

**iOS/iPadOS is not counted as covered until G6 passes.**

### 3.5 Windows

- **Typing:** `SendInput` with `KEYEVENTF_UNICODE`, layout-independent. Its return value is the number of events actually inserted. If that is lower than requested, it is a partial delivery: TalkType keeps the undelivered text and fails the op (§3.1).
- **Paste mode:** a per-app option that saves and restores the clipboard. It is used for apps found in testing to drop synthetic Unicode.
- **Preflight, before the mic opens:** an elevated (admin) target or a UI Automation `IsPassword` focus means refuse with a message.

### 3.6 macOS

- **Typing:** `CGEvent` with `CGEventKeyboardSetUnicodeString`. Needs the Accessibility permission.
- **Delivery check:** where Accessibility can read the target's text, TalkType compares it after each commit. On a mismatch the op fails (§3.1), and that app is switched to per-app paste mode, which is tested per app.
- **Active IME:** for the duration of an injection, TalkType switches to an ASCII-capable layout (TIS API), then switches back. The original input source id is saved first. It is restored in a `finally` path and again at next launch if TalkType crashed mid-injection.
- **Preflight:** secure event input on means refuse before the mic opens.

### 3.7 Linux: supported combinations in v1

| Session | Text route | Toggle shortcut | Command-key hold |
|---|---|---|---|
| **GNOME 46+ Wayland**, IBus | TalkType IBus engine (`commit_text` + preedit). TalkType must be the active input source; onboarding sets this up. | Engine key handler while a text field has focus; GlobalShortcuts portal on GNOME 48+ | Engine sees Right Ctrl press and release |
| **KDE Plasma 6.1+ Wayland**, Fcitx5 as virtual keyboard | Fcitx5 addon (commits to the focused context whatever input method is active) | Addon key watcher; GlobalShortcuts portal | Addon key watcher |
| **X11 sessions** (GNOME, KDE, Xfce, Cinnamon, MATE) | XTest with temporary keysym remap | `XGrabKey` | XInput2 raw events |

- **Not supported in v1:** wlroots compositors (Sway, Hyprland), other Wayland compositors, KDE Wayland without Fcitx5 (TalkType offers to set it up), and GNOME without IBus.
- **Libei/RemoteDesktop dropped:** it can't type every script.
- **Unsupported contexts are reported before recording.** When the hotkey fires, core checks for a usable route. Examples of no route:
  - the TalkType IBus/Fcitx5 context is not focused;
  - the field's input purpose is password or PIN;
  - the compositor is unsupported.

  In those cases the mic **does not open**, and TalkType shows a notification: "Can't type here: <reason>. [Set up]".
- **GNOME switching (part of G7):** can TalkType switch to its own engine automatically when the hotkey fires? If not, onboarding teaches Super+Space. People who type with another IBus engine (Pinyin, a Bengali layout) switch to TalkType to dictate and back afterwards.

### 3.8 Desktop hotkeys and overlay

- **Defaults:** toggle Ctrl+Shift+Space (macOS ⌥Space); command key: hold Right Ctrl (macOS: hold Right ⌥). Alt+Space is avoided on Windows. There is an optional hold-to-dictate mode, and everything is remappable with conflict detection.
- **Key detection:**
  - Windows: `RegisterHotKey` for the toggle, plus a `WH_KEYBOARD_LL` hook for press/release.
  - macOS: a listen-only `CGEventTap` (Input Monitoring permission).
  - Linux: see §3.7.
- **Overlay:** a non-activating, always-on-top, transparent Tauri window:
  - Windows: `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW`;
  - macOS: a non-activating `NSPanel`;
  - X11: override-redirect.

  It sits at a fixed bottom-centre position in v1; following the caret is deferred. On GNOME and KDE Wayland, the IBus/Fcitx5 preedit and the auxiliary popup replace the overlay. Copy and setup actions are then reached from the tray menu and the notification.

### 3.9 Support matrix and secure fields (tested in M1–M6, run again for release)

| Platform | Test targets | Cases |
|---|---|---|
| Android | Google Messages, WhatsApp, Gmail, Chrome (textarea + contenteditable), Firefox, Google Docs, Termux, a Compose TextField app, a legacy EditText app | Mic permission grant and revoke (including revoke while the keyboard is shown); IME hidden mid-dictation; focus moving between fields; process death and recreation; editors that reject composing |
| iOS / iPadOS | Notes, Messages, Mail, Safari form, WhatsApp, Google Docs; iPad floating keyboard, Stage Manager | Full Access off/on; interruptions; document switch; session expiry; jetsam |
| Windows | Notepad, WordPad or Word, Chrome, Edge, VS Code, Windows Terminal, Slack (Electron), an elevated window | Partial `SendInput`; refusal for elevated windows; IME active |
| macOS | TextEdit, Notes, Safari, Chrome, VS Code, Terminal, Slack | Pinyin and Bengali IMEs active; editors that ignore Unicode events; layout restore after a crash |
| Linux | Per §3.7 combination: GTK4, GTK3, Qt6, Firefox, Chromium/Electron (native Wayland and XWayland), LibreOffice, VTE/Konsole terminal | Five-script insertion, toggle, command-key hold |

Secure fields, per route:

| Route | Behaviour |
|---|---|
| Android | Mic disabled, typing fallback shown |
| iOS | The OS swaps in the system keyboard |
| Windows | `IsPassword`: refuse |
| macOS | Secure input: refuse |
| IBus/Fcitx5 | Input purpose password or PIN: refuse |
| X11 | AT-SPI password role: refuse |
| Field that can't be classified | Dictation allowed, but **never** written to history |

---

## 4. Voice commands

### 4.1 Triggers

Without a trigger, everything spoken is dictation.

| Trigger | If the phrase isn't a command |
|---|---|
| **"Hey TalkType"** before the command | The buffered speech is restored as dictation, with feedback "No command recognized. Typed as text." In translation mode it goes back into the translation pipeline. |
| **Command key or button** held | Nothing is typed; feedback "Not a command". |

### 4.2 Wake word

- **Phrase:** "Hey TalkType", the only phrase in v1. Presets are deferred.
- **Model:** one language-independent classifier (§2.6). It is trained on synthetic voices in all five languages, recordings from 200 or more speakers across the five language groups, and negatives from Common Voice and FLEURS.
- **When it runs:** only during capture.
- **G9 bars:**
  - false accepts ≤1 per 10 h of dictation in each language;
  - false rejects ≤5% for speakers of each language;
  - `D` (detector latency) measured at p99.
- **After it fires:**
  1. Words from the wake start onward leave the owned span. They can't have been committed, because of wake clearance (§3.2).
  2. The command is captured until a 400 ms pause, or for 4 s at most.
  3. It is normalised and matched exactly (§4.4).

### 4.3 Command key or button

- **Down:** everything up to that point commits, then the ASR stream resets. Audio heard while the key is held goes only to the parser.
- **Up:** endpoint, then parse, then run.

### 4.4 Command set (v1, reduced) and matching

Phrases live in `commands/<lang>.toml`, written and checked by native speakers. English phrases are also accepted in every language.

| Intent | English phrases | Action |
|---|---|---|
| `delete_word` / `delete_words(n)` | delete word, delete last word, delete N words (2–20) | Verified erase of the last N words. Word boundaries come from ICU4X (dictionary-based for zh/yue). |
| `delete_segment` | delete that, scratch that | Verified erase of the last segment (an utterance, or a translated sentence) |
| `undo` | undo, undo that | Verified reinsert of the last erased text, or removal of the last line break |
| `new_line` / `new_paragraph` | new line / new paragraph | Shift+Enter ×1 / ×2 |
| `stop` | stop listening, stop dictation | End capture |

**Matching is exact.** The text is normalised (case, punctuation, OpenCC for Chinese, number words to digits) and then must equal a listed phrase. There is no fuzzy matching.

Deferred until the required paths pass: `delete_sentence`, `enter`/`send`, `set_language`, `translate_to`.

### 4.5 Verified erase and undo

An erase or undo runs only when **all three** hold. Otherwise it is **refused**, with the feedback "Can't erase here: the text changed" or "Can't erase in this app; use the app's Undo".
1. The **current editor identity** matches the ledger.
2. The **text before the caret** ends with the expected text, and there is no selection.
3. The route has a **reliable edit operation**, which is re-read afterwards to confirm.

| Route | Editor identity | Verify | Edit, then confirm |
|---|---|---|---|
| Android | Package + field id + input session; `onUpdateSelection` | `getTextBeforeCursor` ends with expected; `getSelectedText` empty | `deleteSurroundingText` (UTF-16 length) in a batch edit, then re-read |
| iOS | `documentIdentifier` | `documentContextBeforeInput` ends with expected; no selection | `deleteBackward` loop, re-reading after each step; stop on any mismatch |
| IBus / Fcitx5 | Input context + focus events | Surrounding text ends with expected | `delete_surrounding_text`, then re-read. Clients without surrounding text: refuse. |
| macOS | AX focused element + pid | `AXValue` / `AXSelectedTextRange` | Select the exact range through AX, re-read `AXSelectedText`, send Delete, re-read |
| Windows | UIA focused element RuntimeId | UIA TextPattern text before the caret | Select the range through TextPattern, verify the selection, send Delete, re-read |
| X11 (XTest) | AT-SPI focused object | AT-SPI Text | AT-SPI EditableText `DeleteText`, then re-read |

- **Ledger rules:**
  - The ledger only holds text that was acknowledged and, where the route can read text back, confirmed by reading it back.
  - Unconfirmed segments are marked unverified and are never erased.
  - The ledger is cleared when the editor identity changes. **No blind backspaces anywhere.**
- **X11 (AT-SPI) route as built (M0 slice, tasks 24–30):**
  - Editor identity is the window plus the AT-SPI focused object. Ownership is by position, not by matching text: the caret offset and character count are recorded after each verified op. Every typed key must show exactly one inserted character, in order.
  - Any text change that wasn't ours, and any focus event, invalidates the ledger. Command key edges carry the editor focused when the key event arrived.
  - Edits are allowed only in GTK 3 (offsets in code points). Every other toolkit is refused ("use the app's Undo") until its offset units are validated.
  - A timeout after the edit is sent is reported as uncertain, never as success.
  - The command key needs XInput 2.1 raw events (no grab). Right Ctrl together with another key or a click counts as a shortcut, not a command.
  - **Accepted limits** (AT-SPI has no compare-and-set):
    1. A change made by the app in the few milliseconds between the last check and the app carrying out the edit. It is detected afterwards and reported as uncertain.
    2. A silent swap to another empty buffer in the same widget, which emits no events.
  - Per-key claiming costs about 50 ms at p50 of typing latency (task 30); recheck under G1.
- **G8 test matrix:**
  - a focus change between two fields in the same window;
  - programmatic edits (autocorrect, autocomplete, app-side formatting);
  - a user selection, and a moved caret;
  - Bengali conjuncts, emoji ZWJ sequences, and Chinese word boundaries;
  - translated segments;
  - an active IME.

---

## 5. Translation mode flow

1. The user picks the source X and the target Y. Directions that haven't passed G5 show as unavailable, with the reason.
2. ASR in X streams. The **preview only** shows:
   - the original text, tentative and committed;
   - a draft translation of the current sentence, refreshed at most every 500 ms.

   The preview is the overlay, the keyboard strip, or the IBus/Fcitx5 auxiliary popup.
3. A segment ends at a sentence end (from the punctuation model) or at a pause. The original then goes through:
   1. punctuation;
   2. custom words;
   3. the direction's route (§2.5);
   4. OpenCC;
   5. spacing for Y;
   6. `Commit(translation, "")`.
4. The target app receives **only final translations**.
5. Commands are spoken in X and act on translated segments.
6. History stores the original and the translation.
7. Names from the custom-word list should pass through unchanged. M5 tests placeholder protection and keeps it only if the route preserves placeholders reliably.

---

## 6. Data

### 6.1 History

- **Table:** `dictation(id, started_at, ended_at, app_id, mode, src_lang, dst_lang, original_text, typed_text, delivery, undelivered_text)`, with `delivery` ∈ {delivered, partial, failed, unverified}. History shows what actually reached the editor, and keeps undelivered text copyable.
- **Search:** `LIKE '%q%'` on **both** `original_text` and `typed_text`. It works for every script, including 2-character Chinese queries. `ponytail:` full scan; add FTS5 past ~50k rows.
- **Privacy:** no audio, and nothing from secure or unclassifiable fields (§3.9).
- **Controls:** retention (default 30 days), pause, delete, clear all, copy.
- **Acceptance (M7):** a search in each of the five scripts finds entries through either column, and each delivery status shows correctly.

### 6.2 Custom words

- **Table:** `custom_word(id, written, sounds_like[], langs, boost)`, up to about 1,000 entries.

| ASR route | Biasing | Always applied |
|---|---|---|
| Zipformer transducers (en, bn, zh, SURUS es) | sherpa-onnx hotwords with `modified_beam_search`, enabled only while the list is non-empty | Post-ASR replacement (`sounds_like` or a case-insensitive match → `written`) and protection from re-casing |
| Canary (es), Dolphin streaming (yue), paraformer (yue) | None: this Dolphin checkpoint has no built-in biasing | Same |

- **Acceptance (M3):** per language, 50 registered names, read in sentences by 5 or more speakers.
  - Exact written-form recall must be ≥80% with the term registered; it is also measured without it, to show the gain.
  - General WER/CER must not get worse by more than 0.5 points.
  - If a replacement-only route misses the bar, we add CTC-level boosting for Dolphin, or the miss is reported as a known gap.

### 6.3 Model download and storage

- **Packs:** `core` (VAD, wake word, punctuation, command phrases, OpenCC), one ASR pack per language, and one Bergamot pack per direction. Pair readiness needs both pivot legs, and reversing a pair needs the reverse legs; the UI derives this from the catalogue.
- **Catalogue:** `catalog.json`, signed with ed25519 (public key pinned in the app). It lists files, sha256, size, licence and attribution, and links each artifact to its `licences.toml` entry.
- **Hosting:** static files on GitHub Releases plus a Hugging Face mirror. Everything runs offline after setup; nothing is processed off-device.
- **Downloading:** desktop through core with resume; Android through `DownloadManager`; iOS through a background `URLSession`. Core checks the sha256 and installs atomically into `models/<id>/<version>/`. Mobile is Wi-Fi only by default, with a free-space check.
- **Offline import:** a `.ttpack` file (tar + signed manifest).
- **Re-packaging:** `tools/` quantises to int8 and ships each artifact's LICENSE/NOTICE. The Licences screen lists every attribution.

### 6.4 Settings

One versioned JSON file owned by core. It lives in the App Group on iOS, so the keyboard can read language, mode and haptics.

Fields:
- source and target language, mode, favourites;
- hotkeys, command key, hold-to-dictate;
- wake word on/off and sensitivity;
- pause length (the end of a phrase, not the session idle timeout);
- type at pause only;
- auto punctuation;
- Chinese script per language;
- history on/off and retention;
- per-app paste mode;
- mic device;
- launch at login;
- iOS session idle timeout;
- sounds and haptics.

---

## 7. Privacy and security

- **Audio** never leaves the device and is never written to disk. Outside capture, frames are dropped in memory.
- **Network:** only downloads that the user starts. There is no telemetry, and the iOS keyboard has no network code.
- **Models** are signed.
- **Preflight** refuses secure fields and unsupported contexts before the mic opens (§3.7, §3.9).
- **Onboarding** explains each permission: Full Access (App Group communication), Accessibility and Input Monitoring, and the input-method setup.

---

## 8. M0 gates (pass bar, then fallback or scope cut)

All bars are set **before** the benchmarks run.

- **Accuracy bars are provisional.** The lead may change them before M0 starts, but not afterwards.
- **Where measured:** the real host apps on the reference devices: 4 GB and 6 GB Android, a 4 GB iPhone (A14/A15), iPad 10th gen, and 8 GB Windows, Linux and M1 Mac laptops.
- **Pipeline:** the full CPU pipeline (VAD, wake, ASR with hotwords on, punctuation, a translation pivot, text delivery) through `talktype-cli bench` and in-app tracing.

| Gate | Proves | Pass bar | If it fails |
|---|---|---|---|
| **G1** Speed and memory (finding 6) | The whole pipeline on every reference device | **Tentative word:** p50 ≤600 ms, p95 ≤900 ms after the word ends. **Typed after a pause:** p50 ≤ pause+150 ms, p95 ≤ pause+300 ms (wake off); p95 ≤ pause+D+300 ms (wake on). **Translation typed:** p95 ≤ pause+500 ms. **Starts:** cold p95 ≤1.5 s, warm ≤150 ms, language switch ≤2 s. **10 min of continuous dictation:** lag at the end ≤1 s, and p95 regresses ≤30% under thermal load. **Peak RAM:** §2.7. | The smaller passing candidate becomes that language's default. If none passes, the language or mode is offered only on the platforms where it passes, and shows as unavailable elsewhere. |
| **G2** Accuracy per language | FLEURS plus our own dictation sets (Latin American + European Spanish, Bangladeshi + Indian Bengali, HK Cantonese) | WER: en ≤10%, es ≤12% (each variety), bn ≤30%. CER: zh ≤12%, yue ≤15%. int8 streaming build within +1.0 point of its fp32 reference. | Next candidate in §2.3. Language-specific fallback in G3 and G4. |
| **G3** Spanish ASR (finding 4) | SURUS vs Canary (VAD + re-decode, cadence 300–500 ms). Includes long speech across window boundaries: no lost or duplicated words. | G1 + G2 on both varieties | Only if both miss: train our own streaming Zipformer-es (Common Voice es CC0 + MLS es CC-BY-4.0 + VoxPopuli es CC0 + Canary pseudo-labels; budget Q5). Until it passes: Canary wherever it meets G1. If on a phone it misses only the tentative-latency bar, it runs in "type at pause only" mode there. Otherwise Spanish is unavailable on that platform. |
| **G4** Cantonese ASR (finding 4) | Dolphin int8 export with streaming state, running on phones | Within +1.0 CER point of Dolphin's own streaming reference; G1 + G2 | Paraformer trilingual, **only if** its redistribution rights are confirmed in writing, and it must pass G1 + G2. Otherwise Cantonese dictation is unavailable on the platforms that fail. |
| **G5** Translation, all 20 directions (finding 1) | Meaning preserved offline. 100 sentences per direction, written by native speakers, covering colloquial particles, negation, aspect markers, idioms and names. Two native raters. Cantonese routes R-a and R-b both run end to end. | Per direction and per platform class: ≥80% rated "meaning preserved", negation/polarity errors ≤2%, G1 latency | That direction shows as **unavailable** on that platform class. Cantonese output form follows Q1. If any direction is unavailable, the user is told "any pair" is not yet met. |
| **G6** iOS/iPadOS reviewed flow (finding 2; UI finding 1) | Manual session flow (§3.4), signed build on the iPhone and iPad references | **Device checklist passes:** Full Access off/on, 10 min of background capture, interruptions, keyboard dismissal, document switch, expiry, forced jetsam, iPad floating keyboard. **Review:** a TestFlight external build passes Beta App Review, **and** an App Store submission of the probe build (with review notes describing the flow) is approved. | **Scope cut:** iOS v1 becomes in-app dictation (TalkType records and shows the text, with Copy/Share) plus a keyboard with **"Insert last dictation"** from the App Group. There is no background session. iOS/iPadOS is reported to the user as not covered as specified. |
| **G7** Linux routes (finding 3) | Each §3.7 combination with the §3.9 toolkits, end to end | Exact insertion of the test strings in all five scripts (byte comparison), including preedit; toggle works; command-key press/release is seen without the focus changing; GNOME auto-switching measured | A combination that fails is removed from the supported list (refused before recording). If only command-key hold fails, commands on that combination are wake-word only, which is documented. |
| **G8** Safe erase (finding 5) | §4.5 on every route, across the full test matrix | **Zero wrong deletions** (refusals are fine). ≥95% of valid erases succeed on Android, iOS and IBus/Fcitx5; ≥90% on accessibility-based desktop routes. | Erase is refused on that route ("use the app's Undo"), which is documented in the support matrix. |
| **G9** Wake word (finding 7) | Bars in §4.2, plus clearance tests on every recognizer (timestamped, timestamp-free, re-decode) | Bars met; the wake phrase is never typed | More training data and retraining. If it still fails, ship with a stricter threshold (fewer false accepts, more false rejects) and tell the user. The command key always works. |
| **G10** Licences and builds (finding 9) | `licences.toml` complete; wake front end regenerated and its licence confirmed; Bergamot pinned, with signed arm64 builds running the translation benchmark on Android and iOS | All entries reviewed; builds pass G1 | Drop the artifact. Translation fallback: CTranslate2 + OPUS-MT (needs a mobile build and pair coverage). If neither works on a platform, translation is desktop-only there. |
| **G11** Punctuation (finding 10) | Per language, on ASR output aligned to references | Sentence-end F1 ≥0.80 (including danda and full-width marks); comma F1 ≥0.55; casing F1 ≥0.90 for en and es | Fine-tune for that language on open text (Wikipedia CC-BY-SA, Common Voice sentences CC0) and re-test. Never skipped. |

M0 builds **vertical slices** (finding 11): the iOS host + extension end to end (English), the Linux routes end to end, a real Cantonese translation path (R-a and R-b, desktop and phone), and erase on Android, iOS and one desktop route. All of these come **before** the five-language rollout.

---

## 9. Risks (beyond the gates)

| # | Risk | Mitigation |
|---|---|---|
| R1 | Apple changes its keyboard or background-audio rules after launch | Keep the G6 scope-cut build working; follow the guideline updates |
| R2 | Training data behind Apache-labelled weights has research-only terms | G10 audit; replace or retrain the model |
| R3 | Translation pivots through English lose nuance in non-English pairs | The G5 bars apply to every direction, not only Cantonese |
| R4 | GNOME users with another IBus engine find switching awkward | G7 measures auto-switching; onboarding teaches Super+Space |
| R5 | Tauri mobile is less mature | The mobile app is simple screens; the keyboards don't depend on Tauri |
| R6 | Packaging: IM add-ons need native packages | v1 ships deb + rpm; Flatpak and AppImage are deferred |

---

## 10. Open questions (each has a default, so work can go ahead)

| # | Question | Default |
|---|---|---|
| **Q1** | **Cantonese output form:** standard written Chinese, or colloquial written Cantonese? | **Decided by the user (2026-12-11): standard written Chinese** in HK Traditional characters, clearly labelled. Cantonese translation is unavailable until G5 passes. Colloquial output is out of scope for v1. |
| Q2 | Mandarin script | By system locale, with a setting |
| Q3 | Mobile keyboard scope | Voice-first plus a basic typing layer and a switch key. Bengali and Chinese typing layouts after v1. |
| Q4 | Do OS SDKs and OS-provided web views (including WebView2 on Windows) count as "platform", not as chosen dependencies (§1.2)? | Yes |
| Q5 | Budget and owner for Spanish model training (only needed if G3 fails) | Decide at the end of M0 |
| Q6 | Distribution channels in v1 | Play Store, App Store, one signed Windows installer (Tauri NSIS/MSI), notarised DMG, deb + rpm. Microsoft Store, Homebrew, AppImage and Flatpak deferred. |
| Q7 | History retention | 30 days |
| Q8 | Automatic language detection | Not in v1 |
| Q9 | Bundle id prefix | Lead to decide; URL scheme not needed (the keyboard doesn't launch the app) |

---

## 11. Milestones

| M | Scope | Exit |
|---|---|---|
| **M0** Vertical slices and gates | The four §8 slices. Benchmark harness. G1–G11 run. Spanish and wake-word data tracks start. Licence ledger. | Every gate has passed, or its fallback or scope cut has been chosen and written into this plan |
| **M1** Core + desktop, English | Pipeline, commit policy with golden tests, TextOps with acks, Tauri app, overlay, hotkeys, the routes that passed G7, preflight | §3.9 desktop matrix passes for English |
| **M2** Android IME, English | Composing text, mic flow, permissions, warm-up | §3.9 Android matrix passes for English |
| **M3** Five languages | The ASR defaults G2–G4 chose, punctuation (G11), OpenCC, catalogue/downloads/offline import, custom words | Custom-word acceptance (§6.2); G1/G2 hold on every shipped platform |
| **M4** Commands | Command key, wake word, exact phrases in 5 languages, verified erase/undo on every route that passed G8 | G8 and G9 bars hold in the full build |
| **M5** Translation | Bergamot routes, pivots, the Cantonese routes that passed G5, preview-only rule | G5 directions available as decided; G1 translation latency |
| **M6** iOS/iPadOS | Manual session flow or the G6 scope cut, mailbox IPC, typing layer | §3.9 iOS matrix; App Store approval |
| **M7** History, polish, release | History with delivery status, accessibility (`plan-ui.md`), Licences screen, final licence review, packages (Q6) | Release candidate; history acceptance (§6.1) |

**Why this order.** Desktop English and Android English are the first broad builds, because they give the fastest loop on the shared core. The riskiest paths (iOS, Wayland, Cantonese translation, erase) are proven in M0, before the feature set grows.

---

## Appendix: sources checked (2026-12-11)

- sherpa-onnx pretrained model docs: online transducer, CTC, paraformer, punctuation, and NeMo Canary.
- Hugging Face cards and API:
  - `alphacep/vosk-model-small-streaming-bn` (Apache-2.0);
  - `DataoceanAI1/dolphin-cn-dialect-base-streaming` (Apache-2.0);
  - `surus-ai/zipformer-30m-es-rioplatense-streaming` (Apache-2.0);
  - `nvidia/canary-180m-flash` (CC-BY-4.0);
  - `1-800-BAD-CODE/punct_cap_seg_47_language` (Apache-2.0);
  - `FunAudioLLM/SenseVoiceSmall` (licence "other");
  - `bookbot/zipformer-streaming-robust-es-v1` (CC-BY-NC-SA-3.0).
- Mozilla Remote Settings `translations-models` (en↔es, en↔bn, en↔zh-Hans, en↔zh-Hant). Bergamot source now lives in `mozilla/translations` `inference/`.
- App Review Guidelines 4.4.1 and Apple Developer Forums (keyboard microphone access and launching apps); Wispr Flow's iOS 26.4 note.
- GNOME/IBus (Fedora `ibus-speech-to-text`), libei/RemoteDesktop portal notes, and the GlobalShortcuts portal.
- openWakeWord model-licence notes (the front-end files' licence is disputed); CantonMT papers (fine-tuned from NLLB, OPUS-MT and mBART).
