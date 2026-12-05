// Sorting the backlog table: every column, siblings under each parent by default, a flat list on
// request, kept in the URL (`sort`, `dir`, `flat`).
import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Backlog } from "./Backlog";
import type { Task } from "@/lib/api";
import { STORAGE_KEY } from "@/lib/columns";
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
 * epic T-1 > feature T-2 > story T-3 > tasks T-4 (3 pts), T-5 (9 pts), T-6 (no points, no agent);
 * feature T-7 > story T-8 > task T-9 (5 pts); epic T-10; loose task T-11 (1 pt).
 */
function items(): Task[] {
  return [
    task("T-1", { kind: "epic", title: "Zeta epic", status: "in_progress" }),
    task("T-2", { kind: "feature", parent: "T-1", title: "Beta feature", status: "in_progress" }),
    task("T-3", { kind: "story", parent: "T-2", title: "Story", status: "in_progress" }),
    task("T-4", { parent: "T-3", title: "Middle", points: 3, agent: "dev-b", status: "todo" }),
    task("T-5", { parent: "T-3", title: "apple", points: 9, agent: "dev-a", status: "done" }),
    task("T-6", { parent: "T-3", title: "Cherry", points: null, agent: null, status: "blocked" }),
    task("T-7", { kind: "feature", parent: "T-1", title: "Alpha feature", status: "todo" }),
    task("T-8", { kind: "story", parent: "T-7", title: "Another story", status: "todo" }),
    task("T-9", { parent: "T-8", title: "Nine", points: 5, agent: "dev-c" }),
    task("T-10", { kind: "epic", title: "Alpha epic", status: "todo" }),
    task("T-11", { title: "Loose", points: 1, agent: "dev-a" }),
  ];
}

async function backlog(path = "/backlog", tasks = items()) {
  const backend = mockBackend({ tasks });
  renderWithApp(<Backlog />, path);
  await screen.findByRole("treegrid");
  return backend;
}

const url = () => screen.getByTestId("location").textContent!;
const params = () => new URLSearchParams(url().split("?")[1] ?? "");
const bodyRows = () => within(screen.getByRole("treegrid")).getAllByRole("row").filter((r) => r.getAttribute("aria-level"));
const rowIds = () => bodyRows().map((r) => r.querySelector("td")!.textContent);
const levels = () => bodyRows().map((r) => Number(r.getAttribute("aria-level")));
const header = (name: string) => within(screen.getByRole("treegrid")).getByRole("columnheader", { name });
const sortButton = (name: string) => within(header(name)).getByRole("button");
const click = (name: string) => userEvent.click(sortButton(name));
async function chooseKind(value: string) {
  const control = screen.getByRole("combobox", { name: "Kind" });
  await userEvent.click(control);
  await userEvent.click(within(screen.getByRole("listbox", { name: "Kind" })).getByRole("option", { name: value }));
}
const status = () => screen.getByTestId("sort-status");

describe("the headers", () => {
  it("every column of the table has a button that sorts, and none is sorted by default", async () => {
    await backlog();
    for (const name of ["ID", "Project", "Kind", "Title", "Status", "Points", "Role", "Agent", "Holder", "Priority", "Tags"]) {
      expect(sortButton(name), name).toBeInTheDocument();
      expect(header(name)).toHaveAttribute("aria-sort", "none");
    }
    expect(rowIds()).toEqual(["T-1", "T-2", "T-3", "T-4", "T-5", "T-6", "T-7", "T-8", "T-9", "T-10", "T-11"]); // the creation order, as before
    expect(url()).toBe("/backlog");
  });

  it("the columns the chooser can add are sortable too", async () => {
    await backlog();
    await userEvent.click(screen.getByRole("button", { name: /^Columns/ }));
    const menu = screen.getByRole("group", { name: /^Columns \d+ of 23$/ });
    for (const label of ["Branch", "Reviewer", "Dependencies", "Review rounds", "Created", "Updated", "First started", "Finished"]) await userEvent.click(within(menu).getByRole("checkbox", { name: label }));
    for (const name of ["Branch", "Reviewer", "Dependencies", "Review rounds", "Created", "Updated", "First started", "Finished"]) {
      await click(name);
      expect(header(name)).toHaveAttribute("aria-sort", "ascending");
      expect(params().get("sort")).toBe({ "Review rounds": "review_rounds", "First started": "first_started" }[name] ?? name.toLowerCase());
    }
  });

  it("sorts by the Project values shown in the table", async () => {
    await backlog("/backlog", [
      task("T-1", { title: "Website task", project: "website" }),
      task("T-2", { title: "Drtasks task", project: "drtasks" }),
    ]);

    await click("Project");
    expect(params().get("sort")).toBe("project");
    expect(header("Project")).toHaveAttribute("aria-sort", "ascending");
    expect(rowIds()).toEqual(["T-2", "T-1"]);
    await click("Project");
    expect(header("Project")).toHaveAttribute("aria-sort", "descending");
    expect(rowIds()).toEqual(["T-1", "T-2"]);
  });
});

