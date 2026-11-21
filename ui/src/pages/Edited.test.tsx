// An item that was edited (`drtasks edit`): the history says what changed and keeps the previous
// text; the header says when it was last edited; the lists follow through the change stream. The UI
// stays read-only: there is no edit form.
import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { Route, Routes } from "react-router-dom";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Backlog } from "./Backlog";
import { Kanban } from "./Kanban";
import { TaskDetail } from "@/components/TaskDetail";
import type { Task, TaskEvent } from "@/lib/api";
import { eventLabel, parseEdit } from "@/lib/events";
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

const edited = (changes: Record<string, { old: unknown; new: unknown }>, over: Partial<TaskEvent> = {}): TaskEvent =>
  event("edited", { at: "2026-11-17T09:00:00.000Z", text: JSON.stringify(changes), ...over });

describe("parseEdit", () => {
  it("reads the changed fields in a fixed order with their labels", () => {
    const e = edited({ parent: { old: "T-2", new: null }, title: { old: "A", new: "B" }, acceptance: { old: "1. a", new: "1. b" }, points: { old: 2, new: 5 } });
    const changes = parseEdit(e)!;
    expect(changes.map((c) => c.field)).toEqual(["title", "acceptance", "points", "parent"]);
    expect(changes.map((c) => c.label)).toEqual(["Title", "Acceptance criteria", "Points", "Parent"]);
    expect(changes.map((c) => c.text)).toEqual([false, true, false, false]);
    expect(changes[2]).toMatchObject({ old: 2, new: 5 });
    expect(changes[3]).toMatchObject({ old: "T-2", new: null });
  });

  it("an unknown field is shown with a readable name and kept after the known ones", () => {
    const changes = parseEdit(edited({ some_new_field: { old: "x", new: "y" }, title: { old: "A", new: "B" } }))!;
    expect(changes.map((c) => c.field)).toEqual(["title", "some_new_field"]);
    expect(changes[1].label).toBe("Some new field");
  });

  it.each([[null], ["not json"], ["[1,2]"], ["42"], ["null"], [""]])("a text that is not an object of changes (%j) gives null", (text) => {
    expect(parseEdit(event("edited", { text }))).toBeNull();
  });

  it("an entry that is not an {old, new} pair is skipped, and an event of another kind is not an edit", () => {
    expect(parseEdit(event("edited", { text: JSON.stringify({ title: "oops", points: { old: 1, new: 2 } }) }))!.map((c) => c.field)).toEqual(["points"]);
    expect(parseEdit(event("note", { text: JSON.stringify({ title: { old: "a", new: "b" } }) }))).toBeNull();
  });

  it("has a label", () => {
    expect(eventLabel("edited")).toBe("Edited");
  });
});

