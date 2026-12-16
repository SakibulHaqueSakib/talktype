<script lang="ts">
  import { getVersion } from "@tauri-apps/api/app";
  import { onMount } from "svelte";
  import { api } from "../lib/api";
  import { app, navigate, onAndroid, openLogs, refreshHistory, saveSettings, toast } from "../lib/app.svelte";
  import Icon from "../lib/Icon.svelte";
  import type { Settings, ThemeSetting } from "../lib/types";

  const s = $derived(app.settings);
  let version = $state("");
  onMount(async () => { version = await getVersion(); });
  const keys = (combo: string) => combo.split("+");
  const themes: { id: ThemeSetting; label: string }[] = [
    { id: "system", label: "Follow System" },
    { id: "light", label: "Light — Chalk" },
    { id: "dark", label: "Dark — Graphite" },
    { id: "hc-light", label: "High Contrast Light" },
    { id: "hc-dark", label: "High Contrast Dark" },
  ];
  const set = <K extends keyof Settings>(k: K, v: Settings[K]) => saveSettings({ [k]: v } as Partial<Settings>);

  async function clearHistory() {
    await api.historyClear();
    await refreshHistory();
    toast("History cleared.");
  }

  const licences = [
    ["IBM Plex Sans, IBM Plex Mono", "SIL Open Font License 1.1", "Latin text and technical badges"],
    ["Noto Sans Bengali, SC, TC, HK", "SIL Open Font License 1.1", "Bengali, Mandarin and Cantonese text"],
    ["Phosphor Icons", "MIT", "Interface icons"],
    ["Svelte, Vite", "MIT", "Interface framework and build tool"],
    ["Tauri", "MIT or Apache-2.0", "App shell, tray and windows"],
  ];
</script>

<h1 class="page-title" tabindex="-1">Settings</h1>

