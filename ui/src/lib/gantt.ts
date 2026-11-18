import type { Task } from "@/lib/api";
import { DAY_MS, pxPerDayOf, tickStepFor, xAtTime, type Range } from "@/lib/ganttRange";
import { statusInfo } from "@/lib/status";
import { formatAbsolute } from "@/lib/time";
import { isContainer, type TreeNode } from "@/lib/tree";

// The pure part of the Gantt chart: dates in, pixels and text out. The chart shows the ACTUAL
// timeline (when work was picked up, finished, waited), computed from what the server reports.
// A planned bar (start and due dates) would be one more `Bar` part next to `queue` and `run`.

export { DAY_MS, parseZoom, ZOOMS, type Zoom } from "@/lib/ganttRange";

/** A bar is never thinner than this, so a short job is still visible and clickable. */
export const MIN_BAR_PX = 4;
/** A queue segment thinner than this is not drawn. */
const MIN_QUEUE_PX = 0.5;
/** At most this many review ticks are drawn on a bar. */
export const MAX_TICKS = 6;
export const ROW_HEIGHT = 36;
/** An arrow with less room than this between the two ends turns back instead of making one elbow. */
const ELBOW_MIN_GAP = 4;

/** Milliseconds of an ISO time, or NaN. */
function time(iso: string | null | undefined): number {
  return iso ? Date.parse(iso) : Number.NaN;
}
const valid = (t: number) => Number.isFinite(t);

// ---------- bars ----------

export interface Bar {
  /** `work` (task, bug) or `container` (epic, feature, story: a summary bar). */
  kind: "work" | "container";
  /** The solid part: the first pick to the approval, or to now while it is not finished (open). */
  run: { x: number; width: number; open: boolean } | null;
  /** The lighter part before it: from creation to the first pick (the time in the queue). */
  queue: { x: number; width: number } | null;
  /** An item nobody picked up yet: a small marker at its creation. */
  marker: { x: number } | null;
  /** Where an arrow to this item arrives, and where an arrow from it leaves. */
  startX: number;
  endX: number;
  /** How often a review sent the item back (drawn as ticks, at most `MAX_TICKS`). */
  ticks: number;
}

/** The bar of one item in the visible range: pixels (relative to the left edge of the chart) from its dates. */
export function barFor(task: Task, now: number, range: Range, widthPx: number): Bar {
  const x = (t: number) => xAtTime(t, range, widthPx);
  const createdRaw = time(task.created_at);
  const created = valid(createdRaw) ? createdRaw : valid(time(task.first_started_at)) ? time(task.first_started_at) : now;
  const run = (from: number, to: number, open: boolean) => ({ x: x(from), width: Math.max(MIN_BAR_PX, x(Math.max(to, from)) - x(from)), open });
  const marker = { x: x(created) };

  if (isContainer(task)) {
    const start = time(task.span?.start);
    if (!valid(start)) return { kind: "container", run: null, queue: null, marker, startX: marker.x, endX: marker.x, ticks: 0 };
    const end = time(task.span?.end);
    const r = run(start, valid(end) ? end : now, !valid(end));
    return { kind: "container", run: r, queue: null, marker: null, startX: r.x, endX: r.x + r.width, ticks: 0 };
  }

  const first = time(task.first_started_at);
  const finished = time(task.finished_at);
  const ticks = Math.min(task.review_rounds ?? 0, MAX_TICKS);

  if (task.status === "cancelled") {
    // dropped: the work ran until the cancel (never open-ended); an item nobody picked up is only its queue time
    const cancelled = valid(time(task.cancelled_at)) ? time(task.cancelled_at) : valid(time(task.updated_at)) ? time(task.updated_at) : now;
    if (!valid(first)) {
      const width = x(cancelled) - x(created);
      const queue = { x: x(created), width: Math.max(MIN_BAR_PX, width) };
      return { kind: "work", run: null, queue, marker: null, startX: queue.x, endX: queue.x + queue.width, ticks };
    }
    const r = run(first, cancelled, false);
    const queueWidth = x(first) - x(created);
    const queue = queueWidth >= MIN_QUEUE_PX ? { x: x(created), width: queueWidth } : null;
    return { kind: "work", run: r, queue, marker: null, startX: r.x, endX: r.x + r.width, ticks };
  }

  if (!valid(first)) {
    if (valid(finished)) {
      // an old record without a start event: from its creation to its approval
      const r = run(created, finished, false);
      return { kind: "work", run: r, queue: null, marker: null, startX: r.x, endX: r.x + r.width, ticks };
    }
    return { kind: "work", run: null, queue: null, marker, startX: marker.x, endX: marker.x, ticks };
  }

  const r = run(first, valid(finished) ? finished : now, !valid(finished));
  const queueWidth = x(first) - x(created);
  const queue = queueWidth >= MIN_QUEUE_PX ? { x: x(created), width: queueWidth } : null;
  return { kind: "work", run: r, queue, marker: null, startX: r.x, endX: r.x + r.width, ticks };
}

