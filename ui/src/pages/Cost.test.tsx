// The cost of an item (T-56 records it): tokens per round in the detail, a Tokens column in the
// backlog, points per million tokens in the header. Four kinds, never one blended number; unknown
// is n/a (with a text alternative), never 0. Read-only plain text.
import { act, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { Route, Routes } from "react-router-dom";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Backlog } from "./Backlog";
import { AppHeader } from "@/components/AppHeader";
import { TaskDetail } from "@/components/TaskDetail";
import type { Cost, Segment, Task, Tokens } from "@/lib/api";
import { FakeEventSource } from "@/test/fakeEventSource";
import { detail, event, task } from "@/test/fixtures";
import { mockBackend } from "@/test/mockApi";
import { renderWithApp } from "@/test/render";

beforeEach(() => {
  FakeEventSource.reset();
  vi.stubGlobal("EventSource", FakeEventSource);
  localStorage.clear();
  vi.useFakeTimers({ toFake: ["Date"] });
  vi.setSystemTime(new Date("2026-11-17T12:00:00.000Z"));
  vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(1000);
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

const none: Tokens = { output: null, input: null, cache_write: null, cache_read: null };
const tok = (output: number | null, input: number | null, cache_write: number | null, cache_read: number | null): Tokens => ({ output, input, cache_write, cache_read });
const seg = (id: number, over: Partial<Segment> = {}): Segment => ({
  id,
  round: 1,
  kind: "work",
  session: "dev-1",
  state: "ok",
  started_at: "2026-11-17T08:00:00.000Z",
  ended_at: "2026-11-17T09:00:00.000Z",
  end_reason: "completed",
  model: "claude-test-1",
  last_changed_at: "2026-11-17T08:59:00.000Z",
  tokens: tok(1_200_000, 340, 2_300_000, 368_000_000),
  ...over,
});
const cost = (over: Partial<Cost> = {}): Cost => ({ segments: [], work: none, review: none, total: none, partial: false, unknown_segments: 0, ...over });

/** A two-round task: worked, reviewed and sent back, reworked, reviewed again. */
function rounds(): Cost {
  const w1 = seg(1, { tokens: tok(1_200_000, 340, 2_300_000, 368_000_000) });
  const r1 = seg(2, { kind: "review", session: "rev-1", round: 1, tokens: tok(40_000, 12, 300_000, 9_000_000), started_at: "2026-11-17T09:10:00.000Z", ended_at: "2026-11-17T09:30:00.000Z" });
  const w2 = seg(3, { round: 2, session: "dev-2", tokens: tok(300_500, 40, 100_000, 50_000_000), started_at: "2026-11-17T10:00:00.000Z", ended_at: "2026-11-17T10:40:00.000Z" });
  const r2 = seg(4, { kind: "review", round: 2, session: "rev-1", tokens: tok(20_000, 5, 50_000, 4_000_000), started_at: "2026-11-17T10:50:00.000Z", ended_at: "2026-11-17T11:00:00.000Z" });
  return cost({
    segments: [w1, r1, w2, r2],
    work: tok(1_500_500, 380, 2_400_000, 418_000_000),
    review: tok(60_000, 17, 350_000, 13_000_000),
    total: tok(1_560_500, 397, 2_750_000, 431_000_000),
  });
}

function page(t: Task, allTasks: Task[] = [t]) {
  mockBackend({ tasks: allTasks, details: { [t.id]: detail(t, [event("created")]) } });
  return renderWithApp(
    <Routes>
      <Route path="/task/:id" element={<TaskDetail id={t.id} />} />
    </Routes>,
    `/task/${t.id}`,
  );
}

const section = async () => (await screen.findByRole("heading", { name: "Cost" })).closest("section")!;

describe("the Cost section of the detail", () => {
  it("shows a billable total with the provider breakdown, including an unknown Codex segment", async () => {
    const c = rounds();
    c.segments.push(seg(5, { session: "dev-codex", model: "gpt-6.1-terra", state: "unknown", tokens: none }));
    c.partial = true;
    c.unknown_segments = 1;
    page(task("T-1", { status: "done", cost: c }));
    const user = userEvent.setup();
    const sec = await section();
    const trigger = within(sec).getByRole("button", { name: /Billable tokens/ });
    expect(trigger).toHaveTextContent("≥ 4.3M");
    await user.hover(trigger);
    expect(screen.getByRole("tooltip")).toHaveTextContent("Claude");
    expect(screen.getByRole("tooltip")).toHaveTextContent("Codex");
    expect(screen.getByRole("tooltip")).toHaveTextContent("n/a");
  });

  it("uses child segments to show the provider totals for a container", async () => {
    const parent = task("T-9", { kind: "story", cost: cost({ total: tok(30_000, 0, 0, 0) }) });
    const childOne = task("T-10", { parent: parent.id, cost: cost({ segments: [seg(1, { session: "dev-1", model: "claude-3-7-sonnet", tokens: tok(10_000, 0, 0, 0) })] }) });
    const childTwo = task("T-11", { parent: parent.id, cost: cost({ segments: [seg(2, { session: "dev-2", model: "gpt-6.1-terra", tokens: tok(20_000, 0, 0, 0) })] }) });
    page(parent, [parent, childOne, childTwo]);
    const user = userEvent.setup();
    const trigger = within(await section()).getByRole("button", { name: /Billable tokens/ });

    await user.hover(trigger);

    expect(screen.getByRole("tooltip")).toHaveTextContent("Claude");
    expect(screen.getByRole("tooltip")).toHaveTextContent("Codex");
    expect(trigger).toHaveTextContent("30.0K");
    expect(screen.getByRole("tooltip")).toHaveTextContent("10.0K");
    expect(screen.getByRole("tooltip")).toHaveTextContent("20.0K");
  });

  it("has a table per segment: round, kind, session, the four token kinds, started and ended with the reason", async () => {
    page(task("T-1", { status: "done", cost: rounds() }));
    const sec = await section();
    const table = within(sec).getByRole("table", { name: /Tokens per segment/ });
    const headers = within(table).getAllByRole("columnheader").map((h) => h.textContent);
    expect(headers).toEqual(["Round", "Kind", "Session", "Output", "Input", "Cache writes", "Cache reads", "Started", "Ended"]);
    const rows = within(table).getAllByRole("row").slice(1);
    expect(rows).toHaveLength(4);
    const cells = (i: number) => within(rows[i]).getAllByRole("cell").map((c) => c.textContent ?? "");
    expect(cells(0).slice(0, 7)).toEqual(["1", "work", "dev-1", "1.2M", "340", "2.3M", "368.0M"]);
    expect(cells(1).slice(0, 7)).toEqual(["1", "review", "rev-1", "40.0K", "12", "300.0K", "9.0M"]);
    expect(cells(2).slice(0, 7)).toEqual(["2", "work", "dev-2", "300.5K", "40", "100.0K", "50.0M"]);
    expect(cells(3).slice(0, 7)).toEqual(["2", "review", "rev-1", "20.0K", "5", "50.0K", "4.0M"]);
    // the ended cell says how it ended
    expect(cells(0)[8]).toContain("completed");
  });

  it("puts the exact number in the title of every count", async () => {
    page(task("T-1", { status: "done", cost: rounds() }));
    const sec = await section();
    expect(within(sec).getAllByTitle("1,200,000").length).toBeGreaterThan(0);
    expect(within(sec).getAllByTitle("368,000,000").length).toBeGreaterThan(0);
    expect(within(sec).getAllByTitle("340").length).toBeGreaterThan(0);
  });

  it("has the sums for work, review and both below the table, four kinds each", async () => {
    page(task("T-1", { status: "done", cost: rounds() }));
    const sec = await section();
    const totals = within(sec).getByRole("table", { name: /Totals/ });
    const rows = within(totals).getAllByRole("row").slice(1);
    const text = (i: number) => within(rows[i]).getAllByRole("cell").map((c) => c.textContent);
    expect(within(rows[0]).getByRole("rowheader")).toHaveTextContent("Work");
    expect(text(0)).toEqual(["1.5M", "380", "2.4M", "418.0M"]);
    expect(within(rows[1]).getByRole("rowheader")).toHaveTextContent("Review");
    expect(text(1)).toEqual(["60.0K", "17", "350.0K", "13.0M"]);
    expect(within(rows[2]).getByRole("rowheader")).toHaveTextContent("Both");
    expect(text(2)).toEqual(["1.6M", "397", "2.8M", "431.0M"]);
    // never one blended number: no cell adds the four kinds together
    expect(sec.textContent).not.toMatch(/435/);
  });

  it("shows n/a, with a text alternative, for an unknown count and never 0 or -1", async () => {
    const c = cost({
      segments: [seg(1, { state: "unknown", tokens: none })],
      unknown_segments: 1,
      partial: true,
    });
    page(task("T-1", { status: "in_progress", cost: c }));
    const sec = await section();
    const row = within(sec).getAllByRole("row")[1];
    const cells = within(row).getAllByRole("cell");
    for (const i of [3, 4, 5, 6]) {
      expect(cells[i]).toHaveTextContent("n/a");
      expect(cells[i]).toHaveTextContent("not available");
    }
    expect(sec.textContent).not.toMatch(/(^|[^\d.])0(?![\d.])\s*(out|K|M)/);
    expect(sec.textContent).not.toMatch(/-1\b/);
  });

  it("says 'at least' and how many segments are n/a when a sum includes an unknown segment", async () => {
    const c = rounds();
    c.segments[2] = seg(3, { round: 2, session: "dev-2", state: "unknown", tokens: none });
    c.segments[3] = seg(4, { kind: "review", round: 2, session: "rev-1", state: "unknown", tokens: none });
    page(task("T-1", { status: "done", cost: { ...c, partial: true, unknown_segments: 2 } }));
    const sec = await section();
    const note = within(sec).getByTestId("cost-partial");
    expect(note).toHaveTextContent(/at least/i);
    expect(note).toHaveTextContent("2 segments are n/a");
    // one segment says it in the singular
  });

  it("says 'at least' per pick: a work pick without a segment next to a known review segment (the case found on T-57)", async () => {
    const review = seg(2, { kind: "review", session: "rev-1", tokens: tok(6_400, 3, 100, 900_000) });
    page(task("T-1", { status: "in_review", cost: cost({ segments: [review], review: review.tokens, total: review.tokens, partial: true, uncounted_work: 1 }) }));
    const sec = await section();
    const note = within(sec).getByTestId("cost-partial");
    expect(note).toHaveTextContent(/at least/i);
    expect(note).toHaveTextContent(/the work was picked before the cost was counted/i);
    expect(note).not.toHaveTextContent(/segments? (is|are) n\/a/);
    // what is known is still shown
    expect(within(sec).getByRole("table", { name: /Totals/ })).toHaveTextContent("6.4K");
  });

  it("names a review pick without a segment, several picks, and an unknown segment together", async () => {
    const w = seg(1, { state: "unknown", tokens: none });
    page(task("T-1", { status: "done", cost: cost({ segments: [w], total: none, partial: true, unknown_segments: 1, uncounted_work: 2, uncounted_review: 1 }) }));
    const note = within(await section()).getByTestId("cost-partial");
    expect(note).toHaveTextContent("1 segment is n/a");
    expect(note).toHaveTextContent(/2 work picks were made before the cost was counted/i);
    expect(note).toHaveTextContent(/a review was picked before the cost was counted/i);
  });

  it("a container with such an item says some items were picked before the cost was counted", async () => {
    page(task("T-9", { kind: "story", cost: cost({ work: tok(900_000, 10, 100_000, 5_000_000), total: tok(900_000, 10, 100_000, 5_000_000), partial: true, uncounted_work: 1 }) }));
    expect(within(await section()).getByTestId("cost-partial")).toHaveTextContent(/some items were picked before the cost was counted/i);
  });

  it("an item picked before cost was counted is n/a with its reason, not 0", async () => {
    page(task("T-1", { status: "done", cost: cost({ partial: true }) }));
    const sec = await section();
    expect(sec).toHaveTextContent(/picked before the cost was counted/i);
    expect(within(sec).queryByRole("table", { name: /Tokens per segment/ })).not.toBeInTheDocument();
    expect(sec.textContent).toMatch(/n\/a/);
    expect(sec.textContent).not.toMatch(/\b0 (out|tokens)\b/);
  });

  it("an item nobody picked yet says so", async () => {
    page(task("T-1", { status: "todo", cost: cost() }));
    expect(await section()).toHaveTextContent(/not picked yet/i);
  });

  it("a server that sends no cost is n/a too", async () => {
    page(task("T-1", { status: "todo" }));
    const sec = await section();
    expect(sec).toHaveTextContent(/not available/i);
  });

  it("an open segment shows 'so far' and no idle note while it is changing", async () => {
    const open = seg(1, { ended_at: null, end_reason: null, last_changed_at: "2026-11-17T11:58:00.000Z", tokens: tok(5_000, 1, 2_000, 700_000) });
    page(task("T-1", { status: "in_progress", cost: cost({ segments: [open], work: open.tokens, total: open.tokens }) }));
    const sec = await section();
    const row = within(sec).getAllByRole("row")[1];
    expect(row).toHaveTextContent("so far");
    expect(row).not.toHaveTextContent(/no activity/i);
  });

  it("says 'no activity for N min' once the open segment has not changed for more than 10 minutes", async () => {
    const open = seg(1, { ended_at: null, end_reason: null, last_changed_at: "2026-11-17T11:25:00.000Z" });
    page(task("T-1", { status: "in_progress", cost: cost({ segments: [open], work: open.tokens, total: open.tokens }) }));
    const sec = await section();
    expect(within(sec).getAllByRole("row")[1]).toHaveTextContent("no activity for 35 min");
  });

  it("a closed segment never gets the idle note, however old its last change", async () => {
    page(task("T-1", { status: "done", cost: rounds() }));
    expect(await section()).not.toHaveTextContent(/no activity/i);
  });

  it("a container shows the sums of the work items below it, no segment table, and its partial note", async () => {
    const c = cost({ work: tok(900_000, 10, 100_000, 5_000_000), total: tok(900_000, 10, 100_000, 5_000_000), partial: true, unknown_segments: 1 });
    page(task("T-9", { kind: "story", cost: c }));
    const sec = await section();
    expect(within(sec).queryByRole("table", { name: /Tokens per segment/ })).not.toBeInTheDocument();
    expect(sec).toHaveTextContent(/work items below/i);
    const totals = within(sec).getByRole("table", { name: /Totals/ });
    expect(within(totals).getAllByRole("row")[1]).toHaveTextContent("900.0K");
    expect(within(sec).getByTestId("cost-partial")).toHaveTextContent("1 segment is n/a");
  });

  it("a hostile session name and model stay text: no markup, no markdown, no link", async () => {
    const evil = '<img src=x onerror="alert(1)"> **bold** [x](https://evil.example)';
    const s = seg(1, { session: evil, model: '<script>alert(2)</script>' });
    const { container } = page(task("T-1", { status: "done", cost: cost({ segments: [s], work: s.tokens, total: s.tokens }) }));
    const sec = await section();
    expect(sec).toHaveTextContent(evil);
    expect(container.querySelector("img, script")).toBeNull();
    expect(container.querySelector("strong")).toBeNull();
    expect(within(sec).queryByRole("link")).not.toBeInTheDocument();
    expect(container.querySelector("[onerror]")).toBeNull();
  });

  it("has only the billable-token tooltip trigger as a control", async () => {
    page(task("T-1", { status: "done", cost: rounds() }));
    const sec = await section();
    expect(sec.querySelectorAll("input, button, select, textarea")).toHaveLength(1);
    expect(within(sec).getByRole("button", { name: /Billable tokens/ })).toBeInTheDocument();
  });
});

describe("the Tokens column of the backlog", () => {
  function items(): Task[] {
    return [
      task("T-1", { title: "Big", status: "done", cost: rounds() }),
      task("T-2", { title: "Small", status: "done", cost: cost({ segments: [seg(9, { tokens: tok(10_000, 5, 20_000, 99_000_000) })], total: tok(10_000, 5, 20_000, 99_000_000) }) }),
      task("T-3", { title: "Unknown", status: "in_progress", cost: cost({ segments: [seg(8, { state: "unknown", tokens: none })], partial: true, unknown_segments: 1 }) }),
      task("T-4", { title: "Never picked", status: "todo", cost: cost() }),
      task("T-5", { title: "Partial", status: "done", cost: cost({ segments: [seg(7)], total: tok(7_000, 0, 3_000, 1), partial: true, unknown_segments: 1 }) }),
      task("T-6", { kind: "story", title: "A story", cost: cost({ total: tok(500_000, 10, 100_000, 1_000), partial: false }) }),
    ];
  }
  async function backlog(path = "/backlog", tasks = items()) {
    mockBackend({ tasks });
    const view = renderWithApp(<Backlog />, path);
    await screen.findByRole("treegrid");
    return view;
  }
  const headers = () => within(screen.getByRole("treegrid")).getAllByRole("columnheader").map((h) => h.textContent);
  const row = (title: string) => within(screen.getByRole("treegrid")).getAllByRole("row").find((r) => r.textContent?.includes(title))!;
  async function showColumn() {
    await userEvent.click(screen.getByRole("button", { name: /^Columns/ }));
    await userEvent.click(within(screen.getByRole("group", { name: /^Columns \d+ of 22$/ })).getByRole("checkbox", { name: "Tokens" }));
  }

  it("is off by default and offered by the chooser, which now has 22 columns", async () => {
    await backlog();
    expect(headers()).not.toContain("Tokens");
    await userEvent.click(screen.getByRole("button", { name: /^Columns/ }));
    const menu = screen.getByRole("group", { name: "Columns 11 of 22" });
    const box = within(menu).getByRole("checkbox", { name: "Tokens" });
    expect(box).not.toBeChecked();
    await userEvent.click(box);
    expect(box).toBeChecked();
    expect(headers().some((h) => h?.startsWith("Tokens"))).toBe(true);
  });

  it("shows output + cache writes + fresh input short, the exact breakdown in the title, n/a when unknown and the sum for a container", async () => {
    await backlog();
    await showColumn();
    // T-2: 10,000 + 20,000 + 5 = 30,005 -> 30.0K (the 99 M of cache reads are not in it)
    const small = within(row("Small")).getByTestId("tokens");
    expect(small).toHaveTextContent("30.0K");
    expect(small.getAttribute("title")).toContain("Output 10,000");
    expect(small.getAttribute("title")).toContain("Cache reads 99,000,000");
    // an unknown value is n/a with a text alternative, never 0
    const unknown = within(row("Unknown")).getByTestId("tokens");
    expect(unknown).toHaveTextContent("n/a");
    expect(unknown).toHaveTextContent("not available");
    expect(unknown.closest("td")).not.toHaveClass("max-md:hidden");
    expect(within(row("Never picked")).getByTestId("tokens")).toHaveTextContent("n/a");
    // a partial total is "at least"
    const partial = within(row("Partial")).getByTestId("tokens");
    expect(partial).toHaveTextContent("10.0K");
    expect(partial).toHaveTextContent(/at least/i);
    // a container shows the sum below it
    expect(within(row("A story")).getByTestId("tokens")).toHaveTextContent("600.0K");
  });

  it("opens the provider breakdown from a table token number", async () => {
    await backlog();
    await showColumn();
    const tokens = within(row("Small")).getByTestId("tokens");
    expect(tokens).toHaveTextContent("30.0K");

    await userEvent.hover(tokens);

    expect(screen.getByRole("tooltip")).toHaveTextContent("Claude");
    expect(screen.getByRole("tooltip")).toHaveTextContent("30.0K");
  });

  it("sorts by that total, empty last in both directions", async () => {
    // the column has to be visible for its sort to stay (hiding the sorted column clears the sort)
    localStorage.setItem("drtasks.backlog.columns", JSON.stringify({ visible: ["id", "kind", "title", "status", "points", "role", "agent", "holder", "priority", "tags", "tokens"] }));
    const view = await backlog("/backlog?sort=tokens&dir=desc&flat=1");
    const order = () => within(screen.getByRole("treegrid")).getAllByRole("row").slice(1).map((r) => (r.textContent ?? "").match(/Big|Small|Unknown|Never picked|Partial|A story/)?.[0]);
    // volumes: Big 3.9M-ish, A story 600K, Small 30K, Partial 10K; Unknown and Never picked are empty
    const desc = order();
    expect(desc.slice(0, 4)).toEqual(["Big", "A story", "Small", "Partial"]);
    expect(desc.slice(4).sort()).toEqual(["Never picked", "Unknown"]);
    view.unmount();
    await backlog("/backlog?sort=tokens&flat=1"); // ascending
    const asc = order();
    expect(asc.slice(0, 4)).toEqual(["Partial", "Small", "A story", "Big"].slice(0, 4));
    expect(asc.slice(4).sort()).toEqual(["Never picked", "Unknown"]);
  });
});

describe("points per million tokens in the header", () => {
  const overview = { projects: ["drtasks"], totals: { done_points: 8, total_points: 20, unpointed: 0 }, by_status: { done: 2 } };
  const done = (id: string, points: number, total: Tokens, over: Partial<Cost> = {}): Task =>
    task(id, { status: "done", points, cost: cost({ segments: [seg(Number(id.slice(2)))], total, ...over }) });

  it("shows the figure and the number of items it is based on", async () => {
    mockBackend({ overview, tasks: [done("T-1", 5, tok(1_000_000, 0, 500_000, 90_000_000)), done("T-2", 3, tok(500_000, 0, 0, 1)), done("T-3", 100, tok(1, 1, 1, 1), { partial: true, unknown_segments: 1 })] });
    renderWithApp(<AppHeader />);
    const fig = await screen.findByTestId("points-per-million");
    expect(fig).toHaveTextContent("4.0 points per million tokens");
    expect(fig).toHaveTextContent("2 items");
    expect(fig.getAttribute("title")).toMatch(/output \+ cache writes \+ fresh input/i);
  });

  it("says 'based on 1 item' in the singular", async () => {
    mockBackend({ overview, tasks: [done("T-1", 2, tok(1_000_000, 0, 0, 0))] });
    renderWithApp(<AppHeader />);
    expect(await screen.findByTestId("points-per-million")).toHaveTextContent("1 item");
    expect(screen.getByTestId("points-per-million")).not.toHaveTextContent("1 items");
  });

  it("is n/a, with a text alternative, when no item has complete data, and never NaN or Infinity", async () => {
    mockBackend({ overview, tasks: [done("T-1", 5, tok(0, 0, 0, 0)), task("T-2", { status: "done", points: 3 })] });
    renderWithApp(<AppHeader />);
    const fig = await screen.findByTestId("points-per-million");
    expect(fig).toHaveTextContent("n/a");
    expect(fig).toHaveTextContent("not available");
    expect(fig.textContent).not.toMatch(/NaN|Infinity/);
  });

  it("follows the selected project", async () => {
    mockBackend({ overview, tasks: [task("T-1", { project: "other", status: "done", points: 10, cost: cost({ segments: [seg(1)], total: tok(1_000_000, 0, 0, 0) }) }), task("T-2", { project: "drtasks", status: "done", points: 2, cost: cost({ segments: [seg(2)], total: tok(1_000_000, 0, 0, 0) }) })] });
    renderWithApp(<AppHeader />, "/backlog?project=drtasks");
    const fig = await screen.findByTestId("points-per-million");
    expect(fig).toHaveTextContent("2.0 points per million tokens");
  });

  it("shows nothing misleading while the items are loading", async () => {
    mockBackend({ overview, tasks: "pending" });
    renderWithApp(<AppHeader />);
    await screen.findByText(/points done/);
    expect(screen.queryByText(/NaN|Infinity/)).not.toBeInTheDocument();
    act(() => undefined);
  });
});
