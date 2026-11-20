import { screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Sessions } from "./Sessions";
import type { Account } from "@/lib/api";
import { FakeEventSource } from "@/test/fakeEventSource";
import { session } from "@/test/fixtures";
import { mockBackend } from "@/test/mockApi";
import { renderWithApp } from "@/test/render";

beforeEach(() => {
  FakeEventSource.reset();
  vi.stubGlobal("EventSource", FakeEventSource);
  localStorage.clear();
});
afterEach(() => vi.unstubAllGlobals());

/** One account: a 5 h window at 94% (above its 90% warning) and a weekly window nobody has reported. */
const home: Account = {
  label: "home",
  provider: "anthropic",
  sessions: 1,
  warn_percent: 90,
  windows: [
    { window: "5h", used_percent: 94, resets_at: "2026-11-17T14:10:00.000Z", updated_at: "2026-11-17T11:58:00.000Z", source: "claude_statusline", state: "fresh", age_secs: 120 },
    { window: "weekly", used_percent: null, resets_at: null, updated_at: null, source: null, state: "unknown", age_secs: null },
  ],
};

describe("Sessions page: the Accounts strip", () => {
  it("shows each account with its windows as text, and says which sessions have no account", async () => {
    const sessions = [session("dev-1", { account: { label: "home", provider: "anthropic" } }), session("dev-2")];
    mockBackend({ sessions, accounts: [home] });
    renderWithApp(<Sessions />, "/sessions");

    const strip = await screen.findByRole("list", { name: "Accounts" });
    expect(within(strip).getByTestId("account-home")).toHaveTextContent("anthropic · home");
    expect(within(strip).getByTestId("window-5h")).toHaveTextContent("5 h: 94% used, resets");
    expect(within(strip).getByTestId("window-weekly")).toHaveTextContent("weekly: unknown");
    expect(screen.getByTestId("unaccounted-sessions")).toHaveTextContent("1 session has no account (quota unknown)");

    // each card says its account, or that its quota is unknown: never colour alone
    expect(screen.getByTestId("session-dev-1")).toHaveTextContent("anthropic · home");
    expect(screen.getByTestId("session-dev-2")).toHaveTextContent("no account (quota unknown)");
  });

  it("shows no strip at all when there are no accounts and no sessions", async () => {
    mockBackend({ sessions: [], accounts: [] });
    renderWithApp(<Sessions />, "/sessions");
    expect(await screen.findByText(/No sessions are registered yet/)).toBeInTheDocument();
    expect(screen.queryByRole("heading", { name: "Accounts" })).not.toBeInTheDocument();
    expect(screen.queryByRole("list", { name: "Accounts" })).not.toBeInTheDocument();
  });
});