// ---------- rows ----------

export interface GanttRow {
  node: TreeNode;
  id: string;
  depth: number;
  hasChildren: boolean;
  expanded: boolean;
}

/** The tree as rows, depth first; the children of a collapsed row are left out. */
export function flattenRows(roots: TreeNode[], isExpanded: (id: string) => boolean, depth = 0): GanttRow[] {
  return roots.flatMap((node) => {
    const hasChildren = node.children.length > 0;
    const expanded = hasChildren && isExpanded(node.item.id);
    return [{ node, id: node.item.id, depth, hasChildren, expanded }, ...(expanded ? flattenRows(node.children, isExpanded, depth + 1) : [])];
  });
}

// ---------- dependency arrows ----------

export interface Arrow {
  key: string;
  /** The dependency and the dependent. */
  from: string;
  to: string;
  x1: number;
  y1: number;
  x2: number;
  y2: number;
  path: string;
}

const round1 = (n: number) => String(Math.round(n * 10) / 10);

/**
 * An arrow from the end of each dependency to the start of the item that depends on it, for the
 * rows that are shown. Where the dependent starts before its dependency ends, the arrow turns back
 * through the gap between the two rows. A dependency that is not among the rows (collapsed,
 * filtered away, or not known) has no arrow; `hidden` lists those per dependent.
 */
export function dependencyArrows(rows: GanttRow[], bars: Map<string, Bar>): { arrows: Arrow[]; hidden: Map<string, string[]> } {
  const index = new Map(rows.map((r, i) => [r.id, i]));
  const arrows: Arrow[] = [];
  const hidden = new Map<string, string[]>();
  rows.forEach((row, i) => {
    for (const dep of row.node.item.depends_on) {
      const from = bars.get(dep);
      const to = bars.get(row.id);
      const j = index.get(dep);
      if (!from || !to || j === undefined) {
        hidden.set(row.id, [...(hidden.get(row.id) ?? []), dep]);
        continue;
      }
      const [x1, x2] = [from.endX, to.startX];
      const [y1, y2] = [j * ROW_HEIGHT + ROW_HEIGHT / 2, i * ROW_HEIGHT + ROW_HEIGHT / 2];
      let path: string;
      if (x2 >= x1 + ELBOW_MIN_GAP) {
        const xm = x1 + Math.min(10, (x2 - x1) / 2);
        path = `M${round1(x1)} ${y1} H${round1(xm)} V${y2} H${round1(x2)}`;
      } else {
        const mid = y1 + (y2 > y1 ? 1 : -1) * (ROW_HEIGHT / 2);
        path = `M${round1(x1)} ${y1} H${round1(x1 + 8)} V${mid} H${round1(x2 - 8)} V${y2} H${round1(x2)}`;
      }
      arrows.push({ key: `${dep}>${row.id}`, from: dep, to: row.id, x1, y1, x2, y2, path });
    }
  });
  return { arrows, hidden };
}

// ---------- axis ticks ----------

export interface Tick {
  x: number;
  at: number;
  label: string;
  sublabel?: string;
  /** A new day (hour ticks), month (day ticks) or year. */
  major: boolean;
}

export interface AxisOptions {
  /** Default: the browser's. */
  locale?: string;
  /** Default: the browser's. */
  timeZone?: string;
}

interface Zoned {
  y: number;
  m: number;
  d: number;
  hh: number;
  mm: number;
  ss: number;
}

function zonedParts(ms: number, timeZone: string): Zoned {
  const parts = new Intl.DateTimeFormat("en-US", {
    timeZone,
    hourCycle: "h23",
    year: "numeric",
    month: "numeric",
    day: "numeric",
    hour: "numeric",
    minute: "numeric",
    second: "numeric",
  }).formatToParts(ms);
  const n = (type: string) => Number(parts.find((p) => p.type === type)?.value ?? 0);
  return { y: n("year"), m: n("month"), d: n("day"), hh: n("hour"), mm: n("minute"), ss: n("second") };
}

