import { act, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AppRoutes } from "@/App";
import { Dashboard } from "./Dashboard";
import { dashboard } from "@/test/fixtures";
import { FakeEventSource } from "@/test/fakeEventSource";
import { mockBackend } from "@/test/mockApi";
import { renderWithApp } from "@/test/render";
import type { Account, DashboardData } from "@/lib/api";

beforeEach(() => {
  FakeEventSource.reset();
  vi.stubGlobal("EventSource", FakeEventSource);
  localStorage.clear();
  vi.useFakeTimers({ toFake: ["Date"] });
  vi.setSystemTime(new Date("2026-11-17T12:00:00.000Z"));
});
afterEach(() => vi.useRealTimers());

/** A dashboard with something in every section. */
function busy(over: Partial<DashboardData> = {}): DashboardData {
  return dashboard({
    status_counts: { backlog: 1, todo: 0, blocked: 1, in_progress: 4, in_review: 2, done: 8 },
    attention: {
      reviews_waiting: [{ id: "T-3", title: "Sign in form", reason: "no_reviewer_connected", role: "reviewer", since: "2026-11-17T11:48:00.000Z", age_secs: 720 }],
      blocked: [{ id: "T-4", title: "Build the form", blocked_by: ["T-2"] }],
      stalled: [{ id: "T-1", title: "Platform work", holder: "dev-1", holder_seen_at: "2026-11-17T10:00:00.000Z", age_secs: 7200 }],
      limited: [{ id: "T-7", title: "Add the button", reason: "limited", agent: null, until: "2026-11-17T15:00:00.000Z" }],
    },
    agents: [
      { name: "dev-1", display_name: "Backend dev", role: "dev", project: "drtasks", state: "stalled", connected: true, limited_until: null, holds: [{ id: "T-1", title: "Platform work", status: "stalled" }] },
      { name: "dev-2", display_name: "dev-2", role: "dev", project: "drtasks", state: "busy", connected: true, limited_until: null, model: "gpt-6.1-terra", holds: [{ id: "T-5", title: "Form loses focus", status: "in_progress" }] },
      { name: "dev-3", display_name: "dev-3", role: "dev", project: "drtasks", state: "limited", connected: false, limited_until: "2026-11-17T15:00:00.000Z", holds: [] },
      { name: "rev-1", display_name: "rev-1", role: "reviewer", project: "drtasks", state: "offline", connected: false, limited_until: null, holds: [] },
    ],
    activity: [
      { at: "2026-11-17T11:59:00.000Z", task: "T-5", title: "Form loses focus", kind: "started", session: "dev-2", text: null },
      { at: "2026-11-17T11:50:00.000Z", task: "T-3", title: "Sign in form", kind: "completed", session: "dev-1", text: "Built the form.\n\nTests pass." },
    ],
    ...over,
  });
}

async function page(data: DashboardData | "error" | "pending" = busy(), url = "/dashboard") {
  const backend = mockBackend({ dashboard: data });
  renderWithApp(<Dashboard />, url);
  if (typeof data === "object") await screen.findByRole("list", { name: "Work items by status" });
  return backend;
}

