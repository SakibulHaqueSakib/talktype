# Held voice commands v1

## Why commands miss today

**A perfect transcript can still fail.** In `core/`, C, E and D below mean `talktype-core`, `talktype-engine` and `talktype-desktop`. Source references are relative to each crate's `src/` unless marked tests.

| Stage | Evidence and consequence |
|---|---|
| Vocabulary | `commands/en.toml:11–26` lists “delete word” and “stop listening”. C `commands.rs:106–112,148–213` requires a whole listed phrase or a bounded count template. C `tests/commands.rs:76–98` explicitly rejects “delete”, “delete two”, “please delete that”, “new line please” and “stop”. “Erase”, “backspace” and clipboard actions have no entries. The other four TOMLs are marked unreviewed. |
| Formatting | E `lib.rs:1477–1523` joins ASR words directly, bypassing the dictation formatter configured at 774. C `commands.rs:317–367` already folds case, punctuation, spacing, accents, script and numbers. “DELETE THAT!” works. An extra word or a different lexical prediction still breaks the match. |
| Decoder | E `command_audio.rs:34–91`, `lib.rs:323–339,903–907,1484–1494` already bias en/bn/zh from spoken phrases. Unencodable phrases drop out. es/yue and failed loads use ordinary ASR. The dedicated decoder loads lazily and gets 200 ms of leading silence. Short-word substitutions, token coverage and cold latency need measurements. |
| Capture | D `lib.rs:556–559` uses E `lib.rs:748–749,813,836–841` with pre-roll **off**. The FFI path enables the optional 400 ms copy (`talktype-ffi/src/lib.rs:792–793`, E `command_audio.rs:11–32`). Desktop uses held samples only. Down finalizes preceding dictation and resets its stream and gate. Up decodes a fresh stream without live trailing audio. Dictation endpointing does not split holds (E `lib.rs:895–932,946–995,1246–1299,1477–1523`). |
| Timing | D `lib.rs:432–438,448–461,478–518` reads audio then keys, timestamps button edges on dequeue and substitutes the consumed cursor for missing mic times. E `lib.rs:450–453,491–553` clamps late edges and checks lateness only on down (>50 ms). A late down can leak command audio to dictation even if cancelled. A late up can include later speech. |
| Cancellation or refusal | D `x11.rs:68–104,349–377,426–462` requires XI 2.1 and Right Ctrl. Chords, clicks and lost releases suppress execution. E `lib.rs:188,1318–1387,1464–1475,1525–1544` checks loss, duration, focus and edit policy. A recognized command can still be refused. |

No live traces establish the dominant cause or actual mic/key skew. D `main.rs:46–55,79–88` exposes CLI diagnostics. The app test plays real dictation but injects `cmd delete that`, bypassing ASR, and accepts any shorter prefix with an erase result (`app/tools/e2e.py:199–205,232–247`, E `lib.rs:1343–1344`).

## One hold, one decision

**Desktop v1.** Toggle dictation with Ctrl+Shift+Space. Hold Right Ctrl or a separate command button during capture. Treat all speech outside holds as dictation. Force `wake=false` at startup and reconfiguration regardless of saved settings or installed models, omit it from the configuration key and reject CLI `--wake` as unsupported. Today `app/src-tauri/src/dictation.rs:58–60` and D `main.rs:305–320` can enable the path that types a missed command (E `lib.rs:1369–1378`). No detector or model work.

**Place both edges before routing.** Timestamp button events at source instead of sending only a boolean (`dictation.rs:111–112`). Keep an indexed FIFO before **either** decoder, initially 100 ms lookback with a 250 ms cap. Separate captured and released sample cursors. Release a sample only after the lookback and after every active input source confirms all events through that sample have arrived. For X11, drain through a timestamped server round trip and account for clock uncertainty (D `x11.rs:382–417,506–540`). For the button, serialize timestamps and queue progress together. Validate those ordering guarantees before enabling each source. Apply the same drain at stop.

Split at original sample indices. Finalize speech before down, keep only [down, up) for one command, resolve it before later dictation. Discard uncertain boundary samples. Never reuse held audio for text, translation, preview or history, even on cancellation. On missing timestamps, unresolved ordering at capacity, loss spanning an edge, or either edge outside retained audio, cancel, discard the ambiguous interval and pending hypotheses, then resume only at a synchronized keys-up boundary. Never clamp or flush on overflow. A finite delay alone cannot recover already released samples. If a source violates its ordering guarantee, stop capture and report the fault.

## Matching and execution

