import type { DashboardData } from "@/lib/api";

/** The Tokens part of the dashboard (`tokens` of `GET /ui/api/dashboard`). */
export type TokensData = NonNullable<DashboardData["tokens"]>;
/** One day of the graph. */
export type DaySeries = TokensData["series"][number];

/** The ranges the dashboard offers, in days (the same as the server's). */
export const RANGE_OPTIONS = [7, 30, 90] as const;

/** The range in the address (`?days=`): one of the offered ranges, else the default of 7 days. */
export function rangeFrom(raw: string | null): number {
  const n = Number(raw);
  return (RANGE_OPTIONS as readonly number[]).includes(n) ? n : 7;
}

/** Billable tokens of one day (work and review). Known counts only: the server never sends an unknown as 0. */
export function dayBillable(d: DaySeries): number {
  return d.work.billable + d.review.billable;
}

/** The top of the value axis: the largest stacked day or average, at least 1 so an empty graph still has a scale. */
export function chartTop(series: DaySeries[]): number {
  let top = 1;
  for (const d of series) {
    top = Math.max(top, dayBillable(d));
    if (d.avg_billable_per_completed !== null) top = Math.max(top, d.avg_billable_per_completed);
  }
  return top;
}

/**
 * The average line as drawn pieces: one piece per run of consecutive days that have an average. A
 * day without one (nothing completed with a known cost) ends the piece: it is left empty, never 0.
 */
export function averagePieces(
  series: DaySeries[],
  x: (index: number) => number,
  y: (value: number) => number,
): { x: number; y: number; day: number }[][] {
  const pieces: { x: number; y: number; day: number }[][] = [];
  let current: { x: number; y: number; day: number }[] = [];
  series.forEach((d, i) => {
    const avg = d.avg_billable_per_completed;
    if (avg === null) {
      if (current.length > 0) pieces.push(current);
      current = [];
      return;
    }
    current.push({ x: x(i), y: y(avg), day: i });
  });
  if (current.length > 0) pieces.push(current);
  return pieces;
}

/** "Nov 19" for an ISO date (`YYYY-MM-DD`). */
export function dayLabel(date: string): string {
  return new Date(`${date}T00:00:00Z`).toLocaleDateString("en-US", { month: "short", day: "numeric", timeZone: "UTC" });
}

/** The note for the items left out because their cost is unknown; `null` when there are none. */
export function withoutCostNote(n: number): string | null {
  if (n <= 0) return null;
  return n === 1 ? "1 item without cost (not counted)" : `${n} items without cost (not counted)`;
}

/** Every `step`-th day gets an x label, so the labels fit whatever the range. */
export function labelStep(days: number): number {
  return Math.max(1, Math.ceil(days / 7));
}
