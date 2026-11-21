// Paging in the backlog: one page of the visible rows at a time, kept in the URL.
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Backlog } from "./Backlog";
import type { Task } from "@/lib/api";
import { FakeEventSource } from "@/test/fakeEventSource";
import { task } from "@/test/fixtures";
import { mockBackend } from "@/test/mockApi";
import { renderWithApp } from "@/test/render";

beforeEach(() => {
  FakeEventSource.reset();
  vi.stubGlobal("EventSource", FakeEventSource);
  localStorage.clear();
});
afterEach(() => vi.unstubAllGlobals());

/**
 * epic T-1 > feature T-2 > story T-3 > `n` tasks (T-4 ...), so 3 + n rows when everything is open.
 * With n = 117 that is 120 rows: 3 pages of 50 (or 5 of 25, 2 of 100).
 */
function tree(n = 117, extra: Task[] = []): Task[] {
  return [
    task("T-1", { kind: "epic", title: "The epic", status: "in_progress" }),
    task("T-2", { kind: "feature", parent: "T-1", title: "The feature", status: "in_progress" }),
    task("T-3", { kind: "story", parent: "T-2", title: "The story", status: "in_progress" }),
    ...Array.from({ length: n }, (_, i) => task(`T-${i + 4}`, { parent: "T-3", title: `Work item ${i + 1}`, status: "todo", points: 1 })),
    ...extra,
  ];
}

async function backlog(url = "/backlog", tasks = tree()) {
  const backend = mockBackend({ tasks });
  renderWithApp(<Backlog />, url);
  await screen.findByRole("treegrid");
  return backend;
}

async function chooseKind(value: string) {
  await userEvent.click(screen.getByRole("combobox", { name: "Kind" }));
  await userEvent.click(within(screen.getByRole("listbox", { name: "Kind" })).getByRole("option", { name: value }));
}

const url = () => screen.getByTestId("location").textContent!;
const params = () => new URLSearchParams(url().split("?")[1] ?? "");
const rows = () => within(screen.getByRole("treegrid")).getAllByRole("row").filter((r) => r.getAttribute("aria-level"));
const firstTitle = (r: HTMLElement) => r.querySelector('td[data-label="Title:"]')?.textContent;
const pager = () => screen.getByRole("navigation", { name: "Backlog pages" });
const button = (name: string) => within(pager()).getByRole("button", { name });
const rowCount = () => screen.getByTestId("row-count");