- Keep canonical phrases in the five TOMLs. Normalize case, script and punctuation. Strip at most one hesitation and one politeness marker at outer edges only, except Send and Delete all, which require standalone forms. Collect **all** full matches across source language and English instead of first hit (C `commands.rs:106–112,182–213`). Require exactly one distinct intent/count. Reject negation, extra clauses and fuzzy guesses.
- Accept 1–20, digits or local words, optional “words”, Bengali joined or separate classifiers. Preserve invalid counts through normalization. Reject signs, decimals, zero, leading zeros, split digits, mixed numeral systems and “to/for”. C `commands.rs:341–359,379–411,568–605` protects ASCII runs but can join 二，十 into 20. Check punctuation **before** stripping it. Reject `删除二，十个词` and `删除2 0个词`. Accept token spacing in `删除 二 十 个 词` only for a valid written numeral.
- Keep aliases except these migrations from line 9 of `zh.toml` and `yue.toml`. Move 删除这句, 删除这句话, 删掉这句 and 删除嗰句, 删除呢句 to sentence. Reserve 删除那个, 删掉那个 and 删除嗰个, 删走嗰个 for utterance, retaining 删除那个 in yue too. Add local forms for every intent, including es “borra”, bn “মুছুন”, zh “删除”, yue “删走”. Require native review before marking reviewed. Bias only canonical command phrases, excluding fillers.
- Reject silence, key clicks, uncertain onset/end, speech touching either edge and incomplete or multiple commands. Start with 50 ms of observed nonspeech inside each edge for risky actions. Calibrate on labeled speech. E `lib.rs:1343–1368,1477–1522` currently chooses one decoder. For **all mutations and Send**, run plain and biased ASR on the same retained audio when supported. Refuse missing parses, decoder errors, disagreement on intent/count or ambiguity. No fallback to a shorter alias. On plain-only es/yue require a second identical clean hold within five seconds on the unchanged field for these actions. Delete all and its redo use the dedicated two-hold rule below in every language, even with decoder agreement. Two matching errors remain possible.

## Intent and verification contract

English examples below. “Erase” and “delete” interchange for suffix edits. The route table determines which operations exist. Unsupported actions refuse with a reason.

| Intent | Say | Action and required check |
|---|---|---|
| Erase word(s) | erase, delete, delete word, erase three, delete last 3 words | Erase exactly N verified words before the caret, default one. Refuse insufficient text. |
| Backspace | backspace, back space | Erase one verified extended grapheme, including whitespace. |
| Erase sentence | erase sentence, delete last sentence | Erase the verified final sentence or unfinished sentence through the caret. |
| Erase utterance | delete that, scratch that, erase last phrase | Erase the last verified utterance across partial commits, or last translated segment. |
| Delete all | delete all | Confirm and clear the **entire field**, including pre-existing text, under the rule below. |
| Undo / redo | undo, undo that / redo | Step through verified TalkType erases, clears and breaks. Recheck both position and expected state. |
| Select word / sentence | select word, select last word / select sentence, select last sentence | Set and read back the same verified range as erase, excluding leading separator space. |
| Select all | select all | Select the whole focused field via range API or Ctrl+A. Verify field bounds and selection. |
| Copy / cut | copy / cut | App Ctrl+C / Ctrl+X or native equivalent. Require a readable nonempty selection. For cut, recheck exact range and confirm removal. |
| Paste | paste | App Ctrl+V or native paste, only at a known empty selection. |
| Send | send, enter | One Return only for a validated editor action and empty selection. |
| Line / paragraph | new line, newline / new paragraph | Shift+Enter once / twice or insert literal line breaks in multiline fields. Check empty selection and confirm each break. |
| Stop | stop, stop listening, stop dictation | End capture even without an identifiable editor. |

### Ranges and history

Use output-language boundaries (C `commands.rs:614–646`, C `lib.rs:786–848`). Keep ICU dictionary words for zh/yue. Else skip punctuation-only whitespace tokens when counting, so “hello —” loses the entire “hello —” on erase word. Include trailing punctuation and verified separator spaces before erased words. Use ICU sentence boundaries. Word, sentence and segment ranges stop at explicit line breaks. Refuse insufficient text or uncertain left context. Require grapheme-safe cuts. For one utterance “One. Two words.”, sentence removes the verified separator too, leaving “One.” and utterance removes both. Backspace may remove one verified newline.

**Retain repeated Undo** for voice and overlay and add a shared redo stack. Both entry points use TalkType history (C `lib.rs:695–704,745–781,851–947`, E `lib.rs:1546–1550`). Ctrl+Z could undo unrelated work. Record verified before/after text deltas, segment and break offsets, ownership limits, field identity and sink caret/count/owned length. Verify the expected side, apply the inverse or replay, then on confirmed readback restore the corresponding metadata in core and sink under the current validated generation and move the entry. Never reclaim unowned text. A new edit clears redo. New dictation, external edits, focus loss, uncertainty or session end invalidate both stacks.

Verify each paragraph break before requesting the next. Group confirmed breaks as one entry. If the second is definitely unsent and the first still verifies, report “1 of 2 inserted” and undo/redo only that one. An unknown result invalidates history.

