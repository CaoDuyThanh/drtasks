import { describe, expect, it } from "vitest";
import { NOW, task, timelineTasks } from "@/test/fixtures";
import {
  allRange,
  centerOn,
  centerWindow,
  clampRange,
  extentOf,
  formatRangeParams,
  fromInputValue,
  itemRange,
  jumpTo,
  lastRange,
  limitPan,
  MAX_PX_PER_DAY,
  MIN_PX_PER_DAY,
  moveFraction,
  moveWindow,
  overviewWindow,
  panBy,
  parseRangeParams,
  presetRange,
  pxPerDayOf,
  rangeFromWindow,
  resizeEdge,
  resizeFraction,
  tickStepFor,
  timeAtX,
  wheelFactor,
  toInputValue,
  xAtTime,
  zoomAround,
  type Range,
} from "./ganttRange";
import { DAY_MS } from "./gantt";

const W = 1000;
const H = 3_600_000;
const T0 = Date.parse("2026-11-01T00:00:00.000Z");
const ten: Range = { from: T0, to: T0 + 10 * DAY_MS };
const dur = (r: Range) => r.to - r.from;
const items = timelineTasks();

describe("range <-> pixels", () => {
  it("the scale is the width over the duration, in pixels a day", () => {
    expect(pxPerDayOf(ten, W)).toBeCloseTo(100, 9);
    expect(pxPerDayOf({ from: T0, to: T0 + DAY_MS }, W)).toBeCloseTo(1000, 9);
  });

  it("the start is at 0 and the end at the width; timeAtX is the inverse of xAtTime", () => {
    expect(xAtTime(ten.from, ten, W)).toBe(0);
    expect(xAtTime(ten.to, ten, W)).toBe(W);
    expect(xAtTime(T0 + 2.5 * DAY_MS, ten, W)).toBeCloseTo(250, 9);
    for (const t of [T0, T0 + 3 * DAY_MS + 5 * H, ten.to]) expect(timeAtX(xAtTime(t, ten, W), ten, W)).toBeCloseTo(t, 3);
  });
});

describe("zoom around a point", () => {
  it.each([0, 0.25, 0.5, 0.9, 1])("keeps the time under the pointer fixed (pointer at %d of the width)", (fraction) => {
    const anchor = ten.from + fraction * dur(ten);
    for (const factor of [2, 1.25, 0.5, 0.8, 4]) {
      const z = zoomAround(ten, factor, fraction, W);
      expect(xAtTime(anchor, z, W), `x${factor}`).toBeCloseTo(fraction * W, 3);
      expect(dur(z)).toBeCloseTo(dur(ten) / factor, 3);
    }
  });

  it("a factor above 1 zooms in, below 1 zooms out", () => {
    expect(dur(zoomAround(ten, 2, 0.5, W))).toBeLessThan(dur(ten));
    expect(dur(zoomAround(ten, 0.5, 0.5, W))).toBeGreaterThan(dur(ten));
  });

  it("zooming in and out by the same factor comes back", () => {
    const back = zoomAround(zoomAround(ten, 1.6, 0.3, W), 1 / 1.6, 0.3, W);
    expect(back.from).toBeCloseTo(ten.from, 0);
    expect(back.to).toBeCloseTo(ten.to, 0);
  });
});

