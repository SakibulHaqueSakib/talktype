<!-- First run (plan-ui §4.8): languages → setup → 20-second tryout. No account. -->
<script lang="ts">
  import { api } from "../lib/api";
  import { app, downloadModels, navigate, onAndroid, saveSettings } from "../lib/app.svelte";
  import KeyboardSetup from "../lib/KeyboardSetup.svelte";
  import Icon from "../lib/Icon.svelte";
  import { LANGS, lang, missingPacks, requiredPacks, translationAvailable } from "../lib/langs";
  import { formatBytes } from "../lib/util";
  import Logo from "../lib/Logo.svelte";

  const step = $derived(app.onboardingStep);
  const s = $derived(app.settings);
  let target = $state<string>(app.settings.mode === "translation" ? app.settings.targetLang : "");
  let reverse = $state(false);
  let mic = $state<"idle" | "ok" | "denied">("idle");

  const script = $derived(s.mandarinScript === "system" ? app.platform.defaultMandarinScript : s.mandarinScript);
  const wanted = $derived.by(() => {
    const packs = requiredPacks(app.models, target ? "translation" : "dictation", s.sourceLang, target || null, script);
    if (target && reverse) packs.push(...requiredPacks(app.models, "translation", target, s.sourceLang, script));
    const seen = new Set<string>();
    return packs.filter((p) => !seen.has(p.id) && seen.add(p.id));
  });
  const todo = $derived(missingPacks(wanted));
  const downloadBytes = $derived(todo.reduce((a, p) => a + p.downloadBytes, 0));
  const speechUnavailable = (code: string) => app.models.some((p) => p.id === `asr-${code}` && !p.installed && !p.downloadBytes && p.unavailable.length);

  const go = (n: number) => navigate(`onboarding/${n}`);
  const heading = (node: HTMLElement) => node.focus();

  async function next1() {
    await saveSettings(target ? { mode: "translation", targetLang: target, ...(onAndroid() ? { sourceLang: "en" } : {}) } : { mode: "dictation" });
    if (downloadBytes) void downloadModels(todo);
    go(2);
  }
  async function askMic() {
    try {
      const st = await navigator.mediaDevices.getUserMedia({ audio: true });
      st.getTracks().forEach((t) => t.stop());
      mic = "ok";
    } catch {
      mic = "denied";
    }
  }
  async function finish() {
    await saveSettings({ onboarded: true });
    navigate("home");
  }
</script>

