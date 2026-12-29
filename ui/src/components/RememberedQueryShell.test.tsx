import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useNavigate } from "react-router-dom";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AppRoutes } from "@/App";
import { demoTasks, session, task } from "@/test/fixtures";
import { FakeEventSource } from "@/test/fakeEventSource";
import { mockBackend } from "@/test/mockApi";
import { renderWithApp } from "@/test/render";

const location = () => new URL(screen.getByTestId("location").textContent!, "http://test");
const pathAndSearch = () => `${location().pathname}${location().search}`;
function BrowserBackControl() {
  const navigate = useNavigate();
  return <button onClick={() => navigate(-1)}>Browser back</button>;
}
const renderApp = (url: string) => renderWithApp(<><AppRoutes /><BrowserBackControl /></>, url);

beforeEach(() => {
  localStorage.clear();
  vi.stubGlobal("EventSource", FakeEventSource);
  mockBackend({ tasks: demoTasks(), sessions: [session("dev-1"), session("rev-1", { role: "reviewer" })] });
});
afterEach(() => vi.unstubAllGlobals());

describe("remembered query state in the real app", () => {
  it("carries real Backlog Status and tag choices through Dashboard, Sessions, Backlog, Kanban and Gantt tabs", async () => {
    const user = userEvent.setup();
    renderApp("/backlog");
    await screen.findByRole("treegrid");

    await user.click(screen.getByRole("combobox", { name: "Status" }));
    await user.click(screen.getByRole("option", { name: "Done" }));
    const tags = screen.getByRole("group", { name: "Tags" });
    await user.click(within(tags).getByRole("button", { name: "ui" }));
    expect(location().searchParams.get("status")).toBe("done");
    expect(location().searchParams.get("tag")).toBe("ui");

    await user.click(screen.getByRole("link", { name: "Dashboard" }));
    await screen.findByRole("heading", { name: "Dashboard" });
    await user.click(screen.getByRole("link", { name: "Sessions" }));
    await screen.findByRole("heading", { name: "Sessions" });
    await user.click(screen.getByRole("link", { name: "Backlog" }));
    await screen.findByRole("treegrid");
    expect(screen.getByRole("combobox", { name: "Status" })).toHaveTextContent("Done");
    expect(within(screen.getByRole("group", { name: "Tags" })).getByRole("button", { name: "ui" })).toHaveAttribute("aria-pressed", "true");

    await user.click(screen.getByRole("link", { name: "Kanban" }));
    await screen.findByRole("heading", { name: "Kanban" });
    expect(location().searchParams.get("status")).toBe("done");
    expect(location().searchParams.get("tag")).toBe("ui");
    expect(screen.getByRole("combobox", { name: "Status" })).toHaveTextContent("Done");
    await user.click(screen.getByRole("link", { name: "Gantt" }));
    await screen.findByRole("heading", { name: "Gantt" });
    expect(location().searchParams.get("status")).toBe("done");
    expect(location().searchParams.get("tag")).toBe("ui");
  });

  it("restores project, filters and range in one Shell navigation", async () => {
    localStorage.setItem("drtasks-project", "other");
    localStorage.setItem("drtasks-filters", JSON.stringify({ status: ["done"], kind: [], role: [], agent: [], issue: [], tag: ["ui"], q: [], cancelled: [] }));
    localStorage.setItem("drtasks-range", JSON.stringify({ range: ["month"], range_from: [], range_to: [] }));
    mockBackend({ tasks: [...demoTasks(), task("T-20", { project: "other", status: "done", tags: ["ui"], created_at: "2026-12-29T08:00:00.000Z" })] });

    renderApp("/backlog");
    await screen.findByRole("treegrid");
    await waitFor(() => {
      expect(location().searchParams.get("project")).toBe("other");
      expect(location().searchParams.get("status")).toBe("done");
      expect(location().searchParams.get("tag")).toBe("ui");
      expect(location().searchParams.get("range")).toBe("month");
    });
    expect(localStorage.getItem("drtasks-project")).toBe("other");
    expect(screen.getByLabelText("Project")).toHaveValue("other");
  });

  it.each(["/", "/backlog", "/kanban", "/gantt", "/sessions"] as const)("restores the saved project on %s", async (path) => {
    localStorage.setItem("drtasks-project", "other");
    mockBackend({ tasks: [...demoTasks(), task("T-20", { project: "other" })], sessions: [session("dev-1", { project: "other" })] });
    renderApp(path);
    await waitFor(() => expect(pathAndSearch()).toBe(`${path}?project=other`));
    expect(screen.getByLabelText("Project")).toHaveValue("other");
  });

  it("does not add remembered query values to a task detail URL", async () => {
    localStorage.setItem("drtasks-project", "other");
    localStorage.setItem("drtasks-range", JSON.stringify({ range: ["month"], range_from: [], range_to: [] }));
    renderApp("/task/T-1");
    await waitFor(() => expect(pathAndSearch()).toBe("/task/T-1"));
  });

  it("keeps the saved filters when returning from a full task page to Backlog", async () => {
    const user = userEvent.setup();
    renderApp("/backlog?status=done&task=T-1");
    await screen.findByRole("treegrid");
    await user.click(await screen.findByRole("link", { name: "Open full page" }));
    await user.click(await screen.findByRole("link", { name: "← Backlog" }));
    await screen.findByRole("treegrid");
    await waitFor(() => {
      expect(pathAndSearch()).toBe("/backlog?status=done");
      expect(JSON.parse(localStorage.getItem("drtasks-filters")!)).toMatchObject({ status: ["done"] });
    });
  });

  it("restores Sessions filters when the task page Sessions panel opens all sessions", async () => {
    const user = userEvent.setup();
    localStorage.setItem("drtasks-sessions-panel", "open");
    localStorage.setItem("drtasks-filters-sessions", JSON.stringify({ session_q: ["needle"], session_role: [], session_state: [], session_provider: [], session_account: [] }));
    renderApp("/task/T-1");
    await user.click(await screen.findByRole("link", { name: "All sessions" }));
    await screen.findByRole("heading", { name: "Sessions" });
    await waitFor(() => expect(pathAndSearch()).toBe("/sessions?session_q=needle"));
  });

  it("restores a view setting when the active tab is clicked", async () => {
    const user = userEvent.setup();
    localStorage.setItem("drtasks-project", "drtasks");
    localStorage.setItem("drtasks-view-backlog", JSON.stringify({ sort: ["points"], dir: ["desc"], flat: [], size: ["25"] }));
    renderApp("/backlog?project=drtasks&status=done");
    await screen.findByRole("treegrid");
    await user.click(screen.getByRole("link", { name: "Backlog" }));
    await waitFor(() => {
      expect(location().searchParams.get("sort")).toBe("points");
      expect(location().searchParams.get("dir")).toBe("desc");
      expect(location().searchParams.get("size")).toBe("25");
    });
  });

  it.each([
    ["/backlog", "drtasks-view-backlog", { sort: ["points"], dir: ["desc"], flat: ["1"], size: ["25"] }, "/backlog?range=week&status=done&tag=ui&sort=points&dir=desc&flat=1&size=25"],
    ["/kanban", "drtasks-view-kanban", { lane: ["role"], empty: ["1"] }, "/kanban?range=week&status=done&tag=ui&lane=role&empty=1"],
    ["/gantt", "drtasks-view-gantt", { zoom: ["day"], from: ["2026-12-01"], to: ["2026-12-31"] }, "/gantt?range=week&status=done&tag=ui&zoom=day&from=2026-12-01&to=2026-12-31"],
    ["/", "drtasks-view-dashboard", { days: ["30"] }, "/?range=week&days=30"],
    ["/sessions", "drtasks-filters-sessions", { session_q: ["needle"], session_role: ["dev"], session_state: ["busy"], session_provider: ["claude"], session_account: ["main"] }, "/sessions?range=week&session_q=needle&session_role=dev&session_state=busy&session_provider=claude&session_account=main"],
  ] as const)("restores each page's stored group on a plain address: %s", async (path, key, view, expected) => {
    localStorage.setItem("drtasks-range", JSON.stringify({ range: ["week"], range_from: [], range_to: [] }));
    localStorage.setItem("drtasks-filters", JSON.stringify({ status: ["done"], kind: [], role: [], agent: [], issue: [], tag: ["ui"], q: [], cancelled: [] }));
    localStorage.setItem(key, JSON.stringify(view));
    renderApp(path);
    await waitFor(() => expect(pathAndSearch()).toBe(expected));
  });

  it("does not mix remembered filters into a shared URL", async () => {
    localStorage.setItem("drtasks-filters", JSON.stringify({ status: ["done"], kind: [], role: ["dev"], agent: [], issue: [], tag: ["ui"], q: [], cancelled: [] }));
    renderApp("/backlog?status=todo");
    await screen.findByRole("treegrid");
    await waitFor(() => expect(pathAndSearch()).toBe("/backlog?status=todo"));
    expect(screen.getByRole("combobox", { name: "Status" })).toHaveTextContent("To do");
    expect(screen.getByRole("combobox", { name: "Role" })).toHaveTextContent("All");
    expect(within(screen.getByRole("group", { name: "Tags" })).getByRole("button", { name: "ui" })).not.toHaveAttribute("aria-pressed", "true");
  });

  it("keeps a removed last status removed after navigation and browser Back", async () => {
    const user = userEvent.setup();
    renderApp("/backlog");
    await screen.findByRole("treegrid");
    await user.click(screen.getByRole("combobox", { name: "Status" }));
    const statusList = screen.getByRole("listbox", { name: "Status" });
    const todo = within(statusList).getByRole("option", { name: "To do" });
    expect(todo).toHaveAttribute("aria-selected", "false");
    await user.click(todo);
    await waitFor(() => expect(location().searchParams.get("status")).toBe("todo"));
    expect(todo).toHaveAttribute("aria-selected", "true");
    await user.click(todo);
    await waitFor(() => expect(pathAndSearch()).toBe("/backlog"));
    await user.click(screen.getByRole("button", { name: "Browser back" }));
    await waitFor(() => expect(pathAndSearch()).toBe("/backlog"));
    await user.click(screen.getByRole("link", { name: "Dashboard" }));
    await user.click(screen.getByRole("link", { name: "Backlog" }));
    await screen.findByRole("treegrid");
    expect(pathAndSearch()).toBe("/backlog");
    expect(screen.getByRole("combobox", { name: "Status" })).toHaveTextContent("All");
  });

  it("does not restore a stale filter when Back returns to the pre-filter tab entry", async () => {
    const user = userEvent.setup();
    renderApp("/");
    await screen.findByRole("heading", { name: "Dashboard" });
    await user.click(screen.getByRole("link", { name: "Backlog" }));
    await screen.findByRole("treegrid");
    expect(pathAndSearch()).toBe("/backlog");
    await user.click(screen.getByRole("combobox", { name: "Status" }));
    await user.click(screen.getByRole("option", { name: "To do" }));
    await waitFor(() => expect(pathAndSearch()).toBe("/backlog?status=todo"));

    await user.click(screen.getByRole("button", { name: "Browser back" }));
    await waitFor(() => expect(pathAndSearch()).toBe("/backlog"));
    expect(screen.getByRole("combobox", { name: "Status" })).toHaveTextContent("All");
    await user.click(screen.getByRole("button", { name: "Browser back" }));
    await waitFor(() => expect(pathAndSearch()).toBe("/"));
    expect(screen.getByRole("heading", { name: "Dashboard" })).toBeInTheDocument();
  });

  it("keeps an emptied search and Clear filters empty after switching pages", async () => {
    const user = userEvent.setup();
    mockBackend({ tasks: [...demoTasks(), task("T-20", { title: "Needle task", status: "done", tags: ["ui"] })] });
    renderApp("/backlog?status=done&q=needle&tag=ui");
    await screen.findByRole("treegrid");
    const search = screen.getByRole("searchbox", { name: "Search" });
    await user.clear(search);
    await waitFor(() => expect(location().searchParams.has("q")).toBe(false));
    await user.click(screen.getByRole("button", { name: "Clear filters" }));
    await waitFor(() => expect(pathAndSearch()).toBe("/backlog"));
    await user.click(screen.getByRole("link", { name: "Dashboard" }));
    await user.click(screen.getByRole("link", { name: "Backlog" }));
    await screen.findByRole("treegrid");
    expect(pathAndSearch()).toBe("/backlog");
  });
});