describe("the zoom limits", () => {
  it("are about 15 minutes per 100 px at most and about a year per 100 px at least", () => {
    expect(MAX_PX_PER_DAY).toBe(9600); // 100 px = 15 min
    expect(MIN_PX_PER_DAY).toBeCloseTo(100 / 365.25, 6); // 100 px = a year
  });

  it("clamps a range that is too short: at 1000 px that is 2.5 hours, 15 minutes per 100 px", () => {
    const tiny = clampRange({ from: T0, to: T0 + 1000 }, W);
    expect(dur(tiny)).toBeCloseTo((W / MAX_PX_PER_DAY) * DAY_MS, 3);
    expect(dur(tiny)).toBeCloseTo(2.5 * H, 0);
    expect(pxPerDayOf(tiny, W)).toBeCloseTo(MAX_PX_PER_DAY, 6);
  });

  it("clamps a range that is too long: at 1000 px that is ten years, a year per 100 px", () => {
    const huge = clampRange({ from: T0, to: T0 + 50_000 * DAY_MS }, W);
    expect(dur(huge) / DAY_MS).toBeCloseTo(W / MIN_PX_PER_DAY, 3);
    expect(dur(huge) / DAY_MS / 10).toBeCloseTo(365.25, 1);
  });

  it("keeps the centre when it clamps", () => {
    const c = (r: Range) => (r.from + r.to) / 2;
    const r = { from: T0, to: T0 + 1000 };
    expect(c(clampRange(r, W))).toBeCloseTo(c(r), 0);
    const long = { from: T0, to: T0 + 50_000 * DAY_MS };
    expect(c(clampRange(long, W))).toBeCloseTo(c(long), 0);
  });

  it("leaves a range inside the limits alone", () => {
    expect(clampRange(ten, W)).toEqual(ten);
  });

  it("zooming in stops at the limit and zooming out stops at the other", () => {
    let r = ten;
    for (let i = 0; i < 40; i++) r = zoomAround(r, 2, 0.5, W);
    expect(pxPerDayOf(r, W)).toBeCloseTo(MAX_PX_PER_DAY, 4);
    expect(zoomAround(r, 2, 0.5, W)).toEqual(r);
    for (let i = 0; i < 60; i++) r = zoomAround(r, 0.5, 0.5, W);
    expect(pxPerDayOf(r, W)).toBeCloseTo(MIN_PX_PER_DAY, 4);
    expect(zoomAround(r, 0.5, 0.5, W)).toEqual(r);
  });

  it("depends on the width: a wider chart shows a longer time at the same scale", () => {
    expect(dur(clampRange({ from: T0, to: T0 + 10 }, 2000)) / dur(clampRange({ from: T0, to: T0 + 10 }, 1000))).toBeCloseTo(2, 6);
  });
});

describe("wheelFactor", () => {
  it("turns a wheel step into a zoom factor: up zooms in, down zooms out, exponentially", () => {
    expect(wheelFactor(-100, 0)).toBeCloseTo(Math.exp(0.25), 9);
    expect(wheelFactor(100, 0)).toBeCloseTo(Math.exp(-0.25), 9);
    expect(wheelFactor(0, 0)).toBe(1);
    expect(wheelFactor(-100, 0) * wheelFactor(100, 0)).toBeCloseTo(1, 9);
  });

  it("counts a line-based wheel as 16 px a line and a page-based one as 100, and never zooms by more than 2x in one event", () => {
    expect(wheelFactor(-3, 1)).toBeCloseTo(wheelFactor(-48, 0), 9);
    expect(wheelFactor(-1, 2)).toBeCloseTo(wheelFactor(-100, 0), 9);
    expect(wheelFactor(-100000, 0)).toBe(2);
    expect(wheelFactor(100000, 0)).toBe(0.5);
  });
});

describe("pan", () => {
  it("dragging right by 100 px of 1000 moves the window 10% earlier (the content follows the pointer)", () => {
    const p = panBy(ten, 100, W);
    expect(dur(p)).toBe(dur(ten));
    expect(p.from).toBeCloseTo(ten.from - 0.1 * dur(ten), 3);
    expect(panBy(ten, -250, W).from).toBeCloseTo(ten.from + 0.25 * dur(ten), 3);
  });

  it("a keyboard step moves by a fraction of the window", () => {
    expect(moveFraction(ten, 0.1).from).toBeCloseTo(ten.from + 0.1 * dur(ten), 3);
    expect(moveFraction(ten, -0.1).to).toBeCloseTo(ten.to - 0.1 * dur(ten), 3);
  });

  it("cannot go further than one window beyond the data on either side", () => {
    const bounds = { from: T0, to: T0 + 30 * DAY_MS };
    const far = limitPan({ from: T0 + 500 * DAY_MS, to: T0 + 510 * DAY_MS }, bounds);
    expect(far.from).toBeCloseTo(bounds.to, 0);
    expect(dur(far)).toBe(10 * DAY_MS);
    const early = limitPan({ from: T0 - 500 * DAY_MS, to: T0 - 490 * DAY_MS }, bounds);
    expect(early.to).toBeCloseTo(bounds.from, 0);
    const inside = { from: T0 + 5 * DAY_MS, to: T0 + 15 * DAY_MS };
    expect(limitPan(inside, bounds)).toEqual(inside);
  });
});

