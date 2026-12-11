<script lang="ts">
  import { app, refreshModels, toast } from "../lib/app.svelte";
  import Icon from "../lib/Icon.svelte";
  import { copyText, formatBytes } from "../lib/util";

  const used = $derived(app.models.reduce((a, m) => a + m.sizeBytes, 0));
  const free = $derived(app.storage.freeBytes);
  const pct = $derived(free === null ? 0 : Math.max(2, Math.round((used / (used + free)) * 100)));
  let scanning = $state(false);
  async function rescan() {
    scanning = true;
    await refreshModels();
    scanning = false;
    toast("Models folder scanned.");
  }
</script>

<div class="between">
  <h1 class="page-title" tabindex="-1">Models</h1>
  <button class="btn" onclick={rescan} disabled={scanning}><Icon name="spinner" size={16} spin={scanning} />Rescan</button>
</div>

<section class="card stack-sm" aria-labelledby="stor">
  <h2 class="section" id="stor">Storage</h2>
  <div class="bar" role="img" aria-label="TalkType packs {formatBytes(used)}{free === null ? '' : `, free space ${formatBytes(free)}`}">
    <i style:width="{pct}%"></i>
  </div>
  <div class="between caption">
    <span><span class="mono">{formatBytes(used)}</span> TalkType packs installed</span>
    {#if free !== null}<span><span class="mono">{formatBytes(free)}</span> free on this device</span>{/if}
  </div>
  <p class="caption">Downloads fetch static signed model packs. Once installed, all speech recognition and translation run 100% offline on your device.</p>
  <div class="cluster">
    <button class="btn" aria-disabled="true" aria-describedby="imp"><Icon name="upload" size={16} />Import Offline Pack (.ttpack)…</button>
    <span class="caption" id="imp">Pack import arrives with the pack format.</span>
  </div>
</section>

<section class="stack-sm" aria-labelledby="inst">
  <h2 class="section" id="inst">On this device</h2>
  {#if app.models.length}
    <ul class="rows">
      {#each app.models as m (m.id)}
        <li class="row">
          <div class="grow">
            <span class="mono id">{m.id}</span>
            <span class="caption">{m.versions.length ? m.versions.map((v) => `v${v}`).join(", ") : "no version folder"}</span>
          </div>
          <span class="badge tint-success"><Icon name="check" size={12} />Installed</span>
          <span class="mono">{formatBytes(m.sizeBytes)}</span>
        </li>
      {/each}
    </ul>
  {:else}
    <div class="card empty">
      <Icon name="pack" size={24} />
      <strong>No models installed yet</strong>
      <span class="caption">TalkType looks for packs in this folder, one <span class="mono">&lt;id&gt;/&lt;version&gt;/</span> folder each:</span>
      <div class="cluster">
        <code class="mono path">{app.platform.modelsDir}</code>
        <button class="btn sm" onclick={async () => toast((await copyText(app.platform.modelsDir)) ? "Folder path copied." : "Couldn't copy the path.")}><Icon name="copy" size={16} />Copy path</button>
      </div>
    </div>
  {/if}
  <p class="caption">The downloadable catalogue (Core pack, five speech packs, translation pairs) arrives with the model task. This list shows what is on disk now.</p>
</section>

<style>
  .bar { height: 12px; border-radius: var(--radius-pill); background: var(--color-bg-recessed); border: var(--border-width-default) solid var(--color-border-control); overflow: hidden; }
  .bar i { display: block; height: 100%; background: var(--color-accent-translate); }
  .id { font-weight: var(--type-badge-mono-weight); }
  .empty { display: flex; flex-direction: column; align-items: flex-start; gap: var(--space-2); }
  .path { overflow-wrap: anywhere; padding: var(--space-1) var(--space-2); background: var(--color-bg-recessed); border-radius: var(--radius-xs); font-size: var(--type-caption-size); }
</style>
