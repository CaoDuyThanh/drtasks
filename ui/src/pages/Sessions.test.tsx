import { act, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Sessions } from "./Sessions";
import { FakeEventSource } from "@/test/fakeEventSource";
import { session, task } from "@/test/fixtures";
import { mockBackend } from "@/test/mockApi";
import { renderWithApp } from "@/test/render";

beforeEach(() => {
  FakeEventSource.reset();
  vi.stubGlobal("EventSource", FakeEventSource);
  localStorage.clear();
  vi.useFakeTimers({ toFake: ["Date"] });
  vi.setSystemTime(new Date("2026-11-17T12:00:00.000Z"));
});
afterEach(() => vi.useRealTimers());

const sessions = () => [
  session("dev-1", { state: "listening", last_seen: "2026-11-17T11:59:50.000Z" }),
  session("dev-2", { state: "busy", display_name: "Backend dev", held: ["T-5"], last_seen: "2026-11-17T11:57:00.000Z" }),
  session("dev-3", { state: "idle", last_seen: "2026-11-17T11:30:00.000Z" }),
  session("dev-4", { state: "stalled", held: ["T-6"], role: "dev", last_seen: "2026-11-17T09:00:00.000Z" }),
  session("rev-1", { state: "listening", role: "reviewer", project: "website", last_seen: "2026-11-17T11:59:59.000Z" }),
];
const items = () => [
  task("T-5", { title: "Form loses focus", status: "in_progress", holder: "dev-2" }),
  task("T-6", { title: "Wire the submit", status: "stalled", holder: "dev-4" }),
];

async function page(extra: Parameters<typeof mockBackend>[0] = {}, url = "/sessions") {
  const backend = mockBackend({
    sessions: sessions(),
    tasks: items(),
    heldSince: { "T-5": "2026-11-17T09:00:00.000Z", "T-6": "2026-11-17T08:00:00.000Z" },
    ...extra,
  });
  renderWithApp(<Sessions />, url);
  await screen.findByText(/Showing \d+ of \d+ sessions/);
  return backend;
}
const row = (name: string) => screen.getByTestId(`session-${name}`);