describe("extent, All, Last N, Today", () => {
  it("the extent is from the earliest date of the items to the latest, now included", () => {
    expect(extentOf(items, NOW)).toEqual({ from: Date.parse("2026-11-01T08:00:00.000Z"), to: NOW });
    expect(extentOf(items.slice(0, 0), NOW)).toEqual({ from: NOW - 7 * DAY_MS, to: NOW + 7 * DAY_MS });
  });

  it("includes a finish date after now", () => {
    const later = [task("T-1", { status: "done", created_at: "2026-11-17T10:00:00.000Z", first_started_at: "2026-11-17T11:00:00.000Z", finished_at: "2026-11-19T10:00:00.000Z" })];
    expect(extentOf(later, NOW).to).toBe(Date.parse("2026-11-19T10:00:00.000Z"));
  });

  it("All is the whole extent with a margin of 4% (at least 6 hours) on both sides", () => {
    const e = extentOf(items, NOW);
    const margin = 0.04 * (e.to - e.from);
    expect(allRange(items, NOW)).toEqual({ from: e.from - margin, to: e.to + margin });
    const tiny = [task("T-1", { created_at: "2026-11-17T11:00:00.000Z" })];
    const t = allRange(tiny, NOW);
    expect(Date.parse("2026-11-17T11:00:00.000Z") - t.from).toBe(6 * H); // the margin has a floor
    expect(allRange([], NOW)).toEqual({ from: NOW - 7 * DAY_MS, to: NOW + 7 * DAY_MS });
  });

  it("Last 24 h, 7 days and 30 days are that long and end a little after now, so the today line is inside", () => {
    for (const [hours, name] of [[24, "24 h"], [7 * 24, "7 days"], [30 * 24, "30 days"]] as const) {
      const r = lastRange(hours, NOW);
      expect(dur(r), name).toBeCloseTo(hours * H, 3);
      expect(r.to - NOW, name).toBeCloseTo(0.02 * hours * H, 3);
      expect(r.from).toBeLessThan(NOW);
    }
  });

  it("Today puts now in the middle and keeps the zoom", () => {
    const c = centerOn(ten, NOW);
    expect(dur(c)).toBe(dur(ten));
    expect((c.from + c.to) / 2).toBe(NOW);
  });

  it("the presets are a scale around now: day 48, week 16 and month 4 pixels a day", () => {
    for (const [zoom, px] of [["day", 48], ["week", 16], ["month", 4]] as const) {
      const r = presetRange(zoom, NOW, W);
      expect(pxPerDayOf(r, W), zoom).toBeCloseTo(px, 6);
      expect((r.from + r.to) / 2, zoom).toBeCloseTo(NOW, 0);
    }
  });
});

describe("itemRange (Fit selected and the fit button of a row)", () => {
  const by = Object.fromEntries(items.map((t) => [t.id, t]));
  const range = (id: string) => itemRange(by[id], NOW)!;

  it("a finished work item: from the first pick to the approval, with a 10% margin", () => {
    const [a, b] = [Date.parse("2026-11-03T09:00:00.000Z"), Date.parse("2026-11-05T17:00:00.000Z")];
    const margin = 0.1 * (b - a);
    expect(range("T-4")).toEqual({ from: a - margin, to: b + margin });
  });

  it("a running one: from the first pick to now", () => {
    const a = Date.parse("2026-11-06T10:00:00.000Z");
    const margin = 0.1 * (NOW - a);
    expect(range("T-5")).toEqual({ from: a - margin, to: NOW + margin });
  });

  it("a container: its span, to now while it is open", () => {
    const a = Date.parse("2026-11-03T09:00:00.000Z");
    expect(range("T-3").from).toBeLessThan(a);
    expect(range("T-3").to).toBeGreaterThan(NOW);
    const closed = range("T-10");
    expect(closed.from).toBe(Date.parse("2026-11-05T10:00:00.000Z") - H); // the margin has a floor of an hour
    expect(closed.to).toBe(Date.parse("2026-11-05T12:00:00.000Z") + H);
  });

  it("an item nobody picked up: half a day around its creation", () => {
    const c = Date.parse("2026-11-12T10:00:00.000Z");
    expect(range("T-7")).toEqual({ from: c - 12 * H, to: c + 12 * H });
  });

  it("an old record without a start: from its creation to its approval", () => {
    const a = Date.parse("2026-11-08T10:00:00.000Z");
    const b = Date.parse("2026-11-09T10:00:00.000Z");
    expect(range("T-13")).toEqual({ from: a - 0.1 * (b - a), to: b + 0.1 * (b - a) });
  });

  it("nothing for an item without any date", () => {
    expect(itemRange(task("T-1", { created_at: undefined }), NOW)).toBeNull();
  });
});

