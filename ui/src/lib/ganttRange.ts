import type { Task } from "@/lib/api";
import { isContainer } from "@/lib/tree";

// The maths of the visible time range of the Gantt chart. The chart shows a window [from, to] of
// time across the whole width of the timeline; zooming, panning, the From/To inputs, the overview
// strip and the URL all read and write that one range. Pure functions, no DOM.

export const DAY_MS = 86_400_000;
const HOUR_MS = 3_600_000;

export type Zoom = "day" | "week" | "month";

/** The three presets: a scale in pixels a day (and the room that "All" needs is in `allRange`). */
export const ZOOMS: { key: Zoom; label: string; pxPerDay: number }[] = [
  { key: "day", label: "Day", pxPerDay: 48 },
  { key: "week", label: "Week", pxPerDay: 16 },
  { key: "month", label: "Month", pxPerDay: 4 },
];

export function parseZoom(value: string | null): Zoom | null {
  return ZOOMS.find((z) => z.key === value)?.key ?? null;
}

export interface Range {
  from: number;
  to: number;
}

/** No closer than 15 minutes per 100 px ... */
export const MAX_PX_PER_DAY = 9600;
/** ... and no further than a year per 100 px. */
export const MIN_PX_PER_DAY = 100 / 365.25;

const duration = (r: Range) => r.to - r.from;
const centreOf = (r: Range) => (r.from + r.to) / 2;
const minDuration = (widthPx: number) => (widthPx / MAX_PX_PER_DAY) * DAY_MS;
const maxDuration = (widthPx: number) => (widthPx / MIN_PX_PER_DAY) * DAY_MS;
const clamp = (v: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, v));

function valid(t: number): boolean {
  return Number.isFinite(t);
}
function time(iso: string | null | undefined): number {
  return iso ? Date.parse(iso) : Number.NaN;
}

// ---------- range <-> pixels ----------

export function pxPerDayOf(r: Range, widthPx: number): number {
  return widthPx / (duration(r) / DAY_MS);
}

export function xAtTime(t: number, r: Range, widthPx: number): number {
  return ((t - r.from) / duration(r)) * widthPx;
}

export function timeAtX(x: number, r: Range, widthPx: number): number {
  return r.from + (x / widthPx) * duration(r);
}

/** A range with the same centre, made as long as the zoom limits allow at this width. */
export function clampRange(r: Range, widthPx: number): Range {
  const d = duration(r);
  const wanted = clamp(d, minDuration(widthPx), maxDuration(widthPx));
  if (wanted === d) return r;
  const c = centreOf(r);
  return { from: c - wanted / 2, to: c + wanted / 2 };
}

/**
 * Zoom by `factor` (above 1 zooms in) around the point at `fraction` of the width, so the time
 * under the pointer stays under the pointer. Stops at the zoom limits.
 */
export function zoomAround(r: Range, factor: number, fraction: number, widthPx: number): Range {
  const d = duration(r);
  const next = clamp(d / factor, minDuration(widthPx), maxDuration(widthPx));
  if (Math.abs(next - d) <= d * 1e-9) return r;
  const anchor = r.from + fraction * d;
  const from = anchor - fraction * next;
  return { from, to: from + next };
}

/** Drag by `dxPx`: the content follows the pointer, so the window moves the other way. */
export function panBy(r: Range, dxPx: number, widthPx: number): Range {
  const dt = (dxPx / widthPx) * duration(r);
  return { from: r.from - dt, to: r.to - dt };
}

/** Move by a fraction of the window (a keyboard step). */
export function moveFraction(r: Range, fraction: number): Range {
  const dt = fraction * duration(r);
  return { from: r.from + dt, to: r.to + dt };
}

/** The window may leave the data, but not by more than a whole window: it has to touch `bounds`. */
export function limitPan(r: Range, bounds: Range): Range {
  const d = duration(r);
  if (r.from > bounds.to) return { from: bounds.to, to: bounds.to + d };
  if (r.to < bounds.from) return { from: bounds.from - d, to: bounds.from };
  return r;
}

// ---------- what the range is made from ----------

/** From the earliest date any item has to the latest, now included. A week around now without items. */
export function extentOf(items: Task[], now: number): Range {
  if (items.length === 0) return { from: now - 7 * DAY_MS, to: now + 7 * DAY_MS };
  const stamps: number[] = [];
  for (const t of items) {
    for (const iso of [t.created_at, t.first_started_at, t.finished_at, t.span?.start, t.span?.end]) {
      const ms = time(iso);
      if (valid(ms)) stamps.push(ms);
    }
  }
  if (stamps.length === 0) return { from: now - 7 * DAY_MS, to: now };
  return { from: Math.min(...stamps), to: Math.max(now, ...stamps) };
}

