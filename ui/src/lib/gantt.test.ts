import { describe, expect, it } from "vitest";
import { NOW, task, timelineTasks } from "@/test/fixtures";
import {
  axisTicks,
  barFor,
  dependencyArrows,
  describeBar,
  flattenRows,
  formatDuration,
  MIN_BAR_PX,
  parseZoom,
  ROW_HEIGHT,
  ZOOMS,
  type Bar,
  type Zoom,
} from "./gantt";
import { DAY_MS, xAtTime, type Range } from "./ganttRange";
import { buildTree } from "./tree";

const tasks = timelineTasks();
const byId = Object.fromEntries(tasks.map((t) => [t.id, t]));
const ms = (iso: string) => Date.parse(iso);
const pxPerDay = (zoom: Zoom) => ZOOMS.find((z) => z.key === zoom)!.pxPerDay;
const W = 1000;
/** The left edge of the visible window in these tests; its length follows the scale. */
const START = ms("2026-10-29T08:00:00.000Z");
const view = (zoom: Zoom = "week"): Range => ({ from: START, to: START + (W / pxPerDay(zoom)) * DAY_MS });
const xOf = (t: number, zoom: Zoom = "week") => xAtTime(t, view(zoom), W);
const bar = (id: string, zoom: Zoom = "week") => barFor(byId[id], NOW, view(zoom), W);
const f1 = (n: number) => String(Math.round(n * 10) / 10);

describe("zoom presets", () => {
  it("are day, week and month, each with its own scale", () => {
    expect(ZOOMS.map((z) => [z.key, z.label, z.pxPerDay])).toEqual([
      ["day", "Day", 48],
      ["week", "Week", 16],
      ["month", "Month", 4],
    ]);
  });

  it("parseZoom accepts the three names and says null for anything else (the chart then shows All)", () => {
    expect(parseZoom("day")).toBe("day");
    expect(parseZoom("week")).toBe("week");
    expect(parseZoom("month")).toBe("month");
    for (const bad of [null, "", "year", "DAY", "1", "week;drop"]) expect(parseZoom(bad), String(bad)).toBeNull();
  });
});

describe("barFor: a finished work item", () => {
  const b = bar("T-4");
  it("runs from the first pick to the approval, closed", () => {
    expect(b.kind).toBe("work");
    expect(b.run).not.toBeNull();
    expect(b.run!.x).toBeCloseTo(xOf(ms("2026-11-03T09:00:00.000Z")), 6);
    expect(b.run!.width).toBeCloseTo((2 + 8 / 24) * 16, 6); // 2 d 8 h at 16 px a day
    expect(b.run!.open).toBe(false);
    expect(b.marker).toBeNull();
  });

  it("has a lighter segment for the time in the queue, from creation to the first pick, touching the run", () => {
    expect(b.queue!.x).toBeCloseTo(xOf(ms("2026-11-02T08:00:00.000Z")), 6);
    expect(b.queue!.width).toBeCloseTo((1 + 1 / 24) * 16, 6);
    expect(b.queue!.x + b.queue!.width).toBeCloseTo(b.run!.x, 6);
  });

  it("leaves arrows at its end and receives them at its start", () => {
    expect(b.startX).toBeCloseTo(b.run!.x, 6);
    expect(b.endX).toBeCloseTo(b.run!.x + b.run!.width, 6);
  });

  it("scales with the zoom", () => {
    expect(bar("T-4", "day").run!.width).toBeCloseTo((2 + 8 / 24) * 48, 6);
    expect(bar("T-4", "month").run!.width).toBeCloseTo((2 + 8 / 24) * 4, 6);
  });
});

