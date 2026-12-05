import { act, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { Route, Routes } from "react-router-dom";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { TaskDetail } from "./TaskDetail";
import { FakeEventSource } from "@/test/fakeEventSource";
import { detail, event, task } from "@/test/fixtures";
import { mockBackend } from "@/test/mockApi";
import { renderWithApp } from "@/test/render";

beforeEach(() => {
  FakeEventSource.reset();
  vi.stubGlobal("EventSource", FakeEventSource);
  vi.useFakeTimers({ toFake: ["Date"] });
  vi.setSystemTime(new Date("2026-11-17T12:00:00.000Z"));
});
afterEach(() => vi.useRealTimers());

function page(id: string) {
  return renderWithApp(
    <Routes>
      <Route path="/task/:id" element={<TaskDetail id={id} />} />
    </Routes>,
    `/task/${id}`,
  );
}

const section = (name: string) => screen.getByRole("region", { name });
const hasSection = (name: string) => screen.queryByRole("region", { name }) !== null;

/** A rich item: parent chain, deps, pin, reviewer, branch, a rejected review round. */
function rich() {
  const epic = task("T-1", { kind: "epic", title: "Platform" });
  const feature = task("T-2", { kind: "feature", parent: "T-1", title: "Login" });
  const story = task("T-3", { kind: "story", parent: "T-2", title: "Sign-in form" });
  const dep = task("T-4", { parent: "T-3", title: "Design the form", status: "done" });
  const item = task("T-5", {
    kind: "bug",
    parent: "T-3",
    title: "Form loses focus",
    project: "drtasks",
    status: "in_progress",
    points: 3,
    tags: ["ui", "a11y"],
    agent: "dev-2",
    priority: 4,
    assignee_role: "dev",
    reviewer_role: "reviewer",
    reviewer_agent: "rev-1",
    holder: "dev-2",
    holder_seen_at: "2026-11-17T11:59:30.000Z",
    worker: "dev-2",
    branch: "feature/focus",
    folder: "/work/app",
    depends_on: ["T-4"],
    found_in: "T-4",
    description: "## Problem\n\nThe **form** loses focus.\n\n```js\nfocus();\n```",
    acceptance: "1. Focus stays\n2. Tests pass",
  });
  const events = [
    event("created", { at: "2026-11-17T08:00:00.000Z" }),
    event("assigned", { at: "2026-11-17T08:05:00.000Z", session: "dev-2" }),
    event("started", { at: "2026-11-17T08:10:00.000Z", session: "dev-2", text: "branch feature/focus, folder /work/app" }),
    event("completed", { at: "2026-11-17T09:00:00.000Z", session: "dev-2", text: "## Done\n\n- fixed the **focus**" }),
    event("review_assigned", { at: "2026-11-17T09:01:00.000Z", session: "rev-1" }),
    event("rejected", { at: "2026-11-17T09:30:00.000Z", session: "rev-1", text: "Add a *test* for it" }),
    event("assigned", { at: "2026-11-17T09:31:00.000Z", session: "dev-2" }),
    event("started", { at: "2026-11-17T09:40:00.000Z", session: "dev-2" }),
  ];
  const tasks = [epic, feature, story, dep, item];
  return { item, tasks, events };
}

describe("TaskDetail header", () => {
  it("shows a task rating and comment", async () => {
    const item = task("T-5", { status: "done", rating: 8, rating_comment: "Well tested" });
    mockBackend({ tasks: [item], details: { "T-5": detail(item) } });
    page("T-5");
    expect(await screen.findByText("8/10")).toBeInTheDocument();
    expect(screen.getByText("Well tested")).toBeInTheDocument();
  });

  it("shows a container average and its rated descendant count", async () => {
    const item = task("T-1", { kind: "epic", rating: 8.5, rating_count: 2, progress: { done_points: 3, total_points: 3, unpointed: 0 } });
    mockBackend({ tasks: [item], details: { "T-1": detail(item) } });
    page("T-1");
    expect(await screen.findByText("8.5/10")).toBeInTheDocument();
    expect(screen.getByText("Based on 2 rated tasks and bugs")).toBeInTheDocument();
  });

  it("shows id, kind, title, status, points, tags and project", async () => {
    const { item, tasks, events } = rich();
    mockBackend({ tasks, details: { "T-5": detail(item, events) } });
    page("T-5");
    const header = await screen.findByTestId("detail-header");
    expect(within(header).getByText("T-5")).toBeInTheDocument();
    expect(within(header).getByText("Bug")).toBeInTheDocument();
    expect(within(header).getByRole("heading", { level: 1 })).toHaveTextContent("Form loses focus");
    expect(within(header).getByText("In progress")).toBeInTheDocument();
    expect(within(header).getByText("3 pts")).toBeInTheDocument();
    expect(within(header).getAllByRole("listitem").map((li) => li.textContent)).toEqual(["ui", "a11y"]);
    expect(within(header).getByText("drtasks")).toBeInTheDocument();
  });

  it("shows the progress of a container instead of points", async () => {
    const epic = task("T-1", { kind: "epic", title: "Platform", progress: { done_points: 3, total_points: 10, unpointed: 2 }, status: "in_progress" });
    mockBackend({ tasks: [epic], details: { "T-1": detail(epic) } });
    page("T-1");
    const header = await screen.findByTestId("detail-header");
    expect(within(header).getByText("3/10")).toBeInTheDocument();
    expect(within(header).getByText("30%")).toBeInTheDocument();
    expect(within(header).getByRole("progressbar")).toHaveAttribute("aria-valuenow", "30");
    expect(within(header).getByText("2 without points")).toBeInTheDocument();
  });
});

describe("TaskDetail sections", () => {
  it("renders the description and the acceptance criteria as markdown", async () => {
    const { item, tasks, events } = rich();
    mockBackend({ tasks, details: { "T-5": detail(item, events) } });
    const { container } = page("T-5");
    await screen.findByTestId("detail-header");
    const description = section("Description");
    expect(within(description).getByRole("heading", { name: "Problem", level: 3 })).toBeInTheDocument();
    expect(within(description).getByText("form").tagName).toBe("STRONG");
    expect(description.querySelector("pre")?.textContent).toContain("focus();");
    const acceptance = section("Acceptance criteria");
    expect(acceptance.querySelector("ol")).not.toBeNull();
    expect(within(acceptance).getAllByRole("listitem").map((li) => li.textContent)).toEqual(["Focus stays", "Tests pass"]);
    expect(container.querySelector("script")).toBeNull();
  });

  it("shows the parent chain as breadcrumbs, root first", async () => {
    const { item, tasks, events } = rich();
    mockBackend({ tasks, details: { "T-5": detail(item, events) } });
    page("T-5");
    await screen.findByTestId("detail-header");
    const crumbs = screen.getByRole("navigation", { name: "Parent chain" });
    const links = within(crumbs).getAllByRole("link");
    expect(links.map((l) => l.textContent)).toEqual(["T-1 Platform", "T-2 Login", "T-3 Sign-in form"]);
    expect(links[0]).toHaveAttribute("href", "/task/T-1");
    expect(within(crumbs).getByText("T-5")).toHaveAttribute("aria-current", "page");
  });

  it("lists dependencies with their status, and what the item was found in", async () => {
    const { item, tasks, events } = rich();
    mockBackend({ tasks, details: { "T-5": detail(item, events) } });
    page("T-5");
    await screen.findByTestId("detail-header");
    const relations = section("Relations");
    const deps = within(relations).getByRole("list", { name: "Depends on" });
    expect(within(deps).getByRole("link", { name: /T-4/ })).toHaveAttribute("href", "/task/T-4");
    expect(within(deps).getByText("Design the form")).toBeInTheDocument();
    expect(within(deps).getByText("Done")).toBeInTheDocument();
    expect(within(relations).getByText(/Found in/)).toBeInTheDocument();
    expect(within(relations).queryByRole("list", { name: "Blocked by" })).not.toBeInTheDocument();
  });

  it("flags what still blocks the item", async () => {
    const { item, tasks, events } = rich();
    const blocked = { ...item, status: "in_progress", blocked_by: ["T-4"], depends_on: ["T-4"] };
    mockBackend({ tasks, details: { "T-5": detail(blocked, events) } });
    page("T-5");
    await screen.findByTestId("detail-header");
    expect(within(within(section("Relations")).getByRole("list", { name: "Blocked by" })).getByRole("link", { name: /T-4/ })).toBeInTheDocument();
  });

  it("lists the children of a container with their status and progress", async () => {
    const story = task("T-3", { kind: "story", title: "Sign-in", status: "in_progress", progress: { done_points: 3, total_points: 5, unpointed: 0 } });
    const a = task("T-4", { parent: "T-3", title: "Design", status: "done", points: 3 });
    const b = task("T-6", { parent: "T-3", title: "Build", status: "todo", points: 2 });
    mockBackend({ tasks: [story, a, b], details: { "T-3": detail(story, [event("created")], ["T-4", "T-6"]) } });
    page("T-3");
    await screen.findByTestId("detail-header");
    const children = within(section("Relations")).getByRole("list", { name: "Children" });
    const rows = within(children).getAllByRole("listitem");
    expect(rows).toHaveLength(2);
    expect(within(rows[0]).getByRole("link", { name: /T-4/ })).toBeInTheDocument();
    expect(within(rows[0]).getByText("Done")).toBeInTheDocument();
    expect(within(rows[0]).getByText("3 pts")).toBeInTheDocument();
    expect(within(rows[1]).getByText("To do")).toBeInTheDocument();
  });

  it("shows routing: role, pinned agent, priority, reviewer role and reviewer pin", async () => {
    const { item, tasks, events } = rich();
    mockBackend({ tasks, details: { "T-5": detail(item, events) } });
    page("T-5");
    await screen.findByTestId("detail-header");
    const routing = section("Routing");
    const fact = (label: string) => within(routing).getByText(label).nextElementSibling?.textContent;
    expect(fact("Assignee role")).toBe("dev");
    expect(fact("Pinned to")).toBe("dev-2");
    expect(fact("Priority")).toBe("4");
    expect(fact("Reviewer role")).toBe("reviewer");
    expect(fact("Review pinned to")).toBe("rev-1");
  });

  it("shows the holder, when it was last heard, and branch and folder", async () => {
    const { item, tasks, events } = rich();
    mockBackend({ tasks, details: { "T-5": detail({ ...item, review_branch: "review/x", review_folder: "/work/review", reviewer: "rev-1" }, events) } });
    page("T-5");
    await screen.findByTestId("detail-header");
    const holder = section("Holder");
    const fact = (label: string) => within(holder).getByText(label).nextElementSibling?.textContent;
    expect(fact("Held by")).toBe("dev-2");
    expect(fact("Last heard")).toContain("just now");
    expect(fact("Branch")).toBe("feature/focus");
    expect(fact("Folder")).toBe("/work/app");
    expect(fact("Review branch")).toBe("review/x");
    expect(fact("Review folder")).toBe("/work/review");
    expect(fact("Reviewer")).toBe("rev-1");
  });

  it("shows the delivery state and latest progress note as markdown", async () => {
    const { item, tasks, events } = rich();
    const working = { ...item, confirmed: false, last_progress: { note: "Wiring the **submit**", at: "2026-11-17T11:30:00.000Z" } };
    mockBackend({ tasks, details: { "T-5": detail(working, events) } });
    page("T-5");
    await screen.findByTestId("detail-header");
    const holder = section("Holder");
    expect(within(holder).getByText("Delivery").nextElementSibling).toHaveTextContent("queued in the thread, not received yet");
    const progress = within(holder).getByText("Last progress").nextElementSibling as HTMLElement;
    expect(within(progress).getByText("submit").tagName).toBe("STRONG");
    expect(within(progress).getByText("30 minutes ago")).toBeInTheDocument();
    expect(within(screen.getByTestId("detail-header")).getByTestId("unconfirmed")).toBeInTheDocument();
  });

  it("says started for a confirmed hold and shows no progress row without a note", async () => {
    const { item, tasks, events } = rich();
    mockBackend({ tasks, details: { "T-5": detail({ ...item, confirmed: true, last_progress: null }, events) } });
    page("T-5");
    await screen.findByTestId("detail-header");
    expect(within(section("Holder")).getByText("Delivery").nextElementSibling).toHaveTextContent("started");
    expect(within(section("Holder")).queryByText("Last progress")).not.toBeInTheDocument();
    expect(screen.getByTestId("unconfirmed")).toHaveTextContent("Started");
  });

  it("says in the header that a stalled item got no answer to the server's ping, with the time", async () => {
    const stalled = task("T-5", { status: "stalled", holder: "dev-2", title: "Silent" });
    mockBackend({ tasks: [stalled], pings: { "T-5": "2026-11-17T11:00:00.000Z" }, details: { "T-5": detail(stalled, [event("created"), event("ping", { text: "asked dev-2 whether it is still working on it", at: "2026-11-17T11:00:00.000Z" })]) } });
    page("T-5");
    const note = await screen.findByTestId("stalled-note");
    expect(note).toHaveTextContent("No answer to the server's ping");
    expect(within(note).getByText(/sent an hour ago|sent 1 hour ago/)).toBeInTheDocument();
    // and the ping is in the timeline under a readable name
    expect(within(document.querySelector('li[data-kind="ping"]') as HTMLElement).getByText("Ping sent")).toBeInTheDocument();
  });

  it("hides every section that has nothing to show, and keeps the header and the timeline", async () => {
    const minimal = task("T-9", { title: "Minimal", assignee_role: "", points: null, description: "", acceptance: "" });
    mockBackend({ tasks: [minimal], details: { "T-9": detail(minimal, [event("created")]) } });
    page("T-9");
    await screen.findByTestId("detail-header");
    for (const name of ["Description", "Acceptance criteria", "Relations", "Routing", "Holder"]) {
      expect(hasSection(name), name).toBe(false);
    }
    expect(screen.queryByRole("navigation", { name: "Parent chain" })).not.toBeInTheDocument();
    expect(screen.queryByRole("list", { name: "Tags" })).not.toBeInTheDocument();
    expect(hasSection("Timeline")).toBe(true);
    expect(screen.queryByText(/^No /)).not.toBeInTheDocument(); // no "No description" placeholders
  });

  it("shows the owner with the ancestor it is inherited from, and who created the item", async () => {
    const t = task("T-9", { owner_role: "lead", owner_from: "T-1", created_by: "dev-3", assignee_role: "dev" });
    mockBackend({ tasks: [t], details: { "T-9": detail(t) } });
    page("T-9");
    await screen.findByTestId("detail-header");
    const routing = section("Routing");
    const fact = (label: string) => within(routing).getByText(label).nextElementSibling?.textContent;
    expect(fact("Owner")).toBe("lead (from T-1)");
    expect(fact("Created by")).toBe("dev-3");
  });

  it("shows a section for just the facts that exist", async () => {
    const t = task("T-9", { agent: "dev-3", assignee_role: "dev" });
    mockBackend({ tasks: [t], details: { "T-9": detail(t) } });
    page("T-9");
    await screen.findByTestId("detail-header");
    const routing = section("Routing");
    expect(within(routing).getByText("Pinned to")).toBeInTheDocument();
    expect(within(routing).queryByText("Reviewer role")).not.toBeInTheDocument();
    expect(within(routing).queryByText("Review pinned to")).not.toBeInTheDocument();
    expect(hasSection("Holder")).toBe(false);
  });
});

describe("TaskDetail timeline", () => {
  it("lists the events with relative and absolute time, the session and the text as markdown", async () => {
    const { item, tasks, events } = rich();
    mockBackend({ tasks, details: { "T-5": detail(item, events) } });
    page("T-5");
    await screen.findByTestId("detail-header");
    const timeline = within(section("Timeline")).getByRole("list", { name: "Timeline" });
    const started = timeline.querySelector('li[data-kind="started"]') as HTMLElement;
    expect(within(started).getByText("Started")).toBeInTheDocument();
    expect(within(started).getByText("dev-2")).toBeInTheDocument();
    expect(within(started).getByText("3 hours ago")).toBeInTheDocument();
    expect(started.querySelector("time")).toHaveAttribute("datetime", "2026-11-17T08:10:00.000Z");
    expect(started.textContent).toMatch(/2026-11-17 \d\d:\d\d:\d\d/); // the absolute time
    expect(started.textContent).toContain("branch feature/focus");
  });

  it("groups completed and rejected into review round 1 and shows the number", async () => {
    const { item, tasks, events } = rich();
    mockBackend({ tasks, details: { "T-5": detail(item, events) } });
    page("T-5");
    await screen.findByTestId("detail-header");
    const round = screen.getByRole("group", { name: "Review round 1" });
    expect(within(round).getByText("Review round 1")).toBeInTheDocument();
    expect(within(round).getByText("Sent back")).toBeInTheDocument();
    const inside = [...round.querySelectorAll("li[data-kind]")].map((li) => (li as HTMLElement).dataset.kind);
    expect(inside).toEqual(["completed", "review_assigned", "rejected"]);
    // the feedback and the review comment are markdown
    expect(within(round).getByRole("heading", { name: "Done", level: 3 })).toBeInTheDocument();
    expect(within(round).getByText("focus").tagName).toBe("STRONG");
    expect(within(round).getByText("test").tagName).toBe("EM");
    // the events around it are not in the round
    const timeline = screen.getByRole("list", { name: "Timeline" });
    expect(within(round).queryByText("Created")).not.toBeInTheDocument();
    expect(timeline.querySelectorAll('[role="group"]')).toHaveLength(1);
  });

  it("numbers several rounds and says how each ended", async () => {
    const t = task("T-5", { status: "done" });
    const events = [
      event("created"),
      event("completed", { text: "one" }),
      event("rejected", { text: "no" }),
      event("completed", { text: "two" }),
      event("approved", { text: "yes" }),
    ];
    mockBackend({ tasks: [t], details: { "T-5": detail(t, events) } });
    page("T-5");
    await screen.findByTestId("detail-header");
    const first = screen.getByRole("group", { name: "Review round 1" });
    const second = screen.getByRole("group", { name: "Review round 2" });
    expect(within(first).getByText("Sent back")).toBeInTheDocument();
    expect(within(second).getByText("Passed")).toBeInTheDocument();
  });

  it("shows a round that is still waiting for its verdict", async () => {
    const t = task("T-5", { status: "in_review" });
    mockBackend({ tasks: [t], details: { "T-5": detail(t, [event("created"), event("completed", { text: "done" })]) } });
    page("T-5");
    await screen.findByTestId("detail-header");
    expect(within(screen.getByRole("group", { name: "Review round 1" })).getByText("Waiting for the review")).toBeInTheDocument();
  });

  it("renders an event kind it does not know in a generic way", async () => {
    const t = task("T-5");
    mockBackend({ tasks: [t], details: { "T-5": detail(t, [event("created"), event("waiting_for_legal", { session: "bot-1", text: "needs a **signature**" })]) } });
    page("T-5");
    await screen.findByTestId("detail-header");
    const li = document.querySelector('li[data-kind="waiting_for_legal"]') as HTMLElement;
    expect(within(li).getByText("Waiting for legal")).toBeInTheDocument();
    expect(within(li).getByText("bot-1")).toBeInTheDocument();
    expect(within(li).getByText("signature").tagName).toBe("STRONG");
  });

  it("renders hostile event text as text", async () => {
    const t = task("T-5");
    const hostile = '<script>alert(1)</script><img src=x onerror=alert(1)> [x](javascript:alert(1)) ![r](https://evil.example/p.png)';
    mockBackend({ tasks: [t], details: { "T-5": detail({ ...t, description: hostile, acceptance: hostile }, [event("created"), event("completed", { text: hostile }), event("rejected", { text: hostile })]) } });
    const { container } = page("T-5");
    await screen.findByTestId("detail-header");
    expect(container.querySelector("script, img, iframe")).toBeNull();
    expect(container.innerHTML).not.toMatch(/javascript:/i);
    for (const a of container.querySelectorAll("a[href^='http']")) expect(a).toHaveAttribute("rel", "noopener noreferrer");
  });
});

describe("TaskDetail states", () => {
  it("says clearly when the task does not exist", async () => {
    mockBackend({ tasks: [], details: {} });
    page("T-404");
    expect(await screen.findByRole("alert")).toHaveTextContent("Task T-404 was not found");
    expect(screen.queryByTestId("detail-header")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Retry" })).not.toBeInTheDocument(); // retrying will not help
  });

  it("shows a skeleton while loading", () => {
    mockBackend({ tasks: [], details: {} });
    vi.mocked(fetch).mockImplementation(() => new Promise(() => {}));
    page("T-5");
    expect(screen.getByTestId("detail-skeleton")).toHaveAttribute("aria-busy", "true");
  });

  it("shows an error with Retry when the server fails", async () => {
    const t = task("T-5");
    const backend = mockBackend({ tasks: [t], details: {} });
    const original = vi.mocked(fetch).getMockImplementation()!;
    vi.mocked(fetch).mockImplementation(async (url, init) =>
      String(url).includes("/ui/api/tasks/T-5") ? ({ ok: false, status: 500, json: async () => ({}) } as Response) : original(url, init),
    );
    page("T-5");
    expect(await screen.findByRole("alert")).toHaveTextContent(/cannot load/i);
    vi.mocked(fetch).mockImplementation(original);
    backend.details = { "T-5": detail(t) };
    await userEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByTestId("detail-header")).toBeInTheDocument();
  });

  it("refreshes when the change stream says something changed", async () => {
    const t = task("T-5", { status: "in_progress" });
    const backend = mockBackend({ tasks: [t], details: { "T-5": detail(t, [event("created")]) } });
    page("T-5");
    await screen.findByTestId("detail-header");
    act(() => {
      FakeEventSource.last.open();
      FakeEventSource.last.emit("hello", "0");
    });
    backend.details = { "T-5": detail({ ...t, status: "in_review", title: "Renamed" }, [event("created"), event("completed", { text: "all done" })]) };
    act(() => FakeEventSource.last.emit("change", "1"));
    expect(await screen.findByText("In review")).toBeInTheDocument();
    expect(screen.getByRole("heading", { level: 1 })).toHaveTextContent("Renamed");
    expect(screen.getByRole("group", { name: "Review round 1" })).toBeInTheDocument();
  });

  it("works while the list of all items is still missing (ids instead of titles)", async () => {
    const t = task("T-5", { parent: "T-3", depends_on: ["T-4"] });
    mockBackend({ tasks: "pending", details: { "T-5": detail(t) } });
    page("T-5");
    await screen.findByTestId("detail-header");
    expect(within(screen.getByRole("navigation", { name: "Parent chain" })).getByRole("link", { name: "T-3" })).toBeInTheDocument();
    expect(within(screen.getByRole("list", { name: "Depends on" })).getByRole("link", { name: "T-4" })).toBeInTheDocument();
  });
});