describe("Dashboard page", () => {
  it("has the four sections, each with a heading", async () => {
    await page();
    expect(screen.getByRole("heading", { level: 1, name: "Dashboard" })).toBeInTheDocument();
    expect(screen.getByRole("heading", { level: 2, name: "Work by status" })).toBeInTheDocument();
    expect(screen.getByRole("heading", { level: 2, name: "Needs attention (4)" })).toBeInTheDocument();
    expect(screen.getByRole("heading", { level: 2, name: "Agents" })).toBeInTheDocument();
    expect(screen.getByRole("heading", { level: 2, name: "Recent activity" })).toBeInTheDocument();
  });

  it("shows every counted status with its count as text, and nothing for cancelled work", async () => {
    await page();
    const list = screen.getByRole("list", { name: "Work items by status" });
    const rows = within(list).getAllByRole("listitem");
    expect(rows).toHaveLength(6);
    expect(within(list).getByRole("link", { name: /In progress\s*4/ })).toBeInTheDocument();
    expect(within(list).getByRole("link", { name: /Done\s*8/ })).toBeInTheDocument();
    expect(within(list).getByRole("link", { name: /Blocked\s*1/ })).toBeInTheDocument();
    expect(screen.queryByText(/Cancelled/)).not.toBeInTheDocument();
  });

  it("links a status to the backlog filtered by it, in the same project", async () => {
    await page(busy(), "/dashboard?project=drtasks");
    await screen.findByRole("list", { name: "Work items by status" });
    expect(screen.getByRole("link", { name: /In review\s*2/ })).toHaveAttribute("href", "/backlog?project=drtasks&status=in_review");
  });

  it("lists what needs attention with its reason and age, as text", async () => {
    await page();
    const attention = screen.getByRole("heading", { level: 2, name: /Needs attention/ }).closest("section")!;
    const review = within(attention).getByText(/no reviewer connected/).closest("li")!;
    expect(review).toHaveTextContent("T-3");
    expect(review).toHaveTextContent("Sign in form");
    expect(review).toHaveTextContent("for 12 minutes");
    expect(within(attention).getByText(/waits for T-2/)).toBeInTheDocument();
    expect(within(attention).getByText(/held by dev-1/)).toBeInTheDocument();
    expect(within(attention).getByText(/every session that could take it has reached its usage limit/)).toBeInTheDocument();
    expect(within(attention).getByRole("heading", { level: 3, name: /Stalled/ })).toBeInTheDocument();
  });

  it("says so when nothing needs attention", async () => {
    await page(dashboard());
    expect(await screen.findByText("Nothing needs attention right now.")).toBeInTheDocument();
    expect(screen.getByRole("heading", { level: 2, name: "Needs attention (0)" })).toBeInTheDocument();
  });

  it("shows each agent with its state as text, what it holds, and its project when all projects are shown", async () => {
    await page();
    const agents = screen.getByRole("list", { name: "Agents" });
    const dev2 = within(agents).getByTestId("agent-dev-2");
    expect(dev2).toHaveTextContent("dev-2");
    expect(within(dev2).getByText("Busy")).toBeInTheDocument();
    expect(within(dev2).getByRole("link", { name: "T-5" })).toHaveAttribute("href", "/task/T-5");
    expect(within(agents).getByTestId("agent-dev-1")).toHaveTextContent("Backend dev");
    expect(within(agents).getByTestId("agent-dev-3")).toHaveTextContent("Limit reached");
    expect(within(agents).getByTestId("agent-rev-1")).toHaveTextContent("Offline");
    expect(within(agents).getByTestId("agent-rev-1")).toHaveTextContent("Holds nothing.");
    expect(within(dev2).getByText("drtasks")).toBeInTheDocument();
    expect(within(dev2).getByTestId("provider-logo")).toHaveAttribute("data-logo", "codex");
    expect(within(agents).getByTestId("agent-rev-1").querySelector('[data-logo="unknown"]')).toBeInTheDocument();
  });

  it("shows the recent events newest first, with the item, the kind, the session and the first line of the text", async () => {
    await page();
    const activity = screen.getByRole("list", { name: "Recent activity" });
    const items = within(activity).getAllByRole("listitem");
    expect(items).toHaveLength(2);
    expect(items[0]).toHaveTextContent("T-5");
    expect(items[0]).toHaveTextContent("started by dev-2");
    expect(items[1]).toHaveTextContent("Built the form.");
    expect(items[1]).not.toHaveTextContent("Tests pass.");
    expect(items[1].querySelector("time")).toHaveAttribute("datetime", "2026-11-17T11:50:00.000Z");
  });

  it("asks the server for the project in the address, and says which project it shows", async () => {
    const backend = await page(busy(), "/dashboard?project=website");
    await screen.findByRole("heading", { level: 1, name: "Dashboard" });
    expect(screen.getByText("Project website")).toBeInTheDocument();
    expect(backend.calls).toContain("/ui/api/dashboard?project=website&days=7");
  });

  it("the range buttons of the tokens graph change the address and ask the server for that range", async () => {
    const backend = await page(busy(), "/dashboard");
    await screen.findByRole("heading", { level: 1, name: "Dashboard" });
    expect(screen.getByRole("button", { name: "7 days" })).toHaveAttribute("aria-pressed", "true");
    await userEvent.click(screen.getByRole("button", { name: "30 days" }));
    expect(await screen.findByRole("button", { name: "30 days" })).toHaveAttribute("aria-pressed", "true");
    expect(backend.calls).toContain("/ui/api/dashboard?days=30");
  });

  it("shows the sections of a project with nothing in it as empty, not as an error", async () => {
    await page(dashboard({ project: "empty" }), "/dashboard?project=empty");
    expect(await screen.findByText("Nothing needs attention right now.")).toBeInTheDocument();
    expect(screen.getByText("No session is registered in this project.")).toBeInTheDocument();
    expect(screen.getByText("Nothing has happened yet.")).toBeInTheDocument();
  });

  it("shows a skeleton while loading, and a message with a retry when it cannot load", async () => {
    await page("pending");
    expect(screen.getByRole("group", { name: "Loading the dashboard" })).toBeInTheDocument();
  });

  it("retries after an error", async () => {
    const backend = await page("error");
    expect(await screen.findByText("Cannot load the data.")).toBeInTheDocument();
    backend.dashboard = busy();
    await userEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByRole("heading", { level: 2, name: "Work by status" })).toBeInTheDocument();
  });

  it("refetches and shows the new figures when the change stream fires", async () => {
    const backend = await page(busy());
    expect(await screen.findByRole("link", { name: /In progress\s*4/ })).toBeInTheDocument();
    backend.dashboard = busy({ status_counts: { backlog: 0, todo: 0, blocked: 0, in_progress: 5, in_review: 0, done: 8 } });
    act(() => FakeEventSource.last.emit("change", "2"));
    expect(await screen.findByRole("link", { name: /In progress\s*5/ })).toBeInTheDocument();
  });
});