describe("the history of an edited item", () => {
  function page(t: Task, events: TaskEvent[]) {
    mockBackend({ tasks: [t], details: { [t.id]: detail(t, events) } });
    return renderWithApp(
      <Routes>
        <Route path="/task/:id" element={<TaskDetail id={t.id} />} />
      </Routes>,
      `/task/${t.id}`,
    );
  }
  const base = () => task("T-1", { title: "New title", status: "todo", description: "New description", acceptance: "1. new", edited_at: "2026-11-17T09:00:00.000Z" });

  it("shows an Edited entry with who edited and what changed", async () => {
    page(base(), [
      event("created"),
      edited({ title: { old: "Old title", new: "New title" }, points: { old: 2, new: 5 }, role: { old: "dev", new: "designer" }, parent: { old: null, new: "T-9" } }, { session: "architect-1" }),
    ]);
    const list = await screen.findByRole("list", { name: "Timeline" });
    const entry = within(list).getAllByRole("listitem").find((li) => li.getAttribute("data-kind") === "edited")!;
    expect(within(entry).getByText("Edited")).toBeInTheDocument();
    expect(entry).toHaveTextContent("architect-1");
    const fields = within(entry).getByRole("list", { name: "Changed fields" });
    expect(within(fields).getByText(/Title changed from/)).toHaveTextContent('Title changed from "Old title" to "New title"');
    expect(within(fields).getByText(/Points changed from/)).toHaveTextContent("Points changed from 2 to 5");
    expect(within(fields).getByText(/Parent changed from/)).toHaveTextContent("Parent changed from none to T-9");
    // the field name of the event is a role: shown as such
    expect(fields).toHaveTextContent("Role changed from dev to designer");
  });

  it("the person is named when no session edited", async () => {
    page(base(), [event("created"), edited({ points: { old: 1, new: 2 } })]);
    const list = await screen.findByRole("list", { name: "Timeline" });
    expect(within(list).getByText("Edited").closest("li")).toHaveTextContent("the person");
  });

  it("keeps the previous text of a description and of acceptance criteria collapsed, as markdown", async () => {
    page(base(), [
      event("created"),
      edited({ description: { old: "Old **bold** description\n\n- one\n- two", new: "New description" }, acceptance: { old: "1. old rule\n2. second", new: "1. new" } }),
    ]);
    const list = await screen.findByRole("list", { name: "Timeline" });
    const entry = within(list).getAllByRole("listitem").find((li) => li.getAttribute("data-kind") === "edited")!;
    const details = Array.from(entry.querySelectorAll("details"));
    expect(details).toHaveLength(2);
    for (const d of details) expect(d.open).toBe(false); // collapsed
    expect(within(details[0]).getByText(/Previous version/)).toBeInTheDocument();
    expect(details[0].querySelector("strong")).toHaveTextContent("bold"); // markdown
    expect(details[0].querySelectorAll("li")).toHaveLength(2);
    expect(details[1].querySelector("ol")).not.toBeNull();
    // each summary says which field it belongs to
    expect(within(details[0]).getByText(/Previous version/).closest("summary")).toHaveAccessibleName(/description/i);
    expect(within(details[1]).getByText(/Previous version/).closest("summary")).toHaveAccessibleName(/acceptance criteria/i);
    // the previous version opens on a click
    await userEvent.click(within(details[0]).getByText(/Previous version/));
    expect(details[0].open).toBe(true);
  });

  it("hostile old text stays text: no script, no javascript: link, no raw markup", async () => {
    const hostile = '<script>window.hacked = true</script><img src=x onerror="window.hacked=true">\n\n[click](javascript:alert(1)) [ok](https://example.com/x)\n\n<b>raw</b>';
    const { container } = page(base(), [event("created"), edited({ description: { old: hostile, new: "fine" }, title: { old: "<script>alert(1)</script> **t**", new: "New title" } })]);
    await screen.findByRole("list", { name: "Timeline" });
    expect(container.querySelector("script")).toBeNull();
    expect(container.querySelector("img")).toBeNull();
    expect(container.querySelector("a[href^='javascript']")).toBeNull();
    expect(container.querySelector("details b")).toBeNull();
    expect(container.querySelector("details a[href='https://example.com/x']")).toHaveAttribute("rel", "noopener noreferrer");
    expect((window as unknown as { hacked?: boolean }).hacked).toBeUndefined();
    // a title is plain text: the markup shows as the characters it is
    expect(screen.getByText(/Title changed from/)).toHaveTextContent('"<script>alert(1)</script> **t**"');
    expect(container.querySelector("[data-field=title] strong")).toBeNull();
  });

  it("an edit whose text cannot be read still shows as an Edited entry, with the text as text", async () => {
    const { container } = page(base(), [event("created"), event("edited", { text: "<b>not json</b>" })]);
    const list = await screen.findByRole("list", { name: "Timeline" });
    expect(within(list).getByText("Edited")).toBeInTheDocument();
    expect(container.querySelector("li[data-kind=edited] b")).toBeNull();
    expect(list).toHaveTextContent("not json");
  });

  it("an edit inside a review round stays in the round", async () => {
    page(base(), [
      event("created"),
      event("completed", { text: "done" }),
      edited({ points: { old: 1, new: 3 } }),
      event("rejected", { text: "no" }),
    ]);
    const round = await screen.findByRole("group", { name: "Review round 1" });
    expect(within(round).getByText("Edited")).toBeInTheDocument();
  });

  it("the header says when the item was last edited, and says nothing for an item that never was", async () => {
    const { unmount } = page(base(), [event("created"), edited({ points: { old: 1, new: 2 } })]);
    const header = await screen.findByTestId("detail-header");
    const marker = within(header).getByTestId("edited-marker");
    expect(marker).toHaveTextContent("Edited 3 hours ago");
    expect(marker.querySelector("time")).toHaveAttribute("datetime", "2026-11-17T09:00:00.000Z");
    expect(marker.querySelector("time")).toHaveAttribute("title");
    unmount();
    page(task("T-2", { title: "Never edited" }), [event("created")]);
    expect(await screen.findByTestId("detail-header")).toBeInTheDocument();
    expect(screen.queryByTestId("edited-marker")).not.toBeInTheDocument();
  });

  it("there is no edit form: nothing in the detail is editable", async () => {
    const { container } = page(base(), [event("created"), edited({ title: { old: "a", new: "b" } })]);
    await screen.findByTestId("detail-header");
    expect(container.querySelector("input, textarea, select, [contenteditable]")).toBeNull();
    expect(screen.queryByRole("button", { name: /edit/i })).not.toBeInTheDocument();
  });
});

