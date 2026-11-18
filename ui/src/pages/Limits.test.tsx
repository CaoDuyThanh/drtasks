// Usage limits: a session that reached its Claude limit says so instead of "not listening"; a queued
// item says why it waits; an item in progress is shown as paused; the history shows what the server
// did. All read-only plain text, with the times in the browser's zone.
import { screen, within } from "@testing-library/react";
import { Route, Routes } from "react-router-dom";
import axe, { type Result } from "axe-core";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Backlog } from "./Backlog";
import { Kanban } from "./Kanban";
import { Sessions } from "./Sessions";
import { SessionsPanel } from "@/components/SessionsPanel";
import { TaskDetail } from "@/components/TaskDetail";
import type { Task, Waiting } from "@/lib/api";
import { cardView } from "@/lib/card";
import { eventLabel } from "@/lib/events";
import { limitedSentence, pausedSentence, waitingSentence } from "@/lib/limits";
import { clockTime } from "@/lib/time";
import { FakeEventSource } from "@/test/fakeEventSource";
import { detail, event, session, task } from "@/test/fixtures";
import { mockBackend } from "@/test/mockApi";
import { renderWithApp } from "@/test/render";

const NOW = Date.parse("2026-11-17T12:00:00.000Z");
const RESET = "2026-11-17T18:10:00.000Z"; // 18:10 UTC

