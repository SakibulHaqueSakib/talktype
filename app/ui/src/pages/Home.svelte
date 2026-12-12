<script lang="ts">
  import { api } from "../lib/api";
  import { app, navigate, onAndroid, setPicker, toast } from "../lib/app.svelte";
  import KeyboardSetup from "../lib/KeyboardSetup.svelte";
  import Icon from "../lib/Icon.svelte";
  import { lang, missingPacks, requiredPacks } from "../lib/langs";
  import Picker from "../lib/Picker.svelte";
  import { copyText } from "../lib/util";

  const s = $derived(app.settings);
  const running = $derived(app.session.kind !== "idle");
  const translating = $derived(s.mode === "translation");
  const script = $derived(s.mandarinScript === "system" ? app.platform.defaultMandarinScript : s.mandarinScript);
  const need = $derived(missingPacks(requiredPacks(app.models, s.mode, s.sourceLang, translating ? s.targetLang : null, script)));
  const stateLabel = $derived(
    {
      idle: "Ready",
      loading: app.session.kind === "loading" ? app.session.message : "",
      listening: "Listening",
      command: "Command",
      finishing: "Finishing…",
    }[app.session.kind],
  );

  async function copyRescue() {
    if (app.rescue && (await copyText(app.rescue))) {
      toast("Copied. Paste it where you wanted it.");
    } else toast("Couldn't copy. Select the text and copy it by hand.");
  }
</script>

<div class="between">
  <h1 class="page-title" tabindex="-1">Home</h1>
  <span class="badge tint-success narrow-only"><Icon name="shield" size={14} />On-Device · Offline Ready</span>
</div>

{#if app.rescue}
  <div class="banner" role="alert">
    <Icon name="clipboard" size={24} />
    <div class="body">
      <strong>Couldn't type into the target window — text saved</strong>
      <q class="saved" lang={lang(s.sourceLang).tag}>{app.rescue}</q>
      <div class="actions">
        <button class="btn primary" onclick={copyRescue}><Icon name="copy" size={16} />Copy Text</button>
        <button class="btn" onclick={() => navigate("onboarding/2")}>Fix Input Setup</button>
        <button class="btn ghost" onclick={() => (app.rescue = null)}>Dismiss</button>
      </div>
    </div>
  </div>
{/if}

{#if !onAndroid() && app.platform.session === "wayland"}
  <div class="banner" role="note">
    <Icon name="warning" size={24} />
    <div class="body">
      <strong>Set up TalkType Input Method before recording</strong>
      <span>This is a Wayland session. Typing into other apps needs the TalkType input method (IBus or Fcitx5) and a compositor-approved shortcut.</span>
      <div class="actions"><button class="btn" onclick={() => navigate("onboarding/2")}>Complete Input Setup</button></div>
    </div>
  </div>
{/if}

{#if onAndroid()}
  <section class="card stack-sm" aria-labelledby="kbs">
    <h2 class="section" id="kbs">Keyboard</h2>
    <KeyboardSetup />
  </section>
{:else}
<section class="card stack-sm" aria-labelledby="sess">
  <h2 class="section" id="sess">Dictation</h2>
  <div class="between">
    <div class="cluster">
      {#if running}
        <button class="btn record big" onclick={() => api.dictationToggle()}><Icon name="stopFill" size={20} />Stop dictation</button>
      {:else}
        <button class="btn record big" onclick={() => api.dictationToggle()}><Icon name="microphoneFill" size={20} />Start dictation</button>
      {/if}
      <span class="badge {running ? 'fill-record' : ''}" aria-live="off">{stateLabel}</span>
    </div>
    <span class="caption">or press <span class="kbd">{s.toggleHotkey}</span></span>
  </div>
  <p class="caption">While you dictate, a small overlay at the bottom of the screen shows what TalkType hears. Everything runs on this device.</p>
</section>
{/if}

<section class="card stack-sm" aria-labelledby="lm">
  <div class="between">
    <h2 class="section" id="lm">Language &amp; mode</h2>
    <button class="btn" onclick={() => setPicker(true)}>Change…</button>
  </div>
  <div class="cluster langs">
    <span class="badge fill-{translating ? 'translate' : 'record'}">{translating ? "Speak & Translate" : "Speech to Text"}</span>
    <Icon name="microphone" size={16} />
    <span class="badge">{lang(s.sourceLang).iso}</span>
    <span lang={lang(s.sourceLang).tag}>{lang(s.sourceLang).endonym}</span>
    {#if translating}
      <Icon name="arrowRight" size={16} />
      <Icon name="keyboard" size={16} />
      <span class="badge">{lang(s.targetLang).iso}</span>
      <span lang={lang(s.targetLang).tag}>{lang(s.targetLang).endonym}</span>
    {/if}
  </div>
  {#if need.length}
    <p class="caption"><Icon name="download" size={16} /> Missing: {need.map((p) => p.label).join(", ")}. Open <button class="link" onclick={() => navigate("models")}>Models</button>.</p>
  {/if}
</section>

<section class="card stack-sm" aria-labelledby="sb">
  <h2 class="section" id="sb">Test sandbox</h2>
  <label class="lbl" for="sandbox">
    Try dictation, translation and commands here
    {#if onAndroid()}
      <span class="caption">Tap the box, switch to the TalkType keyboard, tap the mic and speak. Say “Hey TalkType”, then “delete last word”. Nothing you type here is saved.</span>
    {:else}
      <span class="caption">Say “Hey TalkType” or hold <span class="kbd">{s.commandKey}</span>, then “delete last word”. Nothing you type here is saved.</span>
    {/if}
  </label>
  <textarea id="sandbox" class="field" rows="4" lang={lang(s.sourceLang).tag} placeholder={onAndroid() ? "Tap here, then use the mic on the TalkType keyboard." : "Click here, then start dictation."}></textarea>
</section>

<Picker />

<style>
  .big { min-height: 48px; padding-inline: var(--space-5); }
  .saved { quotes: "“" "”"; padding: var(--space-2) var(--space-3); background: var(--color-bg-surface); border-radius: var(--radius-md); border: var(--border-width-default) solid var(--color-border-subtle); display: block; overflow-wrap: anywhere; }
  .langs { font-size: var(--type-body-size); }
  .link { background: none; border: 0; padding: 0; text-decoration: underline; color: var(--color-accent-command); }
</style>
