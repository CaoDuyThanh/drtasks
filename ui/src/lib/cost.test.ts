import { describe, expect, it } from "vitest";
import cases from "@/lib/tokenCases.json";
import { IDLE_AFTER_MIN, idleMinutes, pointsPerMillion, tokenVolume } from "@/lib/cost";
import { formatTokens } from "@/lib/format";
import type { Cost, Segment, Task, Tokens } from "@/lib/api";
import { task } from "@/test/fixtures";

const none: Tokens = { output: null, input: null, cache_write: null, cache_read: null };
const tok = (output: number | null, input: number | null, cache_write: number | null, cache_read: number | null): Tokens => ({ output, input, cache_write, cache_read });

const segment = (over: Partial<Segment> = {}): Segment => ({
  id: 1,
  round: 1,
  kind: "work",
  session: "dev-1",
  state: "ok",
  started_at: "2026-11-17T08:00:00.000Z",
  ended_at: "2026-11-17T09:00:00.000Z",
  end_reason: "completed",
  model: "claude-test-1",
  last_changed_at: "2026-11-17T08:59:00.000Z",
  tokens: tok(1, 1, 1, 1),
  ...over,
});

const cost = (over: Partial<Cost> = {}): Cost => ({ segments: [], work: none, review: none, total: none, partial: false, unknown_segments: 0, ...over });

describe("formatTokens: one rule for the CLI and the UI", () => {
  // the table is written once, in tokenCases.json; the CLI test reads the same file
  it.each(cases as [number, string][])("%d is %s", (n, text) => {
    expect(formatTokens(n)).toBe(text);
  });

  it("has the unit K, M or B, one decimal, and moves up when rounding reaches 1000", () => {
    expect(formatTokens(340_500)).toBe("340.5K");
    expect(formatTokens(1_200_000)).toBe("1.2M");
    expect(formatTokens(999_999_999)).toBe("1.0B");
    expect(formatTokens(12_345_678_901)).toBe("12.3B"); // billions go on counting in B
  });

  it("never shows a negative count", () => {
    expect(formatTokens(-5)).toBe("0");
  });
});

describe("tokenVolume: output + cache writes + fresh input (cache reads are left out)", () => {
  it("adds the three kinds", () => {
    expect(tokenVolume(tok(1000, 10, 200, 999_999_999))).toBe(1210);
  });
  it("adds what is known and is null when none of the three is known", () => {
    expect(tokenVolume(tok(1000, null, null, 5))).toBe(1000);
    expect(tokenVolume(tok(null, null, null, 5))).toBeNull();
    expect(tokenVolume(none)).toBeNull();
    expect(tokenVolume(null)).toBeNull();
    expect(tokenVolume(undefined)).toBeNull();
  });
  it("a known zero is zero, not empty", () => {
    expect(tokenVolume(tok(0, 0, 0, 0))).toBe(0);
  });
});

describe("idleMinutes: an open segment whose counts stopped changing", () => {
  const now = Date.parse("2026-11-17T12:00:00.000Z");
  const open = (last: string | null, started = "2026-11-17T08:00:00.000Z") => segment({ ended_at: null, end_reason: null, started_at: started, last_changed_at: last });
  it("is null while the last change is recent (10 minutes or less)", () => {
    expect(IDLE_AFTER_MIN).toBe(10);
    expect(idleMinutes(open("2026-11-17T11:55:00.000Z"), now)).toBeNull();
    expect(idleMinutes(open("2026-11-17T11:50:00.000Z"), now)).toBeNull(); // exactly 10 minutes is not "older than"
  });
  it("is the number of whole minutes once it is older than 10", () => {
    expect(idleMinutes(open("2026-11-17T11:49:00.000Z"), now)).toBe(11);
    expect(idleMinutes(open("2026-11-17T11:00:00.000Z"), now)).toBe(60);
  });
  it("measures from the start when nothing was ever reported", () => {
    expect(idleMinutes(open(null, "2026-11-17T11:30:00.000Z"), now)).toBe(30);
    expect(idleMinutes(open(null, "2026-11-17T11:58:00.000Z"), now)).toBeNull();
  });
  it("is null for a closed segment, and for times that cannot be read", () => {
    expect(idleMinutes(segment({ last_changed_at: "2026-11-17T01:00:00.000Z" }), now)).toBeNull();
    expect(idleMinutes(open("not a time", "also not"), now)).toBeNull();
  });
});

describe("pointsPerMillion: the one headline figure", () => {
  const done = (id: string, points: number | null, total: Tokens, over: Partial<Cost> = {}): Task =>
    task(id, { status: "done", points, cost: cost({ segments: [segment()], total, ...over }) });

  it("is points divided by millions of tokens over done items with complete data, and counts them", () => {
    const r = pointsPerMillion([done("T-1", 5, tok(1_000_000, 0, 500_000, 90_000_000)), done("T-2", 3, tok(500_000, 0, 0, 1))]);
    expect(r).toEqual({ value: 8 / 2, items: 2 }); // 8 points over 2.0 M (the cache reads are not counted)
  });
  it("leaves out an item with unknown counts, without points, not done, or without segments", () => {
    const r = pointsPerMillion([
      done("T-1", 4, tok(2_000_000, 0, 0, 0)),
      done("T-2", 100, tok(1_000_000, 0, 0, 0), { partial: true, unknown_segments: 1 }),
      done("T-8", 100, tok(1_000_000, 0, 0, 0), { partial: true, uncounted_work: 1 }), // a pick without a segment
      done("T-3", null, tok(1_000_000, 0, 0, 0)),
      task("T-4", { status: "in_progress", points: 50, cost: cost({ segments: [segment()], total: tok(1_000_000, 0, 0, 0) }) }),
      task("T-5", { status: "done", points: 9, cost: cost() }),
      task("T-6", { status: "done", points: 9 }), // an older server: no cost at all
      task("T-7", { kind: "story", status: "done", points: null, cost: cost({ total: tok(1_000_000, 0, 0, 0) }) }),
    ]);
    expect(r).toEqual({ value: 2, items: 1 });
  });
  it("is n/a (null) when no item qualifies, and never divides by zero or counts n/a as 0", () => {
    expect(pointsPerMillion([])).toEqual({ value: null, items: 0 });
    expect(pointsPerMillion([done("T-1", 5, tok(0, 0, 0, 0))])).toEqual({ value: null, items: 0 });
    expect(pointsPerMillion([done("T-1", 5, none)])).toEqual({ value: null, items: 0 });
    const r = pointsPerMillion([done("T-1", 5, tok(0, 0, 0, 0)), done("T-2", 2, tok(1_000_000, 0, 0, 0))]);
    expect(Number.isFinite(r.value as number)).toBe(true);
    expect(r.value).toBe(7); // a zero-token item still counts its points; the total tokens are not zero
  });
});
