import type { ThemeSetting } from "./types";

/** `system` removes the attribute so tokens.css follows prefers-color-scheme and prefers-contrast. */
export function applyTheme(theme: ThemeSetting) {
  const root = document.documentElement;
  if (theme === "system") root.removeAttribute("data-theme");
  else root.setAttribute("data-theme", theme);
}
