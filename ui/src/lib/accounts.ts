import { clockTime, relativeTime } from "@/lib/time";
import type { Account, AccountWindow, Session } from "@/lib/api";

/**
 * The accounts to show. With no project (undefined or "") all of them. With a project, only the accounts
 * that a session of that project names: an account is shown on the page of the project whose sessions use it.
 */
export function accountsOfProject(accounts: Account[], sessions: Session[], project: string | undefined): Account[] {
  if (!project) return accounts;
  const labels = new Set(sessions.filter((s) => s.project === project && s.account?.label).map((s) => s.account!.label));
  return accounts.filter((a) => labels.has(a.label));
}

/** How many sessions use an account, as people say it. */
export function sessionCountText(n: number): string {
  return n === 1 ? "1 session" : `${n} sessions`;
}

/** The name of a window as people say it: `5 h` or `weekly`. */
export function windowName(window: string): string {
  return window === "5h" ? "5 h" : window === "weekly" ? "weekly" : window;
}

/** Whether a window's percent is drawn at all: never for a missing reading, and never for a window that reset. */
export function hasBar(w: AccountWindow): boolean {
  return w.used_percent !== null && w.state !== "reset" && w.state !== "unknown";
}

/** The bar's length in percent, clamped to 0 to 100 (only when `hasBar`). */
export function barWidth(w: AccountWindow): number {
  return Math.max(0, Math.min(100, w.used_percent ?? 0));
}

/**
 * The text of one window, in full, so the bar is never the only thing that says it: the percent, the reset
 * time (in the browser's time zone), the age of the reading and its state; `unknown` and the reset state
 * say so instead of a percent.
 */
export function windowText(w: AccountWindow, now: number = Date.now()): string {
  if (w.state === "unknown" || w.used_percent === null) return "unknown";
  if (w.state === "reset") return "reset, waiting for a new reading";
  const parts = [`${Math.round(w.used_percent)}% used`];
  if (w.resets_at) parts.push(`resets ${clockTime(w.resets_at, now)}`);
  if (w.updated_at) parts.push(`updated ${relativeTime(w.updated_at, now)}`);
  if (w.state === "stale") parts.push("stale");
  return parts.join(", ");
}

/** The provider and label of an account, as a session badge shows them: `anthropic · home`. */
export function accountBadge(account: { label: string; provider: string } | null | undefined): string | null {
  if (!account) return null;
  return `${account.provider} · ${account.label}`;
}

/** A window at or above the account's warning percent, with a reading that is still meaningful (not reset, not unknown). */
export function overWarn(a: Account): AccountWindow[] {
  return a.windows.filter((w) => hasBar(w) && (w.used_percent ?? 0) >= a.warn_percent);
}

/** The sentence for the Needs attention list: `work is at 94% of its 5 h window, resets 14:10`. */
export function warnSentence(a: Account, w: AccountWindow, now: number = Date.now()): string {
  const reset = w.resets_at ? `, resets ${clockTime(w.resets_at, now)}` : "";
  return `${a.label} is at ${Math.round(w.used_percent ?? 0)}% of its ${windowName(w.window)} window${reset}`;
}