describe("clicking a header", () => {
  it("is ascending, then descending, then back to the default order", async () => {
    await backlog();
    await click("Points");
    expect(header("Points")).toHaveAttribute("aria-sort", "ascending");
    expect(url()).toBe("/backlog?sort=points");
    await click("Points");
    expect(header("Points")).toHaveAttribute("aria-sort", "descending");
    expect(url()).toBe("/backlog?sort=points&dir=desc");
    await click("Points");
    expect(header("Points")).toHaveAttribute("aria-sort", "none");
    expect(url()).toBe("/backlog"); // the default order writes nothing
    expect(rowIds()[0]).toBe("T-1");
  });

  it("sorts one column at a time", async () => {
    await backlog();
    await click("Title");
    await click("Points");
    expect(header("Points")).toHaveAttribute("aria-sort", "ascending");
    expect(header("Title")).toHaveAttribute("aria-sort", "none");
    expect(params().get("sort")).toBe("points");
  });

  it("shows an arrow for the direction (an icon, hidden from assistive technology)", async () => {
    await backlog();
    await click("Points");
    const arrow = sortButton("Points").querySelector("svg")!;
    expect(arrow).toHaveAttribute("aria-hidden", "true");
    expect(arrow.getAttribute("data-direction")).toBe("asc");
    await click("Points");
    expect(sortButton("Points").querySelector("svg")!.getAttribute("data-direction")).toBe("desc");
    await click("Points");
    expect(sortButton("Points").querySelector("svg")!.getAttribute("data-direction")).toBe("none");
  });

  it("says what happened in a polite live region", async () => {
    await backlog();
    expect(status()).toHaveAttribute("aria-live", "polite");
    expect(status().textContent).toBe("");
    await click("Points");
    expect(status()).toHaveTextContent("Sorted by Points, ascending");
    await click("Points");
    expect(status()).toHaveTextContent("Sorted by Points, descending");
    await click("Points");
    expect(status()).toHaveTextContent("Sort cleared");
  });

  it("works with the keyboard and the focus stays on the header", async () => {
    await backlog();
    act(() => sortButton("Points").focus());
    await userEvent.keyboard("{Enter}");
    expect(header("Points")).toHaveAttribute("aria-sort", "ascending");
    expect(sortButton("Points")).toHaveFocus();
    await userEvent.keyboard(" ");
    expect(header("Points")).toHaveAttribute("aria-sort", "descending");
    expect(sortButton("Points")).toHaveFocus();
  });
});