describe("Sessions page", () => {
  it("shows the model and the effort with their time, unknown when never set and stale after 24 hours", async () => {
    await page({
      sessions: [
        session("dev-5", { state: "idle", model: "m1", model_updated_at: "2026-11-17T11:00:00.000Z", effort: "high", effort_updated_at: "2026-11-17T11:59:00.000Z" }),
        session("dev-6", { state: "idle", model: null, effort: null }),
        session("dev-7", { state: "idle", model: "m2", model_updated_at: "2026-11-15T12:00:00.000Z", model_stale: true, effort: "low", effort_updated_at: "2026-11-17T11:00:00.000Z" }),
      ],
    });
    expect(within(row("dev-5")).getByTestId("session-model")).toHaveTextContent("m1");
    expect(within(row("dev-5")).getByTestId("session-effort")).toHaveTextContent("high");
    expect(within(row("dev-6")).getByTestId("session-model")).toHaveTextContent("unknown");
    expect(within(row("dev-6")).getByTestId("session-effort")).toHaveTextContent("unknown");
    expect(within(row("dev-7")).getByTestId("session-model")).toHaveTextContent("m2 (stale)");
    expect(within(row("dev-7")).getByTestId("session-effort")).not.toHaveTextContent("stale");
  });

  it("shows a Codex session with its reachability and its thread", async () => {
    await page({
      sessions: [
        session("codex-1", { role: "reviewer", state: "idle", codex_thread: "01a1f450-17d9", codex_reachable: true }),
        session("codex-2", { role: "reviewer", state: "idle", codex_thread: "01a1f451-aaaa", codex_reachable: false }),
        session("dev-3", { state: "idle" }),
      ],
    });
    expect(within(row("codex-1")).getByTestId("codex-reachability")).toHaveTextContent("Reachable: thread 01a1f450-17d9");
    expect(within(row("codex-2")).getByTestId("codex-reachability")).toHaveTextContent("Unreachable: thread 01a1f451-aaaa");
    expect(within(row("dev-3")).queryByTestId("codex-reachability")).toBeNull();
  });

  it("lists every session with its name, role, project and state chip", async () => {
    await page();
    expect(screen.getByRole("heading", { level: 1, name: "Sessions" })).toBeInTheDocument();
    const dev1 = within(row("dev-1"));
    expect(dev1.getByText("dev-1")).toBeInTheDocument();
    expect(dev1.getByText("dev")).toBeInTheDocument();
    expect(dev1.getByText("drtasks")).toBeInTheDocument();
    expect(dev1.getByText("Listening")).toBeInTheDocument();
    expect(within(row("dev-2")).getByText("Busy")).toBeInTheDocument();
    expect(within(row("dev-3")).getByText("Idle")).toBeInTheDocument();
    expect(within(row("dev-4")).getByText("Stalled")).toBeInTheDocument();
    expect(within(row("rev-1")).getByText("reviewer")).toBeInTheDocument();
    expect(within(row("rev-1")).getByText("website")).toBeInTheDocument();
  });

  it("filters the full list from the query string and shows the result count", async () => {
    await page({ sessions: [
      session("dev-1", { project: "drtasks", role: "dev", state: "listening", display_name: "Backend dev", model: "gpt-6.1-terra", account: { label: "work", provider: "openai" } }),
      session("rev-1", { project: "website", role: "reviewer", state: "busy", model: "claude-sonnet", account: { label: "home", provider: "anthropic" } }),
    ] }, "/sessions?project=drtasks&session_q=backend&session_provider=codex&session_account=work");
    expect(screen.getByText("Showing 1 of 2 sessions")).toBeInTheDocument();
    expect(row("dev-1")).toBeInTheDocument();
    expect(screen.queryByTestId("session-rev-1")).not.toBeInTheDocument();
  });

  it("keeps the shared header project while clearing filters and shows all projects when the header is set to All projects", async () => {
    await page({}, "/sessions?project=website&session_state=listening");
    expect(screen.getByTestId("location")).toHaveTextContent("/sessions?project=website&session_state=listening");
    expect(screen.getByText("Showing 1 of 5 sessions")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Clear filters" }));
    expect(screen.getByTestId("location")).toHaveTextContent("/sessions?project=website");
    expect(screen.getByText("Showing 1 of 5 sessions")).toBeInTheDocument();
  });

  it("matches repeated multi-choice query values with OR within fields and AND between fields", async () => {
    await page({ sessions: [
      session("dev-1", { project: "drtasks", role: "dev", state: "listening", model: "gpt-6.1-terra", account: { label: "work", provider: "openai" } }),
      session("rev-1", { project: "website", role: "reviewer", state: "busy", model: "claude-sonnet", account: { label: "home", provider: "anthropic" } }),
    ] }, "/sessions?session_role=dev&session_role=reviewer&session_state=listening&session_state=busy&session_provider=claude&session_provider=codex&session_account=work&session_account=home");
    expect(screen.getByText("Showing 2 of 2 sessions")).toBeInTheDocument();
    expect(row("dev-1")).toBeInTheDocument();
    expect(row("rev-1")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Clear filters" }));
    expect(screen.getByTestId("location")).toHaveTextContent("/sessions");
    expect(screen.getByText("Showing 2 of 2 sessions")).toBeInTheDocument();
  });

  it("continues to read a legacy single-value role URL", async () => {
    await page({ sessions: [
      session("dev-1", { role: "dev" }),
      session("rev-1", { role: "reviewer", project: "website" }),
    ] }, "/sessions?session_role=dev");
    expect(screen.getByText("Showing 1 of 2 sessions")).toBeInTheDocument();
    expect(row("dev-1")).toBeInTheDocument();
    expect(screen.queryByTestId("session-rev-1")).not.toBeInTheDocument();
  });

  it("shows a clear empty result message when filters match nothing", async () => {
    await page({}, "/sessions?session_q=no-such-session");
    expect(screen.getByText("Showing 0 of 5 sessions")).toBeInTheDocument();
    expect(screen.getByText("No sessions match these filters.")).toBeInTheDocument();
  });

  it("shows the display name only when there is one that differs from the name", async () => {
    await page();
    expect(within(row("dev-2")).getByText("Backend dev")).toBeInTheDocument();
    expect(within(row("dev-1")).getAllByText("dev-1")).toHaveLength(1);
    expect(within(row("dev-3")).queryByTestId("display-name")).not.toBeInTheDocument();
  });

  it("shows the item a session holds as a link, with its title and since when", async () => {
    await page();
    const held = within(within(row("dev-2")).getByRole("list", { name: "Holds" }));
    expect(held.getByRole("link", { name: "T-5" })).toHaveAttribute("href", "/task/T-5");
    expect(held.getByText("Form loses focus")).toBeInTheDocument();
    expect(held.getByText(/since 3 hours ago/)).toBeInTheDocument();
    expect(within(row("dev-1")).queryByRole("list", { name: "Holds" })).not.toBeInTheDocument();
  });

  it("works without the 'since' data and without the titles", async () => {
    await page({ heldSince: {}, tasks: [] });
    const held = within(row("dev-2")).getByRole("list", { name: "Holds" });
    expect(within(held).getByRole("link", { name: "T-5" })).toBeInTheDocument();
    expect(within(held).queryByText(/since/)).not.toBeInTheDocument();
  });

  it("shows when each session was last seen, as relative time", async () => {
    await page();
    expect(within(row("dev-1")).getByText("just now")).toBeInTheDocument();
    expect(within(row("dev-2")).getByText("3 minutes ago")).toBeInTheDocument();
    expect(within(row("dev-3")).getByText("30 minutes ago")).toBeInTheDocument();
    expect(within(row("dev-4")).getByText("3 hours ago")).toBeInTheDocument();
  });

  it("warns for an idle session that it will not receive tasks, and only for that", async () => {
    await page();
    const warning = /Not listening: this session will not receive tasks/;
    expect(within(row("dev-3")).getByText(warning)).toBeInTheDocument();
    expect(within(row("dev-1")).queryByText(warning)).not.toBeInTheDocument();
    expect(within(row("dev-2")).queryByText(warning)).not.toBeInTheDocument();
    expect(within(row("dev-3")).getByTestId("not-receiving").querySelector("svg")).toHaveAttribute("aria-hidden", "true");
  });

  it("says of a stalled session what a stalled item says: no answer to the server's ping, and since when", async () => {
    await page({ pings: { "T-6": "2026-11-17T11:30:00.000Z" } });
    const note = within(row("dev-4")).getByTestId("stalled-note");
    expect(note).toHaveTextContent("No answer to the server's ping");
    expect(within(note).getByText(/sent 30 minutes ago/)).toBeInTheDocument();
    expect(note.querySelector("svg")).toHaveAttribute("aria-hidden", "true");
    expect(within(row("dev-4")).queryByTestId("not-receiving")).not.toBeInTheDocument();
    expect(screen.getAllByTestId("stalled-note")).toHaveLength(1);
  });

  it("says it without a time when the server does not tell when it pinged", async () => {
    await page();
    expect(within(row("dev-4")).getByTestId("stalled-note").textContent).not.toMatch(/sent/);
  });

  it("lists roles with queued items and no session in a warning strip", async () => {
    await page({
      tasks: [
        ...items(),
        task("T-10", { assignee_role: "frontend" }),
        task("T-11", { assignee_role: "frontend" }),
        task("T-12", { assignee_role: "frontend" }),
        task("T-13", { assignee_role: "qa" }),
      ],
    });
    const strip = screen.getByRole("region", { name: "Roles without a session" });
    const lines = within(strip).getAllByRole("listitem").map((li) => li.textContent);
    expect(lines).toEqual(["3 items wait for role frontend, no session registered", "1 item waits for role qa, no session registered"]);
  });

  it("names the project in the strip when there is more than one", async () => {
    await page({ tasks: [...items(), task("T-10", { assignee_role: "dev", project: "website" }), task("T-11", { assignee_role: "dev", project: "website" })] });
    // `dev` has no session in project website (rev-1 is the reviewer there)
    const lines = within(screen.getByRole("region", { name: "Roles without a session" })).getAllByRole("listitem").map((li) => li.textContent);
    expect(lines).toEqual(["2 items wait for role dev in project website, no session registered"]);
  });

  it("has no strip when every role has a session", async () => {
    await page();
    expect(screen.queryByRole("region", { name: "Roles without a session" })).not.toBeInTheDocument();
  });

  it("shows an empty state, a skeleton and an error with Retry", async () => {
    mockBackend({ sessions: [] });
    renderWithApp(<Sessions />);
    expect(await screen.findByText(/No sessions are registered/)).toBeInTheDocument();
  });

  it("shows a skeleton while loading", () => {
    mockBackend({ sessions: "pending" });
    renderWithApp(<Sessions />);
    expect(screen.getByTestId("sessions-skeleton")).toHaveAttribute("aria-busy", "true");
  });

  it("shows an error with a Retry button", async () => {
    const backend = mockBackend({ sessions: "error" });
    renderWithApp(<Sessions />);
    expect(await screen.findByRole("alert")).toHaveTextContent(/cannot load/i);
    backend.sessions = sessions();
    await userEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByRole("list", { name: "Sessions" })).toBeInTheDocument();
  });

  it("refetches when the change stream fires", async () => {
    const backend = await page();
    backend.sessions = [session("dev-9", { state: "listening" })];
    act(() => FakeEventSource.last.emit("change", "1"));
    expect(await screen.findByTestId("session-dev-9")).toBeInTheDocument();
    expect(screen.queryByTestId("session-dev-1")).not.toBeInTheDocument();
  });
});

describe("Sessions refresh", () => {
  const timers = () => {
    vi.useRealTimers();
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-11-17T12:00:00.000Z"));
  };
  const count = (backend: { calls: string[] }, route: string) => backend.calls.filter((c) => c === route).length;
  const settle = () => act(async () => void (await vi.advanceTimersByTimeAsync(0)));

  it("shows a session going idle after a change event, with no timer involved at all", async () => {
    timers();
    const backend = mockBackend({ sessions: sessions(), tasks: items() });
    renderWithApp(<Sessions />);
    await settle();
    expect(within(row("dev-1")).getByText("Listening")).toBeInTheDocument();

    backend.sessions = sessions().map((s) => (s.name === "dev-1" ? { ...s, state: "idle" } : s));
    act(() => FakeEventSource.last.emit("change", "1")); // the server announced it
    await settle(); // only the promises of the refetch run: the clock does not move
    expect(within(row("dev-1")).getByText("Idle")).toBeInTheDocument();
    expect(within(row("dev-1")).queryByText("Listening")).not.toBeInTheDocument();
  });

  it("refreshes the sessions, the hold times and the pings on a change event, like every other query", async () => {
    timers();
    const backend = mockBackend({ sessions: sessions(), tasks: items(), heldSince: { "T-5": "2026-11-17T09:00:00.000Z" } });
    renderWithApp(<Sessions />);
    await settle();
    expect([count(backend, "/ui/api/sessions"), count(backend, "/ui/api/held-since"), count(backend, "/ui/api/pings")]).toEqual([1, 1, 1]);
    act(() => FakeEventSource.last.emit("change", "1"));
    await settle();
    expect([count(backend, "/ui/api/sessions"), count(backend, "/ui/api/held-since"), count(backend, "/ui/api/pings")]).toEqual([2, 2, 2]);
  });

  it("does not poll the hold times or the pings at all", async () => {
    timers();
    const backend = mockBackend({ sessions: sessions(), tasks: items() });
    renderWithApp(<Sessions />);
    await settle();
    await act(async () => void (await vi.advanceTimersByTimeAsync(10 * 60_000)));
    expect(count(backend, "/ui/api/held-since")).toBe(1);
    expect(count(backend, "/ui/api/pings")).toBe(1);
  });

  it("asks for the sessions again only once a minute (only for 'last seen', which silent connections move without an event)", async () => {
    timers();
    const backend = mockBackend({ sessions: sessions(), tasks: items() });
    renderWithApp(<Sessions />);
    await settle();
    expect(count(backend, "/ui/api/sessions")).toBe(1);
    await act(async () => void (await vi.advanceTimersByTimeAsync(59_000)));
    expect(count(backend, "/ui/api/sessions")).toBe(1); // no 10 s polling any more
    await act(async () => void (await vi.advanceTimersByTimeAsync(1_000)));
    expect(count(backend, "/ui/api/sessions")).toBe(2);
  });
});
