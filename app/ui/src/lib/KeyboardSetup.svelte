<!-- Android: the three things TalkType needs from the phone (plan-ui §4.8): keyboard on, keyboard chosen, microphone allowed. -->
<script lang="ts">
  import { api } from "./api";
  import { app, refreshKb } from "./app.svelte";
  import Icon from "./Icon.svelte";

  const kb = $derived(app.kb);
  /** After a refusal Android stops showing the dialog, so the button then opens the app's own settings. */
  let micRefused = $state(false);

  async function askMic() {
    if (micRefused) return void api.keyboard("openAppSettings");
    await refreshKb("askMic");
    micRefused = !app.kb.mic;
  }
  // The system pickers belong to other windows: refresh when we are back (visibilitychange in app.svelte.ts).
  const rows = $derived([
    { done: kb.enabled, title: "Switch TalkType on", hint: "Turn on TalkType under Settings → Keyboards.", go: "Open keyboard settings", act: async () => { await api.keyboard("openKeyboardSettings"); } },
    { done: kb.selected, title: "Choose TalkType as your keyboard", hint: kb.enabled ? "Pick TalkType in the list that opens." : "Switch it on first.", go: "Select", act: () => refreshKb("showKeyboardPicker"), off: !kb.enabled },
    { done: kb.mic, title: "Allow the microphone", hint: micRefused ? "Android won't ask again. Open the app settings and allow Microphone." : "Speech is processed in device memory and never saved or sent.", go: micRefused ? "Open app settings" : "Allow microphone", act: askMic },
  ]);
</script>

<ol class="rows" aria-label="Keyboard setup">
  {#each rows as r, i}
    <li class="row">
      <span class="n" class:ok={r.done} aria-hidden="true">{#if r.done}<Icon name="check" size={14} />{:else}{i + 1}{/if}</span>
      <div class="grow">
        <span>{r.title}</span>
        {#if !r.done}<span class="caption">{r.hint}</span>{/if}
      </div>
      {#if r.done}
        <span class="badge tint-success"><Icon name="check" size={12} />Done</span>
      {:else}
        <button class="btn" disabled={r.off} onclick={r.act}>{r.go}</button>
      {/if}
    </li>
  {/each}
</ol>
<div class="cluster">
  <button class="btn" disabled={!kb.enabled} onclick={() => void refreshKb("showKeyboardPicker")}><Icon name="keyboard" size={16} />Choose keyboard</button>
</div>
<p class="caption">In any app, TalkType's switch key (⌨) changes keyboards. In password fields TalkType turns the microphone off and shows basic typing.</p>

<style>
  ol { list-style: none; padding: 0; margin: 0; }
  .row { display: grid; grid-template-columns: 28px minmax(0, 1fr) auto; gap: var(--space-2) var(--space-3); align-items: start; }
  .row > .grow { grid-column: 2; }
  .row > .badge { grid-column: 3; grid-row: 1; align-self: center; }
  .row > .btn { grid-column: 2 / 4; justify-self: start; }
  .n { display: inline-flex; align-items: center; justify-content: center; width: 28px; height: 28px; border-radius: var(--radius-pill); border: var(--border-width-default) solid var(--color-border-control); font-family: var(--font-mono); font-size: var(--type-badge-mono-size); }
  .n.ok { background: var(--color-status-success); border-color: var(--color-status-success); color: var(--color-text-on-fill); }
</style>