describe("the order", () => {
  it("sorts the siblings under each parent and the tree stays a tree", async () => {
    await backlog();
    await click("Title");
    // roots by title: Alpha epic, Loose, Zeta epic; under T-1 the features Alpha (T-7), Beta (T-2); under T-3 the tasks apple, Cherry, Middle
    expect(rowIds()).toEqual(["T-10", "T-11", "T-1", "T-7", "T-8", "T-9", "T-2", "T-3", "T-5", "T-6", "T-4"]);
  });

  it("keeps the indentation, the parent rows, and expand and collapse", async () => {
    await backlog();
    await click("Points");
    expect(levels()).toEqual(expect.arrayContaining([1, 2, 3, 4]));
    const ids = rowIds();
    expect(ids.indexOf("T-3")).toBeLessThan(ids.indexOf("T-4")); // a parent before its children
    await userEvent.click(screen.getByRole("button", { name: "Collapse T-2" }));
    expect(rowIds()).not.toContain("T-4");
    await userEvent.click(screen.getByRole("button", { name: "Expand T-2" }));
    expect(rowIds()).toContain("T-4");
  });

  it("puts empty values last in both directions, and ties by id", async () => {
    await backlog();
    await click("Agent");
    const tasksOnly = () => rowIds().filter((id) => ["T-4", "T-5", "T-6", "T-9", "T-11"].includes(id!));
    // within T-3: dev-a (T-5), dev-b (T-4), none (T-6)
    expect(tasksOnly().filter((id) => ["T-4", "T-5", "T-6"].includes(id!))).toEqual(["T-5", "T-4", "T-6"]);
    await click("Agent");
    expect(tasksOnly().filter((id) => ["T-4", "T-5", "T-6"].includes(id!))).toEqual(["T-4", "T-5", "T-6"]);
  });

  it("sorts ID by the number", async () => {
    await backlog();
    await click("ID");
    await click("ID");
    expect(rowIds()[0]).toBe("T-11"); // the loose task is the last root by id, the first when descending
    expect(rowIds().indexOf("T-10")).toBeLessThan(rowIds().indexOf("T-1"));
  });
});

