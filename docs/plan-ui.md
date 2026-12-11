# UI/UX Design Plan — TalkType

**Draft 2.1**, 2026-12-11. Input: `docs/requirements.md`, aligned with `docs/plan-app.md` and token audit `.agents/results/06.md`.

## 1. Design Principles & Constraints

This design plan defines one unified, branded product experience for **TalkType** across **Linux, Windows, macOS, Android, iOS, and iPadOS** (all shipping in v1). Rather than mimicking native OS widgets, every TalkType surface shares an unmistakable visual and interaction language shaped by four product realities:

1. **Speed & Peripheral Clarity**: While dictating, the user's eyes stay on their target app (chat, editor, browser, email). TalkType surfaces communicate state—*Idle, Dictating, Translating, Command Triggered, Processing, or Blocked*—at a peripheral glance, preserving target-editor focus on desktop and ergonomic thumb reach on mobile.
2. **CPU-Friendly Craft (Zero Compositor Dependency)**: Because v1 runs speech recognition, punctuation, and translation on CPU across mid-range phones (4–6 GB RAM) and 8 GB RAM laptops, the visual language avoids frosted-glass background blurs, heavy drop shadows, and shader animations that degrade on non-composited Linux desktops or compete with active CPU inference. Solid matte surfaces, crisp `1 px` borders, and lightweight transform/opacity updates are benchmarked on target hardware under live CPU inference load rather than assuming idle-GPU frame rates.
3. **100% Open-Source & On-Device Trust**: Every visual asset (typefaces, multilingual script fallbacks, icons) uses permissive open-source licenses (SIL OFL / MIT). Recognition and translation run locally on the device—completely offline after one-time model download or local pack import, with zero accounts, servers, or telemetry—and TalkType clearly explains platform boundaries wherever an OS restricts typing (such as password fields, elevated administrator windows, or apps that opt out of custom keyboards).
* **Five-Language Script Equity**: English, Bengali (`বাংলা`), Spanish (`Español`), Mandarin (`简体中文` / `繁體中文`), and Cantonese (`粵語`) are first-class citizens. Line heights (`1.60` Bengali, `1.45` Latin/CJK), minimum preview text sizes, script selectors, and native endonym labels are tuned so Bengali vowel matras never clip and dense Chinese/Cantonese characters remain sharp even on narrow phones and floating iPad keyboards.

---

## 2. Brand Visual Direction: Two Options & Recommendation

The name **TalkType** directly expresses the product's physical cause-and-effect: **Talk** (acoustic voice energy) → **Type** (crisp keystrokes landing at a cursor). Both brand directions build upon that duality in contrasting ways.

### Option A: "Tactile Studio" (Precision Acoustic Instrument) — *Recommended*
* **Inspiration**: Studio field recorders, mechanical keycaps, Braun and Teenage Engineering utility hardware.
* **TalkType Brand Mark & Wordmark**:
  * **Logomark**: A tactile rounded-square keycap (`4 px` corner radius `radius.xs`, crisp `1.5 px` border + `0 1.5px 0 0` solid bottom keycap bevel at app-icon scale; flat `0 px` bevel at `16 × 16 px` tray scale) housing two stepped vertical VU sound bars (`▮▮`) transforming directly into a text caret (`▍`)—literally *Talk* becoming *Type*. Scales cleanly down to a `16 × 16 px` monochrome desktop tray/menu-bar icon.
  * **Wordmark**: **`TalkType`** set in **IBM Plex Sans SemiBold** with tight `-0.02em` tracking (`tracking.display`), paired in hero/header contexts with a Signal Vermilion terminal cursor bar (`TalkType▍`).
* **Look & Feel**: Warm matte chalk surfaces in light mode and deep carbon-graphite keycaps in dark mode. Crisp `1 px` structural hairlines, subtle physical keycap elevation, discrete segmented VU audio meters, and monospaced technical badges for language codes (`EN`, `BN`, `ES`, `ZH`, `YUE`), model sizes, and hotkeys.
* **Signal System**: High-contrast studio signal accents—**Signal Vermilion** for live recording, **Command Cobalt** for triggered voice commands, **Bridge Teal** for active translation output, and **Studio Amber** for model loading, setup prompts, or refused edits.

### Option B: "Kinetic Pulse" (Luminous Modern Voice)
* **Inspiration**: Dark-first productivity tools (Raycast, Linear) and ambient voice assistants.
* **TalkType Brand Mark & Wordmark**: A fluid continuous sine wave ribbon morphing into an italic cursor line on a dark borderless squircle, paired with a light geometric sans wordmark.
* **Look & Feel**: Cool obsidian and slate surfaces, borderless floating panels, soft radial edge glows that brighten with voice volume, smooth multi-wave sine ribbons, and electric indigo-to-cyan accents.
* **Signal System**: Electric Indigo for dictation, Bright Magenta for voice commands, Cyan for translation, and soft glowing pills.

### Recommendation: Option A ("Tactile Studio")

| Evaluation Axis | Option A: Tactile Studio (Recommended) | Option B: Kinetic Pulse |
| :--- | :--- | :--- |
| **Mid-range CPU & Cross-OS Fidelity** | **Strong**: Solid matte surfaces and `1 px` borders render consistently across Linux X11/Wayland, Windows, macOS, Android IMEs, and iOS extensions without OS background blur. | **Risky**: Radial glows and translucent layers look washed out without compositor blur and add rendering overhead during CPU inference. |
| **Mobile Keyboard Ergonomics** | **Strong**: Distinct keycap boundaries prevent thumb mis-taps between `Mic`, `HOLD CMD`, `ABC`, and `Backspace`, and hold up outdoors in daylight. | **Moderate**: Low-contrast borderless dark surfaces reduce key boundary clarity outdoors. |
| **Brand Positioning** | **Distinctive**: Reads immediately as a fast, private, local utility instrument—not a cloud AI chatbot. | **Familiar/Generic**: Indigo-cyan glowing waves evoke cloud assistants, muddying the local-only promise. |
| **Peripheral Glanceability** | **Instant**: Sharp state frames and segmented level bars read clearly at `44 px` pill height. | **Softer**: Smooth gradient shifts are subtler in peripheral vision and harder to distinguish for color-vision deficiency. |

All specifications below implement **Option A: Tactile Studio**.

---

## 3. Visual Design System

### 3.1 Colour Palette (Light, Dark & High Contrast)

Every active foreground/background pairing actually rendered in the UI is verified against **WCAG 2.2 AA** (`≥ 4.5:1` for text, `≥ 3.0:1` for interactive control borders, focus rings, and state indicators), with primary reading text achieving **AAA (`> 13:1`)** and High Contrast themes achieving **AAA (`≥ 7.2:1`)** across all active tokens. *(Token namespace mapping: plan shorthand tokens `bg.*`, `border.*`, `text.*`, `accent.*`, `status.*`, and `bevel.*` map 1:1 to `color.bg.*`, `color.border.*`, `color.ink.*`, `color.accent.*`, `color.status.*`, and `color.bevel.*` in the design-token files; inactive `*.disabled` controls are exempt from WCAG 1.4.3/1.4.11 contrast floors so they remain visually distinct from active controls while staying legible).*

#### Light Mode — *Chalk & Graphite*
| Role | Token | Hex | Actual Surface Pairings & Verified Contrast |
| :--- | :--- | :--- | :--- |
| Canvas Background | `bg.canvas` | `#F4F3EF` | App window background, mobile keyboard well |
| Elevated Surface | `bg.surface` | `#FFFFFF` | Mobile keycaps, cards, desktop floating overlay pill |
| Active / Hover Surface | `bg.active` | `#E2DFD7` | Pressed keycap, hovered list/settings row |
| Recessed Tray | `bg.recessed` | `#EAE8E1` | Live preview strip, search inputs, segmented track |
| Warning Surface Tint | `bg.tint.warning` | `#FEF3C7` | Processing, missing-pack, setup, and refused-erase banners |
| Error Surface Tint | `bg.tint.error` | `#FEE2E2` | Mic blocked, storage full, and error alert banners |
| Success Surface Tint | `bg.tint.success` | `#DCFCE7` | Permission granted and verified-pack confirmation chips |
| Disabled Surface | `bg.disabled` | `#ECEAE3` | Unavailable options (e.g., gated Cantonese MT), locked password mic pad |
| Subtle Divider | `border.subtle` | `#D6D3C9` | Decorative non-interactive hairlines & dual-row track divider only |
| Control Border | `border.control` | `#78746C` | Keycaps, inputs, pill border (`4.6:1` on `#FFFFFF`, `4.2:1` on `#F4F3EF`, `3.8:1` on `#EAE8E1`, `3.5:1` on `#E2DFD7`) |
| Disabled Border | `border.disabled` | `#C8C4BA` | Non-interactive disabled control outline (`1.6:1` on `#F4F3EF`, WCAG-exempt) |
| Focus Ring | `border.focus` | `#0F5EC7` | `2 px` solid ring at `2 px` outer offset (`6.1:1` on `#FFFFFF`, `5.5:1` on `#F4F3EF`, `5.0:1` on `#EAE8E1`, `4.6:1` on `#E2DFD7`) |
| Keycap Bottom Bevel | `bevel.keycap` | `#B8B4A8` | `0 1px 0 0` crisp bottom lip on resting mobile keycaps & tactile buttons |
| Primary Text | `text.primary` | `#171715` | Confirmed text & key legends (`18.0:1` on `#FFFFFF`, `16.2:1` on `#F4F3EF`, `14.6:1` on `#EAE8E1`, `13.5:1` on `#E2DFD7`, `14.7:1–16.4:1` on status tints) |
| Secondary Text | `text.secondary` | `#52504A` | Metadata, timestamps, sub-labels (`8.1:1` on `#FFFFFF`, `7.3:1` on `#F4F3EF`, `6.6:1` on `#EAE8E1`, `6.1:1` on `#E2DFD7`) |
| Tentative Text | `text.tentative` | `#5C5952` | Streaming unconfirmed words + dotted underline (`5.7:1` on `bg.recessed` `#EAE8E1`; `7.0:1` on `bg.surface` `#FFFFFF`) |
| Disabled Text | `text.disabled` | `#8A867C` | Muted label on unavailable controls (`3.0:1` on `bg.disabled` `#ECEAE3`, `3.6:1` on `#FFFFFF`; WCAG-exempt) |
| On-Fill Text | `text.onFill` | `#FFFFFF` | Foreground ink on all 6 solid accent & status fills (`5.9:1–7.1:1`) |
| Live Dictation | `accent.record` | `#B82B14` | Signal Vermilion: active mic fill w/ `#FFFFFF` (`6.2:1`), live badge/text on `#EAE8E1` (`5.0:1`) |
| Command Trigger | `accent.command` | `#0F5EC7` | Command Cobalt: `CMD` fill w/ `#FFFFFF` (`6.1:1`), badge/frame on `#EAE8E1` (`5.0:1`) |
| Translation Output | `accent.translate` | `#0B6E66` | Bridge Teal: target chip w/ `#FFFFFF` (`6.1:1`), preview accent on `#EAE8E1` (`5.0:1`) |
| Warning / Processing | `status.warning` | `#92400E` | Studio Amber: fill w/ `#FFFFFF` (`7.1:1`), text/icon on `#EAE8E1` (`5.8:1`) and on `bg.tint.warning` `#FEF3C7` (`6.4:1`) |
| Error | `status.error` | `#B91C1C` | Error fill w/ `#FFFFFF` (`6.5:1`), text/icon on `#EAE8E1` (`5.3:1`) and on `bg.tint.error` `#FEE2E2` (`5.3:1`) |
| Ready / Installed | `status.success` | `#157347` | Installed fill w/ `#FFFFFF` (`5.9:1`), text/icon on `#EAE8E1` (`4.8:1`) and on `bg.tint.success` `#DCFCE7` (`5.4:1`) |