/** "All": the whole extent with a margin of 4% of it (at least six hours) on both sides. */
export function allRange(items: Task[], now: number): Range {
  const e = extentOf(items, now);
  if (items.length === 0) return e;
  const margin = Math.max(0.04 * duration(e), 6 * HOUR_MS);
  return { from: e.from - margin, to: e.to + margin };
}

/** "Last 24 h" and so on: that long, ending a little (2%) after now so the today line is inside. */
export function lastRange(hours: number, now: number): Range {
  const d = hours * HOUR_MS;
  const to = now + 0.02 * d;
  return { from: to - d, to };
}

/** The same zoom, with `t` in the middle ("Today"). */
export function centerOn(r: Range, t: number): Range {
  const d = duration(r);
  return { from: t - d / 2, to: t + d / 2 };
}

/** A preset: its scale at this width, around now. */
export function presetRange(zoom: Zoom, now: number, widthPx: number): Range {
  const px = ZOOMS.find((z) => z.key === zoom)!.pxPerDay;
  const d = (widthPx / px) * DAY_MS;
  return { from: now - d / 2, to: now + d / 2 };
}

/**
 * The range that shows one item: a container's span, a work item from its first pick to its
 * approval (or to now), with a margin of 10% (at least an hour); half a day around the creation
 * of an item nobody picked up. Null when the item has no date at all.
 */
export function itemRange(task: Task, now: number): Range | null {
  const created = time(task.created_at);
  let start = Number.NaN;
  let end = Number.NaN;
  if (isContainer(task)) {
    start = time(task.span?.start);
    end = valid(time(task.span?.end)) ? time(task.span?.end) : now;
  } else {
    const first = time(task.first_started_at);
    const finished = time(task.finished_at);
    if (valid(first)) {
      start = first;
      end = valid(finished) ? finished : now;
    } else if (valid(finished) && valid(created)) {
      start = created;
      end = finished;
    }
  }
  if (!valid(start)) {
    if (!valid(created)) return null;
    return { from: created - 12 * HOUR_MS, to: created + 12 * HOUR_MS };
  }
  end = Math.max(end, start);
  const margin = Math.max(0.1 * (end - start), HOUR_MS);
  return { from: start - margin, to: end + margin };
}

// ---------- the URL ----------

const MIN_TIME = Date.parse("2000-01-01T00:00:00Z");
const MAX_TIME = Date.parse("2100-12-31T23:59:59Z");
const ISO = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}(:\d{2}(\.\d{1,3})?)?(Z|[+-]\d{2}:\d{2})$/;

/** `from` and `to` of the URL as a range, or null for anything that is not a usable range (the chart then shows All). */
export function parseRangeParams(from: string | null, to: string | null): Range | null {
  if (!from || !to || !ISO.test(from) || !ISO.test(to)) return null;
  const range = { from: Date.parse(from), to: Date.parse(to) };
  if (!valid(range.from) || !valid(range.to)) return null;
  if (range.from < MIN_TIME || range.to > MAX_TIME || range.from >= range.to) return null;
  return range;
}

const iso = (ms: number) => new Date(Math.round(ms / 1000) * 1000).toISOString().replace(".000Z", "Z");

/** The URL form of a range: ISO timestamps, to the second. */
export function formatRangeParams(r: Range): { from: string; to: string } {
  return { from: iso(r.from), to: iso(r.to) };
}

// ---------- the From and To inputs (local time) ----------

const pad = (n: number) => String(n).padStart(2, "0");

/** `YYYY-MM-DDTHH:mm` in the local zone, what an `<input type=datetime-local>` takes. */
export function toInputValue(ms: number): string {
  const d = new Date(ms);
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

/** The time of a `datetime-local` value, or NaN (also for dates that do not exist, like 31 February). */
export function fromInputValue(value: string): number {
  if (!/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}(:\d{2})?$/.test(value)) return Number.NaN;
  const ms = new Date(value).getTime();
  if (!valid(ms)) return Number.NaN;
  return toInputValue(ms) === value.slice(0, 16) ? ms : Number.NaN;
}

// ---------- the time axis: which unit ----------

export type TickUnit = "minute" | "hour" | "day" | "week" | "month" | "quarter" | "year";

export interface TickStep {
  unit: TickUnit;
  step: number;
  /** The length of one step in ms (nominal for months, quarters and years). */
  ms: number;
}