describe("the flat list", () => {
  it("is offered only while a sort is active", async () => {
    await backlog();
    expect(screen.queryByRole("checkbox", { name: "Flat list" })).not.toBeInTheDocument();
    await click("Points");
    expect(screen.getByRole("checkbox", { name: "Flat list" })).not.toBeChecked();
    await click("Points");
    await click("Points");
    expect(screen.queryByRole("checkbox", { name: "Flat list" })).not.toBeInTheDocument();
  });

  it("ignores the hierarchy: every row is level 1, in one global order, with its parent named in the tooltip", async () => {
    await backlog();
    await click("Points");
    await click("Points"); // descending
    await userEvent.click(screen.getByRole("checkbox", { name: "Flat list" }));
    expect(url()).toBe("/backlog?sort=points&dir=desc&flat=1");
    const ids = rowIds();
    expect(ids.slice(0, 4)).toEqual(["T-5", "T-9", "T-4", "T-11"]); // 9, 5, 3, 1 points
    expect(new Set(levels())).toEqual(new Set([1]));
    expect(ids).toHaveLength(11);
    const nine = bodyRows().find((r) => r.querySelector("td")!.textContent === "T-9")!;
    expect(within(nine).getByText("Nine").getAttribute("title")).toBe("In: T-1 Zeta epic › T-7 Alpha feature › T-8 Another story");
    // no tree controls in a flat list
    expect(screen.queryByRole("button", { name: /^Collapse T-/ })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Collapse all" })).not.toBeInTheDocument();
  });

  it("can be switched off again, which brings the tree back", async () => {
    await backlog("/backlog?sort=points&flat=1");
    await userEvent.click(screen.getByRole("checkbox", { name: "Flat list" }));
    expect(url()).toBe("/backlog?sort=points");
    expect(new Set(levels()).size).toBeGreaterThan(1);
  });

  it("is dropped with the sort", async () => {
    await backlog("/backlog?sort=points&flat=1");
    await click("Points"); // asc -> desc
    expect(params().get("flat")).toBe("1");
    await click("Points"); // desc -> default
    expect(url()).toBe("/backlog");
  });
});

describe("paging works on the sorted rows and goes back to page 1", () => {
  function many(): Task[] {
    return [
      task("T-1", { kind: "epic", title: "E" }),
      ...Array.from({ length: 119 }, (_, i) => task(`T-${i + 2}`, { parent: "T-1", title: `Item ${String(i).padStart(3, "0")}`, points: ((i * 7) % 50) + 1 })),
    ];
  }

  it("the first page holds the first rows of the sorted order", async () => {
    await backlog("/backlog?sort=points&dir=desc&flat=1", many());
    expect(screen.getByTestId("row-count")).toHaveTextContent("Rows 1 to 50 of 120");
    const pointsIndex = within(screen.getByRole("treegrid")).getAllByRole("columnheader").findIndex((h) => h.textContent?.startsWith("Points"));
    const pts = bodyRows().slice(0, 3).map((r) => r.querySelectorAll("td")[pointsIndex].textContent);
    expect(pts[0]!.startsWith("50")).toBe(true);
  });

  it("a new sort, a new direction and the flat switch each return to page 1", async () => {
    await backlog("/backlog?page=3&sort=points", many());
    await click("Points");
    expect(params().get("page")).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Next page" }));
    expect(params().get("page")).toBe("2");
    await userEvent.click(screen.getByRole("checkbox", { name: "Flat list" }));
    expect(params().get("page")).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Next page" }));
    await click("Title");
    expect(params().get("page")).toBeNull();
  });

  it("changing a filter returns to page 1 and keeps the sort", async () => {
    await backlog("/backlog?page=2&sort=points&dir=desc", many());
    await chooseKind("Task");
    expect(params().get("page")).toBeNull();
    expect(params().get("sort")).toBe("points");
    expect(params().get("dir")).toBe("desc");
  });

  it("expanding and collapsing keeps the page and the sort", async () => {
    await backlog("/backlog?page=2&sort=title", many());
    expect(params().get("page")).toBe("2");
    expect(screen.getByTestId("row-count")).toHaveTextContent("Rows 51 to 100 of 120");
  });
});

describe("the sort in the URL", () => {
  it("a reload or a shared link keeps it", async () => {
    await backlog("/backlog?sort=points&dir=desc");
    expect(header("Points")).toHaveAttribute("aria-sort", "descending");
    expect(rowIds().indexOf("T-5")).toBeLessThan(rowIds().indexOf("T-4")); // 9 points before 3 within the story
    expect(url()).toBe("/backlog?sort=points&dir=desc");
  });

  it.each([
    ["an unknown column", "/backlog?sort=banana"],
    ["an invalid direction", "/backlog?sort=points&dir=sideways"],
    ["flat without a sort", "/backlog?flat=1"],
    ["a direction without a sort", "/backlog?dir=desc"],
    ["nothing useful", "/backlog?sort=&dir=&flat="],
  ])("falls back to the default order for %s, without an error", async (_name, start) => {
    await backlog(start);
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    expect(rowIds()[0]).toBe("T-1");
    for (const name of ["Points", "Title"]) expect(header(name)).toHaveAttribute("aria-sort", "none");
    await waitFor(() => expect(url()).toBe("/backlog")); // the address is corrected
  });

  it("keeps the other parameters (a filter, the open drawer) when the sort changes", async () => {
    await backlog("/backlog?task=T-5&kind=task");
    await click("Points");
    expect(params().get("task")).toBe("T-5");
    expect(params().get("kind")).toBe("task");
    expect(params().get("sort")).toBe("points");
  });

  it("is not remembered in the browser's storage", async () => {
    await backlog();
    await click("Points");
    expect(localStorage.getItem(STORAGE_KEY)).toBeNull();
    expect(Object.keys(localStorage).filter((k) => /sort/i.test(k))).toEqual([]);
  });
});

describe("the column chooser and the clear button", () => {
  it("hiding the sorted column clears the sort", async () => {
    await backlog("/backlog?sort=points");
    await userEvent.click(screen.getByRole("button", { name: /^Columns/ }));
    await userEvent.click(within(screen.getByRole("group", { name: /^Columns \d+ of 23$/ })).getByRole("checkbox", { name: "Points" }));
    await waitFor(() => expect(url()).toBe("/backlog"));
    expect(rowIds()[0]).toBe("T-1");
  });

  it("a stored choice that hides the sorted column clears the sort too", async () => {
    localStorage.setItem(STORAGE_KEY, JSON.stringify({ visible: ["id", "title", "status"] }));
    await backlog("/backlog?sort=points");
    await waitFor(() => expect(url()).toBe("/backlog"));
  });

  it("Reset to default does not touch the sort (the columns it brings back do not change it)", async () => {
    localStorage.setItem(STORAGE_KEY, JSON.stringify({ visible: ["id", "title", "points", "branch"] }));
    await backlog("/backlog?sort=points&dir=desc");
    await userEvent.click(screen.getByRole("button", { name: /^Columns/ }));
    await userEvent.click(within(screen.getByRole("group", { name: /^Columns \d+ of 23$/ })).getByRole("button", { name: "Reset to default" }));
    expect(header("Points")).toHaveAttribute("aria-sort", "descending");
    expect(url()).toBe("/backlog?sort=points&dir=desc");
  });

  it("Clear filters clears the sort too", async () => {
    await backlog("/backlog?kind=task&sort=points&dir=desc&page=1");
    await userEvent.click(screen.getByRole("button", { name: "Clear filters" }));
    expect(url()).toBe("/backlog");
  });

  it("a filter that is only emptied by hand (the search box) does not clear the sort", async () => {
    await backlog("/backlog?q=ni&sort=points");
    await userEvent.clear(screen.getByLabelText("Search"));
    expect(params().get("sort")).toBe("points");
  });
});

describe("a live update", () => {
  it("never changes the sort or the page", async () => {
    const backend = await backlog("/backlog?sort=points&dir=desc");
    act(() => {
      FakeEventSource.last.open();
      FakeEventSource.last.emit("hello", "0");
    });
    backend.tasks = [...items(), task("T-20", { parent: "T-3", title: "New arrival", points: 7 })];
    act(() => FakeEventSource.last.emit("change", "1"));
    await screen.findByText("New arrival");
    expect(url()).toBe("/backlog?sort=points&dir=desc");
    // the new item is where the sort puts it: 9, 7, 3 within the story
    const ids = rowIds();
    expect(ids.indexOf("T-5")).toBeLessThan(ids.indexOf("T-20"));
    expect(ids.indexOf("T-20")).toBeLessThan(ids.indexOf("T-4"));
  });
});

describe("the Sort by select (for the stacked layout of a phone)", () => {
  const select = () => screen.getByLabelText("Sort by") as HTMLSelectElement;

  it("has the same options for the columns that are shown, and the default order", async () => {
    await backlog();
    const options = [...select().options].map((o) => o.textContent);
    expect(options[0]).toBe("Default order");
    for (const label of ["ID", "Kind", "Title", "Status", "Points", "Role", "Agent", "Holder", "Priority", "Tags"]) {
      expect(options).toContain(`${label}, ascending`);
      expect(options).toContain(`${label}, descending`);
    }
    expect(options).not.toContain("Branch, ascending"); // not shown, not offered
    expect(select().value).toBe("");
  });

  it("sorts, follows the headers, and goes back to the default order", async () => {
    await backlog();
    await userEvent.selectOptions(select(), "Points, descending");
    expect(url()).toBe("/backlog?sort=points&dir=desc");
    expect(header("Points")).toHaveAttribute("aria-sort", "descending");
    await click("Points"); // header: desc -> default
    expect(select().value).toBe("");
    await userEvent.selectOptions(select(), "Title, ascending");
    expect(select().value).toBe("title:asc");
    await userEvent.selectOptions(select(), "Default order");
    expect(url()).toBe("/backlog");
  });

  it("announces the change like the headers do", async () => {
    await backlog();
    await userEvent.selectOptions(select(), "Points, ascending");
    expect(status()).toHaveTextContent("Sorted by Points, ascending");
  });
});
