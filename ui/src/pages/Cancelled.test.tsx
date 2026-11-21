// Cancelled items in the views: dimmed in the backlog, hidden from the board and the Gantt chart
// until the Cancelled filter is on, shown with their reason in the detail.
import { act, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { Route, Routes } from "react-router-dom";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Backlog } from "./Backlog";
import { Gantt } from "./Gantt";
import { Kanban } from "./Kanban";
import { TaskDetail } from "@/components/TaskDetail";
import { FakeEventSource } from "@/test/fakeEventSource";
import { detail, event, task } from "@/test/fixtures";
import { mockBackend } from "@/test/mockApi";
import { renderWithApp } from "@/test/render";

const NOW = "2026-11-17T12:00:00.000Z";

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

/** story T-1 with: a live task T-2, a cancelled task T-3 that had been started, a cancelled one nobody picked up T-4, and T-5 that waits for T-3. */
function items() {
  return [
    task("T-1", { kind: "story", title: "The story", status: "in_progress", progress: { done_points: 0, total_points: 1, unpointed: 0 } }),
    task("T-2", { parent: "T-1", title: "Live task", status: "in_progress", points: 1, first_started_at: "2026-11-10T08:00:00.000Z" }),
    task("T-3", {
      parent: "T-1",
      title: "Dropped task",
      status: "cancelled",
      points: 3,
      created_at: "2026-11-05T08:00:00.000Z",
      first_started_at: "2026-11-06T08:00:00.000Z",
      cancelled_at: "2026-11-09T08:00:00.000Z",
      cancel_reason: "Replaced by **T-9**.\n\nSee the design.",
    }),
    task("T-4", { parent: "T-1", title: "Never started", status: "cancelled", points: 2, created_at: "2026-11-07T08:00:00.000Z", cancelled_at: "2026-11-08T08:00:00.000Z", cancel_reason: "Not needed." }),
    task("T-5", { parent: "T-1", title: "Waits for the dropped one", status: "blocked", points: 1, depends_on: ["T-3"], blocked_by: ["T-3"] }),
  ];
}

const url = () => screen.getByTestId("location").textContent!;

describe("the backlog shows cancelled items, dimmed", () => {
  it("with a struck-through title and the status as text", async () => {
    mockBackend({ tasks: items() });
    renderWithApp(<Backlog />, "/backlog");
    const title = await screen.findByText("Dropped task");
    const row = title.closest("tr")!;
    expect(row).toHaveAttribute("data-cancelled", "true");
    expect(title.className).toMatch(/line-through/);
    expect(within(row).getByText("Cancelled")).toBeInTheDocument();
    expect(screen.getByText("Live task").closest("tr")).not.toHaveAttribute("data-cancelled");
    expect(screen.getByText("Live task").className).not.toMatch(/line-through/);
  });

  it("has no Show cancelled switch (it shows them all the time)", async () => {
    mockBackend({ tasks: items() });
    renderWithApp(<Backlog />, "/backlog");
    await screen.findByText("Dropped task");
    expect(screen.queryByLabelText("Show cancelled")).not.toBeInTheDocument();
  });

  it("the Cancelled filter value finds them", async () => {
    mockBackend({ tasks: items() });
    renderWithApp(<Backlog />, "/backlog?status=cancelled");
    await screen.findByText("Dropped task");
    expect(screen.queryByText("Live task")).not.toBeInTheDocument();
    expect(screen.getByText("Never started")).toBeInTheDocument();
  });
});

