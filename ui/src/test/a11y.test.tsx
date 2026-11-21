import { screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import axe, { type Result } from "axe-core";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { AppRoutes } from "@/App";
import { FakeEventSource } from "@/test/fakeEventSource";
import { boardTasks, dashboard, demoTasks, detail, event, session, task } from "@/test/fixtures";
import { mockBackend } from "@/test/mockApi";
import { renderWithApp } from "@/test/render";

// jsdom does not lay anything out, so the colour contrast rule cannot work here; contrast is
// checked from the CSS variables (contrast.test.ts) and in a real browser (the screenshots run).
async function violations(container: HTMLElement): Promise<Result[]> {
  const results = await axe.run(container, { rules: { "color-contrast": { enabled: false } } });
  return results.violations;
}
const summary = (list: Result[]) => list.map((v) => `${v.impact} ${v.id}: ${v.nodes.map((n) => n.target.join(" ")).join(" | ")}`);

beforeEach(() => {
  FakeEventSource.reset();
  vi.stubGlobal("EventSource", FakeEventSource);
  localStorage.clear();
  const item = task("T-5", {
    title: "Form loses focus",
    status: "in_progress",
    parent: "T-3",
    holder: "dev-2",
    agent: "dev-2",
    tags: ["ui"],
    description: "## Problem\n\n1. one\n2. two\n\n| a | b |\n| - | - |\n| 1 | 2 |\n\n```js\nfocus();\n```\n\n[link](https://example.com)",
    acceptance: "1. it works",
  });
  const dropped = task("T-30", {
    title: "Dropped task",
    status: "cancelled",
    parent: "T-3",
    created_at: "2026-11-05T08:00:00.000Z",
    first_started_at: "2026-11-06T08:00:00.000Z",
    cancelled_at: "2026-11-09T08:00:00.000Z",
    cancel_reason: "Replaced by **T-9**.\n\n1. one\n2. two",
  });
  const waiting = task("T-31", { title: "Waits for the dropped one", status: "blocked", parent: "T-3", depends_on: ["T-30"], blocked_by: ["T-30"] });
  const asking = task("T-32", {
    title: "Asks a question",
    status: "in_progress",
    parent: "T-3",
    holder: "dev-1",
    last_progress: { note: "BLOCKED: which table do I use?", at: "2026-11-17T11:50:00.000Z" },
  });
  const fixed = task("T-33", {
    title: "Corrected title",
    status: "todo",
    parent: "T-3",
    points: 5,
    description: "New description with an image: ![the login screen](attachment:login%20screen.png)",
    acceptance: "1. new rule, see ![the log](attachment:run.log)",
    edited_at: "2026-11-17T10:00:00.000Z",
    cost: {
      segments: [
        { id: 1, round: 1, kind: "work", session: "dev-1", state: "ok", started_at: "2026-11-17T08:00:00.000Z", ended_at: "2026-11-17T09:00:00.000Z", end_reason: "completed", model: "claude-test-1", last_changed_at: "2026-11-17T08:59:00.000Z", tokens: { output: 1_200_000, input: 340, cache_write: 2_300_000, cache_read: 368_000_000 } },
        { id: 2, round: 1, kind: "review", session: "rev-1", state: "ok", started_at: "2026-11-17T09:10:00.000Z", ended_at: "2026-11-17T09:30:00.000Z", end_reason: "completed", model: null, last_changed_at: null, tokens: { output: 40_000, input: 12, cache_write: 300_000, cache_read: 9_000_000 } },
        { id: 3, round: 2, kind: "work", session: "dev-2", state: "unknown", started_at: "2026-11-17T10:00:00.000Z", ended_at: null, end_reason: null, model: null, last_changed_at: "2026-11-17T10:05:00.000Z", tokens: { output: null, input: null, cache_write: null, cache_read: null } },
      ],
      work: { output: 1_200_000, input: 340, cache_write: 2_300_000, cache_read: 368_000_000 },
      review: { output: 40_000, input: 12, cache_write: 300_000, cache_read: 9_000_000 },
      total: { output: 1_240_000, input: 352, cache_write: 2_600_000, cache_read: 377_000_000 },
      partial: true,
      unknown_segments: 1,
    },
    attachments: [
      { id: 7, name: "login screen.png", size: 2048, mime: "image/png", kind: "image", created_at: "2026-11-17T09:00:00.000Z", by: null },
      { id: 9, name: "run.log", size: 14, mime: "text/plain", kind: "file", created_at: "2026-11-17T09:01:00.000Z", by: "dev-1" },
    ],
  });
  mockBackend({
    tasks: [...demoTasks(), ...boardTasks().filter((t) => !demoTasks().some((d) => d.id === t.id)), item, dropped, waiting, asking, fixed],
    details: {
      "T-5": detail(item, [event("created"), event("completed", { text: "done" }), event("rejected", { text: "no" })]),
      "T-30": detail(dropped, [event("created"), event("cancelled", { text: dropped.cancel_reason ?? "" })]),
      "T-31": detail(waiting, [event("created")]),
      "T-32": detail(asking, [
        event("created"),
        event("progress", { session: "dev-1", text: "BLOCKED: which table do I use?" }),
        event("note", { to: "dev-1", delivery: "delivered", delivered_at: "2026-11-17T11:55:00.000Z", text: "Use **table A**.\n\n1. one\n2. two" }),
        event("note", { session: "rev-1", to: "dev-1", delivery: "queued", text: "second" }),
        event("note", { to: "dev-1", delivery: "dropped", text: "too late" }),
      ]),
      "T-33": detail(fixed, [
        event("created"),
        event("edited", {
          session: "architect-1",
          at: "2026-11-17T09:00:00.000Z",
          text: JSON.stringify({ title: { old: "Old <b>title</b>", new: "Corrected title" }, description: { old: "Old **text**\n\n- one", new: "New description" }, acceptance: { old: "1. old", new: "1. new rule" }, points: { old: null, new: 5 } }),
        }),
        event("edited", { at: "2026-11-17T10:00:00.000Z", text: JSON.stringify({ parent: { old: null, new: "T-3" } }) }),
      ]),
    },
    sessions: [session("dev-1", { state: "listening" }), session("dev-2", { state: "busy", held: ["T-5"] }), session("dev-3", { state: "stalled" })],
    heldSince: { "T-5": "2026-11-17T09:00:00.000Z" },
    dashboard: dashboard({
      status_counts: { backlog: 1, todo: 2, blocked: 1, in_progress: 1, in_review: 1, done: 3 },
      attention: { reviews_waiting: [{ id: "T-5", title: "Form loses focus", reason: "no_reviewer_connected", role: "reviewer", since: "2026-11-17T11:00:00.000Z", age_secs: 3600 }], blocked: [], stalled: [], limited: [] },
      agents: [{ name: "dev-2", display_name: "dev-2", role: "dev", project: "drtasks", state: "busy", connected: true, limited_until: null, holds: [{ id: "T-5", title: "Form loses focus", status: "in_progress" }] }],
      activity: [{ at: "2026-11-17T11:59:00.000Z", task: "T-5", title: "Form loses focus", kind: "started", session: "dev-2", text: "reading the code" }],
    }),
  });
});

describe("accessibility (axe-core)", () => {
  it.each([
    ["the backlog", "/backlog", () => screen.findByRole("treegrid")],
    ["the backlog with filters", "/backlog?status=in_progress&tag=ui", () => screen.findByRole("treegrid")],
    ["the kanban board", "/kanban", () => screen.findAllByTestId("card-id")],
    ["the kanban board with swimlanes", "/kanban?lane=epic&empty=1", () => screen.findAllByTestId("card-id")],
    ["the task detail page", "/task/T-5", () => screen.findByTestId("detail-header")],
    ["the gantt chart", "/gantt", () => screen.findByRole("treegrid", { name: "Timeline" })],
    ["the gantt chart on the day zoom, filtered", "/gantt?zoom=day&status=in_progress", () => screen.findByRole("treegrid", { name: "Timeline" })],
    ["the backlog with cancelled items", "/backlog?status=cancelled", () => screen.findByRole("treegrid")],
    ["the kanban board with the Cancelled column", "/kanban?cancelled=1", () => screen.findAllByTestId("card-id")],
    ["the gantt chart with cancelled items", "/gantt?cancelled=1", () => screen.findByRole("treegrid", { name: "Timeline" })],
    ["the detail of a cancelled item", "/task/T-30", () => screen.findByTestId("detail-header")],
    ["the detail of an item whose dependency was cancelled", "/task/T-31", () => screen.findByTestId("detail-header")],
    ["the detail of an item that asks a question, with its notes", "/task/T-32", () => screen.findByTestId("detail-header")],
    ["the detail of an item with an edit history and attachments", "/task/T-33", () => screen.findByRole("list", { name: "Attachments" })],
    ["the sessions page", "/sessions", () => screen.findByRole("list", { name: "Sessions" })],
    ["the dashboard", "/dashboard", () => screen.findByRole("heading", { level: 2, name: "Work by status" })],
    ["the dashboard of one project", "/dashboard?project=drtasks", () => screen.findByRole("heading", { level: 2, name: "Work by status" })],
    ["the task drawer over the backlog", "/backlog?task=T-5", () => screen.findByRole("dialog")],
  ])("%s has no accessibility violation", async (_name, url, ready) => {
    const { container } = renderWithApp(<AppRoutes />, url);
    await ready();
    await screen.findByText(/points done/);
    const found = await violations(container);
    expect(summary(found)).toEqual([]);
  });

  it("the backlog with the Tokens column on has no accessibility violation", async () => {
    localStorage.setItem("drtasks.backlog.columns", JSON.stringify({ visible: ["id", "kind", "title", "status", "points", "tokens"] }));
    const { container } = renderWithApp(<AppRoutes />, "/backlog");
    await screen.findByRole("treegrid");
    await screen.findAllByTestId("tokens");
    expect(summary(await violations(container))).toEqual([]);
  });

  it.each([
    ["the backlog", "/backlog", "backlog-skeleton"],
    ["the kanban board", "/kanban", "board-skeleton"],
    ["the gantt chart", "/gantt", "gantt-skeleton"],
    ["the sessions page", "/sessions", "sessions-skeleton"],
    ["the task detail", "/task/T-5", "detail-skeleton"],
  ])("the loading placeholder of %s has no accessibility violation", async (_name, url, testId) => {
    mockBackend({ tasks: "pending", sessions: "pending", details: { "T-5": "pending" } });
    const { container } = renderWithApp(<AppRoutes />, url);
    await screen.findByTestId(testId);
    expect(summary(await violations(container))).toEqual([]);
  });

  it.each([
    ["the first page", "/backlog"],
    ["a middle page with another size", "/backlog?page=2&size=25"],
    ["the last page", "/backlog?page=3"],
  ])("a paged backlog (%s) has no accessibility violation", async (_name, url) => {
    const many = [
      task("T-1", { kind: "epic", title: "The epic", status: "in_progress" }),
      task("T-2", { kind: "feature", parent: "T-1", title: "The feature", status: "in_progress" }),
      task("T-3", { kind: "story", parent: "T-2", title: "The story", status: "in_progress" }),
      ...Array.from({ length: 117 }, (_, i) => task(`T-${i + 4}`, { parent: "T-3", title: `Work item ${i + 1}`, status: "todo" })),
    ];
    mockBackend({ tasks: many });
    const { container } = renderWithApp(<AppRoutes />, url);
    await screen.findByRole("treegrid");
    await screen.findByTestId("row-count");
    expect(summary(await violations(container))).toEqual([]);
  });

  it.each([
    ["closed", false],
    ["open with every column on", true],
  ])("the backlog with the Columns menu %s has no accessibility violation", async (_name, everything) => {
    const { container } = renderWithApp(<AppRoutes />, "/backlog");
    await screen.findByRole("treegrid");
    await screen.findByText(/points done/);
    if (everything) {
      await userEvent.click(screen.getByRole("button", { name: /^Columns/ }));
      const menu = screen.getByRole("group", { name: /^Columns \d+ of 21$/ });
      for (const box of within(menu).getAllByRole("checkbox")) if (!(box as HTMLInputElement).checked) await userEvent.click(box);
      expect(within(menu).getByText("Columns 21 of 21")).toBeInTheDocument();
    }
    expect(summary(await violations(container))).toEqual([]);
  });

  it.each([
    ["the backlog", "/backlog?q=table", () => screen.findAllByTestId("search-match")],
    ["the kanban board", "/kanban?q=table", () => screen.findAllByTestId("search-match")],
    ["the gantt chart", "/gantt?q=table", () => screen.findByRole("treegrid", { name: "Timeline" })],
  ])("%s with a search that matched outside the titles has no accessibility violation", async (_name, url, ready) => {
    mockBackend({
      tasks: [
        task("T-1", { title: "Plain title", description: "a long text that mentions the table somewhere <b>hostile</b>", status: "todo" }),
        task("T-2", { title: "Another", acceptance: "1. the table is sortable", status: "in_progress", holder: "dev-1" }),
      ],
    });
    const { container } = renderWithApp(<AppRoutes />, url);
    await ready();
    await screen.findByText(/points done/);
    expect(summary(await violations(container))).toEqual([]);
  });

  it.each([
    ["sorted ascending", "/backlog?sort=points"],
    ["sorted descending in the tree", "/backlog?sort=title&dir=desc"],
    ["sorted as a flat list", "/backlog?sort=points&dir=desc&flat=1"],
  ])("the backlog %s has no accessibility violation", async (_name, url) => {
    const { container } = renderWithApp(<AppRoutes />, url);
    await screen.findByRole("treegrid");
    await screen.findByText(/points done/);
    expect(summary(await violations(container))).toEqual([]);
  });

  it("every page has one h1 and headings that do not skip a level", async () => {
    for (const url of ["/backlog", "/kanban", "/kanban?lane=role", "/gantt", "/task/T-5", "/sessions", "/dashboard"]) {
      const { container, unmount } = renderWithApp(<AppRoutes />, url);
      await screen.findByText(/points done/);
      await screen.findByRole("heading", { level: 1 });
      await new Promise((r) => setTimeout(r, 50));
      const levels = [...container.querySelectorAll("h1, h2, h3, h4, h5, h6")].map((h) => Number(h.tagName[1]));
      expect(levels.filter((l) => l === 1), url).toHaveLength(1);
      levels.forEach((level, i) => {
        if (i > 0) expect(level - levels[i - 1], `${url}: heading order ${levels.join(",")}`).toBeLessThanOrEqual(1);
      });
      unmount();
    }
  });

  it("has landmarks: banner, navigation, main and the sessions panel", async () => {
    vi.stubGlobal("matchMedia", (q: string) => ({ matches: q.includes("min-width"), media: q, addEventListener: () => {}, removeEventListener: () => {} }));
    renderWithApp(<AppRoutes />, "/backlog");
    await screen.findByRole("treegrid");
    expect(screen.getByRole("banner")).toBeInTheDocument();
    expect(screen.getByRole("navigation", { name: "Views" })).toBeInTheDocument();
    expect(screen.getAllByRole("main")).toHaveLength(1);
    expect(screen.getByRole("complementary", { name: "Sessions" })).toBeInTheDocument();
  });

  it("every button and link has an accessible name", async () => {
    const { container } = renderWithApp(<AppRoutes />, "/kanban?task=T-5");
    await screen.findByRole("dialog");
    await screen.findByTestId("detail-header");
    for (const el of container.querySelectorAll("button, a[href]")) {
      const name = el.getAttribute("aria-label") || el.textContent?.trim() || el.getAttribute("title");
      expect(name, el.outerHTML.slice(0, 120)).toBeTruthy();
    }
  });
});
