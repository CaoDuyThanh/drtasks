import { screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { FakeEventSource } from "@/test/fakeEventSource";
import { mockBackend } from "@/test/mockApi";
import { renderWithApp } from "@/test/render";
import { AppHeader } from "./AppHeader";

beforeEach(() => {
  FakeEventSource.reset();
  vi.stubGlobal("EventSource", FakeEventSource);
  localStorage.clear();
});

const overview = (over = {}) => ({
  projects: ["drtasks", "other"],
  totals: { done_points: 3, total_points: 10, unpointed: 1 },
  by_status: { todo: 3, in_progress: 1, done: 2 },
  ...over,
});

describe("AppHeader totals", () => {
  it("shows done/total points and the percent of all projects, and the connection", async () => {
    const backend = mockBackend({ overview: overview() });
    renderWithApp(<AppHeader />);
    expect(await screen.findByText("3 of 10 points done")).toBeInTheDocument();
    expect(backend.calls).toContain("/ui/api/overview");
    expect(screen.getByText("30%")).toBeInTheDocument();
    expect(screen.getByRole("progressbar", { name: "Points done" })).toHaveAttribute("aria-valuenow", "30");
    expect(screen.getByText("1 item without points")).toBeInTheDocument();
    expect(screen.getByLabelText("Project")).toHaveValue("");
    expect(screen.getByTestId("connection")).toHaveTextContent("Connecting");
  });

  it("asks for the selected project's totals", async () => {
    const backend = mockBackend({ overview: overview({ totals: { done_points: 7.5, total_points: 20, unpointed: 0 } }) });
    renderWithApp(<AppHeader />, "/?project=other&status=done");
    expect(await screen.findByText("7.5 of 20 points done")).toBeInTheDocument();
    expect(screen.getByText("38%")).toBeInTheDocument();
    expect(backend.calls).toContain("/ui/api/overview?project=other");
    expect(screen.getByLabelText("Project")).toHaveValue("other");
    expect(screen.queryByText(/without points/)).not.toBeInTheDocument();
  });

  it("shows 0% when there are no points at all", async () => {
    mockBackend({ overview: overview({ totals: { done_points: 0, total_points: 0, unpointed: 0 }, by_status: {} }) });
    renderWithApp(<AppHeader />);
    expect(await screen.findByText("0 of 0 points done")).toBeInTheDocument();
    expect(screen.getByText("0%")).toBeInTheDocument();
  });

  it("says so when the totals cannot be loaded", async () => {
    mockBackend();
    vi.mocked(fetch).mockResolvedValue({ ok: false, status: 500, json: async () => ({}) } as Response);
    renderWithApp(<AppHeader />);
    expect(await screen.findByText("Totals unavailable")).toBeInTheDocument();
  });

  it("requests the summary with local calendar boundaries for the selected custom range", async () => {
    const backend = mockBackend({ overview: overview() });
    renderWithApp(<AppHeader />, "/?range=custom&range_from=2026-03-08&range_to=2026-03-08");
    expect(await screen.findByText("3 of 10 points done")).toBeInTheDocument();
    const request = backend.calls.find((call) => call.startsWith("/ui/api/overview"));
    const query = new URLSearchParams(request?.split("?")[1]);
    expect(query.get("range_start")).toBe(new Date(2026, 2, 8).toISOString());
    expect(query.get("range_end")).toBe(new Date(2026, 2, 9).toISOString());
    expect(screen.getByText(/Mar 8, 2026/)).toBeInTheDocument();
  });

  it("shows zeros and a plain empty-range message when the selected period has no work", async () => {
    mockBackend({ overview: overview({ totals: { done_points: 0, total_points: 0, unpointed: 0 }, by_status: {} }) });
    renderWithApp(<AppHeader />, "/?range=year");
    expect(await screen.findByText("0 of 0 points done")).toBeInTheDocument();
    expect(screen.getByText("No work items in this range.")).toBeInTheDocument();
    expect(screen.queryByRole("list", { name: "Work items by status" })).not.toBeInTheDocument();
  });
});

describe("AppHeader project selector", () => {
  it("lists all projects and writes the choice to the URL and to localStorage", async () => {
    mockBackend({ overview: overview() });
    renderWithApp(<AppHeader />, "/?status=done");
    const select = await screen.findByLabelText("Project");
    await screen.findByRole("option", { name: "other" });
    expect(within(select).getAllByRole("option").map((o) => o.textContent)).toEqual(["All projects", "drtasks", "other"]);
    await userEvent.selectOptions(select, "other");
    expect(screen.getByTestId("location")).toHaveTextContent("/?status=done&project=other");
    expect(localStorage.getItem("drtasks-project")).toBe("other");
    await userEvent.selectOptions(select, "");
    expect(screen.getByTestId("location")).toHaveTextContent(/^\/\?status=done$/);
    expect(localStorage.getItem("drtasks-project")).toBe("");
  });

  it("keeps a project from the URL that the overview does not list", async () => {
    mockBackend({ overview: overview() });
    renderWithApp(<AppHeader />, "/?project=gone");
    expect(await screen.findByRole("option", { name: "gone" })).toBeInTheDocument();
    expect(screen.getByLabelText("Project")).toHaveValue("gone");
  });
});

describe("AppHeader time range", () => {
  it("keeps the range in the URL, updates custom dates and shares it with work views", async () => {
    mockBackend({ overview: overview() });
    renderWithApp(<AppHeader />, "/?project=other&status=done");
    await screen.findByText("3 of 10 points done");
    await userEvent.selectOptions(screen.getByLabelText("Time range"), "custom");
    expect(screen.getByTestId("location")).toHaveTextContent("/?project=other&status=done&range=custom");
    await userEvent.type(screen.getByLabelText("From date"), "2026-03-01");
    expect(screen.getByTestId("location")).toHaveTextContent("range_from=2026-03-01");
    expect(screen.getByRole("link", { name: "Backlog" })).toHaveAttribute("href", "/backlog?project=other&status=done&range=custom&range_from=2026-03-01");
  });
});

describe("AppHeader controls", () => {
  const tokens = (el: Element) => (el.getAttribute("class") ?? "").split(/\s+/).filter(Boolean);

  it("sets the Time range and the Project selectors up as one family: label first, on the left, the same classes", async () => {
    mockBackend({ overview: overview() });
    renderWithApp(<AppHeader />, "/?range=custom&range_from=2026-03-01&range_to=2026-03-08");
    await screen.findByText("3 of 10 points done");
    const range = screen.getByLabelText("Time range");
    const project = screen.getByLabelText("Project");
    for (const select of [range, project]) {
      const group = select.parentElement as HTMLElement;
      expect(group.children[0].tagName, "the label comes first, then the select").toBe("LABEL");
      expect(group.children[1]).toBe(select);
      expect(tokens(group), "the label sits to the left of the select, on one line").toEqual(expect.arrayContaining(["flex", "items-center", "gap-2"]));
      expect(tokens(group)).not.toContain("flex-col");
    }
    expect(tokens(range)).toEqual(tokens(project));
    expect(tokens(screen.getByText("Time range"))).toEqual(tokens(screen.getByText("Project")));
    // the custom dates are the same height and look as the selects
    for (const date of [screen.getByLabelText("From date"), screen.getByLabelText("To date")]) {
      expect(tokens(date)).toEqual(expect.arrayContaining(["h-8", "py-0", "text-sm"]));
      expect((date.parentElement as HTMLElement).children[0].tagName).toBe("LABEL");
    }
  });
});

describe("AppHeader status chips", () => {
  it("count the work items per status and link to the tree filtered by that status", async () => {
    mockBackend({ overview: overview() });
    renderWithApp(<AppHeader />);
    const chips = await screen.findByRole("list", { name: "Work items by status" });
    expect(within(chips).getAllByRole("link").map((l) => l.textContent)).toEqual(["To do 3", "In progress 1", "Done 2"]);
    expect(within(chips).getByRole("link", { name: "To do 3" })).toHaveAttribute("href", "/backlog?status=todo");
    expect(within(chips).getByRole("link", { name: "Done 2" })).toHaveAttribute("href", "/backlog?status=done");
  });

  it("keep the selected project in their links", async () => {
    mockBackend({ overview: overview() });
    renderWithApp(<AppHeader />, "/?project=other");
    const chips = await screen.findByRole("list", { name: "Work items by status" });
    expect(within(chips).getByRole("link", { name: "In progress 1" })).toHaveAttribute("href", "/backlog?project=other&status=in_progress");
  });

  it("carry the chosen range in status links", async () => {
    mockBackend({ overview: overview() });
    renderWithApp(<AppHeader />, "/?range=custom&range_from=2026-03-01&range_to=2026-03-08");
    const chips = await screen.findByRole("list", { name: "Work items by status" });
    expect(within(chips).getByRole("link", { name: "Done 2" })).toHaveAttribute("href", "/backlog?status=done&range=custom&range_from=2026-03-01&range_to=2026-03-08");
  });

  it("show a status the UI does not know with its raw text, and leave out statuses without items", async () => {
    mockBackend({ overview: overview({ by_status: { todo: 0, waiting_for_legal: 2, done: 1 } }) });
    renderWithApp(<AppHeader />);
    const chips = await screen.findByRole("list", { name: "Work items by status" });
    expect(within(chips).getAllByRole("link").map((l) => l.textContent)).toEqual(["Done 1", "waiting_for_legal 2"]);
  });

  it("are not shown when there are no work items", async () => {
    mockBackend({ overview: overview({ by_status: {} }) });
    renderWithApp(<AppHeader />);
    await screen.findByText("3 of 10 points done");
    expect(screen.queryByRole("list", { name: "Work items by status" })).not.toBeInTheDocument();
  });
});

describe("AppHeader navigation", () => {
  it("has the views in order, keeps filters between views and marks the current view", async () => {
    mockBackend({ overview: overview() });
    renderWithApp(<AppHeader />, "/kanban?status=done&tag=ui&lane=role&empty=1&project=other");
    const nav = screen.getByRole("navigation", { name: "Views" });
    expect(nav).toHaveClass("flex-wrap");
    expect(within(nav).getAllByRole("link").map((l) => l.textContent)).toEqual(["Dashboard", "Backlog", "Kanban", "Gantt", "Sessions"]);
    expect(within(nav).getByRole("link", { name: "Backlog" })).toHaveAttribute("href", "/backlog?project=other&status=done&tag=ui");
    expect(within(nav).getByRole("link", { name: "Kanban" })).toHaveAttribute("href", "/kanban?project=other&status=done&tag=ui");
    expect(within(nav).getByRole("link", { name: "Gantt" })).toHaveAttribute("href", "/gantt?project=other&status=done&tag=ui");
    expect(within(nav).getByRole("link", { name: "Sessions" })).toHaveAttribute("href", "/sessions?project=other");
    expect(within(nav).getByRole("link", { name: "Kanban" })).toHaveAttribute("aria-current", "page");
    expect(within(nav).getByRole("link", { name: "Backlog" })).not.toHaveAttribute("aria-current");
    expect(within(nav).getByRole("link", { name: "Dashboard" })).toHaveAttribute("href", "/?project=other");
    await screen.findByText("3 of 10 points done");
  });

  it("links the title to the dashboard and has the theme toggle", async () => {
    mockBackend({ overview: overview() });
    renderWithApp(<AppHeader />, "/task/T-3");
    expect(screen.getByRole("link", { name: "drtasks" })).toHaveAttribute("href", "/");
    expect(screen.getByRole("button", { name: /Switch to (dark|light) theme/ })).toBeInTheDocument();
    await screen.findByText("3 of 10 points done");
  });

  it.each([
    ["/", "Dashboard"],
    ["/backlog", "Backlog"],
    ["/kanban", "Kanban"],
    ["/gantt", "Gantt"],
    ["/sessions", "Sessions"],
  ])("marks %s as %s in the header", async (path, active) => {
    mockBackend({ overview: overview() });
    renderWithApp(<AppHeader />, path);
    const nav = screen.getByRole("navigation", { name: "Views" });
    expect(within(nav).getByRole("link", { name: active })).toHaveAttribute("aria-current", "page");
    await screen.findByText("3 of 10 points done");
  });

  it("is the banner landmark of the page", async () => {
    mockBackend({ overview: overview() });
    renderWithApp(<AppHeader />);
    expect(screen.getByRole("banner")).toBeInTheDocument();
    await screen.findByText("3 of 10 points done");
  });
});
