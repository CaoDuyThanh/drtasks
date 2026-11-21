// The search box of the backlog, the board and the Gantt chart searches the text of the items
// (through /ui/api/search), not only the titles, and says which field matched.
import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Backlog } from "./Backlog";
import { Gantt } from "./Gantt";
import { Kanban } from "./Kanban";
import type { SearchResult } from "@/lib/api";
import { FIELD_LABELS } from "@/lib/search";
import { FakeEventSource } from "@/test/fakeEventSource";
import { task } from "@/test/fixtures";
import { mockBackend } from "@/test/mockApi";
import { renderWithApp } from "@/test/render";

beforeEach(() => {
  FakeEventSource.reset();
  vi.stubGlobal("EventSource", FakeEventSource);
  localStorage.clear();
  vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(1000);
});
afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

function items() {
  return [
    task("T-1", { title: "Plan the migration", description: "move the database", status: "in_progress", created_at: "2026-11-05T08:00:00.000Z", first_started_at: "2026-11-06T08:00:00.000Z" }),
    task("T-2", { title: "Fix the form", description: "the form loses focus <script>alert(1)</script> and [x](javascript:alert(1))", created_at: "2026-11-07T08:00:00.000Z" }),
    task("T-3", { title: "Other thing", acceptance: "1. check the zebra stripes", created_at: "2026-11-08T08:00:00.000Z" }),
    task("T-4", { title: "Dropped zebra work", status: "cancelled", cancelled_at: "2026-11-09T08:00:00.000Z", cancel_reason: "zebra", created_at: "2026-11-08T09:00:00.000Z" }),
  ];
}

const url = () => screen.getByTestId("location").textContent!;
const box = () => screen.getByLabelText("Search") as HTMLInputElement;