describe("the board hides cancelled items until the Cancelled filter is on", () => {
  const ids = () => screen.queryAllByTestId("card-id").map((e) => e.textContent);

  it("by default there is no card and no column", async () => {
    mockBackend({ tasks: items() });
    renderWithApp(<Kanban />, "/kanban");
    await screen.findAllByTestId("card-id");
    expect(ids()).toEqual(expect.arrayContaining(["T-2", "T-5"]));
    expect(ids()).not.toContain("T-3");
    expect(screen.queryByTestId("column-header-cancelled")).not.toBeInTheDocument();
  });

  it("with Show cancelled the column and the cards appear, with struck-through titles", async () => {
    mockBackend({ tasks: items() });
    renderWithApp(<Kanban />, "/kanban");
    await screen.findAllByTestId("card-id");
    await userEvent.click(screen.getByLabelText("Show cancelled"));
    expect(url()).toContain("cancelled=1");
    expect(screen.getByTestId("column-header-cancelled")).toBeInTheDocument();
    expect(ids()).toEqual(expect.arrayContaining(["T-3", "T-4"]));
    const card = screen.getAllByTestId("card-id").find((e) => e.textContent === "T-3")!.closest("article")!;
    expect(card).toHaveAttribute("data-cancelled", "true");
    expect(within(card).getByText("Dropped task").className).toMatch(/line-through/);
    await userEvent.click(screen.getByLabelText("Show cancelled"));
    expect(ids()).not.toContain("T-3");
  });

  it("the Cancelled column says how many items, and no points", async () => {
    mockBackend({ tasks: items() });
    renderWithApp(<Kanban />, "/kanban?cancelled=1");
    await screen.findAllByTestId("card-id");
    expect(screen.getByTestId("column-header-cancelled")).toHaveTextContent("2 items");
    expect(screen.getByTestId("column-header-cancelled")).not.toHaveTextContent(/\bpts?\b/);
    expect(screen.getByTestId("column-header-in_progress")).toHaveTextContent(/\bpts?\b/);
  });

  it("the status filter 'Cancelled' shows them without the switch", async () => {
    mockBackend({ tasks: items() });
    renderWithApp(<Kanban />, "/kanban?status=cancelled");
    await screen.findAllByTestId("card-id");
    expect(ids().sort()).toEqual(["T-3", "T-4"]);
  });

  it("a cancelled card does not say that it waits for a confirmation", async () => {
    mockBackend({ tasks: [task("T-1", { status: "cancelled", confirmed: false, cancel_reason: "x" })] });
    renderWithApp(<Kanban />, "/kanban?cancelled=1");
    await screen.findAllByTestId("card-id");
    expect(screen.queryByText(/confirmation/i)).not.toBeInTheDocument();
  });
});

describe("the Gantt chart hides cancelled items until the Cancelled filter is on", () => {
  const rowIds = () => screen.queryAllByTestId(/^row-T-/).map((r) => r.dataset.testid!.replace("row-", ""));

  it("by default their rows are not there", async () => {
    mockBackend({ tasks: items() });
    renderWithApp(<Gantt />, "/gantt");
    await screen.findByRole("treegrid", { name: "Timeline" });
    expect(rowIds()).toEqual(["T-1", "T-2", "T-5"]);
  });

  it("with Show cancelled they are drawn as neutral bars that end at the cancel", async () => {
    mockBackend({ tasks: items() });
    renderWithApp(<Gantt />, "/gantt?cancelled=1");
    await screen.findByRole("treegrid", { name: "Timeline" });
    expect(rowIds()).toEqual(["T-1", "T-2", "T-3", "T-4", "T-5"]);
    const run = screen.getByTestId("run-T-3");
    expect(run).toHaveAttribute("data-status", "cancelled");
    expect(run).toHaveAttribute("data-open", "false");
    // the bar is not the status colour of a running item
    expect(run.getAttribute("style") ?? "").toContain("--status-cancelled");
    // it ends at the cancel time: the queue of the never-started one is a bar too, and has no marker
    expect(screen.getByTestId("queue-T-4")).toBeInTheDocument();
    expect(screen.queryByTestId("marker-T-4")).not.toBeInTheDocument();
    expect(within(screen.getByTestId("row-T-3")).getByText("Cancelled")).toBeInTheDocument();
  });

  it("the switch is in the toolbar and writes cancelled=1 next to the range", async () => {
    mockBackend({ tasks: items() });
    renderWithApp(<Gantt />, "/gantt?zoom=week");
    await screen.findByRole("treegrid", { name: "Timeline" });
    await userEvent.click(screen.getByLabelText("Show cancelled"));
    expect(url()).toBe("/gantt?zoom=week&cancelled=1");
    expect(rowIds()).toContain("T-3");
  });

  it("the tooltip says when it was cancelled and why", async () => {
    mockBackend({ tasks: items() });
    renderWithApp(<Gantt />, "/gantt?cancelled=1");
    await screen.findByRole("treegrid", { name: "Timeline" });
    await userEvent.hover(screen.getByTestId("run-T-3"));
    const tip = screen.getByTestId("gantt-tooltip");
    expect(tip).toHaveTextContent("Cancelled");
    expect(tip).toHaveTextContent("Reason: Replaced by **T-9**.");
  });

  it("the dependent of a cancelled item says so in its description", async () => {
    mockBackend({ tasks: items() });
    renderWithApp(<Gantt />, "/gantt?cancelled=1");
    await screen.findByRole("treegrid", { name: "Timeline" });
    const link = within(screen.getByTestId("row-T-5")).getByRole("link");
    const text = document.getElementById(link.getAttribute("aria-describedby")!)!.textContent!;
    expect(text).toContain("Dependency T-3 was cancelled");
  });
});

