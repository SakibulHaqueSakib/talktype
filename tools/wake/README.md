# "Hey TalkType" wake word: front end, data, training, evaluation

Plan §2.6 / §4.2, gates G9 and G10. Everything here runs on CPU, in the venv `~/.talktype-env/venvs/wake`
(Python 3.12; torch CPU, onnxruntime, numpy, scipy, soundfile, safetensors, naptrap, kokoro). Nothing is installed system-wide.

## 1. Front end (G10: **second-hand, first-party check pending**)

The mel + speech-embedding front end is Google's `speech_embedding/1` (Lin et al. 2020, arXiv:2002.01322; TF Hub, now Kaggle
`google/speech-embedding/TensorFlow1/speech-embedding/1`; archive sha256 `0f626c42009c1eb916401b7b2800229a211e43100115bc591b9afbf1b60da27f`).
**openWakeWord's distributed front-end ONNX files are not used.**

Google's archive was **not reachable** from the dev machine (TF Hub is gone; Kaggle needs a login). Per the lead's decision we use a third party's
conversion of Google's original weights, **for development only**:

| | |
|---|---|
| Source | `androiddrew/google-speech-embedding-pytorch` @ `ad7a3dd93b02f83797a040857425d6343d98680a` (Apache-2.0; `model.safetensors` sha256 `80a10015f4eb8ff9ba1aa10b56b1d6e27ef9f9f3419ebbae56fb43e9afce37be`) |
| Its ONNX sibling | `androiddrew/google-speech-embedding-onnx` @ `e38c9f3880a56ba46e5094af7b69e78d3d2c4b7b` (`model.onnx` sha256 `bfef7f0ace055206df8aeab960bb0fbe6e44898a8549ef79ae6a1ed6591169d3`); used only as a cross-check |
| What was changed from Google's graph (per its NOTICE) | TF graph re-implemented in PyTorch; kernels transposed; the inference-time mean subtraction folded into the first kernel; no training |
| Its own published numbers | max feature error vs the TF original 7.2e-5 on real speech; ONNX vs PyTorch port 4e-5 |
| Our check (here) | ONNX vs PyTorch port on a FLEURS clip: max |diff| **3.8e-5** (matches its published 4e-5). We could **not** check against the TF original (no archive) |

**It cannot ship until** someone downloads the Kaggle archive, checks the sha256 above and the Apache-2.0 licence on the model page,
and `tools/wake/export_weights.py` is re-run from weights extracted from that archive (and the output compared with this one; the
conversion scripts in the HF repo `conversion/` folder do the extraction).

### Streaming (our own front end)

The conversion's contract: 16 kHz mono, 400-sample Hann window, hop 160, 512-point FFT magnitude, 32 mel bins, `log(mel+0.001)`,
11,120 leading zeros, one 96-number embedding per 1280 samples (80 ms), each from the last 76 mel frames. The network is a fully
convolutional (valid in time) net with three 2×2 pools, so it can be run on a rolling window.

* `frontend.py`: `MelStream`/`EmbedStream` (numpy), the reference for the Rust code in `core/talktype-engine/src/wake.rs`.
* `export_embed.py`: the embedding network alone (`[76,32] -> [1,96]`) as ONNX, and the Hann window + mel matrix as raw f32.
* `export_weights.py`: packs window, mel matrix, the CNN (BatchNorm as scale/shift) and the classifier for the Rust detector (`wake.bin`).
  The Rust detector is plain Rust (no ONNX Runtime): `ort` allows one environment per process and the punctuation model owns it.

**Drift against whole-clip features** (measured on 10 FLEURS clips, odd chunk sizes): streaming vs whole-clip embeddings: max |diff| **5.1e-5**
(float noise). Against a clip embedded on its own (the way a short training clip would be): embeddings whose 76 frames are all inside the clip match to
4e-5; **the first ~9 embeddings (0.7 s) of a clip differ a lot** (up to 58), because of the left zero padding. So training clips carry a lead-in of
at least 1.3 s and only windows after it are positives; a stream starts the same way, so nothing differs at run time. Cost: 0.7 to 1.8 ms per 80 ms hop in
numpy+ORT (about 1%-2% of one core); the Rust cost is in the result file.

## 2. Data

