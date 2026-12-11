import { listen } from "@tauri-apps/api/event";
import { api } from "./api";
import { applyTheme } from "./theme";
import type { DictationEvent, HistoryEntry, LaunchArgs, LocalModel, PlatformInfo, SessionState, Settings, StorageInfo, Word } from "./types";

export const ROUTES = ["home", "models", "history", "words", "settings"] as const;
export type Route = (typeof ROUTES)[number] | "onboarding";

/** Shared UI state of the companion window. Mutate fields; don't reassign `app`. */
export const app = $state({
  ready: false,
  settings: {} as Settings,
  words: [] as Word[],
  history: [] as HistoryEntry[],
  models: [] as LocalModel[],
  storage: { freeBytes: null, totalBytes: null } as StorageInfo,
  platform: { os: "", session: "other", desktop: "", dataDir: "", modelsDir: "" } as PlatformInfo,
  launch: { demo: false, demoState: null, page: null, hideMain: false } as LaunchArgs,
  session: { kind: "idle" } as SessionState,
  /** Text a target window rejected, kept for Copy (plan-ui §4.2 rescue). */
  rescue: null as string | null,
  route: "home" as Route,
  onboardingStep: 1,
  pickerOpen: false,
  toast: "" as string,
});

let toastTimer: number | undefined;
/** Polite one-line notice, also read out by the live region. */
export function toast(msg: string) {
  app.toast = msg;
  clearTimeout(toastTimer);
  toastTimer = window.setTimeout(() => (app.toast = ""), 4000);
}

export function navigate(route: string) {
  const [r, step] = route.split("/");
  if (r === "languages") {
    app.route = "home";
    app.pickerOpen = true;
  } else if (r === "onboarding") {
    app.route = "onboarding";
    app.onboardingStep = Math.min(3, Math.max(1, Number(step) || 1));
  } else if ((ROUTES as readonly string[]).includes(r)) {
    app.route = r as Route;
  }
}

function sync(s: Settings) {
  Object.assign(app.settings, s);
  applyTheme(s.theme);
}

export async function saveSettings(patch: Partial<Settings>) {
  sync(await api.settingsSet({ ...app.settings, ...patch }));
}

export const refreshWords = async () => void (app.words = await api.wordsList());
export const refreshHistory = async () => void (app.history = await api.historyList());
export async function refreshModels() {
  [app.models, app.storage] = await Promise.all([api.modelsList(), api.storageInfo()]);
}

function onDictation(e: DictationEvent) {
  if (e.type === "state") {
    app.session = e.state;
    if (e.state.kind === "listening") app.rescue = null;
  } else if (e.type === "error" && e.kind === "deliveryFailed") {
    app.rescue = e.savedText ?? e.message;
  }
}

export async function init() {
  const [settings, launch, platform] = await Promise.all([api.settingsGet(), api.launchArgs(), api.platformInfo()]);
  sync(settings);
  Object.assign(app.launch, launch);
  Object.assign(app.platform, platform);
  await Promise.all([refreshWords(), refreshHistory(), refreshModels()]);
  app.route = settings.onboarded ? "home" : "onboarding";
  if (launch.page) navigate(launch.page);
  await listen<DictationEvent>("dictation", (ev) => onDictation(ev.payload));
  await listen<Settings>("settings-changed", (ev) => sync(ev.payload));
  await listen<string>("navigate", (ev) => navigate(ev.payload));
  // Live-region text is set only on stop, command result or refusal/error (plan-ui §7.5): no speech into an open mic.
  app.ready = true;
}
