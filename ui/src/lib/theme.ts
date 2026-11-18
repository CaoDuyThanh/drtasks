import { useEffect, useState } from "react";

export type Theme = "light" | "dark";

const KEY = "drtasks-theme";
const QUERY = "(prefers-color-scheme: dark)";

/** localStorage can be missing or throw (private window, blocked site data): never rely on it. */
export function storedTheme(): Theme | null {
  try {
    const v = localStorage.getItem(KEY);
    return v === "light" || v === "dark" ? v : null;
  } catch {
    return null;
  }
}

function saveTheme(theme: Theme) {
  try {
    localStorage.setItem(KEY, theme);
  } catch {
    /* the choice only lasts for this page then */
  }
}

function systemTheme(): Theme {
  try {
    return window.matchMedia?.(QUERY).matches ? "dark" : "light";
  } catch {
    return "light";
  }
}

/**
 * Light or dark: the person's remembered choice, else the system setting. Without a choice the
 * page carries no `data-theme` and the CSS media query decides; a choice sets `data-theme`.
 */
export function useTheme(): { theme: Theme; toggle: () => void } {
  const [choice, setChoice] = useState<Theme | null>(storedTheme);
  const [system, setSystem] = useState<Theme>(systemTheme);

  useEffect(() => {
    const media = window.matchMedia?.(QUERY);
    if (!media) return;
    const onChange = () => setSystem(systemTheme());
    media.addEventListener("change", onChange);
    return () => media.removeEventListener("change", onChange);
  }, []);

  useEffect(() => {
    const root = document.documentElement;
    if (choice) root.setAttribute("data-theme", choice);
    else root.removeAttribute("data-theme");
  }, [choice]);

  const theme = choice ?? system;
  const toggle = () => {
    const next: Theme = theme === "dark" ? "light" : "dark";
    saveTheme(next);
    setChoice(next);
  };
  return { theme, toggle };
}