describe("barFor: a running work item", () => {
  it("runs from the first pick to now and is open-ended", () => {
    const b = bar("T-5");
    expect(b.run!.open).toBe(true);
    expect(b.run!.width).toBeCloseTo(((NOW - ms("2026-11-06T10:00:00.000Z")) / DAY_MS) * 16, 6);
    expect(b.endX).toBeCloseTo(xOf(NOW), 6);
  });

  it("does the same for a stalled item and one that waits for its review (it is not finished)", () => {
    expect(bar("T-6").run!.open).toBe(true);
    expect(bar("T-9").run!.open).toBe(true);
  });

  it("moves its end with the clock", () => {
    const later = barFor(byId["T-5"], NOW + 2 * DAY_MS, view(), W);
    expect(later.run!.width).toBeCloseTo(bar("T-5").run!.width + 2 * 16, 6);
  });
});

describe("barFor: an item that was never started", () => {
  const b = bar("T-7");
  it("is a small marker at its creation time and nothing else", () => {
    expect(b.run).toBeNull();
    expect(b.queue).toBeNull();
    expect(b.marker!.x).toBeCloseTo(xOf(ms("2026-11-12T10:00:00.000Z")), 6);
    expect(b.startX).toBeCloseTo(b.marker!.x, 6);
    expect(b.endX).toBeCloseTo(b.marker!.x, 6);
  });
});

describe("barFor: edge cases", () => {
  const make = (over: Parameters<typeof task>[1]) => barFor(task("T-1", over), NOW, view(), W);

  it("never draws a bar thinner than the minimum, so a short job is still visible", () => {
    const b = bar("T-12"); // two hours at 16 px a day is 1.3 px
    expect(b.run!.width).toBe(MIN_BAR_PX);
  });

  it("has no queue segment when the item was picked at the moment it was created, or before", () => {
    expect(make({ created_at: "2026-11-10T10:00:00.000Z", first_started_at: "2026-11-10T10:00:00.000Z" }).queue).toBeNull();
    expect(make({ created_at: "2026-11-10T10:00:00.000Z", first_started_at: "2026-11-10T09:00:00.000Z" }).queue).toBeNull();
  });

  it("does not let a finish before the start produce a negative width", () => {
    const b = make({ status: "done", created_at: "2026-11-09T10:00:00.000Z", first_started_at: "2026-11-10T10:00:00.000Z", finished_at: "2026-11-10T08:00:00.000Z" });
    expect(b.run!.width).toBe(MIN_BAR_PX);
    expect(b.run!.open).toBe(false);
  });

  it("draws a finished item without a recorded start (an old record) from its creation to its finish, with no queue", () => {
    const b = bar("T-13");
    expect(b.run!.x).toBeCloseTo(xOf(ms("2026-11-08T10:00:00.000Z")), 6);
    expect(b.run!.width).toBeCloseTo(16, 6); // one day
    expect(b.run!.open).toBe(false);
    expect(b.queue).toBeNull();
  });

  it("falls back to now for an item without a creation date", () => {
    const b = make({ created_at: undefined });
    expect(b.marker!.x).toBeCloseTo(xOf(NOW), 6);
  });
});

describe("barFor: review rounds", () => {
  it("has as many ticks as the review sent the item back, at most six", () => {
    expect(bar("T-5").ticks).toBe(2);
    expect(bar("T-4").ticks).toBe(0);
    expect(barFor(task("T-1", { review_rounds: 9, first_started_at: "2026-11-10T10:00:00.000Z" }), NOW, view(), W).ticks).toBe(6);
  });

  it("has none when the server does not say", () => {
    expect(barFor(task("T-1", { review_rounds: undefined, first_started_at: "2026-11-10T10:00:00.000Z" }), NOW, view(), W).ticks).toBe(0);
  });
});

