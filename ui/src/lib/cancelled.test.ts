// `cancelled`: a terminal status with a reason. It counts for nothing, is hidden from the board
// and the Gantt chart unless asked for, and is drawn as a neutral bar that ends at the cancel.
import { describe, expect, it } from "vitest";
import { buildColumns, columnKeyOf, COLUMNS, visibleColumns } from "@/lib/board";
import { cardView } from "@/lib/card";
import { EMPTY_FILTERS, filtersToParams, hasFilters, matchesFilters, parseFilters, withFilters } from "@/lib/filters";
import { barFor, describeBar } from "@/lib/gantt";
import { DAY_MS } from "@/lib/ganttRange";
import { eventLabel } from "@/lib/events";
import { STATUSES, statusInfo } from "@/lib/status";
import { task } from "@/test/fixtures";

const NOW = Date.parse("2026-11-17T12:00:00.000Z");
const RANGE = { from: NOW - 20 * DAY_MS, to: NOW + DAY_MS };
const W = 2100; // 100 px a day

describe("the status", () => {
  it("is known: a label, an icon and its own colour group", () => {
    const info = statusInfo("cancelled");
    expect(info.label).toBe("Cancelled");
    expect(info.group).toBe("cancelled");
    expect(info.icon).toBeDefined();
    expect(STATUSES.map((s) => s.key)).toContain("cancelled");
    expect(STATUSES[STATUSES.length - 1].key).toBe("cancelled");
  });

  it("is not an unknown status: it does not look like one", () => {
    expect(statusInfo("cancelled").icon).not.toBe(statusInfo("something-new").icon);
  });

  it("the history names the event", () => {
    expect(eventLabel("cancelled")).toBe("Cancelled");
  });
});

describe("the Cancelled filter", () => {
  it("is off by default and lives in the URL as cancelled=1", () => {
    expect(EMPTY_FILTERS.cancelled).toBe(false);
    expect(parseFilters(new URLSearchParams("")).cancelled).toBe(false);
    expect(parseFilters(new URLSearchParams("cancelled=1")).cancelled).toBe(true);
    for (const bad of ["0", "", "yes", "true", "2"]) expect(parseFilters(new URLSearchParams(`cancelled=${bad}`)).cancelled, bad).toBe(false);
  });

  it("round-trips through the query string and survives withFilters", () => {
    const f = { ...EMPTY_FILTERS, kind: ["task"], cancelled: true };
    expect(filtersToParams(f).toString()).toBe("kind=task&cancelled=1");
    expect(parseFilters(filtersToParams(f))).toEqual(f);
    const next = withFilters(new URLSearchParams("zoom=day&cancelled=1&kind=bug"), { ...EMPTY_FILTERS, kind: ["task"] });
    expect(next.toString()).toBe("zoom=day&kind=task");
  });

  it("is a view option, not a filter: it does not make the filters 'set'", () => {
    expect(hasFilters({ ...EMPTY_FILTERS, cancelled: true })).toBe(false);
  });

  it("hides cancelled items only where the view asks for it, unless they were asked for", () => {
    const cancelled = task("T-1", { status: "cancelled" });
    const live = task("T-2", { status: "todo" });
    expect(matchesFilters(cancelled, EMPTY_FILTERS)).toBe(true); // the backlog shows them
    expect(matchesFilters(cancelled, EMPTY_FILTERS, { hideCancelled: true })).toBe(false);
    expect(matchesFilters(live, EMPTY_FILTERS, { hideCancelled: true })).toBe(true);
    expect(matchesFilters(cancelled, { ...EMPTY_FILTERS, cancelled: true }, { hideCancelled: true })).toBe(true);
    // asking for the status itself is asking for them
    expect(matchesFilters(cancelled, { ...EMPTY_FILTERS, status: ["cancelled"] }, { hideCancelled: true })).toBe(true);
    expect(matchesFilters(live, { ...EMPTY_FILTERS, status: ["cancelled"] }, { hideCancelled: true })).toBe(false);
  });
});