#### Dark Mode — *Graphite & Phosphor*
| Role | Token | Hex | Actual Surface Pairings & Verified Contrast |
| :--- | :--- | :--- | :--- |
| Canvas Background | `bg.canvas` | `#141413` | App window background, mobile keyboard well |
| Elevated Surface | `bg.surface` | `#20201E` | Mobile keycaps, cards, desktop floating overlay pill |
| Active / Hover Surface | `bg.active` | `#2C2C29` | Pressed keycap, hovered list/settings row |
| Recessed Tray | `bg.recessed` | `#0D0D0C` | Live preview strip, search inputs, segmented track |
| Warning Surface Tint | `bg.tint.warning` | `#2B2111` | Dark amber surface for processing, missing-pack, and refused-erase banners |
| Error Surface Tint | `bg.tint.error` | `#2D1618` | Dark crimson surface for mic-blocked, storage, and error banners |
| Success Surface Tint | `bg.tint.success` | `#112920` | Dark forest surface for permission-granted and installed chips |
| Disabled Surface | `bg.disabled` | `#1A1A18` | Unavailable options and locked password mic pad |
| Subtle Divider | `border.subtle` | `#302F2C` | Decorative non-interactive hairlines & dual-row track divider only |
| Control Border | `border.control` | `#7A776E` | Keycap & control borders (`3.6:1` on `bg.surface` `#20201E`, `3.1:1` on `bg.active` `#2C2C29`, `4.1:1` on `#141413`) |
| Disabled Border | `border.disabled` | `#3A3935` | Non-interactive disabled control outline (WCAG-exempt) |
| Focus Ring | `border.focus` | `#5CA3FF` | `2 px` solid ring at `2 px` outer offset (`7.1:1` on `#141413`, `6.3:1` on `#20201E`, `5.4:1` on `#2C2C29`) |
| Keycap Bottom Bevel | `bevel.keycap` | `#080807` | `0 1px 0 0` crisp bottom lip on resting mobile keycaps & tactile buttons |
| Primary Text | `text.primary` | `#F5F4F0` | Confirmed text & key legends (`14.8:1` on `#20201E`, `16.7:1` on `#141413`, `17.7:1` on `#0D0D0C`, `14.0:1–15.4:1` on dark status tints) |
| Secondary Text | `text.secondary` | `#ABA89F` | Metadata, timestamps (`6.9:1` on `#20201E`, `7.8:1` on `#141413`, `8.2:1` on `#0D0D0C`) |
| Tentative Text | `text.tentative` | `#B8B5AC` | Streaming unconfirmed words + dotted underline (`9.5:1` on `bg.recessed` `#0D0D0C`; `8.0:1` on `bg.surface` `#20201E`) |
| Disabled Text | `text.disabled` | `#6E6B63` | Muted label on unavailable controls (`3.3:1` on `bg.disabled` `#1A1A18`, `3.6:1` on `#141413`; WCAG-exempt) |
| On-Fill Text | `text.onFill` | `#141413` | Foreground dark ink on **all 6** solid accent & status fills (`6.0:1–11.0:1`) |
| Live Dictation | `accent.record` | `#FF5A3D` | Signal Vermilion Dark: solid fill w/ `text.onFill` `#141413` (`6.0:1`), icon/frame on `#20201E` (`5.3:1`) |
| Command Trigger | `accent.command` | `#5CA3FF` | Command Cobalt Dark: solid fill w/ `text.onFill` `#141413` (`7.1:1`), icon/frame on `#20201E` (`6.3:1`) |
| Translation Output | `accent.translate` | `#38D3C4` | Bridge Teal Dark: solid fill w/ `text.onFill` `#141413` (`9.9:1`), preview accent on `#0D0D0C` (`10.4:1`) and `#20201E` (`8.8:1`) |
| Warning / Processing | `status.warning` | `#FBBF24` | Studio Amber Dark: solid fill w/ `text.onFill` `#141413` (`11.0:1`), on `#20201E` (`9.8:1`), on `bg.tint.warning` `#2B2111` (`9.5:1`) |
| Error | `status.error` | `#F87171` | Error fill w/ `text.onFill` `#141413` (`6.7:1`), text/border on `#20201E` (`5.9:1`) and on `bg.tint.error` `#2D1618` (`6.1:1`) |
| Ready / Installed | `status.success` | `#34D399` | Installed fill w/ `text.onFill` `#141413` (`9.6:1`), text/icon on `#20201E` (`8.5:1`) and on `bg.tint.success` `#112920` (`8.0:1`) |

#### High Contrast Mode — *Light High Contrast & Dark High Contrast*
Selecting `High Contrast` in Settings (or automatically via OS `prefers-contrast: more` / Windows `forced-colors` fallback when Theme is `Follow System`) switches to a zero-shadow, `2 px`-border (`3 px` Command Capture) **WCAG AAA (`≥ 7.2:1`)** palette that follows the active Light or Dark polarity:

| Token | High Contrast Light (Hex & Verified Contrast) | High Contrast Dark (Hex & Verified Contrast) |
| :--- | :--- | :--- |
| `bg.canvas` / `bg.surface` | `#FFFFFF` / `#FFFFFF` (separated by `2 px` `#000000` borders) | `#000000` / `#000000` (separated by `2 px` `#FFFFFF` borders) |
| `bg.active` / `bg.recessed` | `#E5E5E5` / `#F2F2F2` | `#1C1C1C` / `#0A0A0A` |
| `bg.tint.warning` / `error` / `success` | `#FFF4CC` / `#FFE5E5` / `#E0F8EA` | `#1F1600` / `#24080A` / `#062115` |
| `bg.disabled` | `#EFEFEF` (paired w/ `2 px` **dashed** `border.disabled`) | `#121212` (paired w/ `2 px` **dashed** `border.disabled`) |
| `border.subtle` / `border.control` | `#000000` / `#000000` (`21.0:1` on `#FFFFFF`, `16.7:1` on `#E5E5E5`) | `#FFFFFF` / `#FFFFFF` (`21.0:1` on `#000000`, `17.0:1` on `#1C1C1C`) |
| `border.disabled` | `#767676` (`4.5:1` on `#FFFFFF`, `2 px` dashed) | `#8A8A8A` (`6.1:1` on `#000000`, `2 px` dashed) |
| `border.focus` | `#003380` (`11.8:1` on `#FFFFFF`, `2 px` solid at `2 px` offset) | `#FFEA00` (`17.5:1` on `#000000`, `13.8:1` on `#1C1C1C`, `2 px` solid at `2 px` offset) |
| `bevel.keycap` | `none` (`0 0 0 0`) | `none` (`0 0 0 0`) |
| `text.primary` | `#000000` (`21.0:1` on `#FFFFFF`) | `#FFFFFF` (`21.0:1` on `#000000`) |
| `text.secondary` | `#1F1F1F` (`16.6:1` on `#FFFFFF`, `14.7:1` on `#F2F2F2`) | `#E0E0E0` (`15.9:1` on `#000000`, `12.9:1` on `#1C1C1C`) |
| `text.tentative` | `#262626` (`13.5:1` on `#F2F2F2` + `2 px` dotted underline) | `#D6D6D6` (`14.5:1` on `#000000` + `2 px` dotted underline) |
| `text.disabled` | `#595959` (`6.1:1` on `#EFEFEF`) | `#9E9E9E` (`7.0:1` on `#121212`) |
| `text.onFill` | `#FFFFFF` (used on all 6 solid accent & status fills) | `#000000` (used on all 6 solid accent & status fills) |
| `accent.record` | `#9E1C08` (`8.0:1` w/ `#FFFFFF`, `7.2:1` on `#F2F2F2`) | `#FF8570` (`8.8:1` w/ `#000000`, `7.2:1` on `#1C1C1C`) |
| `accent.command` | `#00439C` (`9.2:1` w/ `#FFFFFF`, `8.2:1` on `#F2F2F2`) | `#85BCFF` (`10.6:1` w/ `#000000`, `8.6:1` on `#1C1C1C`) |
| `accent.translate` | `#005750` (`8.5:1` w/ `#FFFFFF`, `7.6:1` on `#F2F2F2`) | `#5CE6D8` (`13.8:1` w/ `#000000`, `11.2:1` on `#1C1C1C`) |
| `status.warning` | `#6E2E00` (`10.2:1` w/ `#FFFFFF`, `9.3:1` on `#FFF4CC`) | `#FFD24D` (`14.6:1` w/ `#000000`, `12.4:1` on `#1F1600`) |
| `status.error` | `#8F0E0E` (`9.4:1` w/ `#FFFFFF`, `7.9:1` on `#FFE5E5`) | `#FF9494` (`9.9:1` w/ `#000000`, `8.9:1` on `#24080A`) |
| `status.success` | `#0B5733` (`8.7:1` w/ `#FFFFFF`, `7.8:1` on `#E0F8EA`) | `#5CE8A8` (`13.6:1` w/ `#000000`, `11.0:1` on `#062115`) |

* **Theme Modes**: `Follow System` (default — honors OS light/dark and OS high-contrast preferences), `Light (Chalk)`, `Dark (Graphite)`, `High Contrast Light`, and `High Contrast Dark` (exposed in Settings as `High Contrast`, following system/selected polarity).

### 3.2 Typography (100% Open-Source, Five-Script Tuned)

