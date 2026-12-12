<script lang="ts">
  import { api } from "../lib/api";
  import { app, refreshHistory, saveSettings, toast } from "../lib/app.svelte";
  import Icon from "../lib/Icon.svelte";
  import { LANGS, lang } from "../lib/langs";
  import { copyText, relativeTime } from "../lib/util";

  let q = $state("");
  let filter = $state("all");
  let confirmClear = $state(false);

  const chips = [{ id: "all", label: "All" }, { id: "translated", label: "Translated" }, { id: "undelivered", label: "Undelivered" }, ...LANGS.map((l) => ({ id: l.code, label: l.iso }))];

  const shown = $derived.by(() => {
    const needle = q.trim().toLowerCase();
    return app.history.filter((e) => {
      if (filter === "translated" && e.mode !== "translation") return false;
      if (filter === "undelivered" && e.delivery !== "failed" && e.delivery !== "partial") return false;
      if (LANGS.some((l) => l.code === filter) && e.srcLang !== filter && e.dstLang !== filter) return false;
      // Substring search over both columns: works for every script, including two-character Chinese queries.
      return !needle || e.typedText.toLowerCase().includes(needle) || e.originalText.toLowerCase().includes(needle);
    });
  });

  const badge = (d: string) =>
    d === "failed" ? { cls: "tint-warning", icon: "warningFill", text: "Not Typed — Saved for Copy" }
    : d === "partial" ? { cls: "tint-warning", icon: "warningFill", text: "Partially Typed" }
    : d === "unverified" ? { cls: "plain", icon: "info", text: "Typed, not verified" }
    : { cls: "plain", icon: "check", text: "Typed" };

  async function copy(text: string) {
    toast((await copyText(text)) ? "Copied." : "Couldn't copy.");
  }
  async function del(id: number) {
    await api.historyDelete(id);
    await refreshHistory();
    toast("Entry deleted.");
  }
  async function clearAll() {
    await api.historyClear();
    await refreshHistory();
    confirmClear = false;
    toast("History cleared.");
  }
</script>

<div class="between">
  <h1 class="page-title" tabindex="-1">History</h1>
  <label class="cluster sw">
    <input type="checkbox" role="switch" checked={app.settings.historyEnabled} onchange={(e) => saveSettings({ historyEnabled: e.currentTarget.checked })} />
    <span>{app.settings.historyEnabled ? "Saving history" : "History paused"}</span>
  </label>
</div>

<p class="trust"><Icon name="shield" size={20} /><span>Stored locally on this device only — no audio is ever saved.</span></p>

<div class="stack-sm">
  <label class="lbl">
    <span class="sr-only">Search history</span>
    <span class="search"><Icon name="search" size={20} /><input class="field" type="search" placeholder="Search typed and spoken text" bind:value={q} /></span>
  </label>
  <div class="cluster" role="group" aria-label="Filter">
    {#each chips as c}
      <button class="btn sm chip" aria-pressed={filter === c.id} onclick={() => (filter = c.id)}>{c.label}</button>
    {/each}
  </div>
</div>

{#if shown.length}
  <ul class="stack-sm" aria-label="Dictations, newest first">
    {#each shown as e (e.id)}
      {@const b = badge(e.delivery)}
      <li class="card entry">
        <p class="body" lang={lang(e.dstLang ?? e.srcLang).tag}>{e.typedText || e.undeliveredText}</p>
        {#if e.mode === "translation"}
          <p class="orig"><span class="badge plain"><Icon name="microphone" size={12} />Source</span> <span lang={lang(e.srcLang).tag}>{e.originalText}</span></p>
        {/if}
        <div class="foot">
          <span class="badge {b.cls}"><Icon name={b.icon as any} size={12} />{b.text}</span>
          <span class="badge">{lang(e.srcLang).iso}{e.dstLang ? ` → ${lang(e.dstLang).iso}` : ""}</span>
          <span class="caption">{relativeTime(e.startedAt)}{e.appId ? ` · ${e.appId}` : ""}</span>
          <span class="grow"></span>
          <button class="btn sm" onclick={() => copy(e.undeliveredText ?? e.typedText)} aria-label="Copy text"><Icon name="copy" size={16} />Copy</button>
          {#if e.mode === "translation"}<button class="btn sm" onclick={() => copy(e.originalText)} aria-label="Copy original text">Copy Original</button>{/if}
          <button class="btn sm danger" onclick={() => del(e.id)} aria-label="Delete entry"><Icon name="trash" size={16} />Delete</button>
        </div>
      </li>
    {/each}
  </ul>
{:else}
  <div class="card empty">
    <Icon name="history" size={24} />
    <strong>{app.history.length ? "No matches" : "No dictations yet"}</strong>
    <span class="caption">{app.history.length ? "Try a different search or filter." : "Finished dictations appear here, with whether they reached the app."}</span>
  </div>
{/if}

{#if app.history.length}
  <div class="cluster">
    {#if confirmClear}
      <span>Delete all {app.history.length} entries?</span>
      <button class="btn danger" onclick={clearAll}>Yes, clear all</button>
      <button class="btn" onclick={() => (confirmClear = false)}>Cancel</button>
    {:else}
      <button class="btn danger" onclick={() => (confirmClear = true)}><Icon name="trash" size={16} />Clear All History</button>
    {/if}
  </div>
{/if}

<style>
  .trust { display: flex; gap: var(--space-2); align-items: center; padding: var(--space-3) var(--space-4); background: var(--color-bg-recessed); border-radius: var(--radius-lg); color: var(--color-text-secondary); }
  .sw { cursor: pointer; }
  .search { position: relative; display: block; }
  .search :global(.icon) { position: absolute; left: var(--space-3); top: 50%; transform: translateY(-50%); pointer-events: none; color: var(--color-text-secondary); }
  .search input { padding-left: 40px; }
  .chip[aria-pressed="true"] { background: var(--color-bg-recessed); border-color: var(--color-border-control); font-weight: var(--font-weight-semibold); box-shadow: inset 0 0 0 1px var(--color-border-control); }
  ul { list-style: none; }
  .entry { display: flex; flex-direction: column; gap: var(--space-2); }
  .body { white-space: pre-wrap; overflow-wrap: anywhere; padding-block: var(--space-0-75); }
  .orig { padding: var(--space-2) var(--space-3); background: var(--color-bg-recessed); border-radius: var(--radius-md); color: var(--color-text-secondary); overflow-wrap: anywhere; }
  .foot { display: flex; flex-wrap: wrap; gap: var(--space-2); align-items: center; }
  .grow { flex: 1; }
  .empty { display: flex; flex-direction: column; gap: var(--space-2); align-items: flex-start; }
</style>
