<script lang="ts">
  import { app, dismissError, navigate, onAndroid, openLogs, retryDictation, ROUTES, saveSettings, type Route } from "./lib/app.svelte";
  import Icon from "./lib/Icon.svelte";
  import type { IconName } from "./lib/icons";
  import Logo from "./lib/Logo.svelte";
  import History from "./pages/History.svelte";
  import Home from "./pages/Home.svelte";
  import Models from "./pages/Models.svelte";
  import Onboarding from "./pages/Onboarding.svelte";
  import Settings from "./pages/Settings.svelte";
  import Words from "./pages/Words.svelte";

  const nav: { route: Route; label: string; icon: IconName }[] = [
    { route: "home", label: "Home", icon: "house" },
    { route: "models", label: "Models", icon: "pack" },
    { route: "history", label: "History", icon: "history" },
    { route: "words", label: "Words", icon: "words" },
    { route: "settings", label: "Settings", icon: "gear" },
  ];

  // Move focus to the page title on navigation so screen readers announce the new page.
  let first = true;
  $effect(() => {
    app.route;
    if (first) {
      first = false;
      return;
    }
    queueMicrotask(() => document.querySelector<HTMLElement>("main h1")?.focus());
  });

  function railKeys(e: KeyboardEvent) {
    const keys = ["ArrowDown", "ArrowUp", "ArrowRight", "ArrowLeft", "Home", "End"];
    if (!keys.includes(e.key)) return;
    const items = [...(e.currentTarget as HTMLElement).querySelectorAll<HTMLElement>("button")];
    const i = items.indexOf(document.activeElement as HTMLElement);
    if (i < 0) return;
    e.preventDefault();
    const next = e.key === "Home" ? 0 : e.key === "End" ? items.length - 1 : (i + (e.key === "ArrowDown" || e.key === "ArrowRight" ? 1 : -1) + items.length) % items.length;
    items[next].focus();
  }

  // Ctrl+= / Ctrl+- / Ctrl+0 change the interface size (the 200% text path, plan-ui §7.3).
  function zoomKeys(e: KeyboardEvent) {
    if (onAndroid() || !(e.ctrlKey || e.metaKey)) return;
    const steps = [1, 1.25, 1.5, 1.75, 2];
    const cur = steps.findIndex((s) => s >= app.settings.uiZoom - 0.001);
    if (e.key === "=" || e.key === "+") void saveSettings({ uiZoom: steps[Math.min(steps.length - 1, cur + 1)] });
    else if (e.key === "-") void saveSettings({ uiZoom: steps[Math.max(0, cur - 1)] });
    else if (e.key === "0") void saveSettings({ uiZoom: 1 });
    else return;
    e.preventDefault();
  }
</script>

<svelte:window onkeydown={zoomKeys} />

<a class="skip" href="#main" onclick={(e) => { e.preventDefault(); document.getElementById("main")?.focus(); }}>Skip to content</a>
<div class="sr-only" role="status" aria-live="polite">{app.toast}</div>

