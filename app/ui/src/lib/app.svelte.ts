import { listen } from "@tauri-apps/api/event";
import { api } from "./api";
import { applyTheme } from "./theme";
import type { DictationEvent, ErrorKind, HistoryEntry, KeyboardState, LaunchArgs, ModelPack, ModelProgress, PlatformInfo, SessionState, Settings, StorageInfo, Word } from "./types";

export const ROUTES = ["home", "models", "history", "words", "settings"] as const;
export type Route = (typeof ROUTES)[number] | "onboarding";

/** Shared UI state of the companion window. Mutate fields; don't reassign `app`. */
export const app = $state({
  ready: false,
  settings: {} as Settings,
  words: [] as Word[],
  history: [] as HistoryEntry[],
  models: [] as ModelPack[],
  modelOperation: null as { id: string; progress: ModelProgress | null; deleting: boolean } | null,
  modelError: "",
  storage: { freeBytes: null, totalBytes: null } as StorageInfo,
  platform: { os: "", session: "other", desktop: "", dataDir: "", modelsDir: "", logDir: "", defaultMandarinScript: "traditional" } as PlatformInfo,
  launch: { demo: false, demoState: null, page: null, hideMain: false } as LaunchArgs,
  session: { kind: "idle" } as SessionState,
  /** Startup, hotkey, microphone, or model error surfaced from the dictation service. */
  error: null as { kind: ErrorKind; message: string } | null,
  /** Text a target window rejected, kept for Copy (plan-ui §4.2 rescue). */
  rescue: null as string | null,
  kb: { enabled: false, selected: false, mic: false } as KeyboardState,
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

/** Android keyboard setup state. Cheap, so it is re-read whenever the app comes back to the front. */
export async function refreshKb(method = "state") {
  try {
    const st = await api.keyboard(method);
    if (st) Object.assign(app.kb, st);
  } catch {}
}
export const onAndroid = () => app.platform.os === "android";

// ---- System back (Android): every page change or dialog is a history entry, so Back closes the topmost one
// and only leaves the app from the bottom entry. `d` is the entry's depth.
type Hist = { d: number; route: Route; step: number; picker: boolean };
const snap = (d: number): Hist => ({ d, route: app.route, step: app.onboardingStep, picker: app.pickerOpen });
const depth = () => (history.state as Hist | null)?.d ?? 0;
/** Record the screen the app just moved to: a new entry when it went deeper, else replace the current one. */
function commit(deeper: boolean) {
  if (!onAndroid()) return;
  if (deeper) history.pushState(snap(depth() + 1), "");
  else history.replaceState(snap(depth()), "");
}
function restore(h: Hist | null) {
  const to = h ?? { d: 0, route: "home" as Route, step: 1, picker: false };
  const skipFirstOnboarding = to.d === 0 && to.route === "onboarding" && app.settings.onboarded;
  app.route = skipFirstOnboarding ? "home" : to.route;
  app.onboardingStep = to.step;
  app.pickerOpen = to.picker;
  if (skipFirstOnboarding) history.replaceState(snap(0), "");
}
export function setPicker(open: boolean) {
  if (open === app.pickerOpen) return;
  app.pickerOpen = open;
  if (open) commit(true);
  else if (onAndroid() && (history.state as Hist | null)?.picker) history.back();
}

export function navigate(route: string) {
  const [r, step] = route.split("/");
  const from = app.route;
  if (r === "languages") {
    app.route = "home";
    setPicker(true);
  } else if (r === "onboarding") {
    const n = Math.min(3, Math.max(1, Number(step) || 1));
    if (from === "onboarding" && n < app.onboardingStep && onAndroid() && depth() > 0) {
      history.back();
      return;
    }
    const deeper = from !== "onboarding" || n > app.onboardingStep;
    app.route = "onboarding";
    app.onboardingStep = n;
    commit(deeper);
  } else if ((ROUTES as readonly string[]).includes(r)) {
    app.route = r as Route;
    if (r === "home" && onAndroid() && depth() > 0) history.go(-depth());
    else commit(from === "home" || from === "onboarding");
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
  try {
    [app.models, app.storage] = await Promise.all([api.modelsList(), api.storageInfo()]);
  } catch (error) {
    app.modelError = String(error);
  }
}

export async function downloadModels(packs: ModelPack[]) {
  if (app.modelOperation) return;
  app.modelError = "";
  for (const pack of packs.filter((p) => p.downloadBytes > 0)) {
    app.modelOperation = { id: pack.id, progress: null, deleting: false };
    try {
      await api.modelsDownload(pack.id, (progress) => {
        if (app.modelOperation?.id === pack.id) app.modelOperation.progress = progress;
      });
    } catch (error) {
      app.modelError = String(error);
      break;
    }
  }
  await refreshModels();
  app.modelOperation = null;
}

export async function deleteModels(id: string) {
  if (app.modelOperation) return;
  app.modelError = "";
  app.modelOperation = { id, progress: null, deleting: true };
  try {
    await api.modelsDelete(id);
  } catch (error) {
    app.modelError = String(error);
  } finally {
    await refreshModels();
    app.modelOperation = null;
  }
}

function onDictation(e: DictationEvent) {
  if (e.type === "state") {
    app.session = e.state;
    if (e.state.kind === "listening" || e.state.kind === "loading") app.error = null;
    if (e.state.kind === "listening") app.rescue = null;
  } else if (e.type === "error") {
    if (e.kind === "deliveryFailed") {
      app.rescue = e.savedText ?? e.message;
    } else {
      app.error = { kind: e.kind, message: e.message };
    }
  }
}

export async function dismissError() {
  app.error = null;
  await api.dictationClearError();
}

export async function retryDictation() {
  app.error = null;
  await api.dictationRetry();
}

export async function openLogs() {
  try {
    await api.openLogFolder();
  } catch (error) {
    toast(String(error));
  }
}

export async function init() {
  const [settings, launch, platform] = await Promise.all([api.settingsGet(), api.launchArgs(), api.platformInfo()]);
  sync(settings);
  Object.assign(app.launch, launch);
  Object.assign(app.platform, platform);
  await Promise.all([refreshWords(), refreshHistory(), refreshModels()]);
  document.documentElement.dataset.platform = platform.os;
  app.route = settings.onboarded ? "home" : "onboarding";
  applyTheme(settings.theme);
  if (onAndroid()) {
    history.replaceState(snap(0), "");
    window.addEventListener("popstate", (e) => restore(e.state));
    // Back from a system screen (visibility) or from the keyboard picker (a dialog: only focus changes).
    // The keyboard can switch translation on or off and change its target: read the settings file again too.
    const back = () => { void refreshKb(); void api.settingsGet().then(sync); };
    document.addEventListener("visibilitychange", () => !document.hidden && back());
    window.addEventListener("focus", back);
    matchMedia("(prefers-color-scheme: dark)").addEventListener("change", () => app.settings.theme === "system" && applyTheme("system"));
    await refreshKb();
  }
  if (launch.page) navigate(launch.page);
  await listen<DictationEvent>("dictation", (ev) => onDictation(ev.payload));
  await listen<Settings>("settings-changed", (ev) => sync(ev.payload));
  await listen<string>("navigate", (ev) => navigate(ev.payload));
  const current = await api.dictationState();
  app.session = current.state;
  if (current.error) onDictation(current.error);
  // Live-region text is set only on stop, command result or refusal/error (plan-ui §7.5): no speech into an open mic.
  app.ready = true;
}
