<script lang="ts">
  import { app, deleteModels, downloadModels, refreshModels, toast } from "../lib/app.svelte";
  import Icon from "../lib/Icon.svelte";
  import { copyText, formatBytes } from "../lib/util";

  const used = $derived(app.models.reduce((a, m) => a + m.installedBytes, 0));
  const free = $derived(app.storage.freeBytes);
  const pct = $derived(free && used ? Math.max(2, Math.round((used / (used + free)) * 100)) : 0);
  const groups = [
    { name: "Shared models", prefix: "core" },
    { name: "Speech recognition", prefix: "asr-" },
    { name: "Translation", prefix: "mt-" },
  ];
  let scanning = $state(false);
  async function rescan() {
    scanning = true;
    app.modelError = "";
    await refreshModels();
    scanning = false;
  }
</script>

<div class="between">
  <h1 class="page-title" tabindex="-1">Models</h1>
  <button class="btn" onclick={rescan} disabled={scanning || !!app.modelOperation}><Icon name="spinner" size={16} spin={scanning} />Rescan</button>
</div>

<section class="card stack-sm" aria-labelledby="stor">
  <h2 class="section" id="stor">Storage</h2>
  {#if free !== null}
    <div class="bar" role="img" aria-label="{formatBytes(used)} in TalkType packs, {formatBytes(free)} free">
      <i style:width="{pct}%"></i>
    </div>
  {/if}
  <div class="between caption">
    <span><span class="mono">{formatBytes(used)}</span> in TalkType packs</span>
    {#if free !== null}<span><span class="mono">{formatBytes(free)}</span> free on this device</span>{/if}
  </div>
  <p class="caption">TalkType verifies model downloads and processes speech on your device.</p>
  <div class="cluster">
    <code class="mono path">{app.platform.modelsDir}</code>
    <button class="btn sm" onclick={async () => toast((await copyText(app.platform.modelsDir)) ? "Folder path copied." : "Couldn't copy the path.")}>
      <Icon name="copy" size={16} />Copy path
    </button>
  </div>
</section>

{#if app.modelError}<p class="banner" role="alert">{app.modelError}</p>{/if}

{#each groups as group (group.prefix)}
  <section class="stack-sm" aria-labelledby={"packs-" + group.prefix}>
    <h2 class="section" id={"packs-" + group.prefix}>{group.name}</h2>
    <ul class="rows">
      {#each app.models.filter((p) => p.id.startsWith(group.prefix)) as pack (pack.id)}
        {@const operation = app.modelOperation?.id === pack.id ? app.modelOperation : null}
        <li class="row">
          <div class="grow">
            <strong>{pack.label}</strong>
            <span class="caption">{formatBytes(pack.sizeBytes)} · {pack.installed ? "Installed" : pack.installedBytes ? "Partly installed" : "Not installed"}</span>
            {#each pack.unavailable as reason}<span class="caption">{reason}</span>{/each}
            <details class="caption">
              <summary>Licences and attribution</summary>
              {#each pack.licences as licence}<div>{licence}</div>{/each}
            </details>
            {#if operation && !operation.deleting}
              <label class="caption">Downloading {pack.label}
                <progress value={operation.progress?.completedBytes} max={operation.progress?.totalBytes ?? 1}></progress>
              </label>
            {/if}
          </div>
          {#if pack.downloadBytes}
            <button class="btn sm" disabled={!!app.modelOperation} onclick={() => downloadModels([pack])}>
              <Icon name="download" size={16} />Download {formatBytes(pack.downloadBytes)}
            </button>
          {/if}
          {#if pack.deletable}
            <button class="btn sm" disabled={!!app.modelOperation} onclick={() => deleteModels(pack.id)}>
              {operation?.deleting ? "Deleting…" : "Delete"}
            </button>
          {/if}
        </li>
      {/each}
    </ul>
  </section>
{/each}

<style>
  .bar { height: 12px; border-radius: var(--radius-pill); background: var(--color-bg-recessed); border: var(--border-width-default) solid var(--color-border-control); overflow: hidden; }
  .bar i { display: block; height: 100%; background: var(--color-accent-translate); }
  .path { overflow-wrap: anywhere; padding: var(--space-1) var(--space-2); background: var(--color-bg-recessed); border-radius: var(--radius-xs); font-size: var(--type-caption-size); }
  progress { display: block; width: 100%; accent-color: var(--color-accent-translate); }
</style>