describe("the URL: from= and to=", () => {
  it("round trips, to the second, as ISO timestamps", () => {
    const r = { from: Date.parse("2026-11-10T09:00:00.000Z"), to: Date.parse("2026-11-12T21:30:15.000Z") };
    const f = formatRangeParams(r);
    expect(f).toEqual({ from: "2026-11-10T09:00:00Z", to: "2026-11-12T21:30:15Z" });
    expect(parseRangeParams(f.from, f.to)).toEqual(r);
  });

  it("rounds to the second when it writes", () => {
    expect(formatRangeParams({ from: T0 + 400, to: T0 + 1999 + DAY_MS })).toEqual({ from: "2026-11-01T00:00:00Z", to: "2026-11-02T00:00:02Z" });
  });

  it("accepts milliseconds and an offset", () => {
    expect(parseRangeParams("2026-11-10T09:00:00.500Z", "2026-11-10T19:00:00+07:00")).toEqual({
      from: Date.parse("2026-11-10T09:00:00.500Z"),
      to: Date.parse("2026-11-10T12:00:00Z"),
    });
  });

  it.each([
    ["nothing", null, null],
    ["only from", "2026-11-10T09:00:00Z", null],
    ["only to", null, "2026-11-12T09:00:00Z"],
    ["empty", "", ""],
    ["garbage", "yesterday", "tomorrow"],
    ["a number", "1700000000", "1700100000"],
    ["inverted", "2026-11-12T09:00:00Z", "2026-11-10T09:00:00Z"],
    ["empty range", "2026-11-10T09:00:00Z", "2026-11-10T09:00:00Z"],
    ["before 2000", "1999-01-01T00:00:00Z", "2026-11-10T09:00:00Z"],
    ["after 2100", "2026-11-10T09:00:00Z", "2101-01-01T00:00:00Z"],
    ["injection", "2026-11-10T09:00:00Z';drop", "2026-11-12T09:00:00Z"],
  ])("%s gives no range, so the chart shows All", (_name, from, to) => {
    expect(parseRangeParams(from, to)).toBeNull();
  });
});

describe("the date-time inputs (local time)", () => {
  it("write a time as YYYY-MM-DDTHH:mm in the local zone (the tests run in UTC)", () => {
    expect(toInputValue(Date.parse("2026-11-10T09:05:59.000Z"))).toBe("2026-11-10T09:05");
    expect(toInputValue(Date.parse("2026-01-02T03:04:00.000Z"))).toBe("2026-01-02T03:04");
  });

  it("read the same format back, with or without seconds, and say NaN for anything else", () => {
    expect(fromInputValue("2026-11-10T09:05")).toBe(Date.parse("2026-11-10T09:05:00.000Z"));
    expect(fromInputValue("2026-11-10T09:05:30")).toBe(Date.parse("2026-11-10T09:05:30.000Z"));
    for (const bad of ["", "2026-11-10", "09:05", "nonsense", "2026-13-45T99:99"]) expect(fromInputValue(bad), bad).toBeNaN();
  });
});

