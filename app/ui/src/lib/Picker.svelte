<!-- Language & Mode picker (plan-ui §4.4): a modal <dialog>, so Esc closes it and focus stays inside. -->
<script lang="ts">
  import { app, downloadModels, saveSettings, setPicker } from "./app.svelte";
  import Icon from "./Icon.svelte";
  import { LANGS, lang, missingPacks, requiredPacks, translationAvailable, type Lang } from "./langs";
  import { formatBytes } from "./util";
  import type { Mode } from "./types";

  let dlg: HTMLDialogElement;
  const s = $derived(app.settings);
  const translating = $derived(s.mode === "translation");
  // The phone speaks English and translates out of it (the keyboard has no other recogniser yet).
  const phone = $derived(app.platform.os === "android");
  const script = $derived(s.mandarinScript === "system" ? app.platform.defaultMandarinScript : s.mandarinScript);

  $effect(() => {
    if (app.pickerOpen && !dlg.open) {
      dlg.showModal();
      dlg.querySelector<HTMLElement>('input[name="mode"]:checked')?.focus();
    }
    else if (!app.pickerOpen && dlg.open) dlg.close();
  });

  const dst = $derived(translating ? s.targetLang : null);
  const need = $derived(missingPacks(requiredPacks(app.models, s.mode, s.sourceLang, dst, script)));
  const downloadBytes = $derived(need.reduce((a, p) => a + p.downloadBytes, 0));
  const reverseNeed = $derived(
    translating ? missingPacks(requiredPacks(app.models, "translation", s.targetLang, s.sourceLang, script)).reduce((a, p) => a + p.sizeBytes - p.installedBytes, 0) : 0,
  );
  const canSwap = $derived(translating && translationAvailable(s.sourceLang) && translationAvailable(s.targetLang));

  function setMode(mode: Mode) {
    const patch: Partial<typeof s> = { mode };
    if (mode === "translation") {
      if (s.sourceLang === "yue" || phone) patch.sourceLang = "en";
      const src = patch.sourceLang ?? s.sourceLang;
      if (s.targetLang === src || s.targetLang === "yue") patch.targetLang = LANGS.find((l) => l.code !== src && l.code !== "yue")!.code;
    }
    void saveSettings(patch);
  }
  function setSource(code: string) {
    const patch: Partial<typeof s> = { sourceLang: code };
    if (translating && s.targetLang === code) patch.targetLang = LANGS.find((l) => l.code !== code && l.code !== "yue")!.code;
    void saveSettings(patch);
  }
  const speechUnavailable = (l: Lang) => app.models.some((p) => p.id === `asr-${l.code}` && !p.installed && !p.downloadBytes && p.unavailable.length);
  const srcDisabled = (l: Lang) => speechUnavailable(l) || (translating && (!translationAvailable(l.code) || (phone && l.code !== "en")));
  const dstDisabled = (l: Lang) => !translationAvailable(l.code) || l.code === s.sourceLang;
  const favLabel = (f: { src: string; dst: string | null }) => (f.dst ? `${lang(f.src).iso} → ${lang(f.dst).iso}` : lang(f.src).iso);
  const isFav = $derived(s.favourites?.some((f) => f.src === s.sourceLang && f.dst === dst));
  function applyFav(f: { src: string; dst: string | null }) {
    void saveSettings({ mode: f.dst ? "translation" : "dictation", sourceLang: f.src, targetLang: f.dst ?? s.targetLang });
  }
  function toggleFav() {
    const rest = s.favourites.filter((f) => !(f.src === s.sourceLang && f.dst === dst));
    void saveSettings({ favourites: isFav ? rest : [...rest, { src: s.sourceLang, dst }].slice(-3) });
  }
</script>