const MINUTE_MS = 60_000;
const STEPS: TickStep[] = [
  { unit: "minute", step: 5, ms: 5 * MINUTE_MS },
  { unit: "minute", step: 15, ms: 15 * MINUTE_MS },
  { unit: "minute", step: 30, ms: 30 * MINUTE_MS },
  { unit: "hour", step: 1, ms: HOUR_MS },
  { unit: "hour", step: 3, ms: 3 * HOUR_MS },
  { unit: "hour", step: 6, ms: 6 * HOUR_MS },
  { unit: "hour", step: 12, ms: 12 * HOUR_MS },
  { unit: "day", step: 1, ms: DAY_MS },
  { unit: "week", step: 1, ms: 7 * DAY_MS },
  { unit: "month", step: 1, ms: 30.4375 * DAY_MS },
  { unit: "quarter", step: 1, ms: 91.3125 * DAY_MS },
  { unit: "year", step: 1, ms: 365.25 * DAY_MS },
];

/** Ticks are never closer than this. */
export const MIN_TICK_PX = 40;

/** The tick unit (5 minutes to a year) for a scale: the finest one whose ticks are at least 40 px apart. */
export function tickStepFor(pxPerDay: number): TickStep {
  return STEPS.find((s) => (s.ms / DAY_MS) * pxPerDay >= MIN_TICK_PX) ?? STEPS[STEPS.length - 1];
}

// ---------- the overview strip ----------

/** The visible range as a window on a strip that shows `extent` across `stripPx`. */
export function overviewWindow(r: Range, extent: Range, stripPx: number): { x: number; width: number } {
  const e = duration(extent);
  return { x: ((r.from - extent.from) * stripPx) / e, width: (duration(r) * stripPx) / e };
}

export function rangeFromWindow(w: { x: number; width: number }, extent: Range, stripPx: number): Range {
  const e = duration(extent);
  const from = extent.from + (w.x * e) / stripPx;
  return { from, to: from + (w.width * e) / stripPx };
}

/** Keep a window of the same size inside the extent (as far as it fits). */
function inside(r: Range, extent: Range): Range {
  const d = duration(r);
  if (d >= duration(extent)) return r;
  const from = clamp(r.from, extent.from, extent.to - d);
  return { from, to: from + d };
}

/** Drag the window by `dxPx` on the strip: pan. */
export function moveWindow(r: Range, dxPx: number, extent: Range, stripPx: number): Range {
  const dt = (dxPx * duration(extent)) / stripPx;
  return inside({ from: r.from + dt, to: r.to + dt }, extent);
}

/** Put one edge where `t` is, keeping the other, within the zoom limits at the chart's width. */
function setEdge(r: Range, edge: "from" | "to", t: number, extent: Range | null, chartPx: number): Range {
  const lo = minDuration(chartPx);
  const hi = maxDuration(chartPx);
  if (edge === "from") {
    const from = clamp(extent ? Math.max(t, extent.from) : t, r.to - hi, r.to - lo);
    return { from, to: r.to };
  }
  const to = clamp(extent ? Math.min(t, extent.to) : t, r.from + lo, r.from + hi);
  return { from: r.from, to };
}

/** Drag an edge of the window by `dxPx` on the strip: change the range. */
export function resizeEdge(r: Range, edge: "from" | "to", dxPx: number, extent: Range, stripPx: number, chartPx: number): Range {
  const dt = (dxPx * duration(extent)) / stripPx;
  return setEdge(r, edge, r[edge] + dt, extent, chartPx);
}

/** A click on the strip at `xPx`: centre the window there. */
export function centerWindow(r: Range, xPx: number, extent: Range, stripPx: number): Range {
  const t = extent.from + (xPx * duration(extent)) / stripPx;
  return inside(centerOn(r, t), extent);
}

/** Shift+arrow on the strip: move one edge by a fraction of the window. */
export function resizeFraction(r: Range, edge: "from" | "to", fraction: number, chartPx: number): Range {
  return setEdge(r, edge, r[edge] + fraction * duration(r), null, chartPx);
}

/** Home and End on the strip: the window at the start or at the end of the extent. */
export function jumpTo(r: Range, extent: Range, where: "start" | "end"): Range {
  const d = duration(r);
  return where === "start" ? { from: extent.from, to: extent.from + d } : { from: extent.to - d, to: extent.to };
}

// ---------- the wheel ----------

/** One pixel of wheel is this much of a zoom step (in the exponent). */
export const WHEEL_ZOOM_PER_PX = 0.0025;

/**
 * The zoom factor of one wheel event: wheel up (negative `delta`) zooms in. `mode` is the event's
 * `deltaMode`: 0 pixels, 1 lines (16 px), 2 pages (100 px). Never more than 2x in one event.
 */
export function wheelFactor(delta: number, mode = 0): number {
  const px = mode === 1 ? delta * 16 : mode === 2 ? delta * 100 : delta;
  return clamp(Math.exp(-px * WHEEL_ZOOM_PER_PX), 0.5, 2);
}