* **Primary UI & Latin Script (English, Spanish)**: **IBM Plex Sans** (SIL Open Font License). High legibility at compact overlay sizes, crisp punctuation, complete Spanish diacritics (`á é í ó ú ü ñ ¿ ¡`), and unmistakable `I / l / 1`.
* **Technical Badges & Hotkeys**: **IBM Plex Mono** (SIL OFL) in SemiBold (`600`). Used for ISO language chips (`EN`, `BN`, `ES`, `ZH`, `YUE`), hotkey caps (`Ctrl+Shift+Space`, `⌥Space`), file sizes (`128 MB`), and durations (`0:14`).
* **Bundled / Referenced Script Fonts & Selection Rule (SIL OFL)**:
  * **Bengali (`বাংলা`)**: **Noto Sans Bengali**. Whenever Bengali appears in a preview strip, picker, or history card, preview/body line-height uses the **`1.60`** Bengali multiplier (`lineHeight.bengali`, vs. `1.45` for Latin and CJK) with `3 px` (`space.0_75`) top/bottom vertical safety padding so ascending/descending vowel signs (*ikar*, *ukar*, *reph*, *chandrabindu*) never clip—including at Large (`18 sp/pt`) preview size.
  * **Mandarin (`简体中文` / `繁體中文`)**: **Noto Sans SC** for Simplified Mandarin (`zh-Hans`). When Traditional Mandarin (`zh-Hant`) is active, TalkType uses **Noto Sans HK** when the system locale is `zh-HK` and **Noto Sans TC** for `zh-TW` and all other locales. Rendered at Regular `400` / Medium `500` (never Bold `700` below `16 px`, preventing dense stroke merging).
  * **Cantonese (`粵語`)**: Always defaults to **Noto Sans HK** (Traditional Hong Kong glyphs supporting colloquial Cantonese characters such as `嘅`, `喺`, `唔`, `咁`, `咗`, `嚟`, `咩`; falls back to **Noto Sans SC** only if the user explicitly selects Simplified Cantonese output in Settings).
* **Deterministic Fallback Font Stacks**:
  * `font.sans` *(Base UI & Latin/mixed)*: `"IBM Plex Sans", "Noto Sans Bengali", "Noto Sans SC", "Noto Sans TC", "Noto Sans HK", system-ui, -apple-system, "Segoe UI", sans-serif`
  * `font.sans.bn` *(Bengali track)*: `"IBM Plex Sans", "Noto Sans Bengali", sans-serif`
  * `font.sans.zhHans` *(Simplified Chinese track)*: `"IBM Plex Sans", "Noto Sans SC", sans-serif`
  * `font.sans.zhHantTW` *(Traditional Mandarin, non-HK)*: `"IBM Plex Sans", "Noto Sans TC", "Noto Sans HK", sans-serif`
  * `font.sans.zhHantHK` *(Cantonese & `zh-HK` Traditional Mandarin)*: `"IBM Plex Sans", "Noto Sans HK", "Noto Sans TC", sans-serif`
  * `font.mono` *(Badges, hotkeys, sizes, durations)*: `"IBM Plex Mono", ui-monospace, "Cascadia Mono", "Source Code Pro", monospace`

#### Line-Height & Letter-Spacing Rules
* **Single Authoritative Line-Height Rule**: The exact integer pixel line-heights in the Type Scale table below are authoritative. Unitless script multipliers—**`lineHeight.latin = 1.45`**, **`lineHeight.cjk = 1.45`** (Mandarin & Cantonese), and **`lineHeight.bengali = 1.60`**, rounded to the nearest even pixel (`2 px` grid)—govern **`Overlay & Preview`** (`Compact 14`, `Default 15`, `Large 18`) and **`Body / Control`** (`15`), including under dynamic OS text scaling up to `200%`. Fixed UI chrome and heading styles (`Badge Mono`, `Caption`, `Section Header`, `Onboarding Title`) use their dedicated fixed pixel line-heights.
* **Letter-Spacing (`tracking.*`) Rule**: Non-Latin scripts (`বাংলা`, `简体中文`, `繁體中文`, `粵語`) always enforce **`0em`** tracking so Bengali headline *matra* strokes never separate.

#### Cross-Platform Type Scale (`px` / `dp` / `sp`)
| Style | Size | Line-Height (Latin & CJK / Bengali) | Weight | Letter-Spacing (Latin / Non-Latin) | Usage |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `Badge Mono` | `11` | `14` *(fixed)* | `600` Mono | `+0.04em` (`tracking.badge`) / `0em` | Language code chips (`EN → ES`), hotkey tags, status pills |
| `Caption` | `12` | `16` *(fixed)* | `400`–`500` | `+0.01em` (`tracking.caption`) / `0em` | Timestamps, model MB counts, secondary hints |
| `Overlay & Preview — Compact` | `14` | `20` / `22` *(BN)* | `400`–`500` | `0em` (`tracking.body`) / `0em` | Compact live speech & translation preview |
| `Overlay & Preview — Default` | `15` | `22` / `24` *(BN)* | `400`–`500` | `0em` (`tracking.body`) / `0em` | Default live speech & translation preview |
| `Overlay & Preview — Large` | `18` | `26` / `28` *(BN)* | `400`–`500` | `0em` (`tracking.body`) / `0em` | Large accessibility live speech & translation preview |
| `Body / Control` | `15` | `22` / `24` *(BN)* | `400` / `600` | `0em` (`tracking.body`) / `0em` | Settings rows, history entries, custom words, buttons |
| `Section Header` | `18` | `24` *(fixed)* | `600` | `-0.01em` (`tracking.heading`) / `0em` | Companion app card headers, modal titles |
| `Onboarding Title` | `24` | `30` *(fixed)* | `600` | `-0.02em` (`tracking.display`) / `0em` | First-run step headings & hero wordmark |

### 3.3 Iconography

* **Icon Set**: **Phosphor Icons** (MIT License) — `Regular` (`1.5–2 px` stroke) for neutral controls; `Fill` for active/latched states.
* **Sizing Grid**: `16 px` inside compact desktop pill & badges; `20 px` inside companion app & keyboard bars; `24 px` for primary mobile `Mic` and `HOLD CMD` pads.
* **Strict System Next-Keyboard Disambiguation**:
  * On iOS, iPadOS, and Android, user muscle memory reserves the **Globe (`🌐`)** / **Switch-IME (`⌨`)** icon strictly for **switching to another OS keyboard**.
  * TalkType's Language & Mode switcher **never uses a globe icon**; it always uses explicit text/script chips (`🎙 EN ▾` or `🎙 BN → ⌨ EN ▾`).
  * On iOS/iPadOS, TalkType queries the system's input-mode switch flag: on Face ID iPhones where iOS already draws the system Globe bar beneath the keyboard, TalkType omits any duplicate Globe key; on Touch ID iPhones and iPads where the keyboard is responsible for the key, TalkType places the standard Globe key in the bottom-left corner wired directly to system next-keyboard behavior (tap to switch, hold for OS keyboard menu).