describe("barFor: a container", () => {
  it("is a summary bar over the span of its work items, open while any of them is", () => {
    const b = bar("T-3");
    expect(b.kind).toBe("container");
    expect(b.run!.x).toBeCloseTo(xOf(ms("2026-11-03T09:00:00.000Z")), 6);
    expect(b.run!.open).toBe(true);
    expect(b.run!.width).toBeCloseTo(((NOW - ms("2026-11-03T09:00:00.000Z")) / DAY_MS) * 16, 6);
    expect(b.queue).toBeNull();
  });

  it("is closed, and at least as wide as the minimum, when every work item is done", () => {
    const b = bar("T-10");
    expect(b.run!.open).toBe(false);
    expect(b.run!.width).toBe(MIN_BAR_PX); // two hours
  });

  it("is a marker at its creation while nothing below it was picked", () => {
    const empty = barFor(task("T-1", { kind: "epic", span: { start: null, end: null, open: true } }), NOW, view(), W);
    expect(empty.kind).toBe("container");
    expect(empty.run).toBeNull();
    expect(empty.marker!.x).toBeCloseTo(xOf(ms("2026-11-01T08:00:00.000Z")), 6);
    const none = barFor(task("T-1", { kind: "epic", span: null }), NOW, view(), W);
    expect(none.run).toBeNull();
  });

  it("has no review ticks", () => {
    expect(barFor(task("T-1", { kind: "epic", review_rounds: 3, span: { start: "2026-11-03T09:00:00.000Z", end: null, open: true } }), NOW, view(), W).ticks).toBe(0);
  });
});

describe("flattenRows", () => {
  const roots = buildTree(tasks);
  const ids = (rows: ReturnType<typeof flattenRows>) => rows.map((r) => r.id);

  it("lists the tree depth first, every level open", () => {
    const rows = flattenRows(roots, () => true);
    expect(ids(rows)).toEqual(["T-1", "T-2", "T-3", "T-4", "T-5", "T-6", "T-7", "T-8", "T-9", "T-10", "T-11", "T-12", "T-13"]);
    expect(rows.map((r) => r.depth)).toEqual([0, 1, 2, 3, 3, 3, 3, 3, 3, 0, 1, 2, 0]);
    expect(rows.find((r) => r.id === "T-1")).toMatchObject({ hasChildren: true, expanded: true });
    expect(rows.find((r) => r.id === "T-4")).toMatchObject({ hasChildren: false, expanded: false });
  });

  it("leaves out everything below a collapsed row", () => {
    const rows = flattenRows(roots, (id) => id !== "T-2");
    expect(ids(rows)).toEqual(["T-1", "T-2", "T-10", "T-11", "T-12", "T-13"]);
    expect(rows[1]).toMatchObject({ id: "T-2", hasChildren: true, expanded: false });
  });
});