All synthetic or FLEURS. **No real recordings of the phrase exist yet** (§6).

* **Positives** (`gen_tts.py`): Kokoro-82M v1.0 (Apache-2.0 weights, `hexgrad/Kokoro-82M` @ `f3ff3571791e39611d31c381e3a41a3af07b4987`; 54 voices; its model card says it was
  trained on public-domain and permissively licensed audio and on synthetic audio from closed TTS providers (not from open TTS or voice clones); noted for G10/R2),
  phonemes written by hand per accent group and fed directly (no G2P, no espeak at run time), voices blended at random, speed 0.8 to 1.3.
  Accent groups: English (US/UK voices), Spanish (Kokoro's Spanish voices, Spanish-accented phonemes), Mandarin (Mandarin voices), Cantonese (**Mandarin voices with Cantonese-accented
  phonemes: no Cantonese voice exists in Kokoro**), Bengali (**Hindi voices with Bengali-accented phonemes: no Bengali voice**; retroflex T, open-mid O). 20% of clips use a foreign accent mapping on the voice.
  Held out (never in training or in a blend): `af_nicole am_michael bf_emma bm_lewis ef_dora zf_xiaoyi zm_yunyang hf_beta hm_psi pm_alex`.
  The voices used and their licence: all `hexgrad/Kokoro-82M/voices/*.pt` are under the model's Apache-2.0.
* **Augmentation** (`build_features.py`): speed ±10%, synthetic room (exponential-decay impulse response, RT60 0.1 to 0.8 s), band-limit, level, a lead-in of 1.3 to 3 s and a tail of 0.7 to 2 s
  filled with silence or FLEURS speech, and background noise (white, pink, brown, mains hum, clicks, FLEURS babble) at 3 to 35 dB SNR. **No real-world noise corpus** was used (MUSAN, CC-BY-4.0, is 10 GB; not fetched).
* **Negatives:** FLEURS (CC-BY-4.0, `google/fleurs` @ `70bb2e84b976b7e960aa89f1c648e09c59f894dd`), all five languages, all of train/dev/test (`fetch_fleurs.py`);
  train is split 85% training / 15% selection (threshold choice), **dev and test are used only for the report**; one augmented copy of train; 800 synthetic noise-only clips;
  1500 synthetic near-miss clips (hey talk, take type, TalkType without hey, tiktok, hey Taylor, okay talk type, ... see `NEAR` in `gen_tts.py`).
  **Common Voice was not used**: it is gated on Hugging Face and the Mozilla Data Collective needs a login.

## 3. Training

`train.py` uses the `Model` class and the three-sequence schedule of openWakeWord's `train.py` (Apache-2.0; vendored in `oww_model.py`, licence in `LICENSE-openwakeword`): a 2-layer
fully-connected net on the last 16 embeddings (1536 inputs, 128 wide, LayerNorm), high-loss example mining, a negative-class weight growing from 1 to 1000, and
averaging of the best checkpoints. Only change: the validation hours are the real ones, not its hard-coded 11.3.

## 4. Evaluation and the operating point

`eval_g9.py`: threshold chosen on the selection data only (FLEURS-train 15%, held-out near-miss and noise), then FLEURS dev+test per language, held-out-voice positives, `D` and `W`.

## 4b. Results (final model, `results/`)

Model: 256 wide, 2 hidden blocks, 120k steps + two refinement sequences, 16.4 min on CPU (budget 2 h). Operating point: threshold 0.95, 2 scores in a row, 2 s quiet after a fire.
Numbers are in `results/g9.json`. **Everything about the phrase itself is synthetic** (Kokoro voices, held-out voices for the test). The false accepts are on real speech (FLEURS dev+test, speaker-disjoint from training).

