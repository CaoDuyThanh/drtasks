import type { Task } from "@/lib/api";
import { matchesDateRange, type RangePreset, type ResolvedDateRange } from "@/lib/dateRange";

/** The backlog filters. They live in the URL query string, so a view can be shared. */
export interface Filters {
  project: string;
  status: string[];
  kind: string[];
  role: string[];
  agent: string[];
  /** All of them must match. */
  tags: string[];
  /** Text to find in the title. */
  q: string;
  /** Only items that have an issue link (`has`) or that have none (`none`). */
  issue: "" | "has" | "none";
  /**
   * Show cancelled items in the views that hide them (the board and the Gantt chart). A view
   * option rather than a filter: it does not narrow anything and is not "a filter that is set".
   */
  cancelled: boolean;
  /** Reporting period for summary and work views. */
  range: RangePreset;
  rangeFrom: string;
  rangeTo: string;
}

export const EMPTY_FILTERS: Filters = { project: "", status: [], kind: [], role: [], agent: [], issue: "", tags: [], q: "", cancelled: false, range: "all", rangeFrom: "", rangeTo: "" };

const SINGLE = ["project"] as const;
const MULTI = ["status", "kind", "role", "agent"] as const;

/** Read the filters from a query string; empty values, duplicates and unknown parameters are dropped. */
export function parseFilters(params: URLSearchParams): Filters {
  const f: Filters = { ...EMPTY_FILTERS, tags: [] };
  for (const key of SINGLE) f[key] = params.get(key) ?? "";
  for (const key of MULTI) f[key] = [...new Set(params.getAll(key).filter((value) => value !== ""))];
  f.tags = [...new Set(params.getAll("tag").filter((t) => t !== ""))];
  f.q = params.get("q") ?? "";
  f.cancelled = params.get("cancelled") === "1";
  const range = params.get("range");
  f.range = range === "today" || range === "week" || range === "month" || range === "year" || range === "custom" ? range : "all";
  f.rangeFrom = f.range === "custom" ? params.get("range_from") ?? "" : "";
  f.rangeTo = f.range === "custom" ? params.get("range_to") ?? "" : "";
  const issue = params.get("issue");
  f.issue = issue === "has" || issue === "none" ? issue : "";
  return f;
}

/** The query string for `f`: only the filters that are set, always in the same order. */
export function filtersToParams(f: Filters): URLSearchParams {
  const params = new URLSearchParams();
  for (const key of SINGLE) if (f[key]) params.set(key, f[key]);
  for (const key of MULTI) for (const value of f[key]) if (value) params.append(key, value);
  for (const tag of f.tags) params.append("tag", tag);
  if (f.issue) params.set("issue", f.issue);
  if (f.q) params.set("q", f.q);
  if (f.cancelled) params.set("cancelled", "1");
  if (f.range !== "all") params.set("range", f.range);
  if (f.range === "custom" && f.rangeFrom) params.set("range_from", f.rangeFrom);
  if (f.range === "custom" && f.rangeTo) params.set("range_to", f.rangeTo);
  return params;
}

export function hasFilters(f: Filters): boolean {
  return SINGLE.some((k) => f[k] !== "") || MULTI.some((k) => f[k].length > 0) || f.issue !== "" || f.tags.length > 0 || f.q.trim() !== "" || f.range !== "all" || !!f.rangeFrom || !!f.rangeTo;
}

/**
 * Whether `t` passes the filters. `hideCancelled`: the view (board, Gantt chart) leaves cancelled
 * items out unless the Cancelled switch is on or the Status filter asks for them; the backlog
 * shows them always. `hits`: the ids the server's text search found (see `useSearch`); the search
 * text is then matched against everything written about the item, not only the title.
 */
export function matchesFilters(t: Task, f: Filters, options: { hideCancelled?: boolean; hits?: ReadonlyMap<string, unknown> | null; dateRange?: ResolvedDateRange } = {}): boolean {
  if (options.dateRange && !matchesDateRange(t, options.dateRange)) return false;
  if (options.hideCancelled && t.status === "cancelled" && !f.cancelled && !f.status.includes("cancelled")) return false;
  if (f.project && t.project !== f.project) return false;
  if (f.status.length > 0 && !f.status.includes(t.status)) return false;
  if (f.kind.length > 0 && !f.kind.includes(t.kind)) return false;
  if (f.role.length > 0 && !f.role.includes(t.assignee_role)) return false;
  if (f.agent.length > 0 && !f.agent.includes(t.agent ?? "")) return false;
  if (f.issue === "has" && !t.issue) return false;
  if (f.issue === "none" && t.issue) return false;
  if (!f.tags.every((tag) => t.tags.includes(tag))) return false;
  const q = f.q.trim().toLowerCase();
  if (q) {
    if (options.hits) {
      if (!options.hits.has(t.id)) return false;
    } else if (!t.title.toLowerCase().includes(q)) {
      return false;
    }
  }
  return true;
}

/** Every query parameter that belongs to the filters (the rest of the query string is the view's own). */
export const FILTER_KEYS = [...SINGLE, ...MULTI, "issue", "tag", "q", "cancelled", "page", "range", "range_from", "range_to"]; // `page`: a change of what is listed starts at page 1 again (`size` stays)

/** `base` with its filter parameters replaced by `f`; other parameters (a board's lane, ...) stay. */
export function withFilters(base: URLSearchParams, f: Filters): URLSearchParams {
  const next = new URLSearchParams();
  for (const [key, value] of base) if (!FILTER_KEYS.includes(key)) next.append(key, value);
  for (const [key, value] of filtersToParams(f)) next.append(key, value);
  return next;
}