describe("the detail of a cancelled item", () => {
  function page(id: string) {
    return renderWithApp(
      <Routes>
        <Route path="/task/:id" element={<TaskDetail id={id} />} />
      </Routes>,
      `/task/${id}`,
    );
  }

  it("shows the reason as markdown, and when it was cancelled", async () => {
    const t = items()[2];
    mockBackend({
      tasks: items(),
      details: { "T-3": detail(t, [event("created"), event("cancelled", { text: t.cancel_reason ?? "", session: null })]) },
    });
    page("T-3");
    const region = await screen.findByRole("region", { name: "Cancelled" });
    expect(within(region).getByText("T-9").tagName).toBe("STRONG"); // markdown, not text
    expect(within(region).getByText(/See the design/)).toBeInTheDocument();
    expect(within(region).getByText("2026-11-09", { exact: false })).toBeInTheDocument();
    expect(screen.getByRole("list", { name: "Timeline" })).toHaveTextContent("Cancelled");
  });

  it("is not shown for an item that is not cancelled", async () => {
    const t = items()[1];
    mockBackend({ tasks: items(), details: { "T-2": detail(t, [event("created")]) } });
    page("T-2");
    await screen.findByTestId("detail-header");
    expect(screen.queryByRole("region", { name: "Cancelled" })).not.toBeInTheDocument();
  });

  it("a blocked item says that its dependency was cancelled and stays blocked until it is removed", async () => {
    const t = items()[4];
    mockBackend({ tasks: items(), details: { "T-5": detail(t, [event("created")]) } });
    page("T-5");
    const relations = await screen.findByRole("region", { name: "Relations" });
    expect(within(relations).getByText(/Dependency T-3 was cancelled/)).toBeInTheDocument();
    expect(within(relations).getByText(/stays blocked/)).toBeInTheDocument();
  });

  it("a hostile reason stays text", async () => {
    const t = task("T-3", { status: "cancelled", cancelled_at: "2026-11-09T08:00:00.000Z", cancel_reason: "<script>alert(1)</script> [x](javascript:alert(1))" });
    mockBackend({ tasks: [t], details: { "T-3": detail(t, [event("cancelled", { text: t.cancel_reason ?? "" })]) } });
    const { container } = page("T-3");
    await screen.findByRole("region", { name: "Cancelled" });
    expect(container.querySelector("script")).toBeNull();
    expect(container.querySelector("a[href^='javascript']")).toBeNull();
  });
});

void act;
