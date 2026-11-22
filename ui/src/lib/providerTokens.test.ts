import { describe, expect, it } from "vitest";
import type { Segment, Session, Tokens } from "@/lib/api";
import { providerTokenBreakdown, taskSegments } from "@/lib/providerTokens";
import { task } from "@/test/fixtures";

const none: Tokens = { output: null, input: null, cache_write: null, cache_read: null };
const tokens = (output: number | null, input: number | null = 0, cacheWrite: number | null = 0): Tokens => ({
  output,
  input,
  cache_write: cacheWrite,
  cache_read: 0,
});

function segment(id: number, session: string, over: Partial<Segment> = {}): Segment {
  return {
    id,
    round: 1,
    kind: "work",
    session_id: `session-${session}`,
    session,
    state: "ok",
    started_at: "2026-11-17T08:00:00.000Z",
    ended_at: "2026-11-17T09:00:00.000Z",
    end_reason: "completed",
    model: null,
    last_changed_at: "2026-11-17T08:59:00.000Z",
    tokens: tokens(0),
    ...over,
  };
}

const session = (name: string, over: Partial<Session> = {}): Session => ({
  id: `session-${name}`,
  name,
  project: "drtasks",
  role: "dev",
  last_seen: "2026-11-17T09:00:00.000Z",
  state: "idle",
  held: [],
  ...over,
});

const cost = (segments: Segment[]) => ({
  segments,
  work: none,
  review: none,
  total: none,
  partial: false,
  unknown_segments: 0,
});

describe("providerTokenBreakdown", () => {
  it("matches a renamed historical segment label by stable session ID", () => {
    const segmentWithOldLabel = segment(1, "old-agent", { session_id: "stable-id", model: null });
    const renamedSession = session("new-agent", { id: "stable-id", account: { label: "team", provider: "anthropic" } });

    expect(providerTokenBreakdown([segmentWithOldLabel], [renamedSession])).toEqual([
      { provider: "anthropic", total: 0, partial: false, accounts: null },
    ]);
  });

  it("groups a Claude-only cost and sums billable tokens", () => {
    const result = providerTokenBreakdown(
      [segment(1, "dev-1", { tokens: tokens(20_000, 1_000, 2_000) })],
      [session("dev-1", { account: { label: "personal", provider: "anthropic" } })],
    );

    expect(result).toEqual([{ provider: "anthropic", total: 23_000, partial: false, accounts: null }]);
  });

  it("shows Codex as n/a when its segment has no counts beside a known Claude total", () => {
    const result = providerTokenBreakdown(
      [
        segment(1, "claude", { tokens: tokens(23_000) }),
        segment(2, "codex", { state: "unknown", model: "gpt-6.1-terra", tokens: none }),
      ],
      [session("claude", { account: { label: "work", provider: "anthropic" } }), session("codex")],
    );

    expect(result).toEqual([
      { provider: "anthropic", total: 23_000, partial: false, accounts: null },
      { provider: "openai", total: null, partial: true, accounts: null },
    ]);
  });

  it("keeps an unidentified provider as its own group", () => {
    const result = providerTokenBreakdown([segment(1, "missing", { model: "unknown-model", tokens: tokens(900) })], []);

    expect(result).toEqual([{ provider: null, total: 900, partial: false, accounts: null }]);
  });

  it("shows account totals only when one provider has several accounts", () => {
    const segments = [
      segment(1, "a1", { tokens: tokens(1_000) }),
      segment(2, "a2", { tokens: tokens(2_000) }),
      segment(3, "a1", { tokens: tokens(3_000) }),
    ];
    const sessions = [
      session("a1", { account: { label: "personal", provider: "anthropic" } }),
      session("a2", { account: { label: "work", provider: "anthropic" } }),
    ];

    expect(providerTokenBreakdown(segments.slice(0, 1), sessions)).toEqual([
      { provider: "anthropic", total: 1_000, partial: false, accounts: null },
    ]);
    expect(providerTokenBreakdown(segments, sessions)).toEqual([
      {
        provider: "anthropic",
        total: 6_000,
        partial: false,
        accounts: [
          { label: "personal", total: 4_000, partial: false },
          { label: "work", total: 2_000, partial: false },
        ],
      },
    ]);
  });

  it("leaves each provider at n/a when all of its segments are unknown", () => {
    const result = providerTokenBreakdown([segment(1, "claude", { state: "unknown", tokens: none })], [session("claude", { model: "claude-3-7-sonnet" })]);

    expect(result).toEqual([{ provider: "anthropic", total: null, partial: true, accounts: null }]);
  });

  it("keeps an uncounted pick as an unknown-provider n/a remainder", () => {
    const result = providerTokenBreakdown([segment(1, "claude", { model: "claude-3-7-sonnet", tokens: tokens(1_000) })], [], true);

    expect(result).toEqual([
      { provider: "anthropic", total: 1_000, partial: false, accounts: null },
      { provider: null, total: null, partial: true, accounts: null },
    ]);
  });

  it("uses child segments to build a container total", () => {
    const container = task("T-1", { kind: "story", cost: cost([]) });
    const childOne = task("T-2", { parent: container.id, cost: cost([segment(1, "dev-1", { tokens: tokens(10_000) })]) });
    const childTwo = task("T-3", { parent: container.id, cost: cost([segment(2, "dev-2", { tokens: tokens(20_000) })]) });
    const segments = taskSegments(container, [container, childOne, childTwo]);

    expect(segments).toHaveLength(2);
    expect(providerTokenBreakdown(segments, [session("dev-1", { model: "claude-3-7-sonnet" }), session("dev-2", { model: "gpt-6.1-terra" })])).toEqual([
      { provider: "anthropic", total: 10_000, partial: false, accounts: null },
      { provider: "openai", total: 20_000, partial: false, accounts: null },
    ]);
  });
});
