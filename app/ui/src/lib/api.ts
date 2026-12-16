import { Channel, invoke } from "@tauri-apps/api/core";
import type { DictationSnapshot, HistoryEntry, KeyboardState, LaunchArgs, ModelPack, ModelProgress, PlatformInfo, Settings, StorageInfo, Word } from "./types";

export const api = {
  launchArgs: () => invoke<LaunchArgs>("launch_args"),
  platformInfo: () => invoke<PlatformInfo>("platform_info"),
  settingsGet: () => invoke<Settings>("settings_get"),
  settingsSet: (settings: Settings) => invoke<Settings>("settings_set", { settings }),
  wordsList: () => invoke<Word[]>("words_list"),
  wordsSave: (word: Word) => invoke<Word[]>("words_save", { word }),
  wordsDelete: (id: number) => invoke<Word[]>("words_delete", { id }),
  wordsExport: () => invoke<string>("words_export"),
  wordsImport: (text: string) => invoke<{ words: Word[]; added: number }>("words_import", { text }),
  historyList: () => invoke<HistoryEntry[]>("history_list"),
  historyDelete: (id: number) => invoke<void>("history_delete", { id }),
  historyClear: () => invoke<void>("history_clear"),
  modelsList: () => invoke<ModelPack[]>("models_list"),
  modelsDownload: (pack: string, onProgress: (progress: ModelProgress) => void) => {
    const progress = new Channel<ModelProgress>(onProgress);
    return invoke<void>("models_download", { pack, progress });
  },
  modelsDelete: (pack: string) => invoke<void>("models_delete", { pack }),
  storageInfo: () => invoke<StorageInfo>("storage_info"),
  dictationState: () => invoke<DictationSnapshot>("dictation_state"),
  dictationRetry: () => invoke<void>("dictation_retry"),
  dictationClearError: () => invoke<void>("dictation_clear_error"),
  dictationToggle: () => invoke<void>("dictation_toggle"),
  commandKey: (down: boolean) => invoke<void>("dictation_command_key", { down }),
  dictationUndo: (text: string) => invoke<void>("dictation_undo", { text }),
  overlayReady: () => invoke<void>("overlay_ready"),
  overlaySet: (variant: string | null) => invoke<void>("overlay_set", { variant }),
  openMain: (page: string | null) => invoke<void>("open_main_window", { page }),
  openLogFolder: () => invoke<void>("open_log_folder"),
  /** Android only: state | openKeyboardSettings | showKeyboardPicker | askMic | openAppSettings | setSystemBars. */
  keyboard: (method: string, args?: object) => invoke<KeyboardState | null>("keyboard", { method, args }),
  quit: () => invoke<void>("quit_app"),
};
