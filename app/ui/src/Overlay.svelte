<!-- Desktop dictation overlay (plan-ui §4.2, §5, §6). Not focusable: it never takes keyboard focus. -->
<script lang="ts">
  import { listen } from "@tauri-apps/api/event";
  import { onMount } from "svelte";
  import { api } from "./lib/api";
  import Icon from "./lib/Icon.svelte";
  import { lang } from "./lib/langs";
  import Meter from "./lib/Meter.svelte";
  import { overflowMask } from "./lib/tail";
  import { applyTheme } from "./lib/theme";
  import type { CommandOutcome, DictationEvent, ErrorKind, SessionState, Settings } from "./lib/types";
  import { copyText } from "./lib/util";

  type Toast =
    | { kind: "outcome"; result: CommandOutcome }
    | { kind: "error"; error: ErrorKind; message: string; saved: string | null };
  type Variant = "compact" | "dual" | "mini";

  let session = $state<SessionState>({ kind: "idle" });
  let committed = $state("");
  let tentative = $state({ text: "", lang: "en" });
  let tr = $state<{ source: string; sourceLang: string; draft: string; targetLang: string; isFinal: boolean } | null>(null);
  let level = $state(0);
  let toast = $state<Toast | null>(null);
  let settings = $state<Settings | null>(null);
  let dual = $state(false);
  let visible = $state(false);
  let leaving = $state(false);
  let shown = $state<Variant>("compact");
  let announce = $state("");
  let hold = false; // --demo-state keeps toasts on screen for screenshots
  let toastTimer: number | undefined;
  let t1: number | undefined;
  let t2: number | undefined;

  const active = $derived(session.kind !== "idle" || toast !== null);
  const desired = $derived<Variant | null>(active ? (dual ? "dual" : "compact") : settings?.idleIndicator === "mini" ? "mini" : null);
  const size = $derived(settings?.previewSize ?? "default");

  const srcCode = $derived(session.kind === "listening" ? session.sourceLang : (tr?.sourceLang ?? settings?.sourceLang ?? "en"));
  const dstCode = $derived(session.kind === "listening" ? (session.targetLang ?? "en") : (tr?.targetLang ?? settings?.targetLang ?? "en"));

  type Frame = "idle" | "listening" | "translating" | "command" | "warning" | "error";
  const frame = $derived<Frame>(
    toast?.kind === "error"
      ? toast.error === "deliveryFailed" || toast.error === "modelMissing"
        ? "warning"
        : "error"
      : toast?.kind === "outcome" && toast.result.kind === "refused"
        ? "warning"
        : toast?.kind === "outcome" && toast.result.kind === "confirm"
          ? "command"
          : session.kind === "command"
          ? "command"
          : session.kind === "loading" || session.kind === "finishing"
            ? "warning"
            : session.kind === "listening"
              ? session.mode === "translation"
                ? "translating"
                : "listening"
              : dual && active
                ? "translating"
                : "idle",
  );

  function showToast(t: Toast, ms: number) {
    toast = t;
    clearTimeout(toastTimer);
    if (!hold) toastTimer = window.setTimeout(() => (toast = null), ms);
    // Polite announcement only now, never while words stream (plan-ui §7.5).
    announce = t.kind === "error" ? t.message : outcomeText(t.result, true);
  }

  function refusalText(reason: string): string {
    const text = reason.trim();
    switch (text) {
      case "": return "Command refused";
      case "Command decoders disagreed":
      case "One command decoder did not recognize a command":
        return "Unclear command — try again";
      case "Could not run the biased command decoder":
      case "biased decoder unavailable":
        return "Command recognition unavailable";
      case "Command has more than one meaning":
        return "Ambiguous command — try again";
      case "Hold needs speech with quiet audio at both edges":
        return "Pause briefly at start and end of hold";
      case "the focus moved while the key was held":
        return "Focus changed while holding command key";
      case "the focus moved":
      case "focus changed":
        return "Focus changed — command cancelled";
      case "the state of the key was lost":
        return "Command key lost — try again";
      case "audio was lost":
        return "Audio interrupted — try again";
      case "the key came after its audio was typed":
        return "Command key pressed too late";
      case "the application did not answer":
        return "App didn't respond — nothing changed";
      case "a modifier key or Space is still held down":
        return "Release modifier keys and try again";
      default:
        return text[0].toUpperCase() + text.slice(1);
    }
  }

  function confirmText(text: string): string {
    const trimmed = text.trim();
    if (!trimmed || trimmed === "Hold and say the same command again to confirm") {
      return "Hold and say it again to confirm";
    }
    return trimmed;
  }

  function clearConfirm() {
    if (toast?.kind === "outcome" && toast.result.kind === "confirm") {
      toast = null;
      clearTimeout(toastTimer);
    }
  }

  function outcomeText(r: CommandOutcome, plain = false): string {
    switch (r.kind) {
      case "erased": return plain ? `Erased: ${r.text}` : r.text;
      case "undone": return plain ? `Restored: ${r.text}` : r.text;
      case "refused": return refusalText(r.reason);
      case "confirm": return confirmText(r.text);
      case "notACommand": {
        const heard = r.heard.trim();
        return heard ? `Not a command: "${heard}"` : "Not a command";
      }
      case "noCommandRecognized": return "No command recognized. Typed as text.";
      case "executed": return r.name;
    }
  }

  function onEvent(e: DictationEvent) {
    switch (e.type) {
      case "state": {
        const was = session.kind;
        session = e.state;
        if (e.state.kind === "listening") {
          dual = e.state.mode === "translation";
          if (was === "idle" || was === "loading") {
            committed = "";
            tentative = { text: "", lang: e.state.sourceLang };
            tr = null;
          }
        } else if (e.state.kind === "idle") {
          if (was !== "idle") announce = "Dictation stopped";
          tentative = { text: "", lang: tentative.lang };
        } else if (e.state.kind === "loading" && was === "idle") {
          committed = "";
          tentative = { text: "", lang: "en" };
          tr = null;
        }
        // A command's result (toast) arrives before the state goes back to listening: keep it up.
        if (e.state.kind !== "idle" && was !== "command") toast = null;
        if (e.state.kind === "idle") clearConfirm();
        break;
      }
      case "level": level = e.level; break;
      case "tentative": tentative = { text: e.text, lang: e.lang }; break;
      case "commit":
        clearConfirm();
        committed = (committed + e.text).slice(-240);
        break;
      case "translationPreview":
        clearConfirm();
        dual = true;
        tr = { source: e.source, sourceLang: e.sourceLang, draft: e.draft, targetLang: e.targetLang, isFinal: e.isFinal };
        break;
      case "commandResult": showToast({ kind: "outcome", result: e.result }, e.result.kind === "confirm" ? 5000 : 2500); break;
      case "error": showToast({ kind: "error", error: e.kind, message: e.message, saved: e.savedText }, 8000); break;
      case "errorCleared":
        if (toast?.kind === "error") {
          toast = null;
          clearTimeout(toastTimer);
        }
        break;
    }
  }

  let presentSeq = 0;
  function present(v: Variant) {
    const seq = ++presentSeq;
    shown = v;
    visible = true;
    void api.overlaySet(v).catch(() => {
      if (seq === presentSeq) visible = false;
    });
  }

  $effect(() => {
    const d = desired;
    const isActive = active;
    clearTimeout(t1);
    clearTimeout(t2);
    if (isActive && d) {
      leaving = false;
      present(d);
    } else {
      // Idle: wait 1.2 s, then fade out over 180 ms (plan-ui §3.4).
      t1 = window.setTimeout(() => {
        if (d === "mini") present("mini");
        else if (visible) {
          leaving = true;
          t2 = window.setTimeout(() => {
            presentSeq++;
            visible = false;
            leaving = false;
            void api.overlaySet(null).catch(() => {});
          }, 180);
        }
      }, hold ? 0 : 1200);
    }
  });

  onMount(() => {
    const unlisten: Array<() => void> = [];
    (async () => {
      settings = await api.settingsGet();
      applyTheme(settings.theme);
      const launch = await api.launchArgs();
      hold = launch.demoState !== null;
      unlisten.push(await listen<DictationEvent>("dictation", (e) => onEvent(e.payload)));
      unlisten.push(
        await listen<Settings>("settings-changed", (e) => {
          settings = e.payload;
          applyTheme(e.payload.theme);
        }),
      );
      await api.overlayReady();
      if (!launch.demo && !hold) {
        const snap = await api.dictationState();
        if (snap.state.kind !== "idle") onEvent({ type: "state", state: snap.state });
        if (snap.error) onEvent(snap.error);
      }
    })();
    return () => unlisten.forEach((u) => u());
  });

  const stop = () => api.dictationToggle();
  const start = () => api.dictationToggle();
  const openPicker = () => api.openMain("languages");
  async function swap() {
    if (!settings || srcCode === "yue" || dstCode === "yue") return;
    await api.settingsSet({ ...settings, sourceLang: dstCode, targetLang: srcCode });
  }
  async function copySaved(text: string) {
    if (await copyText(text)) announce = "Copied";
    else void api.openMain("home");
  }
  const cmdDown = (e: PointerEvent) => {
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    void api.commandKey(true);
  };
  const cmdUp = () => void api.commandKey(false);
  function cmdKey(e: KeyboardEvent) {
    if (e.key === " " || e.key === "Enter") {
      e.preventDefault();
      void api.commandKey(!e.repeat && e.type === "keydown");
    }
  }
