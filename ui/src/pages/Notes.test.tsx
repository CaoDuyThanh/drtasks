// Notes from the architect to a holder, and the "Blocked, waiting for an answer" marker.
import { screen, within } from "@testing-library/react";
import { Route, Routes } from "react-router-dom";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Backlog } from "./Backlog";
import { Kanban } from "./Kanban";
import { TaskDetail } from "@/components/TaskDetail";
import { cardView } from "@/lib/card";
import { eventLabel } from "@/lib/events";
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
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

const progress = (note: string) => ({ note, at: "2026-11-17T11:50:00.000Z" });

describe("the BLOCKED marker (text only, not a status)", () => {
  it("is on an item whose last progress note starts with BLOCKED", () => {
    for (const status of ["in_progress", "reviewing", "stalled"]) {
      expect(cardView(task("T-1", { status, last_progress: progress("BLOCKED: which table?") })).waitingForAnswer, status).toBe(true);
    }
    expect(cardView(task("T-1", { status: "in_progress", last_progress: progress("  BLOCKED: leading space") })).waitingForAnswer).toBe(true);
  });

  it("is not on anything else", () => {
    for (const note of ["Working on it", "Not BLOCKED at all", "blocked: lower case", "", "I was BLOCKED yesterday"]) {
      expect(cardView(task("T-1", { status: "in_progress", last_progress: progress(note) })).waitingForAnswer, note).toBe(false);
    }
    expect(cardView(task("T-1", { status: "in_progress", last_progress: null })).waitingForAnswer).toBe(false);
    // an item that nobody works on any more is not waiting for anybody
    for (const status of ["todo", "done", "cancelled", "in_review"]) {
      expect(cardView(task("T-1", { status, last_progress: progress("BLOCKED: x") })).waitingForAnswer, status).toBe(false);
    }
  });

  it("is shown in the backlog, on the board and in the detail, next to the status that does not change", async () => {
    const t = task("T-5", { title: "Stuck item", status: "in_progress", holder: "dev-1", last_progress: progress("BLOCKED: which table do I use?") });
    const other = task("T-6", { title: "Fine item", status: "in_progress", holder: "dev-2", last_progress: progress("Working on it") });
    mockBackend({ tasks: [t, other], details: { "T-5": detail(t, [event("created")]) } });

    const backlog = renderWithApp(<Backlog />, "/backlog");
    const row = (await screen.findByText("Stuck item")).closest("tr")!;
    expect(within(row).getByTestId("waiting-for-answer")).toHaveTextContent("Blocked, waiting for an answer");
    expect(within(row).getByText("In progress")).toBeInTheDocument(); // still the status
    expect(within(screen.getByText("Fine item").closest("tr")!).queryByTestId("waiting-for-answer")).not.toBeInTheDocument();
    backlog.unmount();

    mockBackend({ tasks: [t, other] });
    const board = renderWithApp(<Kanban />, "/kanban");
    const card = (await screen.findAllByTestId("card-id")).find((e) => e.textContent === "T-5")!.closest("article")!;
    expect(within(card).getByTestId("waiting-for-answer")).toBeInTheDocument();
    const fine = screen.getAllByTestId("card-id").find((e) => e.textContent === "T-6")!.closest("article")!;
    expect(within(fine).queryByTestId("waiting-for-answer")).not.toBeInTheDocument();
    board.unmount();

    mockBackend({ tasks: [t], details: { "T-5": detail(t, [event("created")]) } });
    renderWithApp(
      <Routes>
        <Route path="/task/:id" element={<TaskDetail id="T-5" />} />
      </Routes>,
      "/task/T-5",
    );
    const header = await screen.findByTestId("detail-header");
    expect(within(header).getByTestId("waiting-for-answer")).toBeInTheDocument();
  });
});

describe("notes in the history of the detail", () => {
  const item = task("T-5", { title: "Item", status: "in_progress", holder: "dev-1", last_progress: progress("BLOCKED: q") });
  function page(events: ReturnType<typeof event>[]) {
    mockBackend({ tasks: [item], details: { "T-5": detail(item, events) } });
    return renderWithApp(
      <Routes>
        <Route path="/task/:id" element={<TaskDetail id="T-5" />} />
      </Routes>,
      "/task/T-5",
    );
  }

  it("has a label for the event", () => {
    expect(eventLabel("note")).toBe("Note");
  });

  it("shows the sender, the recipient, the delivery and the text as markdown", async () => {
    page([
      event("created"),
      event("note", { session: null, to: "dev-1", delivery: "delivered", delivered_at: "2026-11-17T10:05:00.000Z", text: "Use **table A**.\n\n1. one\n2. two" }),
      event("note", { session: "rev-1", to: "dev-1", delivery: "queued", text: "second note" }),
      event("note", { session: null, to: "dev-1", delivery: "dropped", text: "too late" }),
    ]);
    const list = await screen.findByRole("list", { name: "Timeline" });
    const notes = [...list.querySelectorAll('li[data-kind="note"]')] as HTMLElement[];
    expect(notes).toHaveLength(3);
    const [delivered, queued, dropped] = notes;
    expect(within(delivered).getByText("Note")).toBeInTheDocument();
    expect(delivered).toHaveTextContent("From architect");
    expect(delivered).toHaveTextContent("to dev-1");
    expect(within(delivered).getByTestId("note-delivery")).toHaveTextContent(/Delivered/);
    expect(within(delivered).getByText("table A").tagName).toBe("STRONG"); // markdown
    expect(within(delivered).getAllByRole("listitem")).toHaveLength(2);
    expect(queued).toHaveTextContent("From rev-1");
    expect(within(queued).getByTestId("note-delivery")).toHaveTextContent(/Queued/);
    expect(within(dropped).getByTestId("note-delivery")).toHaveTextContent(/Dropped/);
  });

  it("a hostile note stays text", async () => {
    const { container } = page([event("note", { to: "dev-1", delivery: "queued", text: "<script>alert(1)</script> [x](javascript:alert(1))" })]);
    await screen.findByRole("list", { name: "Timeline" });
    expect(container.querySelector("script")).toBeNull();
    expect(container.querySelector("a[href^='javascript']")).toBeNull();
  });
});
