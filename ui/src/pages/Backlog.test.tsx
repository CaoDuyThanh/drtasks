import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Backlog } from "./Backlog";
import { FakeEventSource } from "@/test/fakeEventSource";
import { demoTasks, task } from "@/test/fixtures";
import { mockBackend } from "@/test/mockApi";
import { renderWithApp } from "@/test/render";

beforeEach(() => {
  FakeEventSource.reset();
  vi.stubGlobal("EventSource", FakeEventSource);
  localStorage.clear();
});

const rowIds = () =>
  screen
    .getAllByRole("row")
    .slice(1) // the header row
    .map((r) => within(r).getAllByRole("link")[0].textContent);
const url = () => screen.getByTestId("location").textContent;
const row = (id: string) => screen.getByRole("link", { name: id }).closest("tr") as HTMLElement;
async function toggleFilter(label: string, value: string) {
  const control = screen.getByRole("combobox", { name: label });
  if (control.getAttribute("aria-expanded") !== "true") await userEvent.click(control);
  await userEvent.click(within(screen.getByRole("listbox", { name: label })).getByRole("option", { name: value }));
}

describe("Backlog states", () => {
  it("shows a loading skeleton while the items load", () => {
    mockBackend({ tasks: "pending" });
    renderWithApp(<Backlog />, "/backlog");
    expect(screen.getByTestId("backlog-skeleton")).toHaveAttribute("aria-busy", "true");
    expect(screen.queryByRole("treegrid")).not.toBeInTheDocument();
  });

  it("shows an empty state when there are no items at all", async () => {
    mockBackend({ tasks: [] });
    renderWithApp(<Backlog />, "/backlog");
    expect(await screen.findByText(/No items yet/)).toBeInTheDocument();
    expect(screen.queryByRole("treegrid")).not.toBeInTheDocument();
  });

  it("shows an error with a Retry button that loads again", async () => {
    const backend = mockBackend({ tasks: "error" });
    renderWithApp(<Backlog />);
    expect(await screen.findByRole("alert")).toHaveTextContent(/cannot load/i);
    backend.tasks = demoTasks();
    await userEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByRole("treegrid")).toBeInTheDocument();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("says when the filters hide everything and offers to clear them", async () => {
    mockBackend({ tasks: demoTasks() });
    renderWithApp(<Backlog />, "/backlog?q=nothing-like-this");
    expect(await screen.findByText(/No items match these filters/)).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Clear filters" }));
    expect(url()).toBe("/backlog");
    expect(await screen.findByRole("treegrid")).toBeInTheDocument();
  });

  it("applies a shared custom date range from the URL and Clear restores all rows", async () => {
    const tasks = [
      task("T-1", { title: "Finished in range", status: "done", created_at: "2026-02-01T10:00:00.000Z", finished_at: "2026-03-08T10:00:00.000Z" }),
      task("T-2", { title: "Created after range", status: "todo", created_at: "2026-03-09T10:00:00.000Z" }),
    ];
    mockBackend({ tasks });
    renderWithApp(<Backlog />, "/backlog?range=custom&range_from=2026-03-08&range_to=2026-03-08");
    await screen.findByRole("treegrid");
    expect(rowIds()).toEqual(["T-1"]);
    await userEvent.click(screen.getByRole("button", { name: "Clear filters" }));
    expect(url()).toBe("/backlog");
    await waitFor(() => expect(rowIds()).toEqual(["T-1", "T-2"]));
  });
});

describe("Backlog table", () => {
  it("shows the tree: containers expanded, children in creation order, depth in aria-level", async () => {
    mockBackend({ tasks: demoTasks() });
    renderWithApp(<Backlog />);
    await screen.findByRole("treegrid");
    expect(rowIds()).toEqual(["T-1", "T-2", "T-3", "T-4", "T-5", "T-6", "T-7", "T-8", "T-9"]);
    expect(row("T-1")).toHaveAttribute("aria-level", "1");
    expect(row("T-2")).toHaveAttribute("aria-level", "2");
    expect(row("T-3")).toHaveAttribute("aria-level", "3");
    expect(row("T-4")).toHaveAttribute("aria-level", "4");
    expect(row("T-9")).toHaveAttribute("aria-level", "1");
    expect(row("T-1")).toHaveAttribute("aria-expanded", "true");
    expect(row("T-4")).not.toHaveAttribute("aria-expanded");
    expect(row("T-8")).not.toHaveAttribute("aria-expanded"); // no children: nothing to expand
  });

  it("shows id as a link to the task, kind, title, status, points, role, agent, holder, priority and tags", async () => {
    mockBackend({ tasks: demoTasks() });
    renderWithApp(<Backlog />);
    await screen.findByRole("treegrid");
    expect(screen.getByRole("link", { name: "T-5" })).toHaveAttribute("href", "/task/T-5");
    const bug = within(row("T-5"));
    expect(bug.getByText("Bug")).toBeInTheDocument(); // the kind, as text for screen readers
    expect(bug.getByText("Form loses focus")).toBeInTheDocument();
    expect(bug.getByText("In progress")).toBeInTheDocument();
    expect(bug.getByText("2")).toBeInTheDocument();
    expect(bug.getAllByText("dev").length).toBeGreaterThan(0);
    expect(bug.getAllByText("dev-2")).toHaveLength(2); // agent pin and holder
    expect(bug.getByText("5")).toBeInTheDocument(); // priority
    expect(bug.getByText("ui")).toBeInTheDocument();
    expect(bug.getByText("a11y")).toBeInTheDocument();
    const epic = within(row("T-1"));
    expect(epic.getByText("Epic")).toBeInTheDocument();
    expect(epic.getByText("3/10")).toBeInTheDocument();
    expect(epic.getByText("30%")).toBeInTheDocument();
    expect(epic.getByRole("progressbar")).toHaveAttribute("aria-valuenow", "30");
    expect(within(row("T-9")).getByText("Blocked")).toBeInTheDocument();
  });

  it("a plain click on an id opens the detail drawer (?task=) and keeps the filters; the link still points at the full page", async () => {
    mockBackend({ tasks: demoTasks() });
    renderWithApp(<Backlog />, "/backlog?kind=bug");
    await screen.findByRole("treegrid");
    const link = screen.getByRole("link", { name: "T-5" });
    expect(link).toHaveAttribute("href", "/task/T-5");
    await userEvent.click(link);
    expect(url()).toBe("/backlog?kind=bug&task=T-5");
    expect(rowIds()).toEqual(["T-5"]);
  });

  describe("status v2 markers in the rows", () => {
    beforeEach(() => {
      vi.useFakeTimers({ toFake: ["Date"] });
      vi.setSystemTime(new Date("2026-11-17T12:00:00.000Z"));
    });
    afterEach(() => vi.useRealTimers());

    const items = () => [
      task("T-1", { title: "Unconfirmed", status: "in_progress", confirmed: false, received_at: "2026-11-17T11:00:00.000Z", holder: "dev-1" }),
      task("T-2", { title: "Confirmed", status: "in_progress", confirmed: true, holder: "dev-2" }),
      task("T-3", { title: "Silent", status: "stalled", holder: "dev-3" }),
      task("T-4", { title: "Reviewing, unconfirmed", status: "reviewing", confirmed: false }),
      task("T-5", { title: "Not started", status: "todo", confirmed: false }),
      task("T-6", { kind: "epic", title: "An epic", status: "in_progress", confirmed: false }),
    ];

    it("mark a working item that the person has not confirmed, and only those", async () => {
      mockBackend({ tasks: items() });
      renderWithApp(<Backlog />);
      await screen.findByRole("treegrid");
      expect(within(row("T-1")).getByTestId("unconfirmed")).toHaveTextContent("Received, waiting for your confirmation");
      expect(within(row("T-4")).getByTestId("unconfirmed")).toHaveTextContent("Queued in the thread, not received yet");
      expect(within(row("T-2")).getByTestId("unconfirmed")).toHaveTextContent("Started");
      expect(within(row("T-3")).getByTestId("unconfirmed")).toHaveTextContent("Started"); // stalled held item still shows its delivery state
      expect(within(row("T-5")).queryByTestId("unconfirmed")).not.toBeInTheDocument(); // todo: nobody holds it
      expect(within(row("T-6")).queryByTestId("unconfirmed")).not.toBeInTheDocument(); // a container: its status is computed
      expect(screen.getAllByTestId("unconfirmed")).toHaveLength(4);
      expect(within(row("T-1")).getByText("In progress")).toBeInTheDocument(); // the status itself is plain in progress
    });

    it("say 'no answer to the server's ping' on a stalled row, with the time since the ping", async () => {
      mockBackend({ tasks: items(), pings: { "T-3": "2026-11-17T11:30:00.000Z" } });
      renderWithApp(<Backlog />);
      await screen.findByRole("treegrid");
      const note = within(row("T-3")).getByTestId("stalled-note");
      expect(note).toHaveTextContent("No answer to the server's ping");
      expect(within(note).getByText(/sent 30 minutes ago/)).toBeInTheDocument();
      expect(within(row("T-3")).getByText("Stalled")).toBeInTheDocument();
      expect(screen.getAllByTestId("stalled-note")).toHaveLength(1);
    });
  });

  it("collapses and expands a container with the chevron button, Enter and Space", async () => {
    mockBackend({ tasks: demoTasks() });
    renderWithApp(<Backlog />);
    await screen.findByRole("treegrid");

    await userEvent.click(within(row("T-3")).getByRole("button", { name: "Collapse T-3" }));
    expect(rowIds()).toEqual(["T-1", "T-2", "T-3", "T-6", "T-7", "T-8", "T-9"]);
    expect(row("T-3")).toHaveAttribute("aria-expanded", "false");

    row("T-3").focus();
    await userEvent.keyboard("{Enter}");
    expect(rowIds()).toContain("T-4");
    await userEvent.keyboard(" ");
    expect(rowIds()).not.toContain("T-4");
    // collapsing a parent hides every level below it
    row("T-1").focus();
    await userEvent.keyboard("{Enter}");
    expect(rowIds()).toEqual(["T-1", "T-8", "T-9"]);
  });

  it("Enter on the id link follows the link and does not toggle the row", async () => {
    mockBackend({ tasks: demoTasks() });
    renderWithApp(<Backlog />);
    await screen.findByRole("treegrid");
    const link = screen.getByRole("link", { name: "T-3" });
    link.focus();
    fireEvent.keyDown(link, { key: "Enter" });
    expect(rowIds()).toContain("T-4");
  });

  it("has Expand all and Collapse all", async () => {
    mockBackend({ tasks: demoTasks() });
    renderWithApp(<Backlog />);
    await screen.findByRole("treegrid");
    await userEvent.click(screen.getByRole("button", { name: "Collapse all" }));
    expect(rowIds()).toEqual(["T-1", "T-8", "T-9"]);
    await userEvent.click(screen.getByRole("button", { name: "Expand all" }));
    expect(rowIds()).toHaveLength(9);
  });

  it("renders a hostile title as plain text", async () => {
    const title = '<img src=x onerror="alert(1)"><script>alert(2)</script>';
    mockBackend({ tasks: [task("T-1", { title })] });
    const { container } = renderWithApp(<Backlog />);
    await screen.findByRole("treegrid");
    expect(screen.getByText(title)).toBeInTheDocument();
    expect(container.querySelector("img")).toBeNull();
    expect(container.querySelector("script")).toBeNull();
  });

  it("shows a status it does not know as a neutral badge with the raw text", async () => {
    mockBackend({ tasks: [task("T-1", { status: "waiting_for_legal" })] });
    renderWithApp(<Backlog />);
    await screen.findByRole("treegrid");
    expect(within(row("T-1")).getByText("waiting_for_legal")).toBeInTheDocument();
  });
});

describe("Backlog filters and the URL", () => {
  it("applies the filters found in the URL", async () => {
    mockBackend({ tasks: demoTasks() });
    renderWithApp(<Backlog />, "/backlog?kind=bug");
    await screen.findByRole("treegrid");
    expect(rowIds()).toEqual(["T-5"]);
    expect(screen.getByRole("combobox", { name: "Kind" })).toHaveTextContent("Bug");
  });

  it("each control writes its filter to the URL, and the table follows", async () => {
    mockBackend({ tasks: [...demoTasks(), task("T-10", { project: "other", title: "Elsewhere", agent: "dev-1", tags: ["backend"] })] });
    renderWithApp(<Backlog />, "/backlog");
    await screen.findByRole("treegrid");

    expect(within(screen.getByRole("search", { name: "Filter the backlog" })).queryByRole("combobox", { name: "Project" })).not.toBeInTheDocument();
    await toggleFilter("Status", "Done");
    expect(url()).toBe("/backlog?status=done");
    expect(rowIds()).toEqual(["T-4"]);
    await toggleFilter("Status", "Done");

    await toggleFilter("Kind", "Story");
    expect(url()).toBe("/backlog?kind=story");
    expect(rowIds()).toEqual(["T-3", "T-6"]);
    await toggleFilter("Kind", "Story");

    await toggleFilter("Role", "reviewer");
    expect(url()).toBe("/backlog?role=reviewer");
    expect(rowIds()).toEqual(["T-9"]);
    await toggleFilter("Role", "reviewer");

    await toggleFilter("Agent", "dev-1");
    expect(url()).toBe("/backlog?agent=dev-1");
    expect(rowIds()).toEqual(["T-10"]);
    await toggleFilter("Agent", "dev-1");

    await userEvent.type(screen.getByLabelText("Search"), "sign");
    expect(url()).toBe("/backlog?q=sign");
    expect(rowIds()).toEqual(["T-3", "T-6"]);
  });

  it("matches any Status choice and combines Status with Kind using AND", async () => {
    mockBackend({ tasks: demoTasks() });
    renderWithApp(<Backlog />, "/backlog");
    await screen.findByRole("treegrid");
    await toggleFilter("Status", "Done");
    await toggleFilter("Status", "In progress");
    expect(url()).toBe("/backlog?status=done&status=in_progress");
    expect(rowIds()).toEqual(["T-1", "T-2", "T-3", "T-4", "T-5"]);

    await toggleFilter("Kind", "Bug");
    expect(url()).toBe("/backlog?status=done&status=in_progress&kind=bug");
    expect(rowIds()).toEqual(["T-5"]);
  });

  it("tags are a multi filter and ALL selected tags must match", async () => {
    mockBackend({ tasks: demoTasks() });
    renderWithApp(<Backlog />, "/backlog");
    await screen.findByRole("treegrid");
    const tags = within(screen.getByRole("group", { name: "Tags" }));
    await userEvent.click(tags.getByRole("button", { name: "ui" }));
    expect(url()).toBe("/backlog?tag=ui");
    expect(rowIds()).toEqual(["T-4", "T-5"]);
    await userEvent.click(tags.getByRole("button", { name: "a11y" }));
    expect(url()).toBe("/backlog?tag=ui&tag=a11y");
    expect(rowIds()).toEqual(["T-5"]);
    expect(tags.getByRole("button", { name: "a11y" })).toHaveAttribute("aria-pressed", "true");
    await userEvent.click(tags.getByRole("button", { name: "ui" }));
    expect(url()).toBe("/backlog?tag=a11y");
  });

  it("a filter that hides a parent shows its matching children at the top level", async () => {
    mockBackend({ tasks: demoTasks() });
    renderWithApp(<Backlog />, "/backlog?kind=bug");
    await screen.findByRole("treegrid");
    expect(row("T-5")).toHaveAttribute("aria-level", "1");
  });

  it("the shared header project query filters the backlog without a duplicate Project control", async () => {
    const backend = mockBackend({ tasks: [task("T-1", { project: "drtasks" }), task("T-2", { project: "other" })] });
    renderWithApp(<Backlog />, "/backlog?project=other");
    await screen.findByRole("treegrid");
    await waitFor(() => expect(backend.calls).toContain("/ui/api/tasks"));
    expect(backend.calls.filter((c) => c.startsWith("/ui/api/tasks"))).toEqual(["/ui/api/tasks"]); // filtering is on the client
    expect(rowIds()).toEqual(["T-2"]);
    expect(within(screen.getByRole("search", { name: "Filter the backlog" })).queryByRole("combobox", { name: "Project" })).not.toBeInTheDocument();
  });

  it("All projects leaves items from every project visible", async () => {
    mockBackend({ tasks: [task("T-1", { project: "drtasks" }), task("T-2", { project: "website" })] });
    renderWithApp(<Backlog />, "/backlog");
    await screen.findByRole("treegrid");
    expect(rowIds()).toEqual(["T-1", "T-2"]);
    expect(within(screen.getByRole("treegrid")).getAllByRole("columnheader").map((h) => h.textContent).slice(0, 2)).toEqual(["ID", "Project"]);
    expect(within(row("T-1")).getByText("drtasks")).toHaveAttribute("title", "drtasks");
    expect(within(row("T-2")).getByText("website")).toHaveAttribute("title", "website");
  });

  it("keeps a filter value from the URL that no item has, so the select can show it", async () => {
    mockBackend({ tasks: demoTasks() });
    renderWithApp(<Backlog />, "/backlog?agent=ghost");
    await screen.findByText(/No items match these filters/);
    expect(screen.getByRole("combobox", { name: "Agent" })).toHaveTextContent("ghost");
  });
});

describe("Backlog live updates", () => {
  it("refetches on a change event and keeps the rows the person collapsed", async () => {
    const backend = mockBackend({ tasks: demoTasks() });
    renderWithApp(<Backlog />);
    await screen.findByRole("treegrid");
    act(() => {
      FakeEventSource.last.open();
      FakeEventSource.last.emit("hello", "0");
    });
    await userEvent.click(within(row("T-3")).getByRole("button", { name: "Collapse T-3" }));
    expect(rowIds()).toEqual(["T-1", "T-2", "T-3", "T-6", "T-7", "T-8", "T-9"]);

    // the server reports a new item, a status change and a new child of the collapsed story
    backend.tasks = [
      ...demoTasks().map((t) => (t.id === "T-7" ? { ...t, status: "in_progress", holder: "dev-9" } : t)),
      task("T-10", { parent: "T-3", title: "Brand new child" }),
      task("T-11", { parent: "T-6", title: "Brand new sibling" }),
    ];
    act(() => FakeEventSource.last.emit("change", "1"));

    expect(await screen.findByText("Brand new sibling")).toBeInTheDocument();
    expect(screen.queryByText("Brand new child")).not.toBeInTheDocument(); // T-3 is still collapsed
    expect(row("T-3")).toHaveAttribute("aria-expanded", "false");
    expect(within(row("T-7")).getByText("In progress")).toBeInTheDocument();
    expect(screen.queryByTestId("backlog-skeleton")).not.toBeInTheDocument(); // no flash back to loading
    expect(rowIds()).toEqual(["T-1", "T-2", "T-3", "T-6", "T-7", "T-11", "T-8", "T-9"]);
  });

  it("shows items that appear in an expanded container, and drops items that disappear", async () => {
    const backend = mockBackend({ tasks: demoTasks() });
    renderWithApp(<Backlog />);
    await screen.findByRole("treegrid");
    backend.tasks = demoTasks().filter((t) => t.id !== "T-9");
    act(() => FakeEventSource.last.emit("change", "2"));
    await waitFor(() => expect(rowIds()).not.toContain("T-9"));
  });
});