describe("Dashboard project filter", () => {
  it("changes every section when the project is picked in the header, and the address follows", async () => {
    const backend = mockBackend({
      overview: { projects: ["drtasks", "website"], totals: { done_points: 0, total_points: 0, unpointed: 0 }, by_status: {} },
      dashboard: (project) =>
        project === "website"
          ? dashboard({ project: "website", status_counts: { backlog: 0, todo: 0, blocked: 0, in_progress: 0, in_review: 0, done: 3 } })
          : busy(),
    });
    renderWithApp(<AppRoutes />, "/dashboard");
    expect(await screen.findByRole("link", { name: /In progress\s*4/ })).toBeInTheDocument();
    expect(within(screen.getByRole("main")).getByText("All projects")).toBeInTheDocument();

    await userEvent.selectOptions(screen.getByLabelText("Project"), "website");
    expect(await screen.findByRole("link", { name: /Done\s*3/ })).toBeInTheDocument();
    expect(screen.getByText("Project website")).toBeInTheDocument();
    expect(screen.getByTestId("location")).toHaveTextContent("/?project=website");
    expect(backend.calls).toContain("/ui/api/dashboard?project=website&days=7");
  });
});

describe("Dashboard quota", () => {
  it("has a Quota section, and lists an account at or above its warning percent under Needs attention", async () => {
    const account: Account = {
      label: "home",
      provider: "anthropic",
      sessions: 2,
      warn_percent: 90,
      windows: [
        { window: "5h", used_percent: 94, resets_at: "2026-11-17T14:10:00.000Z", updated_at: "2026-11-17T11:58:00.000Z", source: "claude_statusline", state: "fresh", age_secs: 120 },
        { window: "weekly", used_percent: 40, resets_at: null, updated_at: "2026-11-17T11:58:00.000Z", source: "api", state: "fresh", age_secs: 120 },
      ],
    };
    mockBackend({ dashboard: busy(), accounts: [account] });
    renderWithApp(<Dashboard />, "/dashboard");

    const quota = await screen.findByRole("region", { name: "Quota" });
    expect(within(quota).getByTestId("quota-home")).toHaveTextContent("anthropic · home");
    expect(within(quota).getByTestId("window-5h")).toHaveTextContent("94% used");
    expect(within(quota).getByTestId("window-weekly")).toHaveTextContent("40% used");

    const attention = screen.getByRole("region", { name: /Needs attention/ });
    expect(attention).toHaveTextContent("Quota at the warning percent");
    expect(attention).toHaveTextContent("home is at 94% of its 5 h window");
    // the weekly window at 40% is below the warning, so it is not listed
    expect(attention).not.toHaveTextContent("weekly window");
  });
});
