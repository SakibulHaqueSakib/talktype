<script lang="ts">
  import { api } from "../lib/api";
  import { app, onAndroid, refreshWords, saveSettings, toast } from "../lib/app.svelte";
  import Icon from "../lib/Icon.svelte";
  import { LANGS } from "../lib/langs";
  import type { Word } from "../lib/types";

  let written = $state("");
  let sounds = $state("");
  let scope = $state("all");
  let q = $state("");
  let sort = $state<"recent" | "az">("recent");
  let editing = $state<Word | null>(null);
  let editSounds = $state("");
  let err = $state("");
  let fileEl = $state<HTMLInputElement>();

  const wake = /hey[\s,.-]*talk[\s,.-]*type/i;
  const collision = $derived(app.settings.wakeWord && (wake.test(written) || wake.test(sounds)));

  const list = $derived(
    app.words
      .filter((w) => !q.trim() || (w.written + " " + w.soundsLike.join(" ")).toLowerCase().includes(q.trim().toLowerCase()))
      .toSorted((a, b) => (sort === "az" ? a.written.localeCompare(b.written) : b.createdAt - a.createdAt)),
  );

  const split = (s: string) => s.split(",").map((x) => x.trim()).filter(Boolean);

  async function add(e: SubmitEvent) {
    e.preventDefault();
    err = "";
    try {
      app.words = await api.wordsSave({ id: 0, written, soundsLike: split(sounds), langs: scope === "all" ? [] : [scope], createdAt: 0 });
      toast(`Added “${written.trim()}”.`);
      written = sounds = "";
    } catch (x) {
      err = String(x);
    }
  }
  async function saveEdit() {
    if (!editing) return;
    try {
      app.words = await api.wordsSave({ ...editing, soundsLike: split(editSounds) });
      editing = null;
    } catch (x) {
      toast(String(x));
    }
  }
  async function del(w: Word) {
    app.words = await api.wordsDelete(w.id);
    toast(`Deleted “${w.written}”.`);
  }
  async function exportWords() {
    toast(`Exported to ${await api.wordsExport()}`);
  }
  async function importFile(e: Event) {
    const f = (e.currentTarget as HTMLInputElement).files?.[0];
    if (!f) return;
    const r = await api.wordsImport(await f.text());
    app.words = r.words;
    toast(`Imported ${r.added} word${r.added === 1 ? "" : "s"}.`);
    (e.currentTarget as HTMLInputElement).value = "";
  }
</script>

<h1 class="page-title" tabindex="-1">Words</h1>
<p class="muted">Names, places and terms. The written form keeps its exact spelling and capitalisation (<span class="mono">iPhone</span> stays <span class="mono">iPhone</span>). Up to 1,000 words, stored on this device.</p>

<form class="card stack-sm" onsubmit={add} aria-label="Add a word">
  <div class="grid">
    <label class="lbl">Written form
      <input class="field" bind:value={written} required placeholder="Chattogram" autocomplete="off" spellcheck="false" />
    </label>
    <label class="lbl">Sounds like <span class="caption">optional, comma-separated</span>
      <input class="field" bind:value={sounds} placeholder="chatgaon, chittagong" autocomplete="off" spellcheck="false" />
    </label>
    <label class="lbl">Language
      <select class="field" bind:value={scope}>
        <option value="all">All languages</option>
        {#each LANGS as l}<option value={l.code}>{l.iso} · {l.name}</option>{/each}
      </select>
    </label>
  </div>
  {#if collision}
    <div class="banner" role="alert">
      <Icon name="warning" />
      <div class="body">
        <span>Dictating this phrase could start voice-command listening. {#if onAndroid()}Hold <strong>HOLD CMD</strong>{:else}Hold <span class="kbd">{app.settings.commandKey}</span>{/if} to give commands instead, or turn off the spoken wake phrase.</span>
        <div class="actions"><button type="button" class="btn sm" onclick={() => saveSettings({ wakeWord: false })}>Turn off “Hey TalkType”</button></div>
      </div>
    </div>
  {/if}
  {#if err}<p class="caption" role="alert" style:color="var(--color-status-error)">{err}</p>{/if}
  <div><button class="btn primary" type="submit"><Icon name="plus" size={16} />Add</button></div>
</form>

<div class="between">
  <label class="lbl grow search"><span class="sr-only">Search words</span><input class="field" type="search" placeholder="Search words" bind:value={q} /></label>
  <label class="cluster"><span class="caption">Sort</span>
    <select class="field narrow" bind:value={sort}><option value="recent">Recent</option><option value="az">A–Z</option></select>
  </label>
</div>

{#if list.length}
  <ul class="rows" aria-label="Custom words">
    {#each list as w (w.id)}
      <li class="row">
        {#if editing && editing.id === w.id}
          <div class="grow edit">
            <input class="field" aria-label="Written form" bind:value={editing.written} />
            <input class="field" aria-label="Sounds like, comma-separated" bind:value={editSounds} />
          </div>
          <div class="cluster">
            <button class="btn sm primary" onclick={saveEdit}><Icon name="check" size={16} />Save</button>
            <button class="btn sm" onclick={() => (editing = null)}>Cancel</button>
          </div>
        {:else}
          <div class="grow">
            <strong>{w.written}</strong>
            {#if w.soundsLike.length}<span class="caption">sounds like {w.soundsLike.join(", ")}</span>{/if}
          </div>
          <span class="badge plain">{w.langs.length ? w.langs.map((c: string) => c.toUpperCase()).join(" ") : "ALL"}</span>
          <button class="btn sm" aria-label="Edit {w.written}" onclick={() => { editing = { ...w }; editSounds = w.soundsLike.join(", "); }}><Icon name="pencil" size={16} />Edit</button>
          <button class="btn sm danger" aria-label="Delete {w.written}" onclick={() => del(w)}><Icon name="trash" size={16} />Delete</button>
        {/if}
      </li>
    {/each}
  </ul>
{:else}
  <div class="card stack-sm"><Icon name="words" size={24} /><strong>{app.words.length ? "No matches" : "No custom words yet"}</strong>
    <span class="caption">{app.words.length ? "Try another search." : "Add a name above, or import a plain-text list."}</span></div>
{/if}

<div class="cluster">
  <button class="btn" onclick={exportWords} disabled={!app.words.length}><Icon name="download" size={16} />Export (.txt)</button>
  <button class="btn" onclick={() => fileEl?.click()}><Icon name="upload" size={16} />Import (.txt)</button>
  <input class="sr-only" type="file" accept=".txt,text/plain" tabindex="-1" aria-hidden="true" bind:this={fileEl} onchange={importFile} />
  <span class="caption">One word per line; add a tab and “sounds like” terms after it.</span>
</div>

<style>
  .grid { align-items: end; display: grid; grid-template-columns: repeat(auto-fit, minmax(180px, 1fr)); gap: var(--space-3); }
  .narrow { width: auto; }
  .search { max-width: none; }
  .edit { display: grid; grid-template-columns: repeat(auto-fit, minmax(140px, 1fr)); gap: var(--space-2); }
  ul { list-style: none; }
</style>