describe("the Backlog", () => {
  async function backlog(path: string, over: Parameters<typeof mockBackend>[0] = {}) {
    const backend = mockBackend({ tasks: items(), ...over });
    renderWithApp(<Backlog />, path);
    await screen.findByRole("treegrid");
    return backend;
  }
  const shownTitles = () => within(screen.getByRole("treegrid")).queryAllByRole("row").filter((r) => r.getAttribute("aria-level")).map((r) => r.querySelector('td[data-label="Title:"]')?.textContent);

  it("finds an item by a word in its description or acceptance criteria, which the title search could not", async () => {
    await backlog("/backlog?q=zebra");
    await waitFor(() => expect(shownTitles().some((t) => t?.includes("Other thing"))).toBe(true));
    expect(shownTitles().filter((t) => t?.includes("Plan the migration"))).toHaveLength(0);
  });

  it("says which field matched, with the excerpt, as plain text", async () => {
    await backlog("/backlog?q=zebra");
    const line = await screen.findByTestId("search-match");
    expect(line).toHaveTextContent("Matched in acceptance criteria");
    expect(line).toHaveTextContent("1. check the [zebra] stripes");
    expect(line.closest("tr")).toHaveTextContent("Other thing");
  });

  it("shows nothing extra for a match in the title: the title is right there", async () => {
    await backlog("/backlog?q=migration");
    await waitFor(() => expect(shownTitles()).toHaveLength(1));
    expect(screen.queryByTestId("search-match")).not.toBeInTheDocument();
  });

  it("asks the read-only search route with the text, cancelled items included (the page hides them itself) and the biggest limit", async () => {
    const backend = await backlog("/backlog?q=database");
    await waitFor(() => expect(backend.calls.some((c) => c.startsWith("/ui/api/search"))).toBe(true));
    const call = backend.calls.find((c) => c.startsWith("/ui/api/search"))!;
    const params = new URLSearchParams(call.split("?")[1]);
    expect(params.get("q")).toBe("database");
    expect(params.get("include_cancelled")).toBe("1");
    expect(params.get("limit")).toBe("200");
    expect(call).not.toContain("token");
  });

  it("makes no request when there is nothing to search for", async () => {
    const backend = await backlog("/backlog");
    await new Promise((r) => setTimeout(r, 400));
    expect(backend.calls.filter((c) => c.startsWith("/ui/api/search"))).toHaveLength(0);
  });

  it("typing searches after a short pause, and the URL keeps the search", async () => {
    const backend = await backlog("/backlog");
    await userEvent.type(box(), "zebra");
    expect(url()).toBe("/backlog?q=zebra");
    await waitFor(() => expect(backend.calls.filter((c) => c.startsWith("/ui/api/search"))).toHaveLength(1)); // one request for the word, not one per letter
    await screen.findByTestId("search-match");
  });

  it("keeps showing title matches while the answer is on its way, and when the search fails", async () => {
    await backlog("/backlog?q=migration", { search: "error" });
    await waitFor(() => expect(shownTitles()).toEqual(expect.arrayContaining([expect.stringContaining("Plan the migration")])));
    expect(shownTitles().filter((t) => t?.includes("Other thing"))).toHaveLength(0);
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("says when only the best matches are shown", async () => {
    const result: SearchResult = {
      total: 350,
      shown: 200,
      limit: 200,
      partial: false,
      hits: [{ id: "T-3", kind: "task", status: "todo", title: "Other thing", project: "drtasks", field: "title", excerpt: "[Other] thing", score: -1 }],
    };
    await backlog("/backlog?q=other", { search: () => result });
    expect(await screen.findByText(/best 200 of 350/)).toBeInTheDocument();
  });

  it("a search is a filter like the others: Clear filters empties it", async () => {
    await backlog("/backlog?q=zebra&kind=task");
    await userEvent.click(await screen.findByRole("button", { name: "Clear filters" }));
    expect(url()).toBe("/backlog");
    expect(box().value).toBe("");
  });

  it("the search box is labelled for what it does", async () => {
    await backlog("/backlog");
    expect(box()).toHaveAttribute("placeholder", expect.stringMatching(/text/i));
  });

  it("a live refresh asks the search again", async () => {
    const backend = await backlog("/backlog?q=zebra");
    await screen.findByTestId("search-match");
    act(() => {
      FakeEventSource.last.open();
      FakeEventSource.last.emit("hello", "0");
    });
    const before = backend.calls.filter((c) => c.startsWith("/ui/api/search")).length;
    act(() => FakeEventSource.last.emit("change", "1"));
    await waitFor(() => expect(backend.calls.filter((c) => c.startsWith("/ui/api/search")).length).toBeGreaterThan(before));
  });
});

describe("a hostile excerpt", () => {
  it("stays text: no script element, no javascript: link", async () => {
    mockBackend({ tasks: items() });
    const { container } = renderWithApp(<Backlog />, "/backlog?q=focus");
    const line = await screen.findByTestId("search-match");
    expect(line).toHaveTextContent("<script>alert(1)</script>");
    expect(container.querySelector("script")).toBeNull();
    expect(container.querySelector("a[href^='javascript']")).toBeNull();
  });
});

describe("the Kanban board", () => {
  const ids = () => screen.queryAllByTestId("card-id").map((e) => e.textContent);

  it("searches the same fields and says which one matched on the card", async () => {
    mockBackend({ tasks: items() });
    renderWithApp(<Kanban />, "/kanban?q=zebra");
    const line = await screen.findByTestId("search-match");
    expect(line).toHaveTextContent("Matched in acceptance criteria");
    expect(ids()).toEqual(["T-3"]);
  });

  it("still hides a cancelled item that matches, unless the Cancelled filter is on", async () => {
    mockBackend({ tasks: items() });
    renderWithApp(<Kanban />, "/kanban?q=zebra");
    await screen.findByTestId("search-match");
    expect(ids()).not.toContain("T-4");
    await userEvent.click(screen.getByLabelText("Show cancelled"));
    await waitFor(() => expect(ids()).toContain("T-4"));
  });
});

describe("the Gantt chart", () => {
  const rows = () => screen.queryAllByTestId(/^row-T-/).map((r) => r.dataset.testid!.replace("row-", ""));

  it("searches the same fields and says which one matched in the row's description and tooltip", async () => {
    mockBackend({ tasks: items() });
    renderWithApp(<Gantt />, "/gantt?q=zebra");
    await screen.findByRole("treegrid", { name: "Timeline" });
    await waitFor(() => expect(rows()).toEqual(["T-3"]));
    const link = within(screen.getByTestId("row-T-3")).getByRole("link");
    expect(document.getElementById(link.getAttribute("aria-describedby")!)!.textContent).toContain("Matched in acceptance criteria");
    await userEvent.hover(link);
    expect(screen.getByTestId("gantt-tooltip")).toHaveTextContent("Matched in acceptance criteria");
  });

  it("hides cancelled matches unless asked", async () => {
    mockBackend({ tasks: items() });
    renderWithApp(<Gantt />, "/gantt?q=zebra");
    await screen.findByRole("treegrid", { name: "Timeline" });
    await waitFor(() => expect(rows()).toEqual(["T-3"]));
    expect(rows()).not.toContain("T-4");
  });
});

describe("the field names", () => {
  it("are words a person can read", () => {
    expect(FIELD_LABELS).toMatchObject({
      title: "title",
      description: "description",
      acceptance: "acceptance criteria",
      feedback: "feedback",
      review: "review comment",
      cancel: "cancel reason",
      note: "note",
      progress: "progress note",
    });
  });
});
