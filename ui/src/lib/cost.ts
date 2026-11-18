import type { Cost, Segment, Task, Tokens } from "@/lib/api";
import { isContainer } from "@/lib/tree";

/** An open segment whose counts have not changed for longer than this many minutes is idle. */
export const IDLE_AFTER_MIN = 10;

const KINDS: [keyof Tokens, string][] = [
  ["output", "Output"],
  ["input", "Input"],
  ["cache_write", "Cache writes"],
  ["cache_read", "Cache reads"],
];

/** The four kinds with their labels, in the order they are shown. */
export const TOKEN_KINDS = KINDS;

/**
 * The one number a list can be sorted by: output + cache writes + fresh input. Cache reads are left
 * out (a session re-reading its context would drown the real work). It adds what is known and is
 * `null` (empty) when none of the three is known; a known zero is 0.
 */
export function tokenVolume(t: Tokens | null | undefined): number | null {
  if (!t) return null;
  const parts = [t.output, t.input, t.cache_write].filter((v): v is number => typeof v === "number");
  return parts.length === 0 ? null : parts.reduce((a, b) => a + b, 0);
}

/** Whether any of the four counts is known. */
export function anyKnown(t: Tokens | null | undefined): boolean {
  return !!t && KINDS.some(([k]) => typeof t[k] === "number");
}

/**
 * Whole minutes an OPEN segment has gone without a change of its counts, when that is more than
 * `IDLE_AFTER_MIN`; `null` otherwise (closed, recent, or times that cannot be read). A segment
 * that never reported counts is measured from its start.
 */
export function idleMinutes(s: Segment, now: number): number | null {
  if (s.ended_at !== null) return null;
  const since = Date.parse(s.last_changed_at ?? s.started_at);
  if (Number.isNaN(since)) return null;
  const minutes = Math.floor((now - since) / 60_000);
  return minutes > IDLE_AFTER_MIN ? minutes : null;
}

/** Points per million tokens (see `pointsPerMillion`). */
export interface PerMillion {
  /** `null` is n/a: nothing qualifies, or there are no tokens to divide by. */
  value: number | null;
  /** How many items the figure is based on (0 when it is n/a). */
  items: number;
}

/**
 * The headline figure: the points of the done work items whose cost is complete (at least one
 * segment, none unknown) divided by the millions of tokens (output + cache writes + fresh input)
 * they took. An item with unknown counts, without points, not done, or without a cost is left out,
 * never counted as 0; a total of 0 tokens is n/a, never a division by zero.
 */
export function pointsPerMillion(tasks: Task[]): PerMillion {
  let points = 0;
  let tokens = 0;
  let items = 0;
  for (const t of tasks) {
    if (isContainer(t) || t.status !== "done" || t.points === null || t.points === undefined) continue;
    const c: Cost | null | undefined = t.cost;
    if (!c || c.partial || c.segments.length === 0) continue;
    const volume = tokenVolume(c.total);
    if (volume === null) continue;
    points += t.points;
    tokens += volume;
    items += 1;
  }
  if (items === 0 || tokens <= 0) return { value: null, items: 0 };
  return { value: points / (tokens / 1_000_000), items };
}