### X11 dispatch and selection

- **Order.** E `lib.rs:1318–1334,1381–1386,1525–1529` currently checks focus before Stop. After valid audio and chord checks, allow Stop independently of focus, preserving undelivered speech for Copy. Before any editor action settle pre-hold commits and translation after modifier release. Require explicit success, including translation completion. Abort on failed, partial, pending or uncertain delivery. A status message alone is insufficient (E `lib.rs:935–942,1176–1208`, `dictation.rs:250–253`).
- **Field.** Equality permits zero object IDs and Shift+Enter rechecks only the window (E `lib.rs:602–612`, D `x11.rs:457–462,821–839`). Require nonzero window and AT-SPI object, stable focus generation at down, up and dispatch, classified nonsecure editable field, validated GTK3 offsets and no terminal or active composition. Suffix edits require acknowledged text at the recorded position, empty selection, exact readback and verified mutation (D `a11y.rs:407–430,648–717`). No blind deletion.
- **Shortcuts.** Add a dedicated sink operation. Today every Key is treated as a newline (E `lib.rs:1226–1230,1616–1629`). Snapshot the intended field, caret, selection bounds and text after settled delivery. Wait for modifiers, refresh and compare all of them immediately before each XTest chord, including Shift+Enter. Abort on change. Allow Return only on tested editor/action combinations. Distinguish refused before dispatch, dispatched shortcut (no claim of app success), verified edit after readback, and uncertain after partial send, timeout or mismatch. Never retry uncertain actions.
- **Selection.** Recheck before each dictation or translation write. If a user or voice selection appears, move unsent text into a field-bound preview and suspend delivery. Keep subsequent speech there. A blocked pre-hold write cancels the associated editor command. A later Copy copies the selection and leaves the preview intact. Collapse or Cut never auto-flushes preview. Offer Copy Preview or explicit Resume. Resume delivers once at a rechecked empty selection in the same field, then continues dictation. After focus loss allow Copy Preview only. Without a preview, resume normally after collapse.
- **Ownership.** At Cut, Paste or Enter dispatch, including unknown outcomes, invalidate core ownership, edit history, sink `Owned` and cached `typed_before` (D `x11.rs:848–872`, `a11y.rs:563–566,648–652`). Rebuild only from newly verified typing.

### Whole-field clear

D `a11y.rs:224–241,462–479,648–717,729–759` tracks focus/text, reads a bounded prefix and selection count, and requires owned suffixes for erase/reinsert. **Clear and clear-redo stay disabled** until a separate full-field capability proves complete plain-text read, stable document identity, exact caret and selection anchor/extent, and round-trip restore. Refuse rich, truncated, multiple-selection or unidentifiable documents. Select all needs complete bounds and verified selection only.

1. **Arm.** First valid hold snapshots a nonempty field in memory only. Prompt “Clear entire field? Hold and say delete all again.” Bind to document, session, focus generation and a monotonic input generation. Observe caret, selection, text, key and pointer events beyond today's focus tracking (D `a11y.rs:79–120`). Any intervening change, even away and back, dictation, other command or lost event cancels. Exempt only the confirming control gesture.
2. **Confirm.** Require a distinct matching hold within five seconds. Recheck generations and full snapshot after waiting, immediately before a single exact full-range deletion. Never send Ctrl+A then Backspace. Verify empty field, zero caret, no selection and expected events. Discard cancelled snapshots. On uncertainty invalidate and stop.
3. **Undo.** Keep one private clear snapshot as a history boundary, dropping older entries. Restore only into the same unchanged empty document, including interior caret and selection direction. Verify all state. Restore only previously proven ownership. Redo repeats the full confirmation with two “redo” holds. Never log or persist snapshot text.

AT-SPI lacks compare-and-set (§4.5). A change between final read and mutation may only be detected afterwards. A silent same-widget empty buffer swap can escape detection. Exclude widgets without reliable document identity.

### Future route contracts

Only Linux/X11 is scheduled here. Other sinks refuse new actions until their own tests pass. Windows UIA and macOS AX need verified range selection and readback, with validated Ctrl or Command shortcuts. IBus/Fcitx5 may use verified surrounding-text edits and native breaks. Android InputConnection and iOS document proxy require verified batch or per-step edits. Use only exposed native selection, clipboard and editor actions on input-method routes. Truncated context disables whole-field actions.

## Proposed plan-app.md changes only

Remove the spoken trigger and fallback from §4.1 and omit §4.2. Replace §§4.3–4.5 with held routing, grammar, actions and verification above. In §3.2 drop stability condition 3, wake clearance timing, fired event and related fixtures. Flush endpoints and Stop after edge reconciliation. Retire G7’s wake-only fallback (report commands unavailable), G9 and M4’s G9 exit criterion. Retain G8 and add held-command checks (lines 550–552, 597).