| G9 item | Bar | Result | Evidence |
|---|---|---|---|
| False accepts per hour, English | <= 0.1 | 0 in 2.8 h | too few hours to show the bar (95% upper bound 1.07/h); the bar needs 10 h |
| ... Spanish | <= 0.1 | 0 in 4.4 h | upper bound 0.68/h |
| ... Mandarin | <= 0.1 | 0 in 4.3 h | upper bound 0.69/h |
| ... Cantonese | <= 0.1 | **1 in 3.8 h = 0.26/h** | misses the bar as measured |
| ... Bengali | <= 0.1 | 0 in 4.9 h | upper bound 0.62/h |
| False rejects, held-out synthetic voices | <= 5% per language | **11.6% overall** (strict window: a fire within 0.1 s before to 1.6 s after the phrase ends); 9.0% if a fire from 0.4 s into the phrase counts; by group: Bengali 8.9, English 11.2, Spanish 8.6, Mandarin 15.5, Cantonese 22.5 (n=40) | **synthetic only**; clips have 3 to 35 dB SNR noise and FLEURS speech around them; misses the bar |
| Latency `D` | measured at p99 | fire minus phrase end: p50 59 ms, p95 228 ms, **p99 281 ms**; plus one hop's compute p99 40 ms in Rust (loaded machine) = **D = 330 ms** | synthetic; the real number needs real speakers |
| `W` (longest phrase accepted) | p99 | **1530 ms** (accepted test clips; all clips p99 1.69 s, max 2.18 s) | synthetic |
| Near-miss phrases (not a bar) | | 11 of 200 clips fire (synthetic, includes "hey talk tip" and "okay talk type") | |
| Noise only (not a bar) | | 0 of 100 | |

Not met: the Cantonese false-accept rate, and the false-reject bar in every group. Not shown: the false-accept bar in the other four languages, for lack of hours.
**Hours of FLEURS audio per language** (train / dev / test): English 7.5 / 1.1 / 1.8; Spanish 7.1 / 1.4 / 3.1; Mandarin 9.7 / 1.3 / 3.1; Cantonese 7.3 / 1.1 / 2.7; Bengali 10.7 / 1.5 / 3.4 (hours, total 10.3 to 15.7). Only dev+test (2.8 to 4.9 h) is unseen by the model;
the plan's bar needs 10 h per language of unseen dictation, which FLEURS cannot give (English has 10.3 h in total, train included). Common Voice (CC0) would, but needs a login.

**Bug found and fixed on the way:** the first FLEURS download read the float WAVs as int16 and stored them near-silent (peak 3e-5). Every number from that run was meaningless (0 false accepts on silence).
The live test caught it (a real clip scored 0.89 while the "same" test clip scored 0). `fetch_fleurs.py` now reads float and skips files that are silent in the source (some Spanish train files are: peak 3.5e-5 in the tarball itself).

## 5. Engine

`core/talktype-engine/src/wake.rs` (detector, endpointer, phrase stripping, start estimate) and the session hook in `lib.rs`; `wake.bin` goes in `<models>/wake/`.

## 6. What to collect from real speakers (not done)

The plan (§4.2) asks for recordings of 200 or more speakers across the five language groups. Collect:

* **Who:** at least 40 speakers per group (English, Bengali, Spanish, Mandarin, Cantonese; English-as-second-language where that is who will use the phrase), mixed gender, ages 18 to 70, a mix of native accents
  (US, UK, Indian English, Bangladeshi English, Latin American/Spanish English, Mainland/Taiwan Mandarin English, Hong Kong English). Record the group, gender and age band only; no names. Written consent that covers
  training and redistribution of the resulting model (not the audio), and a way to withdraw.
* **What:** each speaker says "Hey TalkType" 30 times (10 plain, 10 quicker/quieter, 10 followed by a command: "delete that", "undo", "new line", "stop listening"), 20 near-miss phrases (the `NEAR` list), and 60 s of normal dictation (reading a sheet in their language) as negatives.
* **How:** a phone and a laptop microphone, in a quiet room, a normal room and with background noise (TV, kitchen, street) at 1 m and 3 m; 16 kHz or better, mono, WAV; label file with speaker id (random), group, device, noise, distance.
* **Use:** hold out 20% of speakers entirely for the G9 false-reject number (the bar is 5% *for speakers of each language*); the rest goes into training with the synthetic data. Re-run `eval_g9.py` with `pos_test.npz` built from the held-out speakers.
* **Negatives:** the plan's 10 h of dictation per language: FLEURS has 10.3 h (English) to 15.7 h (Bengali) in total, so the evidence volume is only there if everything is used for evaluation (use cross-validation across folds of speakers), or more audio is added (Common Voice, CC0, via a Mozilla Data Collective login).