describe("dependencyArrows", () => {
  const rows = flattenRows(buildTree(tasks), () => true);
  const barsOf = (list = rows, zoom: Zoom = "week") => new Map(list.map((r) => [r.id, barFor(r.node.item, NOW, view(zoom), W)] as [string, Bar]));
  const y = (index: number) => index * ROW_HEIGHT + ROW_HEIGHT / 2;

  it("goes from the end of a dependency to the start of the dependent, with one elbow", () => {
    const bars = barsOf();
    const { arrows } = dependencyArrows(rows, bars);
    const a = arrows.find((x) => x.from === "T-4" && x.to === "T-5")!;
    expect(a).toBeDefined();
    expect(a.x1).toBeCloseTo(bars.get("T-4")!.endX, 6);
    expect(a.x2).toBeCloseTo(bars.get("T-5")!.startX, 6);
    expect([a.y1, a.y2]).toEqual([y(3), y(4)]);
    const xm = a.x1 + Math.min(10, (a.x2 - a.x1) / 2);
    expect(a.path).toBe(`M${f1(a.x1)} ${y(3)} H${f1(xm)} V${y(4)} H${f1(a.x2)}`);
  });

  it("goes around when the dependent starts before its dependency ends", () => {
    const bars = barsOf();
    const { arrows } = dependencyArrows(rows, bars);
    // T-8 is not started (its marker is on the 13th) while T-5 runs until now: the arrow has to turn back
    const a = arrows.find((x) => x.from === "T-5" && x.to === "T-8")!;
    expect(a.x2).toBeLessThan(a.x1);
    const mid = y(4) + ROW_HEIGHT / 2;
    expect(a.path).toBe(`M${f1(a.x1)} ${y(4)} H${f1(a.x1 + 8)} V${mid} H${f1(a.x2 - 8)} V${y(7)} H${f1(a.x2)}`);
  });

  it("turns back upwards when the dependency is below the dependent", () => {
    const upRows = flattenRows(buildTree([task("T-1", { first_started_at: "2026-11-10T10:00:00.000Z", status: "done", finished_at: "2026-11-12T10:00:00.000Z", depends_on: ["T-2"] }), task("T-2", { first_started_at: "2026-11-05T10:00:00.000Z", status: "done", finished_at: "2026-11-12T10:00:00.000Z" })]), () => true);
    const bars = new Map(upRows.map((r) => [r.id, barFor(r.node.item, NOW, view(), W)] as [string, Bar]));
    const { arrows } = dependencyArrows(upRows, bars);
    expect(arrows).toHaveLength(1);
    expect(arrows[0].y1).toBe(y(1));
    expect(arrows[0].y2).toBe(y(0));
    expect(arrows[0].path).toContain(`V${y(1) - ROW_HEIGHT / 2}`);
  });

  it("skips an arrow whose dependency is not among the rows (hidden by a collapse or a filter) and says which", () => {
    const visible = rows.filter((r) => r.id !== "T-4");
    const { arrows, hidden } = dependencyArrows(visible, barsOf(visible));
    expect(arrows.find((a) => a.to === "T-5")).toBeUndefined();
    expect(hidden.get("T-5")).toEqual(["T-4"]);
    expect(arrows.find((a) => a.from === "T-5" && a.to === "T-8")).toBeDefined(); // the others stay
  });

  it("skips an arrow to a dependency that is not in the data at all", () => {
    const odd = flattenRows(buildTree([task("T-1", { depends_on: ["T-99"] })]), () => true);
    const { arrows, hidden } = dependencyArrows(odd, barsOf(odd));
    expect(arrows).toEqual([]);
    expect(hidden.get("T-1")).toEqual(["T-99"]);
  });

  it("has no arrow and no hidden entry for an item without dependencies, and keys each arrow once", () => {
    const { arrows, hidden } = dependencyArrows(rows, barsOf());
    expect(arrows.map((a) => a.key)).toEqual(["T-4>T-5", "T-5>T-8"]);
    expect(hidden.size).toBe(0);
  });
});

