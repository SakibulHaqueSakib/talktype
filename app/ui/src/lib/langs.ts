import type { ModelPack, Mode } from "./types";

export type LangCode = "en" | "bn" | "es" | "zh" | "yue";

export interface Lang {
  code: LangCode;
  iso: string;
  endonym: string;
  name: string;
  /** BCP 47 tag for `lang=`: picks the font track and line height (plan-ui §3.2). */
  tag: string;
}

export const LANGS: Lang[] = [
  { code: "en", iso: "EN", endonym: "English", name: "English", tag: "en" },
  { code: "bn", iso: "BN", endonym: "বাংলা", name: "Bengali", tag: "bn" },
  { code: "es", iso: "ES", endonym: "Español", name: "Spanish", tag: "es" },
  { code: "zh", iso: "ZH", endonym: "中文", name: "Mandarin", tag: "zh-Hans" },
  { code: "yue", iso: "YUE", endonym: "粵語", name: "Cantonese", tag: "yue-Hant-HK" },
];

export const lang = (code: string): Lang => LANGS.find((l) => l.code === code) ?? LANGS[0];

/** Cantonese translation stays off until it passes validation (plan-ui §4.4). */
export const translationAvailable = (code: string) => code !== "yue";

/** Match the engine's direct routes and English-pivot legs in the signed catalogue. */
export function requiredPacks(
  catalogue: ModelPack[],
  mode: Mode,
  src: string,
  dst: string | null,
  mandarin: "simplified" | "traditional",
): ModelPack[] {
  const ids = ["core", `asr-${src}`];
  const code = (lang: string) => lang === "zh" ? (mandarin === "simplified" ? "zh-Hans" : "zh-Hant") : lang;
  if (mode === "translation" && dst && dst !== src) {
    if (src !== "en") ids.push(`mt-${code(src)}-en`);
    if (dst !== "en") ids.push(`mt-en-${code(dst)}`);
  }
  return ids.flatMap((id) => catalogue.find((pack) => pack.id === id) ?? []);
}

export const missingPacks = (packs: ModelPack[]) => packs.filter((pack) => !pack.installed);