<div class="wrap">
  <header class="hero">
    <Logo size={44} />
    <span class="wm">TalkType<span class="cursor" aria-hidden="true"></span></span>
  </header>

  <ol class="steps" aria-label="Setup progress">
    {#each ["Languages", "Setup", "Try it"] as label, i}
      <li aria-current={step === i + 1 ? "step" : undefined} class:done={step > i + 1}>
        <span class="n">{step > i + 1 ? "✓" : i + 1}</span><span>{label}</span>
      </li>
    {/each}
  </ol>

  {#if step === 1}
    <section class="card stack" aria-labelledby="h1">
      <h1 class="hero-title hero" id="h1" tabindex="-1" use:heading>Welcome to TalkType</h1>
      <p class="muted">Speak in 5 languages. Type across your apps — privately on your device, offline after model setup. No account.</p>

      <fieldset>
        <legend>I speak</legend>
        <div class="seg wrapseg">
          {#each LANGS as l}
            <label><input type="radio" name="spoken" checked={s.sourceLang === l.code} disabled={speechUnavailable(l.code) || (onAndroid() && !!target && l.code !== "en")} onchange={() => { saveSettings({ sourceLang: l.code }); if (target === l.code) target = ""; }} /><span><span class="mono">{l.iso}</span>&nbsp;<span lang={l.tag}>{l.endonym}</span>{#if speechUnavailable(l.code)} · unavailable{:else if onAndroid() && target && l.code !== "en"} · not with translation on the phone{/if}</span></label>
          {/each}
        </div>
      </fieldset>

      <label class="lbl">Translate to <span class="caption">optional: the app receives only the translation</span>
        <select class="field" bind:value={target} disabled={!translationAvailable(s.sourceLang)}>
          <option value="">No translation (dictation only)</option>
          {#each LANGS.filter((l) => l.code !== s.sourceLang && translationAvailable(l.code)) as l}<option value={l.code}>{l.iso} · {l.name}</option>{/each}
        </select>
        {#if !translationAvailable(s.sourceLang)}<span class="caption">Cantonese translation is unavailable until validated.</span>{/if}
      </label>
      {#if target && !onAndroid()}
        <label class="cluster"><input type="checkbox" bind:checked={reverse} /> <span>Also install reverse direction ({lang(target).iso} → {lang(s.sourceLang).iso})</span></label>
      {/if}

      <div class="breakdown" aria-live="polite">
        <span class="caption">{todo.length ? "Needs" : "Everything for this choice is installed."}</span>
        {#if todo.length}
          <span>{todo.map((p) => p.label).join(" + ")}</span>
          {#each todo.flatMap((p) => p.unavailable) as reason}<span class="caption">{reason}</span>{/each}
        {/if}
      </div>

      <div class="cluster">
        <button class="btn primary" onclick={next1}>{downloadBytes ? `Download ${formatBytes(downloadBytes)} & continue` : "Continue"}<Icon name="arrowRight" size={16} /></button>
        <button class="btn ghost" aria-disabled="true" aria-describedby="imp-n"><Icon name="upload" size={16} />Import Offline Pack (.ttpack)…</button>
      </div>
      <p class="caption" id="imp-n">Offline pack import is unavailable.</p>
    </section>
  {:else if step === 2}
    <section class="card stack" aria-labelledby="h2">
      <h1 class="hero-title hero" id="h2" tabindex="-1" use:heading>{onAndroid() ? "Set up your phone" : "Set up your computer"}</h1>

      {#if onAndroid()}
        <div class="stack-sm">
          <h2 class="section">Keyboard &amp; microphone</h2>
          <p class="muted">TalkType types through its own keyboard. Switch it on, choose it, and allow the microphone. TalkType processes speech in device memory and never saves or transmits audio.</p>
          <KeyboardSetup />
        </div>
        <div class="stack-sm">
          <h2 class="section">What TalkType can't type into</h2>
          <ul class="plain">
            <li>Password fields: TalkType turns the microphone off and shows basic typing.</li>
            <li>Apps that refuse third-party keyboards.</li>
          </ul>
        </div>
      {:else}
      <div class="stack-sm">
        <h2 class="section">Microphone</h2>
        <p class="muted">TalkType processes speech in device memory and never saves or transmits audio.</p>
        <div class="cluster">
          <button class="btn" onclick={askMic}><Icon name="microphone" size={16} />Allow Microphone</button>
          {#if mic === "ok"}<span class="badge tint-success"><Icon name="check" size={12} />Allowed</span>{/if}
          {#if mic === "denied"}<span class="badge tint-warning"><Icon name="warning" size={12} />Not allowed yet — TalkType asks again when you start dictating</span>{/if}
        </div>
      </div>
      <hr />
      <div class="stack-sm">
        <h2 class="section">Shortcuts{app.platform.os === "linux" ? " & typing route" : ""}</h2>
        <div class="rows">
          <div class="row"><span class="grow">Start / stop dictation</span>{#each s.toggleHotkey.split("+") as k}<span class="kbd">{k}</span>{/each}</div>
          <div class="row"><span class="grow">Hold for voice commands</span><span class="kbd">{s.commandKey}</span></div>
        </div>
        {#if app.platform.os === "linux"}
          {#if app.platform.session === "wayland"}
            <div class="banner"><Icon name="warning" /><div class="body"><strong>Wayland session{app.platform.desktop ? ` (${app.platform.desktop})` : ""}</strong>
              <span>Full typing in all five scripts needs the TalkType input method (IBus on GNOME, Fcitx5 on KDE) and a shortcut bound through the compositor. Wayland may support only toggle shortcuts, so say “Hey TalkType” for commands. Set the input method up before recording.</span></div></div>
          {:else}
            <div class="banner success"><Icon name="checkCircle" /><div class="body"><strong>X11 session — ready</strong>
              <span>TalkType types by key injection and registers the shortcuts above, with conflict detection.</span></div></div>
          {/if}
        {:else if app.platform.os === "windows"}
          <p class="caption">Windows blocks regular apps from typing into Administrator windows. TalkType keeps the spoken text so you can copy it with one click.</p>
        {:else if app.platform.os === "macos"}
          <p class="caption">Enable TalkType under Privacy &amp; Security → Accessibility and Input Monitoring. Dictation pauses automatically in password fields.</p>
        {/if}
      </div>
      <div class="stack-sm">
        <h2 class="section">What TalkType can't type into</h2>
        <ul class="plain">
          <li>Password and other secure fields: TalkType pauses there.</li>
          <li>Apps run as administrator: the text is kept for Copy.</li>
        </ul>
      </div>
      {/if}
      <div class="between"><button class="btn" onclick={() => go(1)}><Icon name="arrowLeft" size={16} />Back</button><button class="btn primary" onclick={() => go(3)}>Continue<Icon name="arrowRight" size={16} /></button></div>
    </section>
  {:else}
    <section class="card stack" aria-labelledby="h3">
      <h1 class="hero-title hero" id="h3" tabindex="-1" use:heading>Try it in 20 seconds</h1>
      <ol class="try">
        {#if onAndroid()}
          <li><span class="n">1</span><span>Tap the box below, switch to the TalkType keyboard, tap <strong>Mic</strong>, speak a sentence and pause briefly. Watch the dotted text firm up with punctuation.</span></li>
          <li><span class="n">2</span><span>Hold <strong>HOLD CMD</strong> (or say “Hey TalkType”) and say “delete last word”. Words are only erased on a command.</span></li>
        {:else}
          <li><span class="n">1</span><span>Press <span class="kbd">{s.toggleHotkey}</span>, speak a sentence and pause briefly. Watch the dotted text firm up with punctuation.</span></li>
          <li><span class="n">2</span><span>Hold <span class="kbd">{s.commandKey}</span> (or say “Hey TalkType”) and say “delete last word”. Words are only erased on a command.</span></li>
        {/if}
      </ol>
      <label class="lbl">Practice here
        <textarea class="field" rows="4" lang={lang(s.sourceLang).tag} placeholder={onAndroid() ? "Tap here, then use the mic on the TalkType keyboard." : "Click here, then start dictation."}></textarea>
      </label>
      <div class="between">
        <button class="btn" onclick={() => go(2)}><Icon name="arrowLeft" size={16} />Back</button>
        <div class="cluster">
          {#if !onAndroid()}<button class="btn record" onclick={() => api.dictationToggle()}><Icon name="microphoneFill" size={16} />{app.session.kind === "idle" ? "Start dictation" : "Stop dictation"}</button>{/if}
          <button class="btn primary" onclick={finish}>Finish<Icon name="check" size={16} /></button>
        </div>
      </div>
    </section>
  {/if}
</div>

<style>
  .wrap { width: min(640px, 100%); display: flex; flex-direction: column; gap: var(--space-5); align-self: flex-start; }
  .hero { display: flex; align-items: center; gap: var(--space-3); }
  .wm { font-size: var(--type-onboarding-title-size); line-height: var(--type-onboarding-title-line-height); font-weight: var(--type-onboarding-title-weight); letter-spacing: var(--type-onboarding-title-tracking); }
  .cursor { display: inline-block; width: 4px; height: 0.95em; margin-left: 2px; vertical-align: -0.12em; background: var(--color-accent-record); }
  .hero-title { margin: 0; }
  header.hero { padding-top: var(--space-4); }
  .steps { display: flex; flex-wrap: wrap; gap: var(--space-2) var(--space-4); list-style: none; padding: 0; margin: 0; }
  .steps li { display: flex; align-items: center; gap: var(--space-2); color: var(--color-text-secondary); }
  .steps li[aria-current="step"] { color: var(--color-text-primary); font-weight: var(--font-weight-semibold); }
  .n { display: inline-flex; align-items: center; justify-content: center; width: 24px; height: 24px; border-radius: var(--radius-pill); border: var(--border-width-default) solid var(--color-border-control); font-family: var(--font-mono); font-size: var(--type-badge-mono-size); }
  li[aria-current="step"] .n { background: var(--color-text-primary); color: var(--color-bg-surface); }
  li.done .n { background: var(--color-status-success); border-color: var(--color-status-success); color: var(--color-text-on-fill); }
  fieldset { border: 0; padding: 0; margin: 0; display: flex; flex-direction: column; gap: var(--space-2); min-width: 0; }
  legend { font-weight: var(--font-weight-medium); padding: 0 0 var(--space-2); }
  .wrapseg { border-radius: var(--radius-lg); }
  .wrapseg span { white-space: nowrap; }
  .breakdown { display: flex; flex-direction: column; gap: var(--space-1); padding: var(--space-3); background: var(--color-bg-recessed); border-radius: var(--radius-md); }
  .plain { list-style: disc; padding-left: var(--space-5); display: flex; flex-direction: column; gap: var(--space-1); color: var(--color-text-secondary); }
  .try { list-style: none; padding: 0; margin: 0; display: flex; flex-direction: column; gap: var(--space-3); }
  .try li { display: flex; gap: var(--space-3); align-items: flex-start; }
  .try .n { flex: none; margin-top: 1px; }
</style>