## Build order and release checks

Enable each group only after its checks pass. Include result feedback in `app/src-tauri/src/{dictation,events}.rs`, `app/ui/src/Overlay.svelte` and D `main.rs` with each step.

1. **Baseline and boundaries** — D `lib.rs`, `x11.rs`, E `lib.rs`, `app/tools/e2e.py`. Trace edge/sample indices, decoder, match and delivery separately in isolated tests. With saved flag true and model installed, “Hey TalkType” outside a hold must be ordinary dictation. Test CLI rejection and Stop with unknown focus. In a timeline test with 100-sample lookback and 250-sample cap, route samples 0–999 with edges at 300/700. Assert dictation receives [0,300) then [700,1000), command [300,700), even with delayed down or up inside the buffer. Delay either edge beyond capacity with no progress guarantee, or lose [650,750) spanning release. With last safe cut 300 and resync at 750, expect only [0,300) and [750,1000) in dictation and no command decode. Assert zero held samples or words in dictation, commits, translation and history. Include stop while held.
2. **Recognition** — `commands/*.toml`, C `commands.rs`, `tests/commands.rs`, E `command_audio.rs`, `lib.rs`. Update stale negatives including “delete 2” (tests 301–314). Expand counts, fillers, local and English aliases together. Fail on conflicting meanings. Test the Chinese cases above, “Uh, DELETE three words, please!”, “por favor borra eso”, “৩ টি শব্দ মুছুন”, “請刪除兩個詞”, “唔該刪走兩個詞”. Reject “delete to words”, “delete 2.5”, “delete all please”, “copy and paste”. Inject decoder misses and disagreements including 2 vs 12.
3. **Suffix edits and history** — C `commands.rs`, C and E `lib.rs`, D `a11y.rs`. Gate on exact ranges, punctuation, emoji, Bengali conjuncts, translated spans, line boundaries, both partial-break outcomes and repeated undo/redo with metadata restored.
4. **Selection and shortcuts** — C and E `lib.rs`, D `lib.rs`, `a11y.rs`, `x11.rs`. Require zero dispatch after failed commit/translation, zero field token, same-window field switch during modifier wait or changed selection. Test user selection before queued delivery. In GTK3 dictate “One two”, select word, copy “two”, cut to “One ”, paste to “One two”, then dictate again. Separately verify held preview survives Copy and collapse until Resume. Check stale ownership after unknown dispatch.
5. **Clear and restore** — same policy and route files. Gate on exact restoration of mixed pre-existing and owned text, interior caret and reversed selection. Test expiry, focus or text changed and restored, changes between confirmation and dispatch, timeout after dispatch, post-read mismatch and reconfirmed redo. Verify no snapshot enters events or history.

### Desktop runs

Keep `app/tools/e2e.py` for deterministic GTK fixtures. Seed known segments and assert exact before/after text, erased range, selection, clipboard, overlay result and history instead of a prefix. In step 1 add a separate **proposed** `app/tools/command_wav.py` reusing the private Xvfb/PipeWire harness without `--test-feed`. Add `app/tools/command-wav/cases.jsonl` and labeled 16 kHz mono recordings. Require every language × intent, with clip, spoken reference, setup steps, sample edges, expected intent/count or refusal, confirmation sequence, exact field text, caret, selection, clipboard and event outcomes per case. Fail missing rows. Use real setup dictation for owned text. For example, en “delete two” after “One two three” must yield DeleteWords(2), “One”, caret 3, no selection, unchanged clipboard and exactly one verified erase. Include cold/warm runs, ±100 ms edges, adjacent speech, clicks, silence, clipped “don't enter” and “delete all”, intact negation, and unrelated sound-alikes such as “the lead” and “center”.

From the repository root with the project SDK, Bergamot, cached models and existing dependencies (`app/README.md:13–24`), run the WAV command once step 1 lands.

```sh
. ~/.talktype-env/env.sh
(cd core && cargo test -p talktype-core -p talktype-engine -p talktype-desktop)
(cd app && pnpm build && pnpm check && (cd src-tauri && cargo clippy -- -D warnings) && cargo tauri build --debug --no-bundle)
/usr/bin/python3 app/tools/e2e.py /tmp/talktype-command-shots
/usr/bin/python3 app/tools/command_wav.py app/tools/command-wav/cases.jsonl
app/src-tauri/target/debug/talktype-app
```

On real X11 use a disposable GTK3 field, toggle capture, dictate two sentences and hold for each intent. Include Ctrl+click, an unsupported editor and focus changes. Exercise Enter only in a validated local target. Compare intent accuracy and release-to-result p95 by language against baseline. Proposed gates are ≥95% correct clean holds per language, zero wrong destructive actions, unintended sends or command leaks in the suite, plus G8 delivery checks. Tune timing defaults against measured skew and latency.
