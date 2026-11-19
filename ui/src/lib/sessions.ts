import { CircleCheck, CircleOff, CirclePause, Hammer, Hourglass, TriangleAlert, type LucideIcon } from "lucide-react";
import type { Session, Task } from "@/lib/api";
import type { StatusGroup } from "@/lib/status";
import { isWorkItem } from "@/lib/board";

export interface SessionStateInfo {
  key: string;
  label: string;
  /** The colour group of the status colours it shares (see index.css). */
  group: StatusGroup;
  icon: LucideIcon;
}

/** What `/ui/api/sessions` calls a session's `state`. */
export const SESSION_STATES: SessionStateInfo[] = [
  { key: "listening", label: "Listening", group: "done", icon: CircleCheck },
  { key: "busy", label: "Busy", group: "active", icon: Hammer },
  { key: "idle", label: "Idle", group: "todo", icon: CirclePause },
  // the dashboard: registered, not connected and holding nothing
  { key: "offline", label: "Offline", group: "todo", icon: CircleOff },
  { key: "stalled", label: "Stalled", group: "stalled", icon: TriangleAlert },
  // the Claude usage limit: not listening on purpose, so not the alarm of "not listening"
  { key: "limited", label: "Limit reached", group: "blocked", icon: Hourglass },
];

/** A state this UI does not know (yet) shows as neutral text. */
export function sessionStateInfo(state: string): SessionStateInfo {
  return SESSION_STATES.find((s) => s.key === state) ?? { key: state, label: state, group: "todo", icon: CirclePause };
}

/** Idle and stalled sessions are neither waiting for a task nor working one: they get no work. */
export function isNotReceiving(state: string): boolean {
  return state === "idle" || state === "stalled";
}

export interface RoleWithoutSession {
  project: string;
  role: string;
  /** Number of queued (`todo`) work items for that role. */
  count: number;
}

/**
 * The roles that have queued work and nobody to give it to: `todo` tasks and bugs whose role has
 * no registered session in the item's project (a session only receives items of its own project).
 */
export function rolesWithoutSession(tasks: Task[], sessions: Session[]): RoleWithoutSession[] {
  const served = new Set(sessions.map((s) => `${s.project}\n${s.role}`));
  const waiting = new Map<string, RoleWithoutSession>();
  for (const t of tasks) {
    if (!isWorkItem(t) || t.status !== "todo" || !t.assignee_role) continue;
    const key = `${t.project}\n${t.assignee_role}`;
    if (served.has(key)) continue;
    const entry = waiting.get(key) ?? { project: t.project, role: t.assignee_role, count: 0 };
    entry.count += 1;
    waiting.set(key, entry);
  }
  return [...waiting.values()].sort((a, b) => b.count - a.count || a.role.localeCompare(b.role) || a.project.localeCompare(b.project));
}