</script>

<div class="sr-only" role="status" aria-live="polite">{announce}</div>

{#if visible}
  <div class="stage" class:leaving>
    {#if shown === "mini"}
      <button class="mini cap" onclick={start} aria-label="Start dictation"><Icon name="microphone" size={20} /></button>
    {:else}
      <div
        class="pill {shown} f-{frame} sz-{size}"
        role="group"
        aria-label="TalkType dictation"
        data-state={session.kind}
      >
        {#if toast}
          <!-- Notices replace the preview for 2.5 s (errors longer). -->
          {#if toast.kind === "outcome" && toast.result.kind === "erased"}
            <div class="prow notice">
              <span class="badge plain"><Icon name="backspace" size={16} /></span>
              <span class="pgrow text">Erased: <q>{toast.result.text}</q></span>
              <button class="ob" aria-label="Undo erase" onclick={() => api.dictationUndo(toast?.kind === "outcome" && toast.result.kind === "erased" ? toast.result.text : "")}>
                <span class="cap wide">Undo</span>
              </button>
            </div>
          {:else if toast.kind === "outcome" && toast.result.kind === "confirm"}
            <div class="prow notice">
              <span class="badge fill-command"><Icon name="lightningFill" size={12} />CONFIRM</span>
              <span class="pgrow text">{confirmText(toast.result.text)}</span>
            </div>
          {:else if toast.kind === "outcome"}
            <div class="prow notice">
              <span class="glyph {toast.result.kind === 'refused' ? 'warn' : 'cmd'}">
                <Icon name={toast.result.kind === "refused" ? "warningFill" : toast.result.kind === "undone" ? "undo" : "lightningFill"} size={16} />
              </span>
              <span class="pgrow text">
                {#if toast.result.kind === "undone"}Restored: <q>{toast.result.text}</q>{:else if toast.result.kind === "notACommand" && toast.result.heard.trim()}Not a command: <q>{toast.result.heard.trim()}</q>{:else}{outcomeText(toast.result)}{/if}
              </span>
            </div>
          {:else}
            <div class="prow notice">
              <span class="glyph {toast.error === 'deliveryFailed' || toast.error === 'modelMissing' ? 'warn' : 'err'}">
                <Icon name={toast.error === "micPermission" ? "microphoneSlash" : toast.error === "deliveryFailed" ? "clipboard" : "warningFill"} size={16} />
              </span>
              <span class="pgrow text">{toast.message}</span>
              {#if toast.error === "deliveryFailed" && toast.saved}
                {@const saved = toast.saved}
                <button class="ob" aria-label="Copy saved text" onclick={() => copySaved(saved)}><span class="cap wide"><Icon name="copy" size={16} />Copy</span></button>
              {:else if toast.error === "micPermission" || toast.error === "modelMissing"}
                <button class="ob" aria-label="Fix setup, opens TalkType" onclick={() => api.openMain(toast?.kind === "error" && toast.error === "modelMissing" ? "models" : "home")}>
                  <span class="cap wide">Fix <Icon name="external" size={14} /></span>
                </button>
              {/if}
            </div>
          {/if}
        {:else if session.kind === "loading" || session.kind === "finishing"}
          <div class="prow notice">
            <span class="glyph warn"><Icon name="spinner" size={18} spin /></span>
            <span class="pgrow text">{session.kind === "loading" ? session.message : "Finishing…"}</span>
            {#if session.kind === "loading"}
              <button class="ob" aria-label="Cancel" onclick={stop}><span class="cap"><Icon name="x" size={16} /></span></button>
            {/if}
          </div>
        {:else if shown === "dual"}
          <div class="prow top">
            <span class="glyph rec"><Icon name="microphoneFill" size={16} /></span>
            <button class="chip" onclick={openPicker} aria-label="Spoken language {lang(srcCode).name}. Change language, opens TalkType">
              <span class="badge fill-record">{lang(srcCode).iso} <Icon name="caretDown" size={10} /></span>
            </button>
            <span class="pgrow tail" aria-live="off" use:overflowMask><span class="line" lang={lang(tr?.sourceLang ?? srcCode).tag}>{#if tr}<span class:tent={!tr.isFinal}>{tr.source}</span>{:else}<span class="ph">Listening…</span>{/if}</span></span>
            <Meter {level} bars={5} />
          </div>
          <div class="prow bottom">
            <span class="glyph tl"><Icon name="keyboard" size={16} /></span>
            <button class="chip" onclick={openPicker} aria-label="Typed language {lang(dstCode).name}. Change language, opens TalkType">
              <span class="badge fill-translate">{lang(dstCode).iso} <Icon name="caretDown" size={10} /></span>
            </button>
            {#if session.kind === "command"}<span class="badge fill-command"><Icon name="lightningFill" size={12} />COMMAND</span>{/if}
            <span class="pgrow tail" aria-live="off" use:overflowMask>
              <span class="line" lang={lang(tr?.targetLang ?? dstCode).tag}>
                {#if session.kind === "command"}<span class="said">{session.text}<i class="caret"></i></span>{:else if tr}{#if !tr.isFinal}<span class="draft">Draft:</span>{/if}<span class:tent={!tr.isFinal}>{tr.draft}</span>{/if}
              </span>
            </span>
            <button class="ob" aria-label="Swap languages" onclick={swap} disabled={srcCode === "yue" || dstCode === "yue"}><span class="cap"><Icon name="swap" size={16} /></span></button>
            <button class="ob" aria-label="Hold to give a voice command" aria-pressed={session.kind === "command"} onpointerdown={cmdDown} onpointerup={cmdUp} onpointercancel={cmdUp} onkeydown={cmdKey} onkeyup={cmdKey}>
              <span class="cap wide" class:on={session.kind === "command"}><Icon name="lightning" size={16} />CMD</span>
            </button>
            <button class="ob" aria-label="Stop dictation" onclick={stop}><span class="cap"><Icon name="stopFill" size={16} /></span></button>
          </div>
        {:else}
          <div class="prow">
            <span class="glyph {session.kind === 'command' ? 'cmd' : 'rec'}"><Icon name={session.kind === "command" ? "lightningFill" : "microphoneFill"} size={16} /></span>
            <span class="meterwrap"><Meter {level} bars={5} /></span>
            <button class="chip" onclick={openPicker} aria-label="Spoken language {lang(srcCode).name}. Change language, opens TalkType">
              <span class="badge">{lang(srcCode).iso} <Icon name="caretDown" size={10} /></span>
            </button>
            {#if session.kind === "command"}<span class="badge fill-command"><Icon name="lightningFill" size={12} />COMMAND</span>{/if}
            <span class="pgrow tail" aria-live="off" use:overflowMask>
              {#if session.kind === "command"}
                <span class="line said">{session.text}<i class="caret"></i></span>
              {:else}
                <span class="line" lang={lang(tentative.text ? tentative.lang : srcCode).tag}>
                  {#if committed || tentative.text}<span class="done">{committed}</span><span class="tent">{tentative.text}</span><i class="caret"></i>{:else}<span class="ph">Listening…</span>{/if}
                </span>
              {/if}
            </span>
            <button class="ob" aria-label="Hold to give a voice command" aria-pressed={session.kind === "command"} onpointerdown={cmdDown} onpointerup={cmdUp} onpointercancel={cmdUp} onkeydown={cmdKey} onkeyup={cmdKey}>
              <span class="cap wide" class:on={session.kind === "command"}><Icon name="lightning" size={16} />CMD</span>
            </button>
            <button class="ob" aria-label="Stop dictation" onclick={stop}><span class="cap"><Icon name="stopFill" size={16} /></span></button>
          </div>
        {/if}
      </div>
    {/if}
  </div>
{/if}

<style>
  :global(html.overlay-page), :global(html.overlay-page body) { background: transparent; overflow: hidden; }
  .stage { padding: 16px; animation: enter var(--motion-duration-overlay-appear) var(--easing-snap) both; }
  .stage.leaving { opacity: 0; transform: translateY(4px); transition: opacity var(--motion-duration-overlay-idle-hide) var(--easing-exit), transform var(--motion-duration-overlay-idle-hide) var(--easing-exit); }
  .pill {
    --bw: var(--border-width-default); --bc: var(--color-border-control); --bg: var(--color-bg-surface);
    position: relative; display: flex; flex-direction: column; justify-content: center; width: 460px; height: 44px;
    background: var(--bg); border-radius: var(--radius-pill); color: var(--color-text-primary);
    box-shadow: var(--elevation-floating); overflow: hidden;
    transition: background-color var(--motion-duration-mode-transition) var(--easing-snap);
    font-size: var(--pv-size); line-height: var(--pv-lh);
  }
  /* The frame is an inset ring on its own layer: widths change without moving content, and HC's `none` shadow can't cancel it. */
  .pill::after { content: ""; position: absolute; inset: 0; border-radius: inherit; pointer-events: none; box-shadow: inset 0 0 0 var(--bw) var(--bc); }
  .pill.dual { width: 540px; height: 76px; border-radius: var(--radius-xl); }
  .sz-compact { --pv-size: var(--type-preview-compact-size); --pv-lh: var(--type-preview-compact-line-height); }
  .sz-default { --pv-size: var(--type-preview-size); --pv-lh: var(--type-preview-line-height); }
  .sz-large { --pv-size: var(--type-preview-large-size); --pv-lh: var(--type-preview-large-line-height); }
  .f-listening { --bw: var(--border-width-listening); --bc: var(--color-accent-record); }
  .f-translating { --bw: var(--border-width-translating); --bc: var(--color-accent-translate); }
  .f-command { --bw: var(--border-width-command); --bc: var(--color-accent-command); }
  .f-warning { --bw: var(--border-width-warning); --bc: var(--color-status-warning); --bg: var(--color-bg-tint-warning); }
  .f-error { --bw: var(--border-width-error); --bc: var(--color-status-error); --bg: var(--color-bg-tint-error); }

  .prow { display: flex; align-items: center; gap: var(--space-2); padding: 0 var(--space-2) 0 var(--space-4); min-height: 0; flex: 1; min-width: 0; }
  .dual .prow { padding-left: var(--space-3); }
  .dual .prow.top { border-bottom: var(--border-width-default) solid var(--color-border-subtle); }
  .glyph { display: inline-flex; flex: none; }
  .glyph.rec { color: var(--color-accent-record); }
  .glyph.tl { color: var(--color-accent-translate); }
  .glyph.cmd { color: var(--color-accent-command); }
  .glyph.warn { color: var(--color-status-warning); }
  .glyph.err { color: var(--color-status-error); }
  .f-command .meterwrap { color: var(--color-accent-command); }
  .meterwrap { color: var(--color-accent-record); display: inline-flex; }
  .f-translating .meterwrap, .f-translating :global(.meter) { color: var(--color-accent-translate); }
  .dual .prow.top :global(.meter) { color: var(--color-accent-record); }
  .pgrow { flex: 1; min-width: 0; }
  .tail { display: flex; justify-content: flex-start; overflow: hidden; padding-block: var(--space-0-75); }
  .tail:global([data-overflow]) { justify-content: flex-end; -webkit-mask-image: linear-gradient(to right, transparent 0, #000 var(--space-6)); mask-image: linear-gradient(to right, transparent 0, #000 var(--space-6)); }
  .line { flex: none; white-space: pre; font-weight: var(--font-weight-regular); }
  .dual .line { white-space: nowrap; }
  :global(.sz-compact) :lang(bn), :global(.pill) [lang|="bn"] { line-height: var(--line-height-bengali); }
  .done { color: var(--color-text-primary); }
  .tent { color: var(--color-text-tentative); text-decoration: underline dotted; text-decoration-thickness: var(--border-width-tentative-underline); text-underline-offset: 3px; transition: color var(--motion-duration-tentative-lock-in) var(--easing-snap); }
  .draft { color: var(--color-accent-translate); font-weight: var(--font-weight-medium); margin-right: var(--space-1); }
  .ph { color: var(--color-text-secondary); }
  .caret { display: inline-block; width: 2px; height: 1em; margin-left: 1px; vertical-align: text-bottom; background: var(--color-accent-record); }
  .f-command .caret { background: var(--color-accent-command); }
  .said { color: var(--color-text-primary); }
  .notice .text { white-space: normal; line-height: 1.25; font-weight: var(--font-weight-medium); min-width: 0; }
  .notice q { quotes: "“" "”"; font-weight: var(--font-weight-semibold); }

  /* Buttons: 32 px keycap inside a 36 px hit box (plan-ui §7.2). */
  .ob { flex: none; width: auto; min-width: 36px; height: 36px; padding: 2px; background: none; border: 0; border-radius: var(--radius-md); display: inline-flex; }
  .ob:disabled { cursor: not-allowed; }
  .cap {
    display: inline-flex; align-items: center; justify-content: center; gap: 4px; min-width: 32px; height: 32px; padding: 0;
    background: var(--color-bg-surface); color: var(--color-text-primary); border: var(--border-width-default) solid var(--color-border-control);
    border-radius: var(--radius-sm); box-shadow: var(--elevation-keycap); font-size: var(--type-caption-size); font-weight: var(--font-weight-semibold);
    transition: transform var(--motion-duration-keycap-press) var(--easing-snap), background-color var(--motion-duration-keycap-press) var(--easing-snap);
  }
  .cap.wide { padding: 0 var(--space-2); font-family: var(--font-mono); letter-spacing: var(--tracking-badge); }
  .ob:hover .cap { background: var(--color-bg-active); }
  .ob:active .cap, .cap.on { transform: translateY(1px); box-shadow: var(--elevation-keycap-pressed); background: var(--color-accent-command); color: var(--color-text-on-fill); border-color: var(--color-accent-command); }
  .ob:disabled .cap { background: var(--color-bg-disabled); color: var(--color-text-disabled); border-color: var(--color-border-disabled); box-shadow: none; }
  .chip { background: none; border: 0; padding: 2px 0; border-radius: var(--radius-xs); flex: none; display: inline-flex; }
  .chip :global(.badge) { cursor: pointer; }
  .mini { width: 44px; height: 44px; border-radius: var(--radius-pill); padding: 0; }
  .mini.cap { min-width: 44px; box-shadow: var(--elevation-floating); }
</style>
