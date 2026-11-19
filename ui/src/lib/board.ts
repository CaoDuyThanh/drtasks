import type { Task } from "@/lib/api";
import { idNumber } from "@/lib/tree";

export interface ColumnDef {
  key: string;
  label: string;
  /** The statuses that are listed in this column. */
  statuses: string[];
  /** Hidden while empty (unless "show empty columns" is on). */
  hideWhenEmpty: boolean;
}

/** The board's columns, in order. A finished item that waits for its review and one being reviewed share In review. */
export const COLUMNS: ColumnDef[] = [
  { key: "blocked", label: "Blocked", statuses: ["blocked"], hideWhenEmpty: true },
  { key: "backlog", label: "Backlog", statuses: ["backlog"], hideWhenEmpty: true },
  { key: "todo", label: "To do", statuses: ["todo"], hideWhenEmpty: false },
  { key: "in_progress", label: "In progress", statuses: ["in_progress"], hideWhenEmpty: false },
  { key: "stalled", label: "Stalled", statuses: ["stalled"], hideWhenEmpty: true },
  { key: "in_review", label: "In review", statuses: ["in_review", "reviewing"], hideWhenEmpty: false },
  { key: "done", label: "Done", statuses: ["done"], hideWhenEmpty: false },
  { key: "cancelled", label: "Cancelled", statuses: ["cancelled"], hideWhenEmpty: true },
];

/** Where a status the UI does not know goes. */
export const OTHER_COLUMN: ColumnDef = { key: "other", label: "Other", statuses: [], hideWhenEmpty: true };

export function columnKeyOf(status: string): string {
  return COLUMNS.find((c) => c.statuses.includes(status))?.key ?? OTHER_COLUMN.key;
}

/** Task and bug are cards; epic, feature and story are containers and are not. */
export function isWorkItem(t: Task): boolean {
  return t.kind === "task" || t.kind === "bug";
}

export interface Column {
  def: ColumnDef;
  cards: Task[];
  count: number;
  /** Sum of the points of the cards; no points count as 0. */
  points: number;
}

const byPriorityThenCreation = (a: Task, b: Task) => b.priority - a.priority || idNumber(a.id) - idNumber(b.id) || a.id.localeCompare(b.id);

/** All columns (Other last), with the work items among `items` sorted into them. */
export function buildColumns(items: Task[]): Column[] {
  const defs = [...COLUMNS, OTHER_COLUMN];
  const columns: Column[] = defs.map((def) => ({ def, cards: [], count: 0, points: 0 }));
  const byKey = new Map(columns.map((c) => [c.def.key, c]));
  for (const t of items.filter(isWorkItem).sort(byPriorityThenCreation)) {
    const column = byKey.get(columnKeyOf(t.status))!;
    column.cards.push(t);
    column.count += 1;
    if (t.status !== "cancelled") column.points += t.points ?? 0; // cancelled items are not part of the points
  }
  return columns;
}

/** The columns to show: empty ones only when asked, except the ones that are never hidden. */
export function visibleColumns(columns: Column[], showEmpty: boolean): Column[] {
  return columns.filter((c) => showEmpty || c.count > 0 || !c.def.hideWhenEmpty);
}

export type LaneBy = "none" | "epic" | "feature" | "story" | "role" | "agent" | "holder";

export const LANE_OPTIONS: { value: LaneBy; label: string }[] = [
  { value: "none", label: "None" },
  { value: "epic", label: "Epic" },
  { value: "feature", label: "Feature" },
  { value: "story", label: "Story" },
  { value: "role", label: "Assignee role" },
  { value: "agent", label: "Agent (pinned)" },
  { value: "holder", label: "Holder session" },
];

export function parseLane(value: string | null): LaneBy {
  return LANE_OPTIONS.find((o) => o.value === value)?.value ?? "none";
}

export interface Lane {
  key: string;
  label: string;
  /** The id of the epic, feature or story of the lane. */
  id?: string;
  items: Task[];
  count: number;
  points: number;
}

const CONTAINER_LANES = ["epic", "feature", "story"] as const;

/** The nearest ancestor of `t` of the given kind (the parent chain is followed through `all`). */
function ancestorOfKind(t: Task, kind: string, byId: Map<string, Task>): Task | undefined {
  const seen = new Set([t.id]);
  for (let p = t.parent ? byId.get(t.parent) : undefined; p && !seen.has(p.id); p = p.parent ? byId.get(p.parent) : undefined) {
    if (p.kind === kind) return p;
    seen.add(p.id);
  }
  return undefined;
}

/**
 * Group `items` into swimlanes. Lanes by epic, feature or story are found through the parents in
 * `all` (the full list, so a filter does not change which lane an item is in). Only lanes with at
 * least one item are returned; the lane for "none of these" is last.
 */
export function buildLanes(items: Task[], by: LaneBy, all: Task[]): Lane[] {
  const make = (key: string, label: string, list: Task[], id?: string): Lane => ({
    key,
    label,
    id,
    items: list,
    count: list.length,
    points: list.reduce((sum, t) => sum + (t.status === "cancelled" ? 0 : (t.points ?? 0)), 0),
  });
  if (by === "none") return [make("all", "", items)];

  const byId = new Map(all.map((t) => [t.id, t]));
  const groups = new Map<string, { label: string; id?: string; items: Task[] }>();
  const missing = { epic: "No epic", feature: "No feature", story: "No story", role: "No role", agent: "Not pinned", holder: "No holder" }[by];
  const add = (key: string, label: string, t: Task, id?: string) => {
    const group = groups.get(key) ?? { label, id, items: [] };
    group.items.push(t);
    groups.set(key, group);
  };

  for (const t of items) {
    if ((CONTAINER_LANES as readonly string[]).includes(by)) {
      const container = ancestorOfKind(t, by, byId);
      if (container) add(container.id, container.title, t, container.id);
      else add("", missing, t);
    } else {
      const value = by === "role" ? t.assignee_role : by === "agent" ? t.agent : t.holder;
      if (value) add(value, value, t);
      else add("", missing, t);
    }
  }

  const named = [...groups.entries()].filter(([key]) => key !== "");
  const sorted = (CONTAINER_LANES as readonly string[]).includes(by)
    ? named.sort(([a], [b]) => idNumber(a) - idNumber(b))
    : named.sort(([a], [b]) => a.localeCompare(b, undefined, { sensitivity: "base" }));
  const lanes = sorted.map(([key, g]) => make(key, g.label, g.items, g.id));
  const none = groups.get("");
  if (none) lanes.push(make("none", none.label, none.items));
  return lanes;
}