describe("tick units from hour to year", () => {
  it.each([
    [9600, "minute", 15],
    [2400, "minute", 30],
    [1200, "hour", 1],
    [400, "hour", 3],
    [200, "hour", 6],
    [100, "hour", 12],
    [48, "day", 1],
    [16, "week", 1],
    [4, "month", 1],
    [1, "quarter", 1],
    [100 / 365.25, "year", 1],
  ] as const)("at %d px a day the tick is every %s x%d", (px, unit, step) => {
    expect(tickStepFor(px)).toMatchObject({ unit, step });
  });

  it("never puts the ticks closer than 40 px", () => {
    for (const px of [0.3, 0.5, 1, 2, 4, 8, 16, 32, 48, 100, 250, 600, 1500, 5000, 9600]) {
      const s = tickStepFor(px);
      expect((s.ms / DAY_MS) * px, `${px}`).toBeGreaterThanOrEqual(40);
    }
  });
});

describe("the overview strip", () => {
  const extent = { from: T0, to: T0 + 100 * DAY_MS };
  const S = 500;
  const view = { from: T0 + 20 * DAY_MS, to: T0 + 30 * DAY_MS };

  it("shows the visible range as a window in the whole extent", () => {
    expect(overviewWindow(view, extent, S)).toEqual({ x: 100, width: 50 });
    expect(overviewWindow(extent, extent, S)).toEqual({ x: 0, width: S });
  });

  it("converts back: window -> range is the inverse of range -> window", () => {
    const w = overviewWindow(view, extent, S);
    const r = rangeFromWindow(w, extent, S);
    expect(r.from).toBeCloseTo(view.from, 0);
    expect(r.to).toBeCloseTo(view.to, 0);
  });

  it("dragging the window pans: 50 px of a 500 px strip is a tenth of the extent", () => {
    const r = moveWindow(view, 50, extent, S);
    expect(dur(r)).toBe(dur(view));
    expect(r.from).toBeCloseTo(view.from + 10 * DAY_MS, 0);
    expect(moveWindow(view, -50, extent, S).from).toBeCloseTo(view.from - 10 * DAY_MS, 0);
  });

  it("dragging an edge changes the range: the other edge stays", () => {
    const left = resizeEdge(view, "from", -50, extent, S, W);
    expect(left.to).toBe(view.to);
    expect(left.from).toBeCloseTo(view.from - 10 * DAY_MS, 0);
    const right = resizeEdge(view, "to", 100, extent, S, W);
    expect(right.from).toBe(view.from);
    expect(right.to).toBeCloseTo(view.to + 20 * DAY_MS, 0);
  });

  it("an edge cannot cross the other one: the window keeps at least the shortest range the chart allows", () => {
    const squeezed = resizeEdge(view, "from", 10_000, extent, S, W);
    expect(squeezed.to).toBe(view.to);
    expect(dur(squeezed)).toBeCloseTo((W / MAX_PX_PER_DAY) * DAY_MS, 0);
    const other = resizeEdge(view, "to", -10_000, extent, S, W);
    expect(other.from).toBe(view.from);
    expect(dur(other)).toBeCloseTo((W / MAX_PX_PER_DAY) * DAY_MS, 0);
  });

  it("a click outside the window centres it there and keeps its size", () => {
    const r = centerWindow(view, 400, extent, S);
    expect(dur(r)).toBe(dur(view));
    expect((r.from + r.to) / 2).toBeCloseTo(T0 + 80 * DAY_MS, 0);
  });

  it("the keyboard: arrows move by 10% of the window, Shift+arrows resize, Home and End jump", () => {
    expect(moveFraction(view, 0.1).from).toBeCloseTo(view.from + 1 * DAY_MS, 0);
    expect(resizeFraction(view, "to", 0.1, W).to).toBeCloseTo(view.to + 1 * DAY_MS, 0);
    expect(resizeFraction(view, "to", -0.1, W).to).toBeCloseTo(view.to - 1 * DAY_MS, 0);
    expect(resizeFraction(view, "from", -0.1, W).from).toBeCloseTo(view.from - 1 * DAY_MS, 0);
    expect(jumpTo(view, extent, "start")).toEqual({ from: extent.from, to: extent.from + dur(view) });
    expect(jumpTo(view, extent, "end")).toEqual({ from: extent.to - dur(view), to: extent.to });
  });
});