describe("axisTicks", () => {
  const opts = { locale: "en-US", timeZone: "UTC" };
  const at = (iso: string) => ms(iso);
  /** The window that starts at `from` and fills `width` px at `px` pixels a day. */
  const win = (from: string, px: number, width = W): Range => ({ from: at(from), to: at(from) + (width / px) * DAY_MS });

  it("48 px a day (the day preset): one tick a day, with the day and the weekday, and the month on the first", () => {
    const ticks = axisTicks(win("2026-11-01T00:00:00.000Z", 48), W, opts);
    expect(ticks.slice(0, 3).map((t) => [t.label, t.sublabel, t.major])).toEqual([
      ["1", "Nov", true],
      ["2", "Mon", false],
      ["3", "Tue", false],
    ]);
    expect(ticks[1].x).toBeCloseTo(48, 6);
    expect(ticks[0].at).toBe(at("2026-11-01T00:00:00.000Z"));
  });

  it("16 px a day (the week preset): one tick on every Monday", () => {
    const ticks = axisTicks(win("2026-10-29T08:00:00.000Z", 16), W, opts);
    expect(ticks.slice(0, 3).map((t) => t.label)).toEqual(["Nov 2", "Nov 9", "Nov 16"]);
    expect(ticks[1].at - ticks[0].at).toBe(7 * DAY_MS);
  });

  it("4 px a day (the month preset): the first of each month, with the year, and a new year is major", () => {
    const ticks = axisTicks(win("2026-10-29T08:00:00.000Z", 4), W, opts);
    expect(ticks.map((t) => t.label)).toEqual(["Nov 2026", "Dec 2026", "Jan 2027", "Feb 2027", "Mar 2027", "Apr 2027", "May 2027", "Jun 2027", "Jul 2027"].slice(0, ticks.length));
    expect(ticks.find((t) => t.label === "Jan 2027")!.major).toBe(true);
    expect(ticks.find((t) => t.label === "Dec 2026")!.major).toBe(false);
  });

  it("1 px a day: quarters, labelled Q1 to Q4 with the year; a new year is major", () => {
    const ticks = axisTicks(win("2026-10-01T00:00:00.000Z", 1), W, opts);
    expect(ticks.slice(0, 4).map((t) => t.label)).toEqual(["Q4 2026", "Q1 2027", "Q2 2027", "Q3 2027"]);
    expect(ticks.slice(0, 4).map((t) => t.major)).toEqual([false, true, false, false]);
  });

  it("a year per 100 px: one tick a year, labelled with the year", () => {
    const ticks = axisTicks(win("2025-06-01T00:00:00.000Z", 100 / 365.25), W, opts);
    expect(ticks.slice(0, 3).map((t) => t.label)).toEqual(["2026", "2027", "2028"]);
  });

  it("200 px a day: every 6 hours; midnight shows the date and the weekday and is major, the others the time", () => {
    const ticks = axisTicks(win("2026-11-17T00:00:00.000Z", 200, 220), 220, opts); // a day and 2.4 hours
    expect(ticks.map((t) => t.label)).toEqual(["Nov 17", "06:00", "12:00", "18:00", "Nov 18"]);
    expect(ticks.map((t) => t.major)).toEqual([true, false, false, false, true]);
    expect(ticks[0].sublabel).toBe("Tue");
    expect(ticks[1].x).toBeCloseTo(50, 5); // 6 hours at 200 px a day is 50 px
  });

  it("9600 px a day (the closest zoom): every 15 minutes", () => {
    const ticks = axisTicks(win("2026-11-17T09:00:00.000Z", 9600, 700), 700, opts); // 700 px are 105 minutes
    expect(ticks.map((t) => t.label)).toEqual(["09:00", "09:15", "09:30", "09:45", "10:00", "10:15", "10:30"]);
    expect(ticks[1].x - ticks[0].x).toBeCloseTo(100, 4); // 15 minutes per 100 px
  });

  it("the first hour tick shows the date when it is not midnight, so the time has a day", () => {
    const ticks = axisTicks(win("2026-11-17T07:30:00.000Z", 400), W, opts);
    expect(ticks[0].label).toBe("09:00");
    expect(ticks[0].sublabel).toBe("Nov 17");
    expect(ticks[1].sublabel).toBeUndefined();
  });

  it("follows the time zone: the days start at the local midnight", () => {
    const ticks = axisTicks(win("2026-11-01T00:00:00.000Z", 48), W, { locale: "en-US", timeZone: "Asia/Ho_Chi_Minh" });
    expect(ticks[0].at).toBe(at("2026-11-01T17:00:00.000Z")); // 2026-11-02 00:00 at UTC+7
    expect(ticks[0].label).toBe("2");
  });

  it("follows the time zone for hours too (a zone with a half-hour offset)", () => {
    const ticks = axisTicks(win("2026-11-17T00:00:00.000Z", 200, 400), 400, { locale: "en-US", timeZone: "Asia/Kolkata" });
    expect(ticks.find((t) => t.label === "Nov 18")!.at).toBe(at("2026-11-17T18:30:00.000Z")); // midnight in India
  });

  it("follows the locale of the browser", () => {
    const ticks = axisTicks(win("2026-10-29T08:00:00.000Z", 16), W, { locale: "de-DE", timeZone: "UTC" });
    expect(ticks[0].label).toBe(new Intl.DateTimeFormat("de-DE", { month: "short", day: "numeric", timeZone: "UTC" }).format(at("2026-11-02T00:00:00.000Z")));
  });

  it("puts every tick inside the chart, never more than width/40 + 2, at every scale", () => {
    for (const px of [0.3, 1, 4, 16, 48, 200, 1200, 9600]) {
      const range = win("2026-11-01T00:00:00.000Z", px);
      const ticks = axisTicks(range, W, opts);
      expect(ticks.length, `${px}`).toBeLessThanOrEqual(W / 40 + 2);
      for (const t of ticks) {
        expect(t.x, `${px}`).toBeGreaterThanOrEqual(0);
        expect(t.x, `${px}`).toBeLessThan(W);
      }
    }
  });
});