/** The instant of 00:00 on a calendar day in a time zone. */
function zonedMidnight(y: number, m: number, d: number, timeZone: string): number {
  const wanted = Date.UTC(y, m - 1, d);
  let guess = wanted;
  for (let i = 0; i < 3; i++) {
    const p = zonedParts(guess, timeZone);
    guess -= Date.UTC(p.y, p.m - 1, p.d, p.hh, p.mm, p.ss) - wanted;
  }
  return guess;
}

/** Never more ticks than this, whatever the range: the loops are bounded. */
const MAX_AXIS_TICKS = 400;

/**
 * The ticks of the time axis for the visible range: the unit (5 minutes ... year) follows the
 * scale, so they are never closer than 40 px; each is at a local midnight, Monday, first of the
 * month... in the browser's zone and locale.
 */
export function axisTicks(range: Range, widthPx: number, options: AxisOptions = {}): Tick[] {
  const timeZone = options.timeZone ?? Intl.DateTimeFormat().resolvedOptions().timeZone;
  const fmt = (opts: Intl.DateTimeFormatOptions, at: number) => new Intl.DateTimeFormat(options.locale, { ...opts, timeZone }).format(at);
  const { unit, ms } = tickStepFor(pxPerDayOf(range, widthPx));
  const ticks: Tick[] = [];
  const push = (at: number, label: string, major: boolean, sublabel?: string) => {
    if (ticks.length < MAX_AXIS_TICKS) ticks.push({ x: xAtTime(at, range, widthPx), at, label, sublabel, major });
  };
  const first = zonedParts(range.from, timeZone);

  if (unit === "minute" || unit === "hour") {
    const midnight = zonedMidnight(first.y, first.m, first.d, timeZone);
    for (let at = midnight + Math.ceil((range.from - midnight) / ms) * ms; at < range.to && ticks.length < MAX_AXIS_TICKS; at += ms) {
      const p = zonedParts(at, timeZone);
      const atMidnight = p.hh === 0 && p.mm === 0;
      if (atMidnight) push(at, fmt({ month: "short", day: "numeric" }, at), true, fmt({ weekday: "short" }, at));
      else push(at, fmt({ hour: "2-digit", minute: "2-digit", hourCycle: "h23" }, at), false, ticks.length === 0 ? fmt({ month: "short", day: "numeric" }, at) : undefined);
    }
    return ticks;
  }

  if (unit === "month" || unit === "quarter" || unit === "year") {
    for (let y = first.y, m = first.m; ticks.length < MAX_AXIS_TICKS; m === 12 ? ((m = 1), y++) : m++) {
      const at = zonedMidnight(y, m, 1, timeZone);
      if (at >= range.to) break;
      if (at < range.from) continue;
      if (unit === "month") push(at, fmt({ month: "short", year: "numeric" }, at), m === 1);
      else if (unit === "quarter" && (m - 1) % 3 === 0) push(at, `Q${(m - 1) / 3 + 1} ${y}`, m === 1);
      else if (unit === "year" && m === 1) push(at, String(y), false);
    }
    return ticks;
  }

  for (let day = Date.UTC(first.y, first.m - 1, first.d); ticks.length < MAX_AXIS_TICKS; day += DAY_MS) {
    const date = new Date(day);
    const [y, m, d] = [date.getUTCFullYear(), date.getUTCMonth() + 1, date.getUTCDate()];
    const at = zonedMidnight(y, m, d, timeZone);
    if (at >= range.to) break;
    if (at < range.from) continue;
    if (unit === "day") {
      const major = d === 1;
      push(at, fmt({ day: "numeric" }, at), major, major ? fmt({ month: "short" }, at) : fmt({ weekday: "short" }, at));
    } else if (date.getUTCDay() === 1) {
      push(at, fmt({ month: "short", day: "numeric" }, at), false);
    }
  }
  return ticks;
}

// ---------- text ----------

/** "less than a minute", "45 min", "3 h 20 min", "2 d 8 h". */
export function formatDuration(ms: number): string {
  const minutes = Math.floor(Math.max(0, ms) / 60_000);
  if (minutes < 1) return "less than a minute";
  const hours = Math.floor(minutes / 60);
  if (hours >= 24) {
    const [days, rest] = [Math.floor(hours / 24), hours % 24];
    return rest ? `${days} d ${rest} h` : `${days} d`;
  }
  if (hours >= 1) return minutes % 60 ? `${hours} h ${minutes % 60} min` : `${hours} h`;
  return `${minutes} min`;
}

