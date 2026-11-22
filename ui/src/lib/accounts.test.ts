import { describe, expect, it } from "vitest";
import type { Account, AccountWindow, Session } from "@/lib/api";
import { accountBadge, accountsOfProject, barWidth, hasBar, overWarn, warnSentence, windowText } from "@/lib/accounts";

const NOW = Date.parse("2026-11-20T12:00:00.000Z");

function win(over: Partial<AccountWindow> = {}): AccountWindow {
  return { window: "5h", used_percent: 42, resets_at: "2026-11-20T14:10:00.000Z", updated_at: "2026-11-20T11:58:00.000Z", source: "statusline", state: "fresh", age_secs: 120, ...over };
}
function account(label: string, over: Partial<Account> = {}): Account {
  return { label, provider: "anthropic", sessions: 1, warn_percent: 90, windows: [win(), win({ window: "weekly", used_percent: null, state: "unknown", resets_at: null, updated_at: null, source: null, age_secs: null })], ...over };
}
function session(name: string, project: string, label?: string): Session {
  return { id: `session-${name}`, name, project, role: "dev", last_seen: "2026-11-20T11:59:00.000Z", state: "idle", held: [], account: label ? { label, provider: "anthropic" } : null };
}

describe("accountsOfProject: the project limits the accounts to those its sessions use", () => {
  const accounts = [account("home"), account("work"), account("spare")];
  const sessions = [session("dev-1", "drtasks", "home"), session("web-1", "website", "work"), session("dev-2", "drtasks")];

  it("with no project every account is shown", () => {
    expect(accountsOfProject(accounts, sessions, undefined)).toEqual(accounts);
    expect(accountsOfProject(accounts, sessions, "")).toEqual(accounts);
  });

  it("with a project only the accounts of its sessions, in the order of the accounts", () => {
    expect(accountsOfProject(accounts, sessions, "drtasks").map((a) => a.label)).toEqual(["home"]);
    expect(accountsOfProject(accounts, sessions, "website").map((a) => a.label)).toEqual(["work"]);
  });

  it("a project with no account, or an unknown one, shows none", () => {
    expect(accountsOfProject(accounts, sessions, "nowhere")).toEqual([]);
    expect(accountsOfProject(accounts, [session("x", "drtasks")], "drtasks")).toEqual([]);
  });
});

describe("the text of a window says it in full", () => {
  it("a fresh reading has its percent, reset time and age, in words", () => {
    expect(windowText(win(), NOW)).toBe("42% used, resets 14:10, updated 2 minutes ago");
  });

  it("a stale reading says so, and is still drawn", () => {
    const stale = win({ state: "stale", age_secs: 1200 });
    expect(windowText(stale, NOW)).toContain("stale");
    expect(hasBar(stale)).toBe(true);
  });

  it("a reset window says it waits for a new reading and draws no bar, whatever the old percent", () => {
    const reset = win({ state: "reset", used_percent: 90 });
    expect(windowText(reset, NOW)).toBe("reset, waiting for a new reading");
    expect(hasBar(reset)).toBe(false);
  });

  it("an unknown window is never drawn as 0: no percent, no bar, the word unknown", () => {
    const unknown = win({ used_percent: null, state: "unknown" });
    expect(windowText(unknown, NOW)).toBe("unknown");
    expect(hasBar(unknown)).toBe(false);
    // A real 0 is a reading, not an unknown: it has its percent and a bar.
    expect(windowText(win({ used_percent: 0 }), NOW)).toBe("0% used, resets 14:10, updated 2 minutes ago");
  });

  it("the bar is clamped to 0 to 100", () => {
    expect(barWidth(win({ used_percent: 140 }))).toBe(100);
    expect(barWidth(win({ used_percent: 37.4 }))).toBe(37.4);
  });
});

describe("the warning", () => {
  it("a window at or above the warning percent is listed, one below is not", () => {
    const a = account("home", { windows: [win({ used_percent: 94 }), win({ window: "weekly", used_percent: 89.9 })] });
    expect(overWarn(a).map((w) => w.window)).toEqual(["5h"]);
    // The warning percent is the account's own.
    expect(overWarn(account("home", { warn_percent: 40 })).map((w) => w.window)).toEqual(["5h"]);
  });

  it("a reset window or an unknown one is never a warning", () => {
    const a = account("home", { windows: [win({ used_percent: 99, state: "reset" }), win({ window: "weekly", used_percent: null, state: "unknown" })] });
    expect(overWarn(a)).toEqual([]);
  });

  it("the sentence names the account, the percent, the window and the reset time", () => {
    expect(warnSentence(account("work"), win({ used_percent: 94 }), NOW)).toBe("work is at 94% of its 5 h window, resets 14:10");
  });
});

describe("the badge of a session", () => {
  it("shows the provider and the label, or nothing without an account", () => {
    expect(accountBadge({ label: "home", provider: "anthropic" })).toBe("anthropic · home");
    expect(accountBadge(null)).toBeNull();
    expect(accountBadge(undefined)).toBeNull();
  });
});