describe("the lists follow an edit through the change stream", () => {
  it("the backlog shows the new title and points at once, and keeps its sort and page", async () => {
    const before = [task("T-1", { title: "Old title", points: 2, status: "todo" }), task("T-2", { title: "Other", points: 3, status: "todo" })];
    const backend = mockBackend({ tasks: before });
    renderWithApp(<Backlog />, "/backlog?sort=points&dir=desc");
    await screen.findByRole("treegrid");
    expect(screen.getByRole("treegrid")).toHaveTextContent("Old title");
    act(() => {
      FakeEventSource.last.open();
      FakeEventSource.last.emit("hello", "0");
    });
    backend.tasks = [task("T-1", { title: "Edited title", points: 8, status: "todo", edited_at: "2026-11-17T11:59:00.000Z" }), before[1]];
    act(() => FakeEventSource.last.emit("change", "1"));
    await waitFor(() => expect(screen.getByRole("treegrid")).toHaveTextContent("Edited title"));
    expect(screen.getByRole("treegrid")).not.toHaveTextContent("Old title");
    const rows = within(screen.getByRole("treegrid")).getAllByRole("row").slice(1);
    expect(rows[0]).toHaveTextContent("Edited title"); // 8 points now sorts first, descending
    expect(screen.getByTestId("location").textContent).toContain("sort=points");
  });

  it("the board shows a moved item under its new place and the new title", async () => {
    const before = [task("T-1", { title: "Old title", status: "todo" })];
    const backend = mockBackend({ tasks: before });
    renderWithApp(<Kanban />, "/backlog");
    await screen.findByText("Old title");
    act(() => {
      FakeEventSource.last.open();
      FakeEventSource.last.emit("hello", "0");
    });
    backend.tasks = [task("T-1", { title: "Edited title", status: "todo", edited_at: "2026-11-17T11:59:00.000Z" })];
    act(() => FakeEventSource.last.emit("change", "1"));
    await screen.findByText("Edited title");
    expect(screen.queryByText("Old title")).not.toBeInTheDocument();
  });

  it("an open detail refetches and shows the new entry", async () => {
    const t = task("T-1", { title: "Old title", status: "todo" });
    const backend = mockBackend({ tasks: [t], details: { "T-1": detail(t, [event("created")]) } });
    renderWithApp(
      <Routes>
        <Route path="/task/:id" element={<TaskDetail id="T-1" />} />
      </Routes>,
      "/task/T-1",
    );
    await screen.findByTestId("detail-header");
    expect(screen.queryByTestId("edited-marker")).not.toBeInTheDocument();
    act(() => {
      FakeEventSource.last.open();
      FakeEventSource.last.emit("hello", "0");
    });
    const after = task("T-1", { title: "Edited title", status: "todo", edited_at: "2026-11-17T11:59:00.000Z" });
    backend.tasks = [after];
    backend.details["T-1"] = detail(after, [event("created"), edited({ title: { old: "Old title", new: "Edited title" } })]);
    act(() => FakeEventSource.last.emit("change", "1"));
    await screen.findByTestId("edited-marker");
    expect(screen.getByText(/Title changed from/)).toBeInTheDocument();
  });
});
