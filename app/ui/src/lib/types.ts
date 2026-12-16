// Mirrors src-tauri/src/events.rs and store.rs (camelCase JSON).

export type Mode = "dictation" | "translation";

export type SessionState =
  | { kind: "idle" }
  | { kind: "loading"; message: string }
  | { kind: "listening"; mode: Mode; sourceLang: string; targetLang: string | null }
  | { kind: "command"; text: string }
  | { kind: "finishing" };

export type CommandOutcome =
  | { kind: "erased"; text: string }
  | { kind: "undone"; text: string }
  | { kind: "refused"; reason: string }
  | { kind: "confirm"; text: string }
  | { kind: "notACommand"; heard: string }
  | { kind: "noCommandRecognized" }
  | { kind: "executed"; name: string };

export type ErrorKind = "micPermission" | "storageFull" | "lowMemory" | "modelMissing" | "deliveryFailed" | "other";

export type DictationEvent =
  | { type: "state"; state: SessionState }
  | { type: "level"; level: number }
  | { type: "tentative"; text: string; lang: string }
  | { type: "commit"; text: string; lang: string }
  | { type: "translationPreview"; source: string; sourceLang: string; draft: string; targetLang: string; isFinal: boolean }
  | { type: "commandResult"; result: CommandOutcome }
  | { type: "error"; kind: ErrorKind; message: string; savedText: string | null }
  | { type: "errorCleared" };

export type ThemeSetting = "system" | "light" | "dark" | "hc-light" | "hc-dark";

export interface Favourite {
  src: string;
  dst: string | null;
}

export interface Settings {
  version: number;
  onboarded: boolean;
  mode: Mode;
  sourceLang: string;
  targetLang: string;
  favourites: Favourite[];
  toggleHotkey: string;
  commandKey: string;
  wakeWord: boolean;
  wakeSensitivity: "low" | "balanced" | "high";
  pauseMs: 400 | 600 | 900;
  typeAtPauseOnly: boolean;
  autoPunctuation: boolean;
  theme: ThemeSetting;
  previewSize: "compact" | "default" | "large";
  idleIndicator: "hide" | "mini";
  audioCues: boolean;
  uiZoom: number;
  historyEnabled: boolean;
  historyRetentionDays: number;
  mandarinScript: "system" | "simplified" | "traditional";
  cantoneseScript: "traditional-hk" | "simplified";
}

export interface Word {
  id: number;
  written: string;
  soundsLike: string[];
  langs: string[];
  createdAt: number;
}

export type Delivery = "delivered" | "partial" | "failed" | "unverified";

export interface HistoryEntry {
  id: number;
  startedAt: number;
  endedAt: number;
  appId: string | null;
  mode: Mode;
  srcLang: string;
  dstLang: string | null;
  originalText: string;
  typedText: string;
  delivery: Delivery;
  undeliveredText: string | null;
}

export interface ModelPack {
  id: string;
  label: string;
  sizeBytes: number;
  installedBytes: number;
  downloadBytes: number;
  installed: boolean;
  deletable: boolean;
  unavailable: string[];
  licences: string[];
}

export interface ModelProgress {
  completedBytes: number;
  totalBytes: number;
}

export interface StorageInfo {
  freeBytes: number | null;
  totalBytes: number | null;
}

/** Android: is the TalkType keyboard switched on, the current one, and is the microphone allowed. */
export interface KeyboardState {
  enabled: boolean;
  selected: boolean;
  mic: boolean;
}

export interface PlatformInfo {
  os: string;
  session: "x11" | "wayland" | "other";
  desktop: string;
  dataDir: string;
  modelsDir: string;
  logDir: string;
  defaultMandarinScript: "simplified" | "traditional";
}

export interface DictationSnapshot {
  state: SessionState;
  error: Extract<DictationEvent, { type: "error" }> | null;
}

export interface LaunchArgs {
  demo: boolean;
  demoState: string | null;
  page: string | null;
  hideMain: boolean;
}
