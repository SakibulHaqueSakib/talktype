import type { Mode } from "./types";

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

// Planning estimates from plan-ui §4.4/§4.5 until the signed catalogue exists.
export const CORE_MB = 70;
export const ASR_MB = 200;
export const LEG_MB = 20;

export interface Pack {
  id: string;
  label: string;
  mb: number;
}

/** Packs a configuration needs, with `en` as the pivot for pairs that don't include English (plan-ui §4.4). */
export function requiredPacks(mode: Mode, src: string, dst: string | null): Pack[] {
  const packs: Pack[] = [
    { id: "core", label: "Core shared pack", mb: CORE_MB },
    { id: `asr-${src}`, label: `${lang(src).name} speech`, mb: ASR_MB },
  ];
  if (mode === "translation" && dst && dst !== src) {
    if (src !== "en") packs.push({ id: `mt-${src}-en`, label: `${lang(src).name}→English`, mb: LEG_MB });
    if (dst !== "en") packs.push({ id: `mt-en-${dst}`, label: `English→${lang(dst).name}`, mb: LEG_MB });
  }
  return packs;
}

export const missingPacks = (packs: Pack[], installed: Set<string>) => packs.filter((p) => !installed.has(p.id));
