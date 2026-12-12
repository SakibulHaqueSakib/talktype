import { api } from "./api";
import type { ThemeSetting } from "./types";

/** `system` removes the attribute so tokens.css follows prefers-color-scheme and prefers-contrast. */
export function applyTheme(theme: ThemeSetting) {
  const root = document.documentElement;
  if (theme === "system") root.removeAttribute("data-theme");
  else root.setAttribute("data-theme", theme);
  // Android: the status and navigation bar icons must contrast with the page, whatever the system theme says.
  if (root.dataset.platform === "android") {
    const dark = theme === "system" ? matchMedia("(prefers-color-scheme: dark)").matches : theme.endsWith("dark");
    api.keyboard("setSystemBars", { light: !dark }).catch(() => {});
  }
}
