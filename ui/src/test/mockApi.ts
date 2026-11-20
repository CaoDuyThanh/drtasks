import { vi } from "vitest";
import type { Account, DashboardData, OverviewData, SearchHit, SearchResult, Session, Task, TaskDetail } from "@/lib/api";

export interface Backend {
  tasks: Task[] | "error" | "pending";
  overview: OverviewData;
  /** `/ui/api/tasks/:id` answers; an id that is not here is a 404. */
  details: Record<string, TaskDetail | "pending">;
  sessions: Session[] | "error" | "pending";
  /** `/ui/api/held-since`. */
  heldSince: Record<string, string>;
  /** `/ui/api/pings`: when each stalled item was pinged. */
  pings: Record<string, string>;
  /** `/ui/api/accounts`: the accounts (default none), an error, or pending. */
  accounts?: Account[] | "error" | "pending";
  /** `/ui/api/search`: an answer for a query string, an error, or (by default) a plain substring search of the title, description and acceptance criteria. */
  search?: ((params: URLSearchParams) => SearchResult) | "error" | "pending";
  /** `/ui/api/dashboard`: the answer for the project asked for (null: all projects), an error, or pending. */
  dashboard?: DashboardData | ((project: string | null) => DashboardData) | "error" | "pending";
  calls: string[];
}

/** What the real server does, roughly: every word in one of the fields; the first field that has it. */
export function fakeSearch(tasks: Task[], params: URLSearchParams): SearchResult {
  const words = (params.get("q") ?? "").toLowerCase().split(/\s+/).filter(Boolean);
  const hits: SearchHit[] = [];
  for (const t of tasks) {
    const fields: [string, string][] = [["title", t.title], ["description", t.description ?? ""], ["acceptance", t.acceptance ?? ""]];
    const all = fields.map(([, v]) => v.toLowerCase()).join("\n");
    if (!words.every((w) => all.includes(w))) continue;
    const found = fields.find(([, v]) => v.toLowerCase().includes(words[0]));
    let excerpt: string | null = null;
    if (found) {
      const i = found[1].toLowerCase().indexOf(words[0]);
      excerpt = `${found[1].slice(0, i)}[${found[1].slice(i, i + words[0].length)}]${found[1].slice(i + words[0].length)}`;
    }
    hits.push({ id: t.id, kind: t.kind, status: t.status, title: t.title, project: t.project, field: found?.[0] ?? null, excerpt, score: -1 });
  }
  return { total: hits.length, shown: hits.length, limit: 200, partial: false, hits };
}

export const emptyOverview: OverviewData = {
  projects: ["drtasks"],
  totals: { done_points: 3, total_points: 10, unpointed: 1 },
  by_status: {},
};

/** A fake `fetch` that answers `/ui/api/tasks` and `/ui/api/overview` from `backend`. */
export function mockBackend(initial: Partial<Backend> = {}): Backend {
  const backend: Backend = { tasks: [], overview: emptyOverview, details: {}, sessions: [], heldSince: {}, pings: {}, calls: [], ...initial };
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string) => {
      backend.calls.push(url);
      const ok = (body: unknown) => ({ ok: true, status: 200, json: async () => body });
      if (url.startsWith("/ui/api/search")) {
        if (backend.search === "pending") return new Promise(() => {});
        if (backend.search === "error") return { ok: false, status: 500, json: async () => ({ error: "boom" }) };
        const params = new URLSearchParams(url.split("?")[1] ?? "");
        if (typeof backend.search === "function") return ok(backend.search(params));
        return ok(fakeSearch(Array.isArray(backend.tasks) ? backend.tasks : [], params));
      }
      if (url.startsWith("/ui/api/overview")) return ok(backend.overview);
      if (url.startsWith("/ui/api/dashboard")) {
        if (backend.dashboard === "pending") return new Promise(() => {});
        if (backend.dashboard === "error" || backend.dashboard === undefined) return { ok: false, status: 500, json: async () => ({ error: "boom" }) };
        const project = new URLSearchParams(url.split("?")[1] ?? "").get("project");
        return ok(typeof backend.dashboard === "function" ? backend.dashboard(project) : backend.dashboard);
      }
      if (url.startsWith("/ui/api/accounts")) {
        if (backend.accounts === "pending") return new Promise(() => {});
        if (backend.accounts === "error") return { ok: false, status: 500, json: async () => ({ error: "boom" }) };
        return ok(backend.accounts ?? []);
      }
      if (url.startsWith("/ui/api/held-since")) return ok(backend.heldSince);
      if (url.startsWith("/ui/api/pings")) return ok(backend.pings);
      if (url.startsWith("/ui/api/sessions")) {
        if (backend.sessions === "pending") return new Promise(() => {});
        if (backend.sessions === "error") return { ok: false, status: 500, json: async () => ({ error: "boom" }) };
        return ok(backend.sessions);
      }
      const one = /^\/ui\/api\/tasks\/(T-\d+)$/.exec(url);
      if (one) {
        const detail = backend.details[one[1]];
        if (detail === "pending") return new Promise(() => {});
        return detail ? ok(detail) : { ok: false, status: 404, json: async () => ({ error: "not found" }) };
      }
      if (url.startsWith("/ui/api/tasks")) {
        if (backend.tasks === "pending") return new Promise(() => {});
        if (backend.tasks === "error") return { ok: false, status: 500, json: async () => ({ error: "boom" }) };
        return ok(backend.tasks);
      }
      return { ok: false, status: 404, json: async () => ({}) };
    }),
  );
  return backend;
}
