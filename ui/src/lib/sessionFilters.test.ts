import { describe, expect, it } from "vitest";
import { EMPTY_SESSION_FILTERS, matchesSessionFilters, parseSessionFilters, sessionFiltersToParams } from "@/lib/sessionFilters";
import { session } from "@/test/fixtures";

const sessions = [
  session("dev-1", { project: "drtasks", role: "dev", state: "listening", display_name: "Backend dev", model: "gpt-6.1-terra", account: { label: "work", provider: "openai" } }),
  session("rev-1", { project: "website", role: "reviewer", state: "busy", model: "claude-sonnet", account: { label: "home", provider: "anthropic" } }),
];

describe("matchesSessionFilters", () => {
  it("matches no filters", () => {
    expect(sessions.filter((s) => matchesSessionFilters(s, EMPTY_SESSION_FILTERS))).toEqual(sessions);
  });

  it.each([
    ["name", "dev-1"],
    ["display name", "backend"],
    ["model", "6.1-terra"],
  ])("searches the session %s", (_field, q) => {
    expect(matchesSessionFilters(sessions[0], { ...EMPTY_SESSION_FILTERS, q })).toBe(true);
    expect(matchesSessionFilters(sessions[1], { ...EMPTY_SESSION_FILTERS, q })).toBe(false);
  });

  it.each([
    ["project", "project", "drtasks"],
    ["role", "role", "dev"],
    ["state", "state", "listening"],
    ["provider", "provider", "codex"],
    ["account", "account", "work"],
  ] as const)("filters by %s", (_label, key, value) => {
    expect(matchesSessionFilters(sessions[0], { ...EMPTY_SESSION_FILTERS, [key]: value })).toBe(true);
    expect(matchesSessionFilters(sessions[1], { ...EMPTY_SESSION_FILTERS, [key]: value })).toBe(false);
  });

  it("combines filters, and rejects a session with no match", () => {
    const filters = { ...EMPTY_SESSION_FILTERS, q: "backend", project: "drtasks", role: "dev", state: "listening", provider: "codex" as const, account: "work" };
    expect(sessions.filter((s) => matchesSessionFilters(s, filters))).toEqual([sessions[0]]);
    expect(matchesSessionFilters(sessions[1], filters)).toBe(false);
  });
});

describe("session filter query strings", () => {
  it("round trips session filters without consuming the shared project parameter", () => {
    const filters = { ...EMPTY_SESSION_FILTERS, q: "backend", project: "drtasks", role: "dev", state: "listening", provider: "codex" as const, account: "work" };
    const params = sessionFiltersToParams(filters);
    expect(params.get("project")).toBe("drtasks");
    expect(parseSessionFilters(params)).toEqual(filters);
  });
});
