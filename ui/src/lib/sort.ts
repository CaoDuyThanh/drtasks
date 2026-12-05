import type { Task } from "@/lib/api";
import { COLUMN_OPTIONS } from "@/lib/columns";
import { tokenVolume } from "@/lib/cost";
import { idNumber, isContainer, type TreeNode } from "@/lib/tree";

/** Sorting of the backlog table: pure helpers; the sort lives in the URL (`sort`, `dir`, `flat`). */

/** Every column the table can show can be sorted. */
export const SORTABLE: readonly string[] = COLUMN_OPTIONS.map((c) => c.id);

export type Direction = "asc" | "desc";

export interface SortState {
  column: string;
  dir: Direction;
  /** Ignore the hierarchy: all rows are sorted together. */
  flat: boolean;
}

const KIND_ORDER = ["epic", "feature", "story", "task", "bug"];
const STATUS_ORDER = ["backlog", "todo", "blocked", "in_progress", "stalled", "in_review", "reviewing", "done", "cancelled"];

/** Case-insensitive (but not accent-insensitive) and aware of the language of the browser. */
const collator = new Intl.Collator(undefined, { sensitivity: "accent" });

const orderOf = (list: string[], value: string): number => {
  const i = list.indexOf(value);
  return i < 0 ? list.length : i; // a value this UI does not know goes after the ones it knows
};

const time = (iso: string | null | undefined): number | null => {
  const t = iso ? Date.parse(iso) : Number.NaN;
  return Number.isNaN(t) ? null : t;
};

const text = (s: string | null | undefined): string | null => (s && s.trim() !== "" ? s : null);

/** What an item is sorted by in `column`; null when it has no value (it then sorts last, in both directions). */
function keyOf(column: string, t: Task): number | string | null {
  switch (column) {
    case "id": {
      const n = idNumber(t.id);
      return Number.isFinite(n) ? n : null;
    }
    case "kind":
      return orderOf(KIND_ORDER, t.kind);
    case "title":
      return text(t.title);
    case "project":
      return text(t.project);
    case "status":
      return orderOf(STATUS_ORDER, t.status);
    case "points":
      return t.points ?? t.progress?.total_points ?? null; // a container: the points below it, as its cell shows
    case "rating":
      return t.rating ?? null; // a container: the rated descendants' average, as its cell shows
    case "priority":
      return isContainer(t) ? null : t.priority;
    case "role":
      return text(t.assignee_role);
    case "agent":
      return text(t.agent);
    case "holder":
      return text(t.holder);
    case "branch":
      return text(t.branch);
    case "reviewer":
      return text(t.reviewer) ?? text(t.reviewer_agent) ?? text(t.reviewer_role); // as the column shows it
    case "owner":
      return text(t.owner_role); // the effective owner, inherited ones included, as the column shows it
    case "tags":
      return t.tags.length === 0 ? null : `${String(t.tags.length).padStart(6, "0")} ${[...t.tags].sort().join(" ")}`; // how many, then alphabetical
    case "dependencies":
      return t.depends_on.length === 0 ? null : t.depends_on.length;
    case "review_rounds":
      return isContainer(t) ? null : (t.review_rounds ?? 0);
    case "tokens":
      return tokenVolume(t.cost?.total); // a container: the sum below it, as its cell shows
    case "issue":
      return text(t.issue_label) ?? text(t.issue); // by the label the column shows
    case "created":
      return time(t.created_at);
    case "updated":
      return time(t.updated_at);
    case "first_started":
      return time(t.first_started_at);
    case "finished":
      return time(t.finished_at);
    default:
      return null;
  }
}

const byId = (a: Task, b: Task) => idNumber(a.id) - idNumber(b.id) || a.id.localeCompare(b.id);

/** Compare two items for `column`: empty values last whichever way it goes, ties by id (always ascending), so the order is stable. */
export function compareItems(column: string, dir: Direction): (a: Task, b: Task) => number {
  const sign = dir === "asc" ? 1 : -1;
  return (a, b) => {
    const ka = keyOf(column, a);
    const kb = keyOf(column, b);
    if (ka === null && kb !== null) return 1;
    if (ka !== null && kb === null) return -1;
    if (ka !== null && kb !== null) {
      const c = typeof ka === "number" && typeof kb === "number" ? ka - kb : collator.compare(String(ka), String(kb));
      if (c !== 0) return sign * c;
    }
    return byId(a, b);
  };
}

/** The siblings under each parent in order; every item stays under its own parent. Does not change `nodes`. */
export function sortTree(nodes: TreeNode[], column: string, dir: Direction): TreeNode[] {
  const cmp = compareItems(column, dir);
  const walk = (list: TreeNode[]): TreeNode[] => [...list].sort((a, b) => cmp(a.item, b.item)).map((n) => ({ item: n.item, children: walk(n.children) }));
  return walk(nodes);
}

/** Every item as a row of its own, in tree order: the hierarchy is gone. */
export function flattenTree(nodes: TreeNode[]): TreeNode[] {
  return nodes.flatMap((n) => [{ item: n.item, children: [] }, ...flattenTree(n.children)]);
}

/** The sort the URL says, or null for the default order (an unknown column, an invalid direction, `flat` without a sort). */
export function parseSort(sort: string | null, dir: string | null, flat: string | null): SortState | null {
  if (!sort || !SORTABLE.includes(sort)) return null;
  if (dir !== null && dir !== "" && dir !== "asc" && dir !== "desc") return null;
  return { column: sort, dir: dir === "desc" ? "desc" : "asc", flat: flat === "1" };
}

/** The URL parameters for a sort; null removes a parameter, and the default order writes nothing. */
export function sortParams(s: SortState | null): { sort: string | null; dir: string | null; flat: string | null } {
  if (!s) return { sort: null, dir: null, flat: null };
  return { sort: s.column, dir: s.dir === "desc" ? "desc" : null, flat: s.flat ? "1" : null };
}

/** A click on the header of `column`: ascending, then descending, then the default order. Another column starts ascending. */
export function nextSort(current: SortState | null, column: string): SortState | null {
  if (current?.column === column) return current.dir === "asc" ? { ...current, dir: "desc" } : null;
  return { column, dir: "asc", flat: current?.flat ?? false };
}

/** What a screen reader is told after the sort changed. */
export function announceSort(s: SortState | null, label: string): string {
  return s ? `Sorted by ${label}, ${s.dir === "asc" ? "ascending" : "descending"}` : "Sort cleared";
}