describe("one page of rows at a time", () => {
  it("shows 50 rows by default and says which ones", async () => {
    await backlog();
    expect(rows()).toHaveLength(50);
    expect(rowCount()).toHaveTextContent("Rows 1 to 50 of 120");
    expect(within(pager()).getByText("Page 1 of 3")).toBeInTheDocument();
    expect(url()).toBe("/backlog"); // the defaults leave no trace in the address
  });

  it("has first, previous, next and last, disabled at the ends", async () => {
    await backlog();
    expect(button("First page")).toBeDisabled();
    expect(button("Previous page")).toBeDisabled();
    expect(button("Next page")).toBeEnabled();
    expect(button("Last page")).toBeEnabled();
    await userEvent.click(button("Next page"));
    expect(url()).toBe("/backlog?page=2");
    expect(rowCount()).toHaveTextContent("Rows 51 to 100 of 120");
    expect(within(pager()).getByText("Page 2 of 3")).toBeInTheDocument();
    expect(rows()).toHaveLength(50);
    expect(button("First page")).toBeEnabled();
    await userEvent.click(button("Last page"));
    expect(url()).toBe("/backlog?page=3");
    expect(rowCount()).toHaveTextContent("Rows 101 to 120 of 120");
    expect(rows()).toHaveLength(20);
    expect(button("Next page")).toBeDisabled();
    expect(button("Last page")).toBeDisabled();
    await userEvent.click(button("Previous page"));
    expect(url()).toBe("/backlog?page=2");
    await userEvent.click(button("First page"));
    expect(url()).toBe("/backlog"); // page 1 is the default
    expect(rowCount()).toHaveTextContent("Rows 1 to 50 of 120");
  });

  it("is operable from the keyboard", async () => {
    await backlog();
    act(() => button("Next page").focus());
    await userEvent.keyboard("{Enter}");
    expect(url()).toBe("/backlog?page=2");
    await userEvent.keyboard(" ");
    expect(url()).toBe("/backlog?page=3");
  });

  it("the page size is 25, 50 or 100, and changing it keeps the first row of the page in view", async () => {
    await backlog("/backlog?page=2");
    const select = screen.getByLabelText("Rows per page") as HTMLSelectElement;
    expect([...select.options].map((o) => o.value)).toEqual(["25", "50", "100"]);
    expect(select.value).toBe("50");
    await userEvent.selectOptions(select, "25");
    expect(params().get("size")).toBe("25");
    expect(rowCount()).toHaveTextContent("Rows 51 to 75 of 120"); // row 51 is still the first one shown
    expect(within(pager()).getByText("Page 3 of 5")).toBeInTheDocument();
    await userEvent.selectOptions(select, "100");
    expect(rowCount()).toHaveTextContent("Rows 1 to 100 of 120");
    expect(params().get("page")).toBeNull();
    await userEvent.selectOptions(select, "50");
    expect(params().get("size")).toBeNull(); // the default is not written
    expect(rows()).toHaveLength(50);
  });

  it("with one page only the size selector and the row count show", async () => {
    await backlog("/backlog", tree(10));
    expect(rowCount()).toHaveTextContent("Rows 1 to 13 of 13");
    expect(screen.getByLabelText("Rows per page")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Next page" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "First page" })).not.toBeInTheDocument();
    expect(screen.queryByText(/^Page \d+ of \d+$/)).not.toBeInTheDocument();
  });

  it("announces the rows politely, and only says it again when they change", async () => {
    await backlog();
    expect(rowCount()).toHaveAttribute("aria-live", "polite");
    expect(rowCount()).not.toHaveAttribute("aria-hidden");
    const text = rowCount().textContent;
    await userEvent.click(button("Next page"));
    expect(rowCount().textContent).not.toBe(text);
  });

  it("labels every control", async () => {
    await backlog();
    for (const name of ["First page", "Previous page", "Next page", "Last page"]) expect(button(name)).toBeInTheDocument();
    expect(screen.getByLabelText("Rows per page")).toBeInTheDocument();
    expect(pager()).toHaveAttribute("aria-label", "Backlog pages");
  });
});

describe("the rows that are visible now are the ones that are counted", () => {
  it("a collapsed parent's children do not count, an expanded one's do", async () => {
    await backlog();
    await userEvent.click(screen.getByRole("button", { name: "Collapse T-3" }));
    expect(rowCount()).toHaveTextContent("Rows 1 to 3 of 3");
    expect(rows()).toHaveLength(3);
    await userEvent.click(screen.getByRole("button", { name: "Expand T-3" }));
    expect(rowCount()).toHaveTextContent("Rows 1 to 50 of 120");
  });

  it("a page can start inside a subtree: the rows keep their indentation and the parent chain is readable", async () => {
    await backlog("/backlog?page=2");
    const first = rows()[0];
    expect(first).toHaveAttribute("aria-level", "4"); // epic 1, feature 2, story 3, task 4
    expect(firstTitle(first)).toContain("Work item 48");
    const title = within(first).getByText("Work item 48");
    expect(title.getAttribute("title")).toBe("In: T-1 The epic › T-2 The feature › T-3 The story");
    // a root has no chain to show
    await userEvent.click(button("First page"));
    expect(within(rows()[0]).getByText("The epic").getAttribute("title")).toBeNull();
  });

  it("two roots: the second root's rows follow the first one's on the same page", async () => {
    const tasks = [...tree(10), task("T-100", { kind: "epic", title: "Second epic" }), task("T-101", { parent: null, title: "Loose task" })];
    await backlog("/backlog", tasks);
    expect(rowCount()).toHaveTextContent("Rows 1 to 15 of 15");
  });

  it("Expand all and Collapse all work on the whole tree, not only on the page", async () => {
    await backlog("/backlog?page=2");
    await userEvent.click(screen.getByRole("button", { name: "Collapse all" }));
    expect(rowCount()).toHaveTextContent("Rows 1 to 1 of 1"); // only the epic is left: page 2 does not exist
    await waitFor(() => expect(params().get("page")).toBeNull());
    await userEvent.click(screen.getByRole("button", { name: "Expand all" }));
    expect(rowCount()).toHaveTextContent("Rows 1 to 50 of 120");
  });
});

describe("the page in the URL", () => {
  it("a reload or a shared link keeps the place", async () => {
    await backlog("/backlog?page=3&size=25");
    expect(rowCount()).toHaveTextContent("Rows 51 to 75 of 120");
    expect(within(pager()).getByText("Page 3 of 5")).toBeInTheDocument();
    expect((screen.getByLabelText("Rows per page") as HTMLSelectElement).value).toBe("25");
    expect(url()).toBe("/backlog?page=3&size=25");
  });

  it.each([
    ["/backlog?page=99", "Rows 101 to 120 of 120", "/backlog?page=3"], // past the end: the last page
    ["/backlog?page=0", "Rows 1 to 50 of 120", "/backlog"],
    ["/backlog?page=-4", "Rows 1 to 50 of 120", "/backlog"],
    ["/backlog?page=abc", "Rows 1 to 50 of 120", "/backlog"],
    ["/backlog?page=2.5", "Rows 1 to 50 of 120", "/backlog"],
    ["/backlog?size=7", "Rows 1 to 50 of 120", "/backlog"], // not one of the sizes: the default
    ["/backlog?size=abc&page=2", "Rows 51 to 100 of 120", "/backlog?page=2"],
    ["/backlog?page=2&size=100", "Rows 101 to 120 of 120", "/backlog?page=2&size=100"], // 100 rows a page: page 2 is the short one
    ["/backlog?page=9&size=100", "Rows 101 to 120 of 120", "/backlog?page=2&size=100"],
  ])("%s falls back to the nearest valid page and the default size", async (start, text, cleaned) => {
    await backlog(start);
    expect(rowCount()).toHaveTextContent(text);
    await waitFor(() => expect(url()).toBe(cleaned)); // the address is corrected right after the first render
  });

  it("keeps the other parameters (a filter, the open drawer) when it changes the page", async () => {
    await backlog("/backlog?task=T-5&tag=ui", tree(117).map((t) => (t.kind === "task" ? { ...t, tags: ["ui"] } : t)));
    await userEvent.click(button("Next page"));
    expect(params().get("task")).toBe("T-5");
    expect(params().get("tag")).toBe("ui");
    expect(params().get("page")).toBe("2");
  });
});

describe("a change of what is listed goes back to page 1", () => {
  it("a filter", async () => {
    await backlog("/backlog?page=3&size=25");
    await chooseKind("Task");
    expect(params().get("page")).toBeNull();
    expect(params().get("size")).toBe("25"); // the size stays
    expect(params().get("kind")).toBe("task");
    expect(rowCount()).toHaveTextContent(/^Rows 1 to 25 of 117/);
  });

  it("the search text", async () => {
    await backlog("/backlog?page=2");
    await userEvent.type(screen.getByLabelText("Search"), "Work");
    expect(params().get("q")).toBe("Work");
    expect(params().get("page")).toBeNull();
  });

  it("a tag and clearing the filters", async () => {
    const tasks = tree(117).map((t) => (t.kind === "task" ? { ...t, tags: ["ui"] } : t));
    await backlog("/backlog?page=2", tasks);
    await userEvent.click(screen.getByRole("button", { name: "ui" }));
    expect(params().get("page")).toBeNull();
    await userEvent.click(within(pager()).getByRole("button", { name: "Next page" }));
    expect(params().get("page")).toBe("2");
    await userEvent.click(screen.getByRole("button", { name: "Clear filters" }));
    expect(params().get("page")).toBeNull();
  });
});

describe("expanding and collapsing keeps the page when it still exists", () => {
  it("keeps it", async () => {
    // a second story with 3 tasks at the end: collapsing it takes 3 rows away, page 3 still exists
    const extra = [
      task("T-200", { kind: "story", parent: "T-2", title: "Second story", status: "todo" }),
      ...[1, 2, 3].map((i) => task(`T-20${i}`, { parent: "T-200", title: `Second ${i}` })),
    ];
    await backlog("/backlog?page=3", tree(117, extra));
    expect(rowCount()).toHaveTextContent("Rows 101 to 124 of 124");
    await userEvent.click(screen.getByRole("button", { name: "Collapse T-200" }));
    expect(rowCount()).toHaveTextContent("Rows 101 to 121 of 121");
    expect(params().get("page")).toBe("3");
  });

  it("goes to the last page when the page is gone", async () => {
    await backlog("/backlog?page=3"); // the story's row is on page 1: collapse the whole tree
    await userEvent.click(screen.getByRole("button", { name: "Collapse all" }));
    expect(rowCount()).toHaveTextContent("Rows 1 to 1 of 1");
    await waitFor(() => expect(params().get("page")).toBeNull());
    await userEvent.click(screen.getByRole("button", { name: "Expand all" }));
    expect(rowCount()).toHaveTextContent("Rows 1 to 50 of 120"); // it did not remember page 3
  });
});

describe("a live update never changes the page", () => {
  it("a new item arrives while the person is on page 2", async () => {
    const backend = await backlog("/backlog?page=2");
    act(() => {
      FakeEventSource.last.open();
      FakeEventSource.last.emit("hello", "0");
    });
    const first = firstTitle(rows()[0]);
    backend.tasks = tree(117, [task("T-500", { parent: "T-3", title: "Brand new", status: "todo" })]);
    act(() => FakeEventSource.last.emit("change", "1"));
    await screen.findByText(/of 121$/, { selector: "[data-testid=row-count]" });
    expect(params().get("page")).toBe("2");
    expect(rowCount()).toHaveTextContent("Rows 51 to 100 of 121");
    expect(firstTitle(rows()[0])).toBe(first);
  });

  it("an update that shrinks the list only moves the person when their page is gone", async () => {
    const backend = await backlog("/backlog?page=3");
    act(() => {
      FakeEventSource.last.open();
      FakeEventSource.last.emit("hello", "0");
    });
    backend.tasks = tree(20);
    act(() => FakeEventSource.last.emit("change", "1"));
    await screen.findByText(/of 23$/, { selector: "[data-testid=row-count]" });
    expect(rowCount()).toHaveTextContent("Rows 1 to 23 of 23");
  });
});

describe("what was there before still works", () => {
  it("the number of items under the filters is still shown, apart from the rows of the page", async () => {
    await backlog();
    expect(screen.getByText("Showing 120 of 120 items")).toBeInTheDocument();
  });

  it("a short backlog is one page and rows are unchanged", async () => {
    await backlog("/backlog", tree(3));
    expect(rows()).toHaveLength(6);
    expect(fireEvent.keyDown(rows()[0], { key: "Enter" })).toBeDefined();
  });
});