<section class="stack-sm" aria-labelledby="trg">
  <h2 class="section" id="trg">{onAndroid() ? "Voice commands" : "Triggers & voice commands"}</h2>
  <div class="rows">
    {#if !onAndroid()}
    <div class="row">
      <div class="grow"><span id="l-tog">Start / stop dictation</span><span class="caption">Remapping and conflict checks arrive with the hotkey task.</span></div>
      <span class="cluster" role="group" aria-labelledby="l-tog">{#each keys(s.toggleHotkey) as k}<span class="kbd">{k}</span>{/each}</span>
    </div>
    <div class="row">
      <div class="grow"><span id="l-cmd">Hold for voice commands</span><span class="caption">Hold the key, say the command, release.</span></div>
      <span class="cluster" role="group" aria-labelledby="l-cmd"><span class="kbd">{s.commandKey}</span></span>
    </div>
    {/if}
    <div class="row">
      <div class="grow"><label for="wake">Spoken wake phrase “Hey TalkType”</label><span class="caption">Say it during dictation, then a command.</span></div>
      <input id="wake" type="checkbox" role="switch" checked={s.wakeWord} onchange={(e) => set("wakeWord", e.currentTarget.checked)} />
    </div>
    <div class="row">
      <label class="grow" for="wsens">Wake sensitivity</label>
      <select id="wsens" class="field fit" disabled={!s.wakeWord} value={s.wakeSensitivity} onchange={(e) => set("wakeSensitivity", e.currentTarget.value as Settings["wakeSensitivity"])}>
        <option value="low">Low</option><option value="balanced">Balanced</option><option value="high">High</option>
      </select>
    </div>
  </div>
</section>

<section class="stack-sm" aria-labelledby="lng">
  <h2 class="section" id="lng">Languages, scripts &amp; timing</h2>
  <div class="rows">
    <div class="row">
      <div class="grow"><span id="l-pause">Phrase-ending pause</span><span class="caption">How long a pause waits before a phrase is finalised. The mic stays on.</span></div>
      <div class="seg" role="radiogroup" aria-labelledby="l-pause">
        {#each [[400, "Short"], [600, "Default"], [900, "Relaxed"]] as [ms, label]}
          <label><input type="radio" name="pause" checked={s.pauseMs === ms} onchange={() => set("pauseMs", ms as Settings["pauseMs"])} /><span>{label} <span class="mono caption">{ms} ms</span></span></label>
        {/each}
      </div>
    </div>
    <div class="row">
      <label class="grow" for="punct">Automatic punctuation &amp; capitalisation</label>
      <input id="punct" type="checkbox" role="switch" checked={s.autoPunctuation} onchange={(e) => set("autoPunctuation", e.currentTarget.checked)} />
    </div>
    <div class="row">
      <div class="grow"><label for="tap">Type at pause only</label><span class="caption">Hold words back until a phrase ends. Good for IDEs and terminals.</span></div>
      <input id="tap" type="checkbox" role="switch" checked={s.typeAtPauseOnly} onchange={(e) => set("typeAtPauseOnly", e.currentTarget.checked)} />
    </div>
    <div class="row">
      <label class="grow" for="mand"><span>Mandarin script <span class="nowrap">(<span lang="zh-Hans">中文</span>)</span></span></label>
      <select id="mand" class="field fit" value={s.mandarinScript} onchange={(e) => set("mandarinScript", e.currentTarget.value as Settings["mandarinScript"])}>
        <option value="system">Follow system locale</option><option value="simplified">Simplified (简体)</option><option value="traditional">Traditional (繁體)</option>
      </select>
    </div>
    <div class="row">
      <label class="grow" for="cant"><span>Cantonese output <span class="nowrap">(<span lang="yue-Hant-HK">粵語</span>)</span></span></label>
      <select id="cant" class="field fit" value={s.cantoneseScript} onchange={(e) => set("cantoneseScript", e.currentTarget.value as Settings["cantoneseScript"])}>
        <option value="traditional-hk">Traditional — Hong Kong (繁體)</option><option value="simplified">Simplified (简体)</option>
      </select>
    </div>
  </div>
</section>

<section class="stack-sm" aria-labelledby="app">
  <h2 class="section" id="app">Appearance &amp; feedback</h2>
  <div class="rows">
    <div class="row">
      <label class="grow" for="theme">Theme</label>
      <select id="theme" class="field fit" value={s.theme} onchange={(e) => set("theme", e.currentTarget.value as ThemeSetting)}>
        {#each themes as t}<option value={t.id}>{t.label}</option>{/each}
      </select>
    </div>
    <div class="row">
      <div class="grow"><span id="l-prev">{onAndroid() ? "Preview text size" : "Overlay text size"}</span><span class="caption">Live speech and translation preview.</span></div>
      <div class="seg" role="radiogroup" aria-labelledby="l-prev">
        {#each [["compact", "Compact 14"], ["default", "Default 15"], ["large", "Large 18"]] as [id, label]}
          <label><input type="radio" name="psize" checked={s.previewSize === id} onchange={() => set("previewSize", id as Settings["previewSize"])} /><span>{label}</span></label>
        {/each}
      </div>
    </div>
    {#if !onAndroid()}
    <div class="row">
      <div class="grow"><label for="zoom">Interface size</label><span class="caption">Also Ctrl + and Ctrl − in this window.</span></div>
      <select id="zoom" class="field fit" value={String(s.uiZoom)} onchange={(e) => set("uiZoom", Number(e.currentTarget.value))}>
        {#each [1, 1.25, 1.5, 1.75, 2] as z}<option value={String(z)}>{Math.round(z * 100)}%</option>{/each}
      </select>
    </div>
    <div class="row">
      <div class="grow"><span id="l-idle">When idle</span></div>
      <div class="seg" role="radiogroup" aria-labelledby="l-idle">
        <label><input type="radio" name="idle" checked={s.idleIndicator === "hide"} onchange={() => set("idleIndicator", "hide")} /><span>Hide overlay</span></label>
        <label><input type="radio" name="idle" checked={s.idleIndicator === "mini"} onchange={() => set("idleIndicator", "mini")} /><span>Show mini mic</span></label>
      </div>
    </div>
    {/if}
    <div class="row">
      <div class="grow"><label for="cues">Audio cues</label><span class="caption">Off by default so an open mic never hears the speaker.</span></div>
      <input id="cues" type="checkbox" role="switch" checked={s.audioCues} onchange={(e) => set("audioCues", e.currentTarget.checked)} />
    </div>
  </div>
</section>

<section class="stack-sm" aria-labelledby="prv">
  <h2 class="section" id="prv">Privacy &amp; history</h2>
  <div class="rows">
    <div class="row">
      <div class="grow"><label for="hist">Save dictation history</label><span class="caption">Text only, on this device. Never audio.</span></div>
      <input id="hist" type="checkbox" role="switch" checked={s.historyEnabled} onchange={(e) => set("historyEnabled", e.currentTarget.checked)} />
    </div>
    <div class="row">
      <label class="grow" for="ret">Keep history for</label>
      <select id="ret" class="field fit" value={String(s.historyRetentionDays)} onchange={(e) => set("historyRetentionDays", Number(e.currentTarget.value))}>
        <option value="1">24 hours</option><option value="7">7 days</option><option value="30">30 days</option><option value="0">Until deleted</option>
      </select>
    </div>
    <div class="row">
      <span class="grow">Delete everything in History</span>
      <button class="btn danger" onclick={clearHistory}><Icon name="trash" size={16} />Clear All History</button>
    </div>
  </div>
</section>

<section class="stack-sm" aria-labelledby="abt">
  <h2 class="section" id="abt">About &amp; open-source licences</h2>
  <div class="rows">
    <div class="row"><span class="grow">TalkType <span class="mono caption">{#if version}{version} · {/if}{onAndroid() ? "Android" : "desktop shell"}</span></span><button class="btn" onclick={() => navigate("onboarding/1")}>Run setup again</button></div>
    <div class="row"><div class="grow"><span>Data folder</span><span class="caption mono wrap">{app.platform.dataDir}</span></div></div>
    {#if !onAndroid()}
    <div class="row">
      <div class="grow"><span>Diagnostic log</span><span class="caption mono wrap">{app.platform.logDir}</span></div>
      <button class="btn" onclick={openLogs}><Icon name="external" size={16} />Open log folder</button>
    </div>
    {/if}
  </div>
  <details class="card lic">
    <summary>Open-source licences</summary>
    <ul class="stack-sm">
      {#each licences as [name, lic, use]}
        <li><strong>{name}</strong> — <span class="mono caption">{lic}</span><br /><span class="caption">{use}</span></li>
      {/each}
    </ul>
    <p class="caption">Model licences are listed here once models are installed.</p>
  </details>
</section>

<style>
  .fit { width: auto; min-width: 180px; }
  .wrap { overflow-wrap: anywhere; }
  .nowrap { white-space: nowrap; }
  ul { list-style: none; }
  summary { cursor: pointer; font-weight: var(--font-weight-semibold); min-height: var(--touch-target-desktop-app-min); display: flex; align-items: center; }
  .lic[open] summary { margin-bottom: var(--space-2); }
</style>