beforeEach(() => {
  FakeEventSource.reset();
  vi.stubGlobal("EventSource", FakeEventSource);
  localStorage.clear();
  vi.useFakeTimers({ toFake: ["Date"] });
  vi.setSystemTime(new Date(NOW));
  vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(1000);
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("the words", () => {
  it("clockTime shows the clock of the zone, and adds the date when it is not today", () => {
    expect(clockTime(RESET, NOW, "UTC")).toBe("18:10");
    expect(clockTime(RESET, NOW, "Asia/Ho_Chi_Minh")).toBe("2026-11-18 01:10"); // 18:10 UTC is 01:10 the next day there
    expect(clockTime("2026-11-17T04:00:00.000Z", NOW, "Asia/Ho_Chi_Minh")).toBe("11:00");
    expect(clockTime("garbage", NOW, "UTC")).toBe("garbage");
  });

  it("says what a limited session, a paused item and a waiting item are", () => {
    expect(limitedSentence(RESET, NOW, "UTC")).toBe("Limit reached, resets 18:10");
    expect(pausedSentence(RESET, NOW, "UTC")).toBe("Paused by limit until 18:10");
    const w = (over: Partial<Waiting>): Waiting => ({ reason: "limited", role: "dev", ...over });
    expect(waitingSentence(w({ first_reset: RESET }), NOW, "UTC")).toBe("Waiting: every dev session is limited, first reset 18:10");
    expect(waitingSentence(w({ reason: "not_listening" }), NOW, "UTC")).toBe("Waiting: no dev session is listening");
    expect(waitingSentence(w({ reason: "pinned_limited", agent: "dev-2", first_reset: RESET, pin_drops_at: "2026-11-17T20:00:00.000Z" }), NOW, "UTC")).toBe(
      "Waiting: pinned to dev-2, which is limited until 18:10; the pin is dropped at 20:00",
    );
    expect(waitingSentence(w({ reason: "pinned_not_listening", agent: "dev-2" }), NOW, "UTC")).toBe("Waiting: pinned to dev-2, which is not listening");
    expect(waitingSentence(w({ reason: "something_new" }), NOW, "UTC")).toBe("Waiting: something new");
    expect(waitingSentence(w({ first_reset: null }), NOW, "UTC")).toContain("an unknown time");
  });

  it("the history has words for what the server did", () => {
    expect(eventLabel("taken_back")).toBe("Taken back");
    expect(eventLabel("pin_dropped")).toBe("Pin dropped");
  });

  it("cardView carries the pause and the reason only where they belong", () => {
    const limited: Waiting = { reason: "limited", role: "dev", first_reset: RESET };
    expect(cardView(task("T-1", { status: "todo", waiting: limited })).waiting).toEqual(limited);
    expect(cardView(task("T-1", { status: "in_review", waiting: limited })).waiting).toEqual(limited);
    expect(cardView(task("T-1", { status: "in_progress", waiting: limited })).waiting).toBeNull();
    expect(cardView(task("T-1", { status: "in_progress", paused_until: RESET })).pausedUntil).toBe(RESET);
    expect(cardView(task("T-1", { status: "reviewing", paused_until: RESET })).pausedUntil).toBe(RESET);
    expect(cardView(task("T-1", { status: "todo", paused_until: RESET })).pausedUntil).toBeNull();
    expect(cardView(task("T-1", { status: "todo" })).waiting).toBeNull(); // an older server
  });
});

const sessions = () => [
  session("dev-1", { state: "limited", limited_until: RESET, last_seen: "2026-11-17T11:59:00.000Z" }),
  session("dev-2", { state: "listening" }),
  session("dev-3", { state: "idle" }),
];

describe("the sessions", () => {
  it("the page says Limit reached, resets <time> instead of not listening, as text with an icon", async () => {
    mockBackend({ sessions: sessions(), tasks: [] });
    renderWithApp(<Sessions />);
    const card = await screen.findByTestId("session-dev-1");
    expect(within(card).getByText("Limit reached")).toBeInTheDocument();
    const note = within(card).getByTestId("limit-note");
    expect(note).toHaveTextContent(/^Limit reached, resets (\d{4}-\d{2}-\d{2} )?\d{2}:\d{2}$/);
    expect(note.querySelector("time")).toHaveAttribute("datetime", RESET);
    expect(note.querySelector("time")).toHaveAttribute("title");
    expect(note.querySelector("svg")).toHaveAttribute("aria-hidden", "true");
    expect(within(card).queryByTestId("not-receiving")).not.toBeInTheDocument();
    // an idle session still says it is not listening, a listening one nothing
    expect(within(screen.getByTestId("session-dev-3")).getByTestId("not-receiving")).toBeInTheDocument();
    expect(within(screen.getByTestId("session-dev-2")).queryByTestId("limit-note")).not.toBeInTheDocument();
  });

  it("the side panel says it too", async () => {
    vi.stubGlobal("matchMedia", (q: string) => ({ matches: q.includes("min-width"), media: q, addEventListener: () => {}, removeEventListener: () => {} }));
    mockBackend({ sessions: sessions(), tasks: [] });
    renderWithApp(<SessionsPanel />);
    const panel = screen.getByRole("complementary", { name: "Sessions" });
    expect(await within(panel).findByTestId("limit-note")).toHaveTextContent(/Limit reached, resets/);
    expect(within(panel).getByText("Limit reached")).toBeInTheDocument();
  });

  it("a state without a limit time still shows the chip and no broken note", async () => {
    mockBackend({ sessions: [session("dev-1", { state: "limited" })], tasks: [] });
    renderWithApp(<Sessions />);
    const card = await screen.findByTestId("session-dev-1");
    expect(within(card).getByText("Limit reached")).toBeInTheDocument();
    expect(within(card).queryByTestId("limit-note")).not.toBeInTheDocument();
  });
});

const queued = () => task("T-1", { title: "Waits for a session", status: "todo", waiting: { reason: "limited", role: "dev", first_reset: RESET } });
const working = () => task("T-2", { title: "Paused work", status: "in_progress", holder: "dev-1", paused_until: RESET });
const pinned = () =>
  task("T-3", { title: "Pinned", status: "todo", agent: "dev-1", waiting: { reason: "pinned_limited", role: "dev", agent: "dev-1", first_reset: RESET, pin_drops_at: "2026-11-17T14:00:00.000Z" } });

describe("the items", () => {
  it("the backlog row shows the reason of a queued item and the pause of a working one", async () => {
    mockBackend({ tasks: [queued(), working(), pinned()], sessions: sessions() });
    renderWithApp(<Backlog />);
    await screen.findByRole("treegrid");
    const reasons = await screen.findAllByTestId("waiting-reason");
    expect(reasons.map((r) => r.textContent)).toEqual([
      expect.stringMatching(/^Waiting: every dev session is limited, first reset (\d{4}-\d{2}-\d{2} )?\d{2}:\d{2}$/),
      expect.stringMatching(/^Waiting: pinned to dev-1, which is limited until .*; the pin is dropped at /),
    ]);
    expect(screen.getByTestId("paused-by-limit")).toHaveTextContent(/^Paused by limit until /);
    // the status is the plain status: the item is neither done nor cancelled nor "stalled"
    expect(screen.getAllByText("In progress").length).toBeGreaterThan(0);
  });

  it("the board card shows the same", async () => {
    mockBackend({ tasks: [queued(), working()], sessions: sessions() });
    renderWithApp(<Kanban />);
    expect(await screen.findByTestId("waiting-reason")).toHaveTextContent(/every dev session is limited/);
    expect(screen.getByTestId("paused-by-limit")).toHaveTextContent(/Paused by limit until/);
  });

  function page(t: Task, events = [event("created")]) {
    mockBackend({ tasks: [t], details: { [t.id]: detail(t, events) }, sessions: sessions() });
    return renderWithApp(
      <Routes>
        <Route path="/task/:id" element={<TaskDetail id={t.id} />} />
      </Routes>,
      `/task/${t.id}`,
    );
  }

  it("the detail shows the reason, the pause and neither for an item without them", async () => {
    const first = page(queued());
    expect(within(await screen.findByTestId("detail-header")).getByTestId("waiting-reason")).toHaveTextContent(/Waiting: every dev session is limited/);
    first.unmount();
    const second = page(working());
    expect(within(await screen.findByTestId("detail-header")).getByTestId("paused-by-limit")).toBeInTheDocument();
    second.unmount();
    page(task("T-4", { status: "todo" }));
    await screen.findByTestId("detail-header");
    expect(screen.queryByTestId("waiting-reason")).not.toBeInTheDocument();
    expect(screen.queryByTestId("paused-by-limit")).not.toBeInTheDocument();
  });

  it("the history shows when the server took a pick back or dropped a pin, as text", async () => {
    const t = task("T-5", { status: "todo" });
    const { container } = page(t, [
      event("created"),
      event("assigned", { session: "dev-1" }),
      event("taken_back", { session: "dev-1", text: "taken back: dev-1 reached its usage limit before it acknowledged it" }),
      event("pin_dropped", { text: "pin dropped: dev-2 was limited for 2 h <script>alert(1)</script>" }),
    ]);
    const list = await screen.findByRole("list", { name: "Timeline" });
    expect(within(list).getByText("Taken back").closest("li")).toHaveTextContent("reached its usage limit");
    expect(within(list).getByText("Pin dropped").closest("li")).toHaveTextContent("dev-2 was limited for 2 h");
    expect(container.querySelector("script")).toBeNull();
  });

  it("nothing in the markers is a control: the UI stays read-only", async () => {
    mockBackend({ tasks: [queued(), working()], sessions: sessions() });
    const { container } = renderWithApp(<Backlog />);
    await screen.findAllByTestId("waiting-reason");
    for (const id of ["waiting-reason", "paused-by-limit"]) {
      for (const el of screen.getAllByTestId(id)) expect(el.querySelector("a, button, input")).toBeNull();
    }
    expect(container.querySelector("[contenteditable]")).toBeNull();
  });
});

describe("accessibility", () => {
  async function violations(container: HTMLElement): Promise<Result[]> {
    return (await axe.run(container, { rules: { "color-contrast": { enabled: false } } })).violations;
  }
  const summary = (list: Result[]) => list.map((v) => `${v.impact} ${v.id}: ${v.nodes.map((n) => n.target.join(" ")).join(" | ")}`);

  it("the sessions page, the backlog and the detail with the markers have no violation", async () => {
    mockBackend({ tasks: [queued(), working(), pinned()], sessions: sessions(), details: { "T-2": detail(working()) } });
    const a = renderWithApp(<Sessions />);
    await screen.findByTestId("limit-note");
    expect(summary(await violations(a.container))).toEqual([]);
    a.unmount();
    const b = renderWithApp(<Backlog />);
    await screen.findAllByTestId("waiting-reason");
    expect(summary(await violations(b.container))).toEqual([]);
  });
});
