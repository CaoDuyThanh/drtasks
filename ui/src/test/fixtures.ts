import type { DashboardData, Session, Task, TaskDetail, TaskEvent } from "@/lib/api";

/** A task as `/ui/api/tasks` returns it; only what a test cares about needs to be given. */
export function task(id: string, over: Partial<Task> = {}): Task {
  const kind = over.kind ?? "task";
  const container = kind === "epic" || kind === "feature" || kind === "story";
  return {
    id,
    kind,
    parent: null,
    progress: container ? { done_points: 0, total_points: 0, unpointed: 0 } : null,
    tags: [],
    agent: null,
    priority: 0,
    depends_on: [],
    blocked_by: [],
    project: "drtasks",
    title: `Title of ${id}`,
    assignee_role: container ? "" : "dev",
    points: container ? null : 1,
    status: "todo",
    holder: null,
    confirmed: true,
    last_progress: null,
    created_at: "2026-11-01T08:00:00.000Z",
    first_started_at: null,
    finished_at: null,
    review_rounds: 0,
    wait_seconds: null,
    span: null,
    ...over,
  };
}

/**
 * epic T-1 > feature T-2 > story T-3 > task T-4, bug T-5; second story T-6 with task T-7;
 * epic T-8 with nothing below; loose task T-9.
 */
export function demoTasks(): Task[] {
  return [
    task("T-1", { kind: "epic", title: "Platform", status: "in_progress", progress: { done_points: 3, total_points: 10, unpointed: 1 } }),
    task("T-2", { kind: "feature", parent: "T-1", title: "Login", status: "in_progress", progress: { done_points: 3, total_points: 8, unpointed: 1 } }),
    task("T-3", { kind: "story", parent: "T-2", title: "Sign in form", status: "in_progress", progress: { done_points: 3, total_points: 5, unpointed: 0 } }),
    task("T-4", { parent: "T-3", title: "Build the form", status: "done", points: 3, tags: ["ui"] }),
    task("T-5", { kind: "bug", parent: "T-3", title: "Form loses focus", status: "in_progress", points: 2, holder: "dev-2", agent: "dev-2", priority: 5, tags: ["ui", "a11y"] }),
    task("T-6", { kind: "story", parent: "T-2", title: "Sign out", status: "todo", progress: { done_points: 0, total_points: 3, unpointed: 1 } }),
    task("T-7", { parent: "T-6", title: "Add the button", status: "todo", points: null }),
    task("T-8", { kind: "epic", title: "Empty epic", status: "todo" }),
    task("T-9", { title: "Loose task", status: "blocked", blocked_by: ["T-5"], assignee_role: "reviewer" }),
  ];
}

/**
 * A board: epic T-1 > feature T-2 > story T-3 with items in every column, a second epic T-10 >
 * feature T-11 with a done item directly below the feature, and one loose item.
 */
export function boardTasks(): Task[] {
  return [
    task("T-1", { kind: "epic", title: "Platform" }),
    task("T-2", { kind: "feature", parent: "T-1", title: "Login" }),
    task("T-3", { kind: "story", parent: "T-2", title: "Form" }),
    task("T-10", { kind: "epic", title: "Server" }),
    task("T-11", { kind: "feature", parent: "T-10", title: "API" }),
    task("T-4", { parent: "T-3", title: "Plan the form", status: "todo", points: 2, assignee_role: "dev" }),
    task("T-5", {
      kind: "bug",
      parent: "T-3",
      title: "Form loses focus",
      status: "in_progress",
      points: 3,
      holder: "dev-2",
      agent: "dev-2",
      priority: 5,
      tags: ["a11y", "backend", "docs", "security", "ui"],
      blocked_by: ["T-4"],
      last_progress: { note: "Writing the focus test", at: "2026-11-17T11:50:00.000Z" },
    }),
    task("T-6", { parent: "T-3", title: "Wire the submit", status: "blocked", blocked_by: ["T-5"], points: 1 }),
    task("T-7", { parent: "T-11", title: "Document the API", status: "done", points: null, assignee_role: "reviewer" }),
    task("T-8", { parent: "T-3", title: "Review the form", status: "reviewing", points: 1, assignee_role: "dev" }),
    task("T-9", { title: "Loose and stalled", status: "stalled", points: 4, holder: "dev-1" }),
    task("T-12", { parent: "T-3", title: "Finished and waiting", status: "in_review", points: 2 }),
    task("T-13", { parent: "T-3", title: "In review now", status: "in_review", points: 3 }),
    task("T-14", { parent: "T-3", title: "Picked, not confirmed", status: "in_progress", confirmed: false, points: 1 }),
    task("T-15", { title: "From the future", status: "waiting_for_legal", points: 1 }),
  ];
}