describe("the board", () => {
  it("has a Cancelled column after Done, hidden while it is empty", () => {
    expect(COLUMNS[COLUMNS.length - 1].key).toBe("cancelled");
    expect(columnKeyOf("cancelled")).toBe("cancelled");
    const columns = buildColumns([task("T-1", { status: "todo" })]);
    expect(visibleColumns(columns, false).map((c) => c.def.key)).not.toContain("cancelled");
    const withOne = buildColumns([task("T-1", { status: "cancelled", points: 3 })]);
    const col = visibleColumns(withOne, false).find((c) => c.def.key === "cancelled")!;
    expect(col.count).toBe(1);
  });

  it("the Cancelled column adds up no points: cancelled items are not part of the points", () => {
    const columns = buildColumns([task("T-1", { status: "cancelled", points: 3 }), task("T-2", { status: "cancelled", points: 2 }), task("T-3", { status: "todo", points: 1 })]);
    const by = Object.fromEntries(columns.map((c) => [c.def.key, [c.count, c.points]]));
    expect(by.cancelled).toEqual([2, 0]);
    expect(by.todo).toEqual([1, 1]);
  });

  it("a cancelled card never shows the 'not confirmed' marker", () => {
    expect(cardView(task("T-1", { status: "cancelled", confirmed: false })).unconfirmed).toBe(false);
  });
});

describe("the Gantt bar of a cancelled item", () => {
  const started = task("T-1", {
    status: "cancelled",
    created_at: "2026-11-05T08:00:00.000Z",
    first_started_at: "2026-11-06T08:00:00.000Z",
    cancelled_at: "2026-11-09T08:00:00.000Z",
    cancel_reason: "Dropped.",
  });

  it("runs from the first pick to the cancel, closed (not open-ended), with the queue before it", () => {
    const bar = barFor(started, NOW, RANGE, W);
    const x = (iso: string) => ((Date.parse(iso) - RANGE.from) / (RANGE.to - RANGE.from)) * W;
    expect(bar.run!.x).toBeCloseTo(x("2026-11-06T08:00:00.000Z"), 3);
    expect(bar.run!.x + bar.run!.width).toBeCloseTo(x("2026-11-09T08:00:00.000Z"), 3);
    expect(bar.run!.open).toBe(false);
    expect(bar.queue).not.toBeNull();
    expect(bar.marker).toBeNull();
  });

  it("for an item nobody picked up is the queue time, from its creation to the cancel (no marker)", () => {
    const never = task("T-2", { status: "cancelled", created_at: "2026-11-05T08:00:00.000Z", cancelled_at: "2026-11-08T08:00:00.000Z" });
    const bar = barFor(never, NOW, RANGE, W);
    expect(bar.run).toBeNull();
    expect(bar.marker).toBeNull();
    expect(bar.queue!.width).toBeCloseTo(3 * 100, 3);
  });

  it("is described in words: when it was cancelled and why", () => {
    const d = describeBar(started, NOW, { timeZone: "UTC" });
    expect(d.status).toBe("Cancelled");
    expect(d.lines).toContain("Cancelled: 2026-11-09 08:00:00");
    expect(d.lines).toContain("Reason: Dropped.");
    expect(d.lines.join("\n")).not.toContain("Running for");
  });

  it("describes only the first line of a long reason", () => {
    const d = describeBar({ ...started, cancel_reason: "First line.\n\nMore **markdown**." }, NOW, { timeZone: "UTC" });
    expect(d.lines).toContain("Reason: First line.");
  });

  it("a container that was cancelled keeps its span and says so", () => {
    const epic = task("T-3", {
      kind: "epic",
      status: "cancelled",
      cancelled_at: "2026-11-09T08:00:00.000Z",
      cancel_reason: "No longer needed.",
      span: { start: "2026-11-06T08:00:00.000Z", end: "2026-11-09T08:00:00.000Z", open: false },
    });
    const bar = barFor(epic, NOW, RANGE, W);
    expect(bar.kind).toBe("container");
    expect(bar.run!.open).toBe(false);
    expect(describeBar(epic, NOW, { timeZone: "UTC" }).lines).toContain("Reason: No longer needed.");
  });
});