* **Custom Semantic Glyphs** (matching Phosphor's geometry):
  1. **TalkType Keycap Mark (`[▮▮▍]`)**: App icon, desktop System Tray / Menu Bar indicator, and companion app header mark.
  2. **Segmented VU Bars**: 5 vertical bars (desktop pill) or 9 vertical bars (mobile console).
  3. **Translation Bridge (`🎙 → ⌨`)**: Source mic leading via directional arrow to target keyboard output.
  4. **Command Trigger (`⚡`)**: Bold keycap badge distinct from the microphone silhouette.
  5. **Erase Confirmation (`⌫`)**: Rewind-backspace badge shown only after a verified erase.
  6. **On-Device Shield**: Local microchip checkmark.

### 3.4 Motion & Haptics

* **CPU-Conscious Motion Budget**:
  * **Continuous & Spatial Animations** (VU meter bars, cold-load spinner, popover/toast/overlay entrance & exit, keycap press displacement) animate **only `transform` and `opacity`**—never layout geometry (`width`, `height`, `top`, `left`, `margin`) and never blur shaders (`backdrop-filter`, `box-shadow` blur radius).
  * **Discrete Single-Control State Snaps (`≤ 120 ms`)** are **explicitly allowed** to transition flat `color`, `background-color`, and `border-color` on the active pill/button. State `border-width` changes (`1 px` ↔ `1.5 px` ↔ `2 px`) render via non-reflowing inner inset rings or `0 ms` instant width switches inside a fixed outer box so controls never jitter by `0.5–1 px`.
  * **VU Level Meter Cadence**: Driven directly by audio frame amplitude batches at **`15–30 Hz`** (discrete frame updates via `transform: scaleY()`, zero CSS transition interpolation between frames), verified on the 4 GB phone and 8 GB CPU laptop test matrix so visual updates never starve recognition threads.
* **Easing Curves**:
  * `easing.snap` = `cubic-bezier(0.2, 0, 0, 1)` — crisp mechanical ease-out for state switches, layer flips, and surface entrances.
  * `easing.exit` = `cubic-bezier(0.4, 0, 1, 1)` — quick clean dismissal for overlay hide, toasts, and popovers.
  * `easing.linear` = `cubic-bezier(0, 0, 1, 1)` — continuous cold-load spinner rotation.
* **Named Transitions**:
  | Transition | Duration | Easing | Animated Properties |
  | :--- | :--- | :--- | :--- |
  | *Keycap Press / Release* | `60 ms` | `cubic-bezier(0.2, 0, 0, 1)` | `transform` (`translateY(1px)`), `background-color` (`bg.active`) |
  | *Mode State Transition* (Idle ↔ Listening ↔ Command) | `90 ms` | `cubic-bezier(0.2, 0, 0, 1)` | `background-color`, `border-color`, `color` (border width snaps without layout shift) |
  | *Tentative → Final Word Lock-in* | `120 ms` | `cubic-bezier(0.2, 0, 0, 1)` | Underline `opacity` (`1 → 0`) + text `color` (`text.tentative → text.primary`) |
  | *Keyboard Layer Flip* (`[ABC]` ↔ `[🎙 Voice]`) | `120 ms` | `cubic-bezier(0.2, 0, 0, 1)` | `opacity` (`0 → 1`) + `transform` (`translateY(4px → 0)`) |
  | *Desktop Overlay Appear* | `120 ms` | `cubic-bezier(0.2, 0, 0, 1)` | `opacity` (`0 → 1`) + `transform` (`translateY(4px → 0)`) |
  | *Desktop Overlay Idle Hide* (after `1200 ms` idle delay) | `180 ms` | `cubic-bezier(0.4, 0, 1, 1)` | `opacity` (`1 → 0`) + `transform` (`translateY(0 → 4px)`) |
  | *Popover / Modal / Picker Enter* | `140 ms` | `cubic-bezier(0.2, 0, 0, 1)` | `opacity` (`0 → 1`) + `transform` (`scale(0.98 → 1)`) |
  | *Popover / Modal / Picker Exit* | `100 ms` | `cubic-bezier(0.4, 0, 1, 1)` | `opacity` (`1 → 0`) |
  | *Verified Erase / Refusal Toast Enter & Exit* | `160 ms` in / `120 ms` out | `cubic-bezier(0.2, 0, 0, 1)` in / `cubic-bezier(0.4, 0, 1, 1)` out | `opacity` + `transform` (`translateY(4px ↔ 0)`); holds visible `2500 ms` |
  | *Cold-Load / Processing Spinner* | `900 ms` loop | `cubic-bezier(0, 0, 1, 1)` | `transform` (`rotate(0deg → 360deg)`) |
* **Haptics & Sound Restraint**:
  * **Mobile Haptics**: Light tick on dictation start/stop; distinct double-tick on `CMD` activation or confirmed erase (configurable off in Settings).
  * **Silent by Default While Mic Is Open**: Loudspeaker audio chimes are **off by default** on all platforms so an open microphone never captures the app's own speaker output.
* **Reduced Motion**: Respects OS `Reduce Motion` (`prefers-reduced-motion: reduce`)—sets all transition durations to **`0 ms`** and simplifies the 5/9-bar VU meter and spinner to static 2-state indicators ("Quiet" vs. "Speech Detected").

### 3.5 Layout Scales: Spacing, Radii, Borders & Elevation

#### Base Spacing Scale (`px` / `dp` / `pt`)
| Token | Value | Primary Component Usage |
| :--- | :--- | :--- |
| `space.0` | `0` | Flush edges |
| `space.0_5` | `2` | Focus-ring outer offset (`focusRing.offset`), chip vertical padding, mobile console bar top/bottom inset |
| `space.0_75` | `3` | Bengali preview strip top/bottom matra safety padding |
| `space.1` | `4` | Tight inline icon-to-text gap, minimum horizontal keycap gutter on `320` narrow/floating keyboards |
| `space.1_5` | `6` | Standard mobile keyboard keycap & `HOLD CMD`–`Mic` dead-zone gutter, vertical gap between keyboard bars |
| `space.2` | `8` | Chip/badge horizontal padding, button vertical padding, compact overlay pill inner padding, tight stack gap |
| `space.3` | `12` | Button & input horizontal padding, settings row vertical padding, card internal element gap |
| `space.4` | `16` | Standard card padding, settings row horizontal padding, standard vertical stack gap |
| `space.5` | `20` | Modal & picker popover padding, mobile companion app screen horizontal padding |
| `space.6` | `24` | Desktop companion app pane padding, section stack gap, preview strip left-edge fade mask width |
| `space.8` | `32` | Onboarding hero vertical spacing, two-column layout gap |
| `space.12` | `48` | Desktop bottom-center floating overlay offset above OS dock/taskbar |

#### Corner Radius Scale (`px` / `dp` / `pt`)
| Token | Value | Assigned Surfaces |
| :--- | :--- | :--- |
| `radius.none` | `0` | Full-bleed mobile keyboard outer container & inline dividers |
| `radius.2xs` | `2` | Segmented VU meter bars, slim linear download/command progress tracks |
| `radius.xs` | `4` | TalkType `[▮▮▍]` logomark keycap, inline monospaced hotkey caps (`Ctrl`), ISO code badges |
| `radius.sm` | `6` | **Mobile keycaps** (Voice Console edit keys & Basic Typing `[ABC]` keys), **chips** / filter pills / status tags |
| `radius.md` | `8` | **Buttons**, **text inputs / search bars**, dropdowns, primary mobile `Mic` & `HOLD CMD` console pads |
| `radius.lg` | `12` | **Cards** (model packs, history entries, rescue banners), inline Language & Mode Picker popovers |
| `radius.xl` | `16` | **Modals / dialogs**, **Expanded Dual-Row Desktop Overlay Pill** (`76 px` tall) |
| `radius.pill` | `9999` | **Compact Single-Row Desktop Overlay Pill** (`44 px` tall), segmented mode toggle capsules |

#### State Border Widths, Focus Ring & Elevation
* **State Border Widths (`borderWidth.*`)**:
  * `borderWidth.default` = **`1 px` solid** (`border.control` on interactive controls/keycaps/idle overlay; `border.subtle` on passive card dividers).
  * `borderWidth.listening` = **`1.5 px` solid** (`accent.record`) — Active Speech-to-Text dictation.
  * `borderWidth.translating` = **`1.5 px` solid** (`accent.translate` outer pill/preview frame, with `1 px` `border.subtle` inner divider between source and target tracks) — Active Speak & Translate dictation.
  * `borderWidth.warning` = **`1.5 px` solid** (`status.warning`) — Processing / Cold-Loading, Erase Refused, iOS Session Inactive/Expired/Interrupted, Blocked/Unsupported Setup banners, and Offline Pack Missing cards.
  * `borderWidth.error` = **`1.5 px` solid** (`status.error`) — Mic/Storage/Memory Error and Undelivered Text Rescue alerts.
  * `borderWidth.command` = **`2 px` solid** (`accent.command`) — Command Capture Active (`CMD` held or `"Hey TalkType"` window), providing clear perimeter thickness escalation over `1.5 px` listening/warning states.
  * `borderWidth.highContrast` = **`2 px` solid** across all controls, cards, and active states in High Contrast themes (**`3 px` solid** for Command Capture Active; **`2 px` dashed** for Disabled controls).
* **Focus Ring**: **`2 px` solid `border.focus`** (`borderWidth.focus = 2 px`) at a **`2 px` outer offset** (`focusRing.offset = 2 px`).
* **Bevel & Elevation (`elevation.*`)**:
  * *Mobile Keycaps & Tactile Buttons (`elevation.keycap`)*: Crisp `0 1px 0 0` bottom lip in `bevel.keycap` (`#B8B4A8` Light / `#080807` Dark / `none` High Contrast), zero blur radius; collapses to `0 0 0 0` with `translateY(1px)` while pressed.
  * *Cards (`elevation.card`)*: `none` (defined strictly by `1 px` border against `bg.canvas`).
  * *Floating Surfaces (`elevation.floating` — Desktop Overlay Pills, Picker Popovers, Modals)*: `0 4px 12px rgba(23, 23, 21, 0.12)` in Light Mode, `0 4px 12px rgba(0, 0, 0, 0.48)` in Dark Mode, and `none` in High Contrast.

---

## 4. Screens & Surfaces per Platform

### 4.1 Mobile System Keyboard (Android, iOS, iPadOS)

TalkType ships as a **voice-first keyboard with a built-in basic typing fallback layer** (`[ABC]`), ensuring users can type characters, numbers, and punctuation at any time—including on Android password fields and on iOS/iPadOS even when `Allow Full Access` is turned off.

#### Touch Target & Narrow/Floating Layout Rules
Every interactive control on the mobile keyboard enforces **`≥ 48 × 48 dp` on Android** and **`≥ 44 × 44 pt` on iOS/iPadOS**, verified across narrow phones (`320–360 dp`), floating iPad keyboards (`320 pt` wide), Bengali `1.60` line-height, and Large (`18 sp/pt`) preview text:

#### Layer 1: Voice Console (Default in Normal Text Fields)

```text
Android Phone Portrait (~244–264 dp total height; all touch targets ≥ 48×48 dp, 9 VU bars):
┌──────────────────────────────────────────────────────────────────┐
│ [🎙 বাংলা → ⌨ EN ▾]      [ ⇄ ]                 [ ⚙ ]    [ ⌨ ]   │ ← Bar 1: Mode & Utility (48dp)
├──────────────────────────────────────────────────────────────────┤
│ 🎙 কালকে সকালে আমাদের মিটিং আছে...                               │ ← Bar 2: Preview Strip
│ ⌨ Draft: We have a meeting tomorrow morning                      │   (60dp 1-track / 72–80dp 2-track)
├──────────────────────────────────────────────────────────────────┤
│  ┌──────────────────┐   ┌─────────────────────────────────────┐  │
│  │   ⚡ HOLD CMD    │   │   ● ▮▮▮▮▮▮▯▯▯   LISTENING           │  │ ← Bar 3: Voice Console (60dp;
│  │  Voice Command   │   │          Tap to Stop                │  │   pads 56dp tall, 6dp gutter)
│  └──────────────────┘   └─────────────────────────────────────┘  │
│  [  ABC  ]   [ . , ? ]   [       Space       ]   [  ⌫  ]  [ ⏎ ] │ ← Bar 4: Edit & Keys (48dp)
└──────────────────────────────────────────────────────────────────┘

iOS / iPadOS Phone & Floating Portrait (~228–248 pt; all touch targets ≥ 44×44 pt, 9 VU bars):
┌──────────────────────────────────────────────────────────────────┐
│ [🎙 Español → ⌨ EN ▾]    [ ⇄ ]                [● Session Ready]  │ ← Bar 1: Mode & Session (44pt)
├──────────────────────────────────────────────────────────────────┤
│ 🎙 Necesito cambiar la reunión a las cuatro...                    │ ← Bar 2: Preview Strip
│ ⌨ Draft: I need to move the meeting to four                      │   (56pt 1-track / 68–78pt 2-track)
├──────────────────────────────────────────────────────────────────┤
│  ┌──────────────────┐   ┌─────────────────────────────────────┐  │
│  │   ⚡ HOLD CMD    │   │   ● ▮▮▮▮▮▮▯▯▯   LISTENING           │  │ ← Bar 3: Voice Console (56pt;
│  │  Voice Command   │   │          Tap to Stop                │  │   pads 52pt tall, 6pt gutter)
│  └──────────────────┘   └─────────────────────────────────────┘  │
│  [🌐*] [ ABC ]  [.,?]   [      Space      ]    [  ⌫  ]   [ ⏎ ]  │ ← Bar 4: Edit & Keys (44pt)
└──────────────────────────────────────────────────────────────────┘
  (*[🌐] rendered only when iOS requires an in-keyboard globe key; omitted on Face ID devices)
```

* **Pad Heights, Gutters & Narrow (`320 dp` / `320 pt`) Fit**:
  * **Console Pad Heights & Gutters**: On Android, Bar 3 (`60 dp`) houses **`56 dp`-tall** `HOLD CMD` and `Mic` pads (`2 dp` top/bottom inset) separated by a **`6 dp` dead-zone gutter** (`6 dp` vertical gutter between bars; `4 dp` minimum horizontal key gutter on `320 dp`-wide screens). On iOS/iPadOS, Bar 3 (`56 pt`) houses **`52 pt`-tall** `HOLD CMD` and `Mic` pads (`2 pt` top/bottom inset) separated by a **`6 pt` dead-zone gutter** (`6 pt` vertical gutter between bars; `4 pt` minimum horizontal key gutter on `320 pt` narrow/floating keyboards). Both platforms display the **9-segment** live VU meter inside the `Mic` pad.
  * Bar 1 combines source and target into a single compact `[🎙 BN → ⌨ EN ▾]` button (`≥ 48 dp` / `44 pt` tall) rather than two wide separate dropdowns, preventing Bengali/Chinese label truncation.
  * Bar 4 consolidates quick punctuation into a single `[ . , ? ]` key (`≥ 48 × 48 dp` / `44 × 44 pt`: tap inserts `.` or `。`/`।` matching target script; long-press opens a large thumb strip for `, ? ! ¿ ¡ ؛`), keeping all 5–6 bottom keys at or above `48 × 48 dp` (Android) / `44 × 44 pt` (iOS) even at `320` width.
  * When **Large (`18 sp/pt`)** preview text and **Bengali (`1.60` line-height, `28 sp` track height)** are active simultaneously, Bar 2 expands to `80 dp` (`78 pt`) so top and bottom vowel matras never clip.
* **Bar 1 Platform Differences (No Companion-App Launch Link on iOS)**:
  * **Android**: Includes `[⚙]` (`48 × 48 dp`) to open the TalkType companion app and `[⌨]` (`48 × 48 dp`) to switch back to the user's previous IME.
  * **iOS & iPadOS**: Because Apple prohibits keyboard extensions from launching other apps (including TalkType itself), **there is no `[⚙]` launch button in the iOS keyboard**. Instead, Bar 1 shows a non-launching **`[● Session Ready]`** (or expired/inactive) status pill; tapping it expands inline manual instructions right inside Bar 2/3 without attempting a prohibited app launch.

#### Layer 2: Basic Typing Fallback (`[ABC]` & Numeric/Phone Pad)
* **Letter-key size (decided 2026-12-12):** ten QWERTY keys cannot each be 48 dp wide on a 360 dp phone. Letter keys are **48 dp / 44 pt tall**, and their touch area extends across the gutters to fill the row (about 36 dp visible width). Every non-letter key keeps the full `≥ 48 × 48 dp` / `44 × 44 pt`.
* Tapping **`[ABC]`** flips the keyboard area in place to a clean, branded **Basic Typing Layer**:
  * Standard Latin `QWERTY` character keys, `Shift`, `[123]` numbers & symbols toggle (`#+=`), script-aware punctuation, `Space`, `Backspace` (tap/hold), context-aware `Return` (`Search / Send / Go / Done`), system Next-Keyboard (`[🌐]`/`[⌨]`), and a **`[🎙 Voice]`** key to flip back to the Voice Console.
  * **Works on iOS with `Allow Full Access` Off**: Users can type letters, numbers, and punctuation immediately after enabling the TalkType keyboard even if `Allow Full Access` is disabled. Tapping `[🎙 Voice]` while Full Access is off shows a clear inline banner: *"Voice dictation requires Full Access so this keyboard can communicate with TalkType on your device. Basic typing works without it."*
  * **Phone-Pad & Numeric Fields**: When the focused field requests a telephone or number pad, TalkType automatically opens to a large `3×4` numeric/phone keypad (`0–9`, `+`, `*`, `#`, `⌫`, `⏎`, each `≥ 48 dp` / `44 pt`).
  * *(Note: v1's built-in typing fallback covers Latin QWERTY, numbers, and punctuation; users needing manual Bengali or Chinese Pinyin/Jyutping typing tap `[🌐]`/`[⌨]` to switch to their dedicated script keyboard.)*

#### Mobile Security, iOS Manual Session Flow & Form Factors
* **Password & Secure Fields**:
  * **Android**: Across all password/PIN input types, TalkType **completely disables the microphone**, suppresses history logging, and **automatically displays the Basic Typing Layer** with a top lock notice (`"Password field — Microphone disabled"`) and 1-tap `[⌨]` switch-keyboard key.
  * **iOS & iPadOS**: iOS automatically replaces third-party keyboards with the built-in system keyboard in password fields and in apps (such as banking apps) that opt out of third-party keyboards (explained upfront during Onboarding §4.8).
* **iOS & iPadOS Manual Host-App Voice Session Flow**:
  * Because iOS forbids microphone access and large offline models inside a keyboard extension—and forbids automatic app bounce-backs—voice capture runs in the **TalkType app** on the device:
    1. **Starting a Session**: When no session is running, the keyboard's Voice Console shows a calm instruction card: **`"Open TalkType → Tap 'Start Voice Session', then switch back here"`** alongside `[ABC Type Instead]`.
    2. **Active Standby & Dictating**: Once the user starts the session in TalkType and switches back (via the iOS app switcher / top-left breadcrumb / Home bar swipe), the keyboard shows `[● Session Ready]` and `Tap to Speak`. Tapping Mic starts/stops dictation and `HOLD CMD` triggers voice commands instantly.
    3. **Stopping & the iOS System Mic Indicator**: While a TalkType voice session stays ready in the background, iOS shows its system orange microphone indicator. Both the keyboard's `[● Session Ready]` info sheet and the TalkType app explain clearly: audio is processed only in memory when you dictate (never saved), and to **turn off the iOS orange mic indicator immediately**, open **TalkType → tap `Stop Session`** (otherwise the session closes automatically after the user's **Session Idle Timeout**, default `5 minutes`).
    4. **Distinct Session States**:
       * *Expired*: `"Voice session timed out (5m idle) — Open TalkType to start a new session"`
       * *Interrupted* (phone call, Siri, alarm, or background memory pressure): `"Voice session interrupted — Open TalkType to resume"`
       * *Document Changed Mid-Dictation*: Any pending tentative/edit operation from the previous text field is discarded cleanly so stray text never lands in a newly focused field.
* **Phone Landscape**: Condenses into two `48 dp` (`44 pt` iOS) control rows plus a single-line preview bar (`~144–152 dp` total), preserving full `48 dp` / `44 pt` touch targets.
* **iPadOS Form Factors**:
  1. *Docked Full-Width*: Centered Voice Console (`HOLD CMD` left, `Mic` + VU center, edit/cursor cluster right) + instant `[ABC]` full-size QWERTY toggle.
  2. *Floating Keyboard (`~320 pt`)*: Uses the compact narrow-width layout above with all targets `≥ 44 × 44 pt`.
  3. *Hardware Keyboard Attached*: Slim `52 pt` bottom bar showing `[🎙 LANG → ⌨ LANG ▾]`, live preview strip, `[⚡ HOLD CMD]`, `[● Mic]`, and session status pill.

---

### 4.2 Desktop Dictation Overlay, Input-Method Preview & System Tray (Linux, Windows, macOS)

On desktop, dictation is triggered system-wide via a global shortcut (`Ctrl+Shift+Space` default on Windows/Linux; `⌥Space` default on macOS) while typing into the focused application.

#### Positioning & Platform Presentation Rules (v1)
* **Fixed Bottom-Center Overlay Pill (Windows, macOS, Linux X11 & wlroots)**:
  * Anchored at a **fixed bottom-center position** on the active monitor (`48 px` above the taskbar/dock) in v1. *(Caret-following and draggable custom coordinates are deferred past v1 to guarantee predictable, flicker-free window behavior).*
  * **Non-Activating Focus Preservation**: Configured as an always-on-top, non-activating utility window. Every interactive overlay control (`Stop`, `HOLD CMD` press-and-hold button, `Swap ⇄`, `Undo`, `Copy Text`) is verified per platform to keep keyboard focus in the user's target editor—giving desktop users a visible hold-to-command button alongside the keyboard command chord; actions that must open the main TalkType window (`Fix Setup ↗`, `Download Pack ↗`) carry an explicit `↗` indicator.
* **GNOME Wayland & Linux Input-Method Route (IBus / Fcitx5)**:
  * Because GNOME Wayland blocks client windows from positioning an always-on-top overlay above other apps, TalkType uses the active **Input Method's inline preedit** (at the text cursor) for streaming tentative speech and the **Input Method's auxiliary popup** (near the cursor) for the Translation Original-Speech preview, `⚡ COMMAND` state, and erase/refusal notices.
  * **Where Users Reach `Copy` & `Input Setup` Without an Overlay**: Whenever an interactive floating overlay is unavailable (such as on GNOME Wayland), users reach **undelivered-text recovery (`Copy`)** and **Input Method / Shortcut Setup** from two always-available places:
    1. **System Tray / Top-Bar AppIndicator Menu**: Displays `⚠ Copy Undelivered Text (Opens TalkType)` and `Input Method & Shortcut Setup…` at the top of the menu whenever attention is needed. *(Because GNOME Wayland blocks background apps from writing directly to the clipboard, selecting the rescue item brings TalkType forward and copies/highlights the preserved text in one click).*
    2. **TalkType Companion Window (`Home` Rescue Banner & `History`)**: Displays a prominent Studio Amber rescue card at the top of `Home` with `[Copy Text]` and `[Fix Input Setup]`.
* **System Tray / macOS Menu Bar / Linux AppIndicator**: Always present while TalkType is running, using the `[▮▮▍]` keycap mark:
  * Monochrome outline `[▮▮▍]` = Idle / Ready
  * Solid Vermilion `[▮▮▍]` + live dot = Actively Dictating
  * Solid Cobalt badge = Command Mode Active
  * Amber warning dot = Undelivered Text Saved, Missing Model, or Input Setup Needed

#### Compact Overlay Pill — Speech-to-Text Mode (`380–460 px × 44 px`)

```text
┌────────────────────────────────────────────────────────────┐
│ ● ▮▮▮▯▯ [EN ▾]  …send the draft tomorrow_     [⚡CMD] [■]  │
└────────────────────────────────────────────────────────────┘
  ▲   ▲     ▲               ▲                      ▲     ▲
State VU  Lang     Streaming tail preview       Cmd key Stop
dot       chip     (tentative underlined)       status  (Hotkey)
```

#### Expanded Dual-Row Pill — Translation Mode (`460–540 px × 76 px`)

```text
┌──────────────────────────────────────────────────────────────────┐
│ 🎙 [BN ▾]  কালকে সকালে আমাদের মিটিং আছে...                        │ ← Original Speech (Preview only)
├──────────────────────────────────────────────────────────────────┤
│ ⌨ [EN ▾]  Draft: We have a meeting tomorrow morning  [⇄] [⚡] [■] │ ← Draft in preview; final typed
└──────────────────────────────────────────────────────────────────┘
```

* **Idle Visibility**: After stopping dictation, waits `1.2 s` (`1200 ms`) and fades out over `180 ms` (`cubic-bezier(0.4, 0, 1, 1)`) by default (leaving the Tray/Menu Bar icon), with an optional *"Show mini mic button at bottom-center when idle"* toggle in Settings on platforms that support the floating overlay.

---

### 4.3 Companion App Shell & Settings (All 5 Platforms)

Opening **TalkType** directly (or via `Open TalkType` in the Desktop Tray / `[⚙]` on the Android Keyboard / home-screen icon on iOS) opens the shared branded companion window anchored by `TalkType▍` and an `On-Device · Offline Ready` status badge.

#### Shared Navigation Structure
* **Desktop & Tablet Landscape**: Left vertical navigation rail (`216 px`) + main content pane (`max-width 760 px`).
* **Phone Portrait**: Bottom 5-tab bar (`≥ 48 dp` / `44 pt` targets) with icon + 1-word label.
* **Five Top-Level Destinations**:
  1. **Home (Session, Rescue & Test Sandbox)**:
     * *Undelivered Text Rescue Banner* *(shown whenever a target window rejected input)*: Preserves the text with a 1-click **`[Copy Text]`** button.
     * *Platform Readiness / iOS Voice Session Card*: On iOS/iPadOS, hosts the primary **`[Start Offline Voice Session]`** / **`[Stop Session]`** control and session timer explanation; on Linux Wayland/macOS/Windows, surfaces an upfront **`[Complete Input Setup]`** card if input method, shortcut, or accessibility setup is incomplete for the current desktop environment.
     * *Active Language & Mode Card* + built-in **"Test Sandbox" text box** for practicing dictation, translation, and `"Hey TalkType"` / `CMD` commands safely.
  2. **Models** — Offline speech and translation packs, `.ttpack` local import, and storage.
  3. **History** — Searchable local dictation log with delivery status.
  4. **Words** — Custom vocabulary list.
  5. **Settings** — Triggers, hotkeys, scripts, formatting, compatibility, privacy, appearance, licences.

#### Settings Organization
1. **Triggers & Voice Commands**
   * *Start/Stop Dictation Shortcut (Desktop)*: Defaults to **`Ctrl+Shift+Space`** on Windows & Linux and **`Option+Space` (`⌥Space`)** on macOS *(avoiding `Alt+Space`, which Windows reserves for the system window menu)*. Includes **live conflict detection** upon binding, 1-click remapping, compositor-portal shortcut binding on Wayland, and mode selector (*Press to Toggle* vs. *Hold to Dictate*).
   * *Hold-to-Command Key (Desktop)*: Defaults to **Hold `Right Ctrl`** (Windows/Linux where key-hold is supported) and **Hold `Right Option` (`Right ⌥`)** (macOS), with conflict/capability feedback if a Wayland compositor only supports toggle shortcuts.
   * *Spoken Wake Phrase (`"Hey TalkType"`)*: Single v1 wake phrase evaluated across speakers of all 5 languages. Includes **On / Off** toggle (On by default), **Wake Sensitivity** (`Low / Balanced [default] / High`), live **"Test 'Hey TalkType'"** indicator, and localized **Voice Command Reference Sheet**.
2. **Languages, Scripts & Timing**
   * *Favourite Quick-Switch Pairs*: Pin up to 3 language/mode favourites for 1-tap switching.
   * *Chinese Script Output*:
     * *Mandarin (`中文`)*: `Follow System Locale` (default: Simplified for `zh-CN/SG`, Traditional elsewhere) / `Simplified (简体)` / `Traditional (繁體)`.
     * *Cantonese Dictation (`粵語`)*: `Traditional — Hong Kong (繁體)` (default) / `Simplified (简体)`.
   * *Automatic Punctuation & Capitalisation*: Toggle (**On** by default).
   * *Phrase-Ending Pause Length*: `Short (400 ms)` / `Default (600 ms)` / `Relaxed (900 ms)` — controls how long a natural speaking pause waits before finalizing a phrase while keeping the mic listening.
   * *Type at Pause Only*: Toggle (Off by default) — holds back word-by-word commits until a phrase-ending pause, ideal for autocomplete-heavy IDEs and terminals.
   * *iOS Voice Session Idle Timeout* *(iOS/iPadOS only)*: `2 min` / `5 min (default)` / `15 min` — closes the background audio session and turns off the iOS mic indicator after inactivity.
3. **Audio & Typing Compatibility (Desktop)**
   * *Microphone Device* dropdown + live segmented level meter.
   * *Launch TalkType at Login* toggle.
   * *Linux Input Route Status* (shows active route—e.g., TalkType IBus, Fcitx5, or virtual keyboard—and flags upfront if the current fallback cannot type non-Latin scripts).
   * *Per-App Clipboard Paste Fallback* (Windows/macOS/X11 option for specific apps that drop typed Unicode characters).
4. **Appearance & Feedback**
   * *Theme*: `Follow System` / `Light — Chalk` / `Dark — Graphite` / `High Contrast`.
   * *Preview Text Size*: `Compact (14)` / `Default (15)` / `Large (18)`.
   * *Desktop Idle Indicator*: `Hide overlay when idle` (default) / `Show bottom-center mini mic button` (where floating overlay is supported).
   * *Feedback*: Mobile `Haptic feedback` toggle (On by default); `Audio cues` toggle (**Off by default** to avoid open-mic speaker pickup).
5. **Privacy, History & Licences**
   * *Save Dictation History* toggle, *History Retention* (`24 hours` / `7 days` / **`30 days` [default]** / `Keep until deleted`), and `Clear All History`.
   * *About & Open-Source Licences*: Full offline attribution screen listing open-source software, fonts, icons, and downloaded model weight licences/notices.

---

### 4.4 Language & Mode Picker

Accessible in **1 tap/click** from the Mobile Keyboard top bar, Desktop Overlay pill, Desktop Tray menu, or Home tab.

```text
┌──────────────────────────────────────────────────────────────┐
│  Mode:  ( ● Speech to Text )     ( ○ Speak & Translate )     │
├──────────────────────────────────────────────────────────────┤
│  Favourites: [🎙 EN]   [🎙 ES → ⌨ EN]   [🎙 BN → ⌨ ES ↓37 MB] │
├─────────────────────────────┬────────────────────────────────┤
│  🎙 YOU SPEAK                │  ⌨ APP TYPES                   │
│  ● ES   Español (Spanish)   │  ○ EN   English                │
│  ○ EN   English             │  ● BN   বাংলা (Bengali)        │
│  ○ BN   বাংলা (Bengali)     │  ○ ES   Español (Spanish)      │
│  ○ ZH   中文 (Mandarin)     │  ○ ZH   中文 (Mandarin)        │
│  ○ YUE  粵語 (Cantonese)*   │  ◌ YUE  粵語 (Unavailable)*    │
├─────────────────────────────┴────────────────────────────────┤
│  ↓ Missing for ES → BN: es→en + en→bn translation (35 MB)    │
│  [ Download 35 MB ]  (or open TalkType on iOS)               │
└──────────────────────────────────────────────────────────────┘
```

* **Dual Endonym + Localized Labels**: Every language displays its ISO mono badge + native script endonym + UI-language label (`BN · বাংলা (Bengali)`).
* **Exact Dependency-Based Readiness & Reverse-Pair Clarity**:
  * A configuration's readiness badge and missing-size tag are computed from its **exact required components**: the one-time **Core Pack** (`~70 MB`) + the **spoken source language's Speech Recognition Pack** + the **directed Translation Pack(s)** (`~20 MB` per leg—including **both legs** `X → EN` and `EN → Y` when pivoting between two non-English languages!).
  * **Reversing a Pair (`⇄` Swap)**: Because `Spanish → Bengali` uses Spanish speech recognition and `es → en → bn` translation, reversing to `Bengali → Spanish` additionally requires *Bengali speech recognition* and the reverse `bn → en → es` translation legs. If the reverse direction is missing packs, the swap button shows `[⇄ ↓ Need 65 MB]` and offers a 1-click download (on iOS keyboard, clearly prompts: *"Open TalkType → Models to download Bengali → Spanish"*).
* **Cantonese Translation Gating & Honest Script Labeling**:
  * Dictation (Speech-to-Text) is selectable for all 5 languages once their speech pack is installed.
  * **Cantonese Translation (`粵語 ↔ Any`)**: Shown explicitly as **`Unavailable`** (disabled with a clear inline explanation rather than failing or silently mistranslating) until the Cantonese translation route passes accuracy validation. Translation into Cantonese outputs **Standard Written Chinese (Traditional HK)**, not colloquial Cantonese (`嘅`, `咗`, `佢`) (user decision, 2026-12-11), so both the picker and preview badge label it explicitly as **`粵語 — Standard Written Chinese (HK) / 書面語`**.

---

### 4.5 Model Downloads & Offline Import

TalkType bundles no heavy model weights in the initial installer; users download only the languages they need—or import them offline.

* **Header: Storage Bar, Offline Import & Network Controls**:
  * Segmented storage bar showing `TalkType Packs Installed` vs. `Free Device Space` (checking upfront that free space is at least `2×` a pack's download size before starting).
  * Honest local-processing note: *"Downloads fetch static signed model packs. Once installed, all speech recognition and translation run 100% offline on your device."*
  * **`[Import Offline Pack (.ttpack)… ]`** button right in the header so air-gapped or offline machines can install signed `.ttpack` bundles from a USB drive or local folder without internet.
  * Mobile **Wi-Fi Only Downloads** toggle (On by default).
* **Transparent Dependency-Aware Layout** (one validated v1 model per language/direction—no confusing checkpoint filenames):
  1. **"Make a Language or Pair Ready" Quick Builder**:
     * Pick *Speak X* (and optional *Translate to Y*), plus an optional checkbox **`☑ Also install reverse direction (Y → X)`**.
     * Displays the exact itemized breakdown (e.g., `Core shared pack (installed) + Spanish Speech (~200 MB) + Spanish→English (~18 MB) + English→Bengali (~18 MB) = 236 MB total`) and installs all missing pieces in one queue.
  2. **Core Shared Pack Card (`~70 MB`)**: Installed automatically with the first language (covers voice activity detection, `"Hey TalkType"` wake phrase, multilingual punctuation/casing, command grammars, and Chinese script conversion).
  3. **Speech Recognition Packs (5 Language Cards)**: English, Bengali (`বাংলা`), Spanish (`Español`), Mandarin (`中文`), and Cantonese (`粵語`)—each showing disk size, status (`Installed · Active`, `Installed`, `Downloading…`, `Update Available`, or `Not Installed`), licence link, `Pause / Resume / Cancel`, or `Remove`.
  4. **Directed Translation Packs**: Grouped cleanly by language pair, showing which single-direction (`→`) and two-way (`↔`) routes are ready offline, and marking Cantonese translation directions as *Unavailable* until validated.
* **Safety Guards**: Updates install side-by-side and activate cleanly on the next session without interrupting an active dictation; removing the currently selected active language prompts switching active language first.

---

### 4.6 Dictation History

* **Local-Only Trust Header**: `[On-Device Shield] Stored locally on this device only — no audio is ever saved` + quick `[⏸ Pause History]` toggle. (On iOS, History lives strictly in the TalkType companion app; the keyboard extension never reads it).
* **Cross-Script Substring Search & Filters**:
  * Instant local search across **both** `Typed Text` and `Original Spoken Text`—supporting every script including short 2-character Chinese/Cantonese queries.
  * Filter chips: `All`, `Translated`, `Undelivered`, and `EN`, `BN`, `ES`, `ZH`, `YUE`.
* **History Entry Card** (one entry per dictation session, showing final text after any voice-command edits):
  * **Primary body**: Final text produced (`15 px` primary ink).
  * **Original speech sub-row** *(translated sessions only)*: Recessed `[🎙 Source]` transcript paired with `[⌨ Translated]`.
  * **Delivery Status & Metadata Footer**:
    * Explicit delivery badge when an insert could not complete: **`✓ Typed`** (subtle/default) vs. **`⚠ Not Typed — Saved for Copy`** or **`⚠ Partially Typed`** (Studio Amber badge so users immediately spot and copy text that a blocked target window rejected).
    * Relative timestamp, language/mode badge (`ES → EN`), target app name on **Desktop and Android** *(omitted cleanly on iOS, where the OS does not expose host app identity)*, and 1-tap **`[Copy]`** (`Copy Original` secondary action on translations) and **`[Delete]`**.

---

### 4.7 Custom Words

Improves recognition and preserves exact spelling/capitalisation of names, places, and domain terms (`TalkType`, `iPhone`, `Herdr`, `Chattogram`, `Siu Mei`, up to ~1,000 entries) locally.

* **Fast-Add Top Bar**:
  * `Written form (exact spelling & casing protected)` (e.g., `iPhone` stays `iPhone`, never re-cased by auto-capitalisation).
  * `Sounds like (optional spoken variants, comma-separated)` for non-phonetic names or terms across accents.
  * Language scope pill: `All Languages` (default) or scoped to specific languages (`EN`, `BN`, `ES`, `ZH`, `YUE`).
  * `[+ Add]` button.
* **`"Hey TalkType"` Collision Warning**: If a user adds a custom word or spoken hint that overlaps with `"Hey TalkType"`, an inline Studio Amber notice warns that dictating that phrase could trigger voice-command listening, and points directly to **holding the `CMD` key/button for commands** and the option to **turn off the spoken `"Hey TalkType"` wake phrase in Settings** (with a 1-click link to that toggle).
* **List Management**: Search bar, `Recent / A–Z` sort, inline edit, delete, and local plain-text **Import / Export (`.txt`)**.

---

### 4.8 Onboarding (First-Run Flow)

Completes in ~60 seconds with **zero account signup**, **parallel model setup (or offline `.ttpack` import)**, and honest platform-specific permission guidance.

```text
Step 1: Languages & Model Pack  ──►  Step 2: OS Setup & Limits  ──►  Step 3: 20s Live Tryout
 (Starts download in background       (Auto-detects grants, shows     (Uses actual bound shortcut
  OR imports local .ttpack             real bound shortcut & honest    or manual iOS session flow
  completely offline)                  secure/blocked-app rules)       + triggered erase practice)
```

1. **Step 1 — Welcome to TalkType & Choose Languages**:
   * Branded hero (`[▮▮▍] TalkType▍`): *"Speak in 5 languages. Type across your apps — privately on your device, offline after model setup."*
   * User selects spoken language(s) and optional translation target (with `☑ Also install reverse direction` option and exact total MB including the `~70 MB` Core pack).
   * Primary CTA **`Download & Continue`** starts downloading in a persistent background bar while the user completes Step 2—paired with a secondary **`Import Offline Pack (.ttpack)…`** link for offline devices.
2. **Step 2 — Platform-Specific Setup, Shortcuts & Honest Scope**:
   * **Microphone (All Platforms)**: *"TalkType processes speech in device memory and never saves or transmits audio"* → `Allow Microphone`.
   * **Desktop Input & Shortcut Setup**:
     * *Windows*: Registers **`Ctrl+Shift+Space`** (dictation) and **`Right Ctrl`** (hold for command) with automatic conflict detection & inline remapping. Clearly notes that Windows blocks standard apps from typing into Administrator-elevated windows (where TalkType automatically preserves spoken text for 1-click `Copy`).
     * *macOS*: Guided checklist for **Accessibility** (`Privacy & Security → Accessibility → Enable TalkType`) and **Input Monitoring** (for **`⌥Space`** and **`Right ⌥`** hold-to-command), with `Open System Settings` deep links. Notes that macOS automatically pauses dictation while a password / Secure Input field is focused.
     * *Linux*: Detects the active session (X11, GNOME Wayland, KDE Plasma Wayland, wlroots). Guides enabling the **TalkType Input Method** (IBus on GNOME, Fcitx5 on KDE) where required for full five-script Unicode typing, binds/confirms the **compositor-approved shortcut** on Wayland (displaying the exact bound keys and indicating if hold-to-command requires spoken `"Hey TalkType"` on toggle-only shortcut setups), and warns upfront before recording if an environment is unsupported.
   * **Mobile Keyboard Setup & Security Expectations**:
     * *Android*: `1. Enable TalkType in System Keyboards` → `2. Select TalkType Keyboard`. Notes clearly: *"In password fields, TalkType disables the microphone and shows basic typing."*
     * *iOS & iPadOS*: Visual steps for `Settings → Apps → TalkType → Keyboards → Enable TalkType` + `Allow Full Access`, paired with a **Plain-English Privacy & Behavior Box**:
       * Explains that **`Allow Full Access` is used solely for local App Group communication** between the TalkType keyboard and the TalkType app on the same device (the keyboard contains zero network code, and basic `[ABC]` typing works even with Full Access off).
       * Explains the **manual session flow** (*"Start an offline voice session in TalkType, then switch back to your app; tap Stop Session in TalkType anytime to turn off the iOS orange mic indicator"*).
       * Sets clear expectations that **iOS automatically switches to the built-in Apple keyboard in password fields, secure prompts, and apps (like banking apps) that opt out of third-party keyboards**.
3. **Step 3 — Interactive 20-Second Tryout**:
   * Dynamically displays the user's **actual bound shortcut** (e.g., `Press Ctrl+Shift+Space`, `Press ⌥Space`, or the Wayland compositor shortcut; on mobile, `Tap Mic`):
     1. *"Speak a sentence and pause briefly"* → user watches tentative text firm up with auto-punctuation.
     2. *"Now hold `[Right Ctrl / Right ⌥ / HOLD CMD]` (or say `'Hey TalkType'`) and say 'delete last word'"* → teaches the triggered-command rule on day one.

---

## 5. Core Interaction Choreography

### 5.1 Live Streaming Text, Phrase Pauses vs. Stop

TalkType separates **phrase-ending pauses** (committing words while continuing to listen) from **stopping dictation** and **idle session expiry**:

| Stage / Event | Visual Treatment | Where It Appears & Target-App Behaviour |
| :--- | :--- | :--- |
| **Tentative Tail (While Speaking)** | `text.tentative` (`#5C5952` light / `#B8B5AC` dark) + **`1 px` dotted underline** + live cursor `▍`. | **Inline at cursor** on Android (standard fields), iOS/iPadOS (marked text), and Linux IBus/Fcitx5 (preedit), mirrored in TalkType's strip. **In TalkType's preview only** on Windows, macOS, Linux key-injection routes, Android non-composing fields, and when *Type at pause only* is on. |
| **Stable Prefix / Phrase-Ending Pause (`~600 ms` default)** | Dotted underline clears (`120 ms`), ink shifts to `text.primary`, auto-punctuation and capitalisation lock in. **Mic stays live (`LISTENING`)** for the next sentence. | Committed cleanly to the target app. **Once committed, words are never revised by later speech hypotheses** (preventing backspace flicker; only voice commands edit committed text). |
| **Mic Stop (Tap Mic / Hotkey / `"stop dictation"`)** | Any remaining tentative words immediately finalize and commit; border returns from Signal Vermilion to neutral (desktop pill hides after `1.2 s`). | Active listening stops immediately. (On iOS, stops dictation while keeping the host session on standby until stopped in TalkType or idle timeout). |

### 5.2 Translation Preview (Original Shown, Finalized Translation Typed)

In **Speak & Translate** mode, **the spoken source language appears only in TalkType's preview, and the target application receives only finalized translated segments—never tentative text.**

1. **Track 1 — Spoken Source (`🎙 Source`, Preview Only)**: Streams live source-language recognition immediately (tentative underlined words locking into solid source text) inside the Desktop Overlay, Mobile Keyboard Preview Strip, or Linux Input Method Auxiliary Popup.
2. **Track 2 — Draft → Final Translation (`⌨ Target`, Bridge Teal Accent)**:
   * While the user is mid-sentence, Track 2 shows a **`Draft:`** translation preview inside TalkType's strip (refreshed ~every `500 ms` from stable source words, rendered in tentative underlined style) so the user can see meaning forming without injecting shifting word orders into their document.
   * At a **sentence boundary or phrase-ending pause**, the finalized punctuated sentence is translated, Track 2 turns solid primary text, and **only that finalized translation is committed into the target app**.

### 5.3 Voice Commands, Unmatched Triggers & Verified Erase Feedback

By default, **everything spoken is typed as literal text**, including *"delete that"*. Commands execute **only** when preceded by **`"Hey TalkType"`** or spoken while holding **`CMD`** during an active dictation session. *(First-day gentle hint: the first time a user dictates a standalone `"delete that"` or `"scratch that"` without a trigger, TalkType types it as requested and shows a one-time dismissible tip: `"Tip: Hold CMD or say 'Hey TalkType' to erase."`)*

#### Trigger Capture & Critically Different Unmatched Fallbacks

```text
1. ACTIVE COMMAND CAPTURE (CMD held, OR "Hey TalkType" detected):
┌════════════════════════════════════════════════════════════┐ ← 2px Solid Command Cobalt Frame
│ ⚡ COMMAND   "delete last word"▍                            │ ← Quarantined in preview (NOT typed)
└════════════════════════════════════════════════════════════┘

2a. CONFIRMED ERASE (shown only after target editor confirms deletion, 2.5s):
┌────────────────────────────────────────────────────────────┐
│ ⌫ Erased: "on Thursday"                           [ Undo ] │ ← Verified edit + 1-tap / voice Undo
└────────────────────────────────────────────────────────────┘

2b. REFUSED ERASE (cursor moved, window changed, or text mismatch, 2.5s):
┌────────────────────────────────────────────────────────────┐
│ ⚠ Can't delete — cursor or text changed                    │ ← Zero blind backspaces sent
└────────────────────────────────────────────────────────────┘
```

| Trigger Used | Capture Window Behaviour | When Command Matches | When NO Command Matches |
| :--- | :--- | :--- | :--- |
| **Spoken `"Hey TalkType"`** (during active dictation) | Held-back wake phrase is pulled from tentative tail; Cobalt frame + progress bar reflect the **shared core command-capture state** (until command pause or max capture cap). | Executes command; never types the wake phrase or command words. | **Restores full buffered speech as normal dictation** (or sends it through the **translation pipeline** in Translate mode) and shows: **`"No command recognized. Typed as text."`** Ensures a false wake trigger never swallows dictated words. |
| **Held `CMD` Key / `HOLD CMD` Button** (during active dictation) | Forces an immediate commit of pending dictation on press; isolates all audio while held into the `[⚡ COMMAND]` capsule; evaluates on release. | Executes command immediately on release and returns to active listening. | **Types nothing** into the target app and shows: **`"Not a command — nothing typed."`** Protects the document when an intentional command gesture was mumbled or aborted. |

#### v1 Voice Command Set & Safe Verified Deletion
* **Supported v1 Commands** (the Voice Command Reference Sheet renders directly from the active core command grammar, localized in all 5 languages with English also accepted):
  * *Core Erase & Undo*: `delete word / delete last word`, `delete <2–20> words`, `delete that / scratch that` (removes last dictated utterance or last translated sentence), `delete sentence / delete last sentence`, `undo / undo that`.
  * *Session, Formatting & Mode Control*: `new line`, `new paragraph`, `stop listening / stop dictation`, `switch to <Language>`, `translate to <Language>`, `stop translating` *(risky or uncontracted actions such as `clear line`, deferred `send` submission intents, or invoking `CMD` from idle are excluded so the UI never advertises unsupported destructive/submit commands)*.
* **Verified Erase & Refusal Guard**:
  * TalkType tracks dictated segments in a session ledger and checks target-field context before deleting.
  * **`⌫ Erased: "<text>" [Undo]`** is displayed **only after the target sink confirms the edit succeeded**.
  * If the user clicked elsewhere, moved the caret, typed manually, switched windows, or the surrounding text no longer matches what TalkType typed, deletion is **refused without sending blind backspaces**, displaying **`⚠ Can't delete — cursor or text changed`**.

---

## 6. System States & Error Recovery

Every state pairs **colour + distinct icon + explicit copy** across mobile keyboard, desktop overlay / Linux IM popup, companion app, and tray indicator:

| State | Visual Indicator | Primary Copy / Surface Behaviour | User Action / Recovery |
| :--- | :--- | :--- | :--- |
| **Idle / Ready** | `1 px` `border.control` + Outline Mic (`🎙` / `[▮▮▍]`) | Mobile: `Tap to Speak · EN` (plus `[ABC]`). Desktop: Overlay hidden (or mini button); Tray outline `[▮▮▍]`. | Tap Mic or press shortcut (`Ctrl+Shift+Space` / `⌥Space`) to start dictating. |
| **Listening (Speech-to-Text)** | **Signal Vermilion** (`1.5 px` border + filled `●` + 5/9 segmented VU bars) | `Listening…` → live tentative/committed words; pauses (`~600 ms`) commit phrases while staying live. | Speak naturally; hold `CMD` or say `"Hey TalkType"` for commands; tap Mic / press shortcut to stop. |
| **Listening (Translation)** | **Bridge Teal** `1.5 px` outer border (`1 px` `border.subtle` track divider) + **Signal Vermilion** source chip + **Bridge Teal** target chip | Dual row: `🎙` live source speech on top; `⌨ Draft:` forming translation below; **only finalized sentences enter target app**. | Speak in source language; tap `⇄` to swap (prompts download if reverse packs missing). |
| **Command Capture Active** | **Command Cobalt** (`2 px` solid frame, `3 px` in High Contrast + filled `⚡` badge) | `⚡ COMMAND` + quarantined command speech; duration follows core command state. | Finish command phrase (`"Hey TalkType"`) or release `CMD` key/button. |
| **Processing / Cold-Loading** | **Studio Amber** `1.5 px` border + `bg.tint.warning` + spinner ring (`◐`) | Cold model warm-up (`Loading Spanish model…`) or finalizing trailing sentence on Stop (`Finishing…`). | Pre-roll audio is buffered; keep target editor focused briefly until final commit completes. |
| **Erase Refused (Safety Guard)** | **Studio Amber** `1.5 px` border + `bg.tint.warning` + badge (`⚠`) for `2.5 s` | `Can't delete — cursor or text changed` (document left untouched). | Use `[⌫]` backspace key or reposition cursor manually. |
| **iOS Session Inactive / Expired / Interrupted** | **Studio Amber** `1.5 px` border + `bg.tint.warning` pill (`● Session Off / Timed Out / Interrupted`) | `Open TalkType → Start Voice Session, then switch back` (or explains `Allow Full Access` if disabled). | Switch to TalkType to start/resume session, or tap **`[ABC]`** to type immediately without leaving host app. |
| **Unsupported / Incomplete Setup & Blocked Fields** | **Studio Amber** `1.5 px` border + `bg.tint.warning` banner (`⚙⚠` / `🔒`) | Android password field (`Mic disabled` + Basic Typing); macOS Secure Input (`Paused in secure field`); Windows Admin window (`Blocked by Windows`); Linux Wayland missing IM (`Set up TalkType Input Method before recording`). | Follow setup card in TalkType (`Home` / Tray menu), switch keyboard in secure fields, or use `[Copy Text]` rescue for Admin windows. |
| **Undelivered Text Rescue** | **Error Red** `1.5 px` border + `bg.tint.error` + Clipboard Rescue (`📋⚠`) | `Couldn't type into target window — text saved` | Click **`[Copy Text]`** on Overlay, in **TalkType `Home` Rescue Card**, via **Tray Menu**, or from **History (`Not Typed` badge)**—dictated speech is never lost. |
| **Offline Pack Missing** | **Studio Amber** `1.5 px` border + `bg.tint.warning` + Pack icon (`↓⚠`) | Lists exact missing Core / Speech / Directed Translation packs and total MB (or marks Cantonese translation `Unavailable` in `bg.disabled` / `text.disabled`). | Click **`[Download XX MB]`**, **`[Import .ttpack]`** in TalkType, or switch to an already-installed language. |
| **Error: Mic / Storage / Memory** | **Error Red** `1.5 px` border + `bg.tint.error` (`🎙⃠` / `⚠`) | `Microphone permission needed`, `Need 2× pack size free storage`, or `Low memory — session paused`. | Grant mic access in app, switch mic device, free storage/remove unused packs, or tap `[Retry]`. |

---

## 7. Accessibility Standards

1. **Verified Contrast & Visual Redundancy**:
   * Every active foreground/background pair actually rendered meets **`≥ 4.5:1`** (primary text `13.5:1–18.0:1`; tentative text **`5.7:1`** on Light `bg.recessed` `#EAE8E1`, **`7.0:1`** on Light `#FFFFFF`, and **`8.0:1–9.5:1`** in Dark mode), pairing tentative ink with a **`1 px` dotted underline** (`2 px` dotted in High Contrast) so word state never depends on brightness alone.
   * Every active interactive control border, focus ring, and keycap outline meets **`≥ 3.0:1`** across canvas, elevated, recessed, and active surfaces (`3.1:1–4.6:1` control borders; `4.6:1–7.1:1` focus rings).
   * **High Contrast Light & High Contrast Dark** themes provide pure `#FFFFFF` / `#000000` surfaces, `2 px` solid borders (`3 px` Command Capture, `2 px` dashed Disabled), and **WCAG AAA (`7.2:1–21.0:1`)** contrast across all active tokens.
   * All operational states combine colour + distinct glyph + label (`●` Vermilion + VU = Dictating; `⚡` Cobalt + `2 px` frame = Command; `🎙→⌨` Teal = Translating; `⚠` Amber/Red = Refused/Blocked/Error).
2. **Compliant Touch & Click Target Sizes**:
   * **Android Keyboard**: Every interactive control across all four bars (language chip, swap, settings, IME switch, `HOLD CMD`, `Mic`, `ABC`, punctuation, `Space`, `Backspace`, `Return`) and Basic Typing keys enforces **`≥ 48 × 48 dp`** (`HOLD CMD` & `Mic` pads `56 dp` tall inside a `60 dp` bar) with `6 dp` standard dead-zone gutters (`4 dp` minimum horizontal key gutter on `320 dp`-wide narrow screens).
   * **iOS & iPadOS Keyboard**: Every interactive control (including on `320 pt` floating iPad keyboards) enforces **`≥ 44 × 44 pt`** (`HOLD CMD` & `Mic` pads `52 pt` tall inside a `56 pt` bar) with `6 pt` standard dead-zone gutters (`4 pt` minimum horizontal key gutter on `320 pt` narrow/floating keyboards).
   * **Desktop**: Companion app controls enforce **`≥ 40 × 40 px`**. Inside the `44 px`-tall Compact Desktop Overlay Pill, each interactive button renders as a **`32 × 32 px` visual keycap box** expanded by `2 px` transparent hit-padding on every side to form a **`36 × 36 px` interactive pointer hit box** (preserving `4 px` top/bottom pill clearance and `4 px` separation between adjacent hit boxes).
3. **Multilingual Text Scaling & Narrow-Viewport Resilience**:
   * Companion app screens reflow cleanly up to **`200%` OS font scale** without horizontal clipping.
   * Mobile and overlay preview strips support `Compact (14 / 20, 22 BN)`, `Default (15 / 22, 24 BN)`, and `Large (18 / 26, 28 BN)` sizes, dynamically applying the `1.60` Bengali line-height multiplier (`1.45` for Latin and CJK) and expanded preview strip height (`up to 80 dp / 78 pt`) whenever Bengali script is displayed so matras never clip on narrow phones or floating iPad pads.
4. **Full Keyboard Navigation**:
   * All companion app views, pickers, model queues, history cards, and onboarding steps are 100% keyboard operable (`Tab`, `Shift+Tab`, `Arrow` keys, `Enter`/`Space`, `Esc`) with `2 px` solid `border.focus` rings (`#0F5EC7` Light / `#5CA3FF` Dark / `#003380` HC Light / `#FFEA00` HC Dark) at a `2 px` outer offset.
5. **Screen Reader Anti-Echo Harmony**:
   * While the microphone is actively open, verbose `aria-live` speech announcements are suppressed so VoiceOver, TalkBack, NVDA, or Orca do not speak out loud into the live microphone (relying on mobile haptics and silent Braille-display updates during capture).
   * Polite screen-reader announcements fire upon mic stop, command completion, or refusal/error (e.g., `"Erased: on Thursday"`, `"Can't delete, cursor or text changed"`, `"Not typed, text saved for copy"`), and every control exposes explicit localized accessible names, roles, and states.