{#snippet errorBanner()}
  {#if app.error}
    <div class="banner" class:error={app.error.kind !== "modelMissing"} role="alert">
      <Icon name={app.error.kind === "micPermission" ? "microphoneSlash" : "warningFill"} size={24} />
      <div class="body">
        <strong>
          {#if app.error.kind === "micPermission"}Microphone unavailable
          {:else if app.error.kind === "modelMissing"}Language models missing
          {:else}Dictation needs attention{/if}
        </strong>
        <span>{app.error.message}</span>
        {#if app.error.kind === "micPermission" && app.platform.os === "windows"}
          <span class="caption">Check Windows Settings → Privacy &amp; security → Microphone and allow desktop apps to access your microphone.</span>
        {/if}
        <div class="actions">
          {#if app.error.kind === "modelMissing"}
            <button class="btn primary" onclick={() => navigate("models")}>Open Models</button>
          {:else}
            <button class="btn primary" onclick={retryDictation}>Retry</button>
          {/if}
          {#if !onAndroid()}
            <button class="btn" onclick={openLogs}><Icon name="external" size={16} />Open log folder</button>
          {/if}
          <button class="btn ghost" onclick={dismissError}>Dismiss</button>
        </div>
      </div>
    </div>
  {/if}
{/snippet}

{#if app.route === "onboarding"}
  <main id="main" tabindex="-1" class="onboard-main">
    <div class="onboard-col">
      {@render errorBanner()}
      <Onboarding />
    </div>
  </main>
{:else}
  <div class="shell">
    <nav class="rail" aria-label="TalkType">
      <div class="brand"><Logo size={28} /><span class="wordmark">TalkType<span class="cursor" aria-hidden="true"></span></span></div>
      <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
      <ul onkeydown={railKeys}>
        {#each nav as n}
          <li>
            <button class="nav" aria-current={app.route === n.route ? "page" : undefined} onclick={() => navigate(n.route)}>
              <Icon name={n.icon} size={20} /><span>{n.label}</span>
            </button>
          </li>
        {/each}
      </ul>
      <div class="rail-foot">
        <span class="badge tint-success"><Icon name="shield" size={14} />On-Device · Offline Ready</span>
      </div>
    </nav>
    <main id="main" tabindex="-1">
      <div class="page">
        {@render errorBanner()}
        {#if app.route === "home"}<Home />
        {:else if app.route === "models"}<Models />
        {:else if app.route === "history"}<History />
        {:else if app.route === "words"}<Words />
        {:else if app.route === "settings"}<Settings />{/if}
      </div>
    </main>
  </div>
{/if}

{#if app.toast}
  <div class="toast" aria-hidden="true">{app.toast}</div>
{/if}

<style>
  .shell { display: grid; grid-template-columns: 216px minmax(0, 1fr); min-height: 100vh; }
  .rail {
    position: sticky; top: 0; align-self: start; height: 100vh; display: flex; flex-direction: column; gap: var(--space-4);
    padding: var(--space-4) var(--space-3); background: var(--color-bg-surface); border-right: var(--border-width-default) solid var(--color-border-subtle);
  }
  :global([data-theme^="hc"]) .rail { border-color: var(--color-border-control); }
  .brand { display: flex; align-items: center; gap: var(--space-2); padding: var(--space-1) var(--space-2) var(--space-3); }
  .wordmark { font-size: var(--type-section-header-size); font-weight: var(--font-weight-semibold); letter-spacing: var(--tracking-display); }
  .cursor { display: inline-block; width: 3px; height: 0.95em; margin-left: 2px; vertical-align: -0.12em; background: var(--color-accent-record); }
  .rail ul { display: flex; flex-direction: column; gap: var(--space-1); }
  .nav {
    display: flex; align-items: center; gap: var(--space-3); width: 100%; min-height: 44px; padding: 0 var(--space-3);
    background: none; border: var(--border-width-default) solid transparent; border-radius: var(--radius-md); font-weight: var(--font-weight-medium); text-align: left;
    transition: background-color var(--motion-duration-mode-transition) var(--easing-snap);
  }
  .nav:hover { background: var(--color-bg-active); }
  .nav[aria-current="page"] { background: var(--color-bg-recessed); border-color: var(--color-border-control); font-weight: var(--font-weight-semibold); }
  .rail-foot { margin-top: auto; }
  .rail-foot :global(.badge) { white-space: normal; line-height: 1.3; padding-block: 3px; }
  main { min-width: 0; outline: none; }
  .page { max-width: 760px; margin: 0 auto; padding: var(--space-6); display: flex; flex-direction: column; gap: var(--space-6); }
  .onboard-main { min-height: 100vh; display: flex; justify-content: center; padding: var(--space-6) var(--space-4); }
  .onboard-col { width: min(640px, 100%); display: flex; flex-direction: column; gap: var(--space-4); align-self: flex-start; }
  .toast {
    position: fixed; left: 50%; bottom: var(--space-6); transform: translateX(-50%); max-width: calc(100vw - 32px);
    padding: var(--space-3) var(--space-4); background: var(--color-text-primary); color: var(--color-bg-surface);
    border-radius: var(--radius-md); animation: enter var(--motion-duration-toast-enter) var(--easing-snap) both; z-index: 20;
  }
  :global([data-platform="android"]) .rail { padding-top: calc(var(--space-4) + var(--safe-top)); padding-bottom: calc(var(--space-4) + var(--safe-bottom)); }
  :global([data-platform="android"]) .onboard-main { padding-top: calc(var(--space-4) + var(--safe-top)); padding-bottom: calc(var(--space-6) + var(--safe-bottom)); }
  :global([data-platform="android"]) .page { padding-top: calc(var(--space-4) + var(--safe-top)); padding-bottom: var(--space-6); }
  @media (max-width: 720px) {
    .shell { grid-template-columns: 1fr; grid-template-rows: minmax(0, 1fr) auto; }
    main { grid-row: 1; }
    .rail {
      grid-row: 2; position: sticky; bottom: 0; top: auto; height: auto; flex-direction: row; padding: var(--space-1);
      border-right: 0; border-top: var(--border-width-default) solid var(--color-border-subtle); gap: 0; z-index: 10;
    }
    .brand, .rail-foot { display: none; }
    .rail ul { flex-direction: row; width: 100%; gap: 2px; }
    .rail li { flex: 1; min-width: 0; }
    .nav { flex-direction: column; justify-content: center; gap: 2px; padding: var(--space-1) 0; min-height: 48px; font-size: var(--type-caption-size); line-height: 1.1; text-align: center; }
    .page { padding: var(--space-4); gap: var(--space-4); }
    :global([data-platform="android"]) .rail { padding-top: var(--space-1); padding-bottom: calc(var(--space-1) + var(--safe-bottom)); }
    :global([data-platform="android"]) .nav { min-height: 56px; }
    :global([data-platform="android"]) .page { padding-top: calc(var(--space-4) + var(--safe-top)); }
    :global([data-platform="android"]) .toast { bottom: calc(80px + var(--safe-bottom)); }
  }
</style>