export function event(kind: string, over: Partial<TaskEvent> = {}): TaskEvent {
  return { at: "2026-11-17T10:00:00.000Z", kind, session: null, text: null, ...over };
}

/** What `/ui/api/tasks/:id` answers for `t`. */
export function detail(t: Task, events: TaskEvent[] = [event("created")], children: string[] = []): TaskDetail {
  return { task: t, events, children };
}

export function session(name: string, over: Partial<Session> = {}): Session {
  return { id: `session-${name}`, name, project: "drtasks", role: "dev", display_name: name, last_seen: "2026-11-17T11:59:00.000Z", state: "idle", held: [], ...over };
}

/** The moment the timeline fixtures are "now". */
export const NOW = Date.parse("2026-11-17T12:00:00.000Z");

/**
 * A project with a history, for the Gantt chart. Epic T-1 > feature T-2 > story T-3 with a done
 * task, a running one (sent back twice, after T-4), a stalled one, an in-review one, an unstarted
 * one and a blocked one (behind T-5); a closed epic T-10 > feature T-11 > T-12 (two hours of
 * work); and a loose done task T-13 without a start event (an old record).
 */
export function timelineTasks(): Task[] {
  const at = (day: string, time = "09:00") => `2026-11-${day}T${time}:00.000Z`;
  return [
    task("T-1", { kind: "epic", title: "Platform", created_at: at("01", "08:00"), status: "in_progress", span: { start: at("03"), end: null, open: true } }),
    task("T-2", { kind: "feature", parent: "T-1", title: "Login", created_at: at("01", "08:30"), status: "in_progress", span: { start: at("03"), end: null, open: true } }),
    task("T-3", { kind: "story", parent: "T-2", title: "Form", created_at: at("01", "09:00"), status: "in_progress", span: { start: at("03"), end: null, open: true } }),
    task("T-4", { parent: "T-3", title: "Design the form", status: "done", created_at: at("02", "08:00"), first_started_at: at("03"), finished_at: at("05", "17:00"), wait_seconds: 90_000 }),
    task("T-5", { kind: "bug", parent: "T-3", title: "Form loses focus", status: "in_progress", holder: "dev-2", depends_on: ["T-4"], review_rounds: 2, created_at: at("04", "08:00"), first_started_at: at("06", "10:00") }),
    task("T-6", { parent: "T-3", title: "Wire the submit", status: "stalled", holder: "dev-3", created_at: at("04", "08:00"), first_started_at: at("05", "10:00") }),
    task("T-7", { parent: "T-3", title: "Plan the tests", status: "todo", created_at: at("12", "10:00") }),
    task("T-8", { parent: "T-3", title: "Ship it", status: "blocked", depends_on: ["T-5"], blocked_by: ["T-5"], created_at: at("13", "10:00") }),
    task("T-9", { parent: "T-3", title: "Review the layout", status: "in_review", created_at: at("02", "10:00"), first_started_at: at("04", "09:00") }),
    task("T-10", { kind: "epic", title: "Server", created_at: at("01", "10:00"), status: "done", span: { start: at("05", "10:00"), end: at("05", "12:00"), open: false } }),
    task("T-11", { kind: "feature", parent: "T-10", title: "API", created_at: at("01", "10:30"), status: "done", span: { start: at("05", "10:00"), end: at("05", "12:00"), open: false } }),
    task("T-12", { parent: "T-11", title: "Quick fix", status: "done", created_at: at("05", "08:00"), first_started_at: at("05", "10:00"), finished_at: at("05", "12:00"), wait_seconds: 7200 }),
    task("T-13", { title: "Old record", status: "done", created_at: at("08", "10:00"), finished_at: at("09", "10:00") }),
  ];
}

/** An empty dashboard for `project` (all projects when null); a test sets the parts it cares about. */
export function dashboard(over: Partial<DashboardData> = {}): DashboardData {
  return {
    project: null,
    days: 7,
    from: "2026-11-11",
    to: "2026-11-17",
    generated_at: "2026-11-17T12:00:00.000Z",
    status_counts: { backlog: 0, todo: 0, blocked: 0, in_progress: 0, in_review: 0, done: 0 },
    attention: { reviews_waiting: [], blocked: [], stalled: [], limited: [] },
    agents: [],
    activity: [],
    tokens: {
      totals: { work: tokenSum(0), review: tokenSum(0), total: tokenSum(0), completed: 0 },
      without_cost: 0,
      top: [],
      series: [],
    },
    ...over,
  };
}

/** A token sum with `billable` tokens and the rest zero (a known count). */
export function tokenSum(billable: number) {
  return { output: billable, input: 0, cache_write: 0, cache_read: 0, billable };
}