describe("formatDuration", () => {
  it.each([
    [0, "less than a minute"],
    [59_000, "less than a minute"],
    [60_000, "1 min"],
    [45 * 60_000, "45 min"],
    [3_600_000, "1 h"],
    [3_660_000, "1 h 1 min"],
    [8 * 3_600_000 + 20 * 60_000, "8 h 20 min"],
    [24 * 3_600_000, "1 d"],
    [25 * 3_600_000, "1 d 1 h"],
    [2 * 24 * 3_600_000, "2 d"],
    [(2 * 24 + 8) * 3_600_000 + 59 * 60_000, "2 d 8 h"],
    [-5000, "less than a minute"],
  ])("%d ms is %s", (value, text) => {
    expect(formatDuration(value)).toBe(text);
  });
});

describe("describeBar (the tooltip text)", () => {
  const opts = { timeZone: "UTC" };
  const describe_ = (id: string) => describeBar(byId[id], NOW, opts);

  it("says the status in words and gives the dates and the duration of a finished item", () => {
    const d = describe_("T-4");
    expect(d.title).toBe("T-4 Design the form");
    expect(d.status).toBe("Done");
    expect(d.lines).toEqual([
      "Created: 2026-11-02 08:00:00",
      "Picked up: 2026-11-03 09:00:00 (waited 1 d 1 h)",
      "Finished: 2026-11-05 17:00:00",
      "Took: 2 d 8 h",
    ]);
  });

  it("says how long a running item has been running, and its review rounds", () => {
    const d = describe_("T-5");
    expect(d.status).toBe("In progress");
    expect(d.lines).toContain("Picked up: 2026-11-06 10:00:00 (waited 2 d 2 h)");
    expect(d.lines).toContain("Running for 11 d 2 h");
    expect(d.lines).toContain("Sent back by a review 2 times");
  });

  it("says that an item in review is not finished yet", () => {
    expect(describe_("T-9").lines).toContain("Not finished: waiting for the review (for 13 d 3 h since it was picked up)");
  });

  it("says what is wrong with a stalled item, in words", () => {
    const d = describe_("T-6");
    expect(d.status).toBe("Stalled");
    expect(d.lines).toContain("No answer to the server's ping");
  });

  it("says that an item that was never started is waiting, and for how long", () => {
    expect(describe_("T-7").lines).toEqual(["Created: 2026-11-12 10:00:00", "Not picked up yet: waiting for 5 d 2 h"]);
  });

  it("says that a blocked item waits for what blocks it", () => {
    const d = describe_("T-8");
    expect(d.status).toBe("Blocked");
    expect(d.lines).toContain("Waiting for T-5");
  });

  it("describes the span of a container", () => {
    expect(describe_("T-3").lines).toEqual(["Created: 2026-11-01 09:00:00", "Work from 2026-11-03 09:00:00, still open (14 d 3 h so far)"]);
    expect(describe_("T-10").lines).toEqual(["Created: 2026-11-01 10:00:00", "Work from 2026-11-05 10:00:00 to 2026-11-05 12:00:00 (2 h)"]);
    expect(describeBar(task("T-1", { kind: "epic", span: { start: null, end: null, open: true }, created_at: "2026-11-01T08:00:00.000Z" }), NOW, opts).lines).toContain("Nothing below it was picked up yet");
  });

  it("says that the start of an old record was not recorded", () => {
    const d = describe_("T-13");
    expect(d.lines).toContain("Picked up: not recorded");
    expect(d.lines).toContain("Finished: 2026-11-09 10:00:00");
  });
});