/** A range in words: "2026-11-08 00:00 to 2026-11-12 00:00 (4 d)", for the overview and for screen readers. */
export function describeRange(r: Range, options: { timeZone?: string } = {}): string {
  const at = (ms: number) => formatAbsolute(new Date(ms).toISOString(), options.timeZone).slice(0, 16);
  return `${at(r.from)} to ${at(r.to)} (${formatDuration(r.to - r.from)})`;
}

export interface BarDescription {
  title: string;
  /** The status in words. */
  status: string;
  /** Dates, durations and what is wrong, as sentences: the text of the tooltip and of the row for a screen reader. */
  lines: string[];
}

/** What a bar means, in words: nothing on the chart is only a colour. */
export function describeBar(task: Task, now: number, options: { timeZone?: string } = {}): BarDescription {
  const abs = (iso: string) => formatAbsolute(iso, options.timeZone);
  const created = time(task.created_at);
  const lines: string[] = [];
  if (task.created_at) lines.push(`Created: ${abs(task.created_at)}`);

  const cancelledLines = () => {
    if (task.status !== "cancelled") return;
    if (task.cancelled_at) lines.push(`Cancelled: ${abs(task.cancelled_at)}`);
    const reason = task.cancel_reason?.trim().split("\n")[0];
    if (reason) lines.push(`Reason: ${reason}`);
  };

  if (isContainer(task)) {
    const start = time(task.span?.start);
    const end = time(task.span?.end);
    if (!valid(start)) lines.push("Nothing below it was picked up yet");
    else if (valid(end)) lines.push(`Work from ${abs(task.span!.start!)} to ${abs(task.span!.end!)} (${formatDuration(end - start)})`);
    else lines.push(`Work from ${abs(task.span!.start!)}, still open (${formatDuration(now - start)} so far)`);
    cancelledLines();
    return { title: `${task.id} ${task.title}`, status: statusInfo(task.status).label, lines };
  }

  const first = time(task.first_started_at);
  const finished = time(task.finished_at);
  // the issue, as text: a tooltip cannot hold a link
  const issue = task.issue_label || task.issue;
  if (issue) lines.push(`Issue: ${issue}`);
  if (task.status === "cancelled") {
    if (valid(first)) lines.push(`Picked up: ${abs(task.first_started_at!)}${valid(created) ? ` (waited ${formatDuration(first - created)})` : ""}`);
    else lines.push("Never picked up");
    cancelledLines();
    if (task.depends_on.length > 0) lines.push(`Depends on: ${task.depends_on.join(", ")}`);
    return { title: `${task.id} ${task.title}`, status: statusInfo(task.status).label, lines };
  }
  if (valid(first)) {
    const waited = valid(created) ? ` (waited ${formatDuration(first - created)})` : "";
    lines.push(`Picked up: ${abs(task.first_started_at!)}${waited}`);
    if (valid(finished)) {
      lines.push(`Finished: ${abs(task.finished_at!)}`, `Took: ${formatDuration(finished - first)}`);
    } else if (task.status === "in_review") {
      lines.push(`Not finished: waiting for the review (for ${formatDuration(now - first)} since it was picked up)`);
    } else if (["in_progress", "reviewing", "stalled"].includes(task.status)) {
      lines.push(`Running for ${formatDuration(now - first)}`);
    } else {
      lines.push("Back in the queue (it was picked up before)");
    }
  } else if (valid(finished)) {
    lines.push("Picked up: not recorded", `Finished: ${abs(task.finished_at!)}`);
  } else if (valid(created)) {
    lines.push(`Not picked up yet: waiting for ${formatDuration(now - created)}`);
  }
  if (task.status === "stalled") lines.push("No answer to the server's ping");
  const rounds = task.review_rounds ?? 0;
  if (rounds > 0) lines.push(`Sent back by a review ${rounds} ${rounds === 1 ? "time" : "times"}`);
  if (task.blocked_by.length > 0) lines.push(`Waiting for ${task.blocked_by.join(", ")}`);
  if (task.depends_on.length > 0) lines.push(`Depends on: ${task.depends_on.join(", ")}`);
  return { title: `${task.id} ${task.title}`, status: statusInfo(task.status).label, lines };
}