<dialog bind:this={dlg} aria-labelledby="picker-title" onclose={() => setPicker(false)} onclick={(e) => e.target === dlg && setPicker(false)}>
  <div class="inner">
    <div class="between">
      <h2 class="section" id="picker-title">Language &amp; mode</h2>
      <button class="btn ghost icon-only" aria-label="Close" onclick={() => setPicker(false)}><Icon name="x" /></button>
    </div>

    <fieldset class="mode">
      <legend class="sr-only">Mode</legend>
      <div class="seg">
        <label><input type="radio" name="mode" checked={!translating} onchange={() => setMode("dictation")} /><span>Speech to Text</span></label>
        <label><input type="radio" name="mode" checked={translating} onchange={() => setMode("translation")} /><span>Speak &amp; Translate</span></label>
      </div>
    </fieldset>

    <div class="cluster">
      <span class="caption">Favourites</span>
      {#each s.favourites ?? [] as f}
        <button class="btn sm" onclick={() => applyFav(f)}><Icon name="microphone" size={16} /><span class="mono">{favLabel(f)}</span></button>
      {/each}
      <button class="btn ghost sm" onclick={toggleFav} aria-pressed={isFav}>{isFav ? "Unpin current" : "Pin current"}</button>
    </div>

    <div class="cols" class:single={!translating}>
      <fieldset>
        <legend class="caption"><Icon name="microphone" size={16} /> YOU SPEAK</legend>
        {#each LANGS as l}
          {@const off = srcDisabled(l)}
          <label class="opt" class:off>
            <input type="radio" name="src" value={l.code} checked={s.sourceLang === l.code} disabled={off} onchange={() => setSource(l.code)} />
            <span class="badge">{l.iso}</span>
            <span lang={l.tag}>{l.endonym}</span>
            <span class="caption">({l.name}){speechUnavailable(l) ? " · unavailable for download" : off ? (phone && translating ? " · translates from English only on the phone" : " · translation unavailable") : ""}</span>
          </label>
        {/each}
      </fieldset>
      {#if translating}
        <fieldset>
          <legend class="caption"><Icon name="keyboard" size={16} /> APP TYPES</legend>
          {#each LANGS as l}
            {@const off = dstDisabled(l)}
            <label class="opt" class:off>
              <input type="radio" name="dst" value={l.code} checked={s.targetLang === l.code} disabled={off} onchange={() => saveSettings({ targetLang: l.code })} />
              <span class="badge">{l.iso}</span>
              <span lang={l.tag}>{l.endonym}</span>
              <span class="caption">({l.name}){l.code === "yue" ? " — unavailable until validated" : ""}</span>
            </label>
          {/each}
        </fieldset>
      {/if}
    </div>

    {#if translating}
      <p class="caption">Cantonese translation is off until it passes accuracy validation. Translating into Cantonese will produce <span lang="yue-Hant-HK">書面語</span> (Standard Written Chinese, HK), not colloquial Cantonese.</p>
    {/if}

    {#if app.modelError}<p role="alert" class="caption">{app.modelError}</p>{/if}

    {#if need.length}
      <div class="banner">
        <Icon name="download" />
        <div class="body">
          <span><strong>Missing for {lang(s.sourceLang).iso}{translating ? ` → ${lang(s.targetLang).iso}` : ""}:</strong> {need.map((p) => p.label).join(" + ")}</span>
          {#each need.flatMap((p) => p.unavailable) as reason}<span class="caption">{reason}</span>{/each}
          {#if downloadBytes}
            <div class="actions">
              <button class="btn" disabled={!!app.modelOperation} onclick={() => downloadModels(need)}>
                {app.modelOperation ? "Downloading…" : `Download ${formatBytes(downloadBytes)}`}
              </button>
            </div>
          {/if}
        </div>
      </div>
    {:else}
      <div class="banner success"><Icon name="checkCircle" /><div class="body"><span>All packs for this configuration are installed.</span></div></div>
    {/if}

    {#if translating}
      <div class="cluster">
        <button class="btn" disabled={!canSwap} onclick={() => saveSettings({ sourceLang: s.targetLang, targetLang: s.sourceLang })}>
          <Icon name="swap" size={16} /> Swap{reverseNeed ? ` ↓ Needs ${formatBytes(reverseNeed)}` : ""}
        </button>
        {#if reverseNeed}<span class="caption">The reverse direction needs its own speech and translation packs.</span>{/if}
      </div>
    {/if}

    <div class="between"><span class="caption">Choices apply immediately.</span><button class="btn primary" onclick={() => setPicker(false)}>Done</button></div>
  </div>
</dialog>

<style>
  dialog {
    padding: 0; border: var(--border-width-default) solid var(--color-border-control); border-radius: var(--radius-xl);
    background: var(--color-bg-surface); color: var(--color-text-primary); box-shadow: var(--elevation-floating);
    width: min(680px, calc(100vw - 24px)); max-height: calc(100vh - 24px); overflow: auto; animation: pop var(--motion-duration-popover-enter) var(--easing-snap) both;
  }
  dialog::backdrop { background: color-mix(in srgb, var(--color-bg-recessed) 70%, transparent); }
  .inner { padding: var(--space-5); display: flex; flex-direction: column; gap: var(--space-4); }
  fieldset { border: 0; margin: 0; padding: 0; min-width: 0; display: flex; flex-direction: column; gap: var(--space-1); }
  .mode { align-items: flex-start; }
  .cols { display: grid; grid-template-columns: 1fr 1fr; gap: var(--space-4); }
  .cols.single { grid-template-columns: 1fr; }
  @media (max-width: 520px) { .cols { grid-template-columns: 1fr; } }
  legend { display: flex; align-items: center; gap: var(--space-1); padding: 0 0 var(--space-2); letter-spacing: var(--tracking-badge); font-weight: var(--font-weight-semibold); }
  .opt { display: flex; flex-wrap: wrap; align-items: center; gap: var(--space-2); min-height: 40px; padding: var(--space-1) var(--space-2); border-radius: var(--radius-md); cursor: pointer; }
  .opt:hover { background: var(--color-bg-active); }
  .opt.off { background: var(--color-bg-disabled); color: var(--color-text-disabled); cursor: not-allowed; border: var(--border-width-default) dashed var(--color-border-disabled); }
  .opt.off .caption, .opt.off .badge { color: var(--color-text-disabled); }
  :global([data-platform="android"]) dialog { max-height: calc(100dvh - var(--safe-top) - var(--safe-bottom) - 24px); }
  :global([data-platform="android"]) .opt { min-height: var(--touch); }
</style>
