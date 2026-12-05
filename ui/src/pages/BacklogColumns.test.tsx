// Choosing the columns of the backlog table: a Columns menu, kept per browser.
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Backlog } from "./Backlog";
import { PROJECT_COLUMN_STORAGE_KEY, STORAGE_KEY } from "@/lib/columns";
import { FakeEventSource } from "@/test/fakeEventSource";
import { task } from "@/test/fixtures";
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
  vi.restoreAllMocks();
});

function items() {
  return [
    task("T-1", { kind: "epic", title: "The epic", status: "in_progress" }),
    task("T-2", {
      parent: "T-1",
      title: "Reviewed item",
      status: "done",
      branch: "feature/login",
      reviewer: "rev-1",
      reviewer_role: "reviewer",
      owner_role: "lead",
      owner_from: "T-1",
      depends_on: ["T-3"],
      review_rounds: 2,
      rating: 8,
      rating_comment: "quality checked",
      created_at: "2026-11-10T08:00:00.000Z",
      updated_at: "2026-11-16T09:00:00.000Z",
      first_started_at: "2026-11-11T08:00:00.000Z",
      finished_at: "2026-11-15T17:30:00.000Z",
    }),
    task("T-3", { parent: "T-1", title: "Plain item", status: "todo", created_at: "2026-11-12T08:00:00.000Z" }),
  ];
}

async function backlog(url = "/backlog?project=drtasks", tasks = items()) {
  mockBackend({ tasks });
  const view = renderWithApp(<Backlog />, url);
  await screen.findByRole("treegrid");
  return view;
}

const headers = () => within(screen.getByRole("treegrid")).getAllByRole("columnheader").map((h) => h.textContent);
const button = () => screen.getByRole("button", { name: /^Columns/ });
const menu = () => screen.getByRole("group", { name: /^Columns \d+ of 23$/ });
const box = (label: string) => within(menu()).getByRole("checkbox", { name: label }) as HTMLInputElement;
const open = async () => userEvent.click(button());
const row = (title: string) => within(screen.getByRole("treegrid")).getAllByRole("row").find((r) => r.textContent?.includes(title))!;
const DEFAULTS = ["ID", "Kind", "Title", "Status", "Points", "Role", "Agent", "Holder", "Priority", "Tags"];

describe("the default", () => {
  it("keeps today's ten columns for a single project, with a closed Columns button above the table", async () => {
    await backlog();
    expect(headers()).toEqual(DEFAULTS);
    expect(button()).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByRole("checkbox", { name: "Branch" })).not.toBeInTheDocument();
    expect(localStorage.getItem(STORAGE_KEY)).toBeNull(); // nothing is stored until the person chooses
  });

  it("the menu has one labelled checkbox per column and says how many are visible", async () => {
    await backlog();
    await open();
    expect(button()).toHaveAttribute("aria-expanded", "true");
    expect(within(menu()).getAllByRole("checkbox")).toHaveLength(23);
    expect(within(menu()).getByText("Columns 10 of 23")).toBeInTheDocument();
    expect(box("Project")).not.toBeChecked();
    for (const label of DEFAULTS) expect(box(label)).toBeChecked();
    for (const label of ["Branch", "Reviewer", "Owner", "Dependencies", "Review rounds", "Created", "Updated", "First started", "Finished"]) expect(box(label)).not.toBeChecked();
  });

  it("shows Project after ID by default for All projects, including containers and regular items", async () => {
    const longProject = "A project name long enough to truncate in the cell";
    await backlog("/backlog", [
      task("T-1", { kind: "epic", title: "The epic", project: longProject }),
      task("T-2", { parent: "T-1", title: "A task", project: "website" }),
    ]);

    expect(headers().slice(0, 3)).toEqual(["ID", "Project", "Kind"]);
    const containerProject = within(row("The epic")).getByText(longProject);
    expect(containerProject).toHaveAttribute("title", longProject);
    expect(containerProject).toHaveClass("truncate");
    expect(within(row("A task")).getByText("website")).toHaveAttribute("title", "website");
    await open();
    expect(box("Project")).toBeChecked();
    expect(within(menu()).getByText("Columns 11 of 23")).toBeInTheDocument();
  });
});

describe("the Project choice", () => {
  it("preserves a pre-existing saved column list while applying the All projects default", async () => {
    const saved = JSON.stringify({ visible: ["id", "title", "branch"] });
    localStorage.setItem(STORAGE_KEY, saved);
    const first = await backlog("/backlog?project=drtasks");
    expect(headers()).toEqual(["ID", "Title", "Branch"]);
    expect(localStorage.getItem(STORAGE_KEY)).toBe(saved);

    first.unmount();
    await backlog("/backlog");
    expect(headers()).toEqual(["ID", "Project", "Title", "Branch"]);
    expect(localStorage.getItem(STORAGE_KEY)).toBe(saved);
  });

  it("remembers a person's choice across project changes and Reset restores the one-project default", async () => {
    const first = await backlog("/backlog?project=drtasks");
    await open();
    expect(box("Project")).not.toBeChecked();
    await userEvent.click(box("Project"));
    expect(headers()).toContain("Project");
    expect(localStorage.getItem(PROJECT_COLUMN_STORAGE_KEY)).toBe("true");

    first.unmount();
    await backlog("/backlog?project=website", [task("T-9", { title: "Website item", project: "website" })]);
    expect(headers()).toContain("Project");
    await open();
    await userEvent.click(within(menu()).getByRole("button", { name: "Reset to default" }));
    expect(headers()).not.toContain("Project");
    expect(localStorage.getItem(PROJECT_COLUMN_STORAGE_KEY)).toBeNull();
    expect(localStorage.getItem(STORAGE_KEY)).toBeNull();
  });

  it("remembers an All projects opt-out and Reset restores the contextual default", async () => {
    const first = await backlog("/backlog");
    expect(headers()).toContain("Project");
    await open();
    await userEvent.click(box("Project"));
    expect(headers()).not.toContain("Project");
    expect(localStorage.getItem(PROJECT_COLUMN_STORAGE_KEY)).toBe("false");

    first.unmount();
    await backlog("/backlog");
    expect(headers()).not.toContain("Project");
    await open();
    await userEvent.click(within(menu()).getByRole("button", { name: "Reset to default" }));
    expect(headers()).toContain("Project");
    expect(localStorage.getItem(PROJECT_COLUMN_STORAGE_KEY)).toBeNull();
  });
});

describe("toggling", () => {
  it("shows and hides a column at once, and the count follows", async () => {
    await backlog();
    await open();
    await userEvent.click(box("Branch"));
    expect(headers()).toEqual([...DEFAULTS, "Branch"]);
    expect(within(menu()).getByText("Columns 11 of 23")).toBeInTheDocument();
    expect(within(row("Reviewed item")).getByText("feature/login")).toBeInTheDocument();
    await userEvent.click(box("Kind"));
    expect(headers()).toEqual(["ID", "Title", "Status", "Points", "Role", "Agent", "Holder", "Priority", "Tags", "Branch"]);
    await userEvent.click(box("Branch"));
    expect(headers()).not.toContain("Branch");
    expect(within(menu()).getByText("Columns 9 of 23")).toBeInTheDocument();
  });

  it("the new columns show their fields, a dash for missing data, and timestamps as relative time with the exact time on hover", async () => {
    await backlog();
    await open();
    for (const label of ["Branch", "Reviewer", "Owner", "Dependencies", "Review rounds", "Created", "Updated", "First started", "Finished", "Rating"]) await userEvent.click(box(label));
    const full = row("Reviewed item");
    expect(within(full).getByText("lead")).toHaveAttribute("title", "inherited from T-1");
    expect(within(full).getByText("feature/login")).toBeInTheDocument();
    expect(within(full).getByText("rev-1")).toBeInTheDocument();
    expect(within(full).getByRole("link", { name: "T-3" })).toBeInTheDocument(); // dependencies
    expect(within(full).getByText("2")).toBeInTheDocument(); // review rounds
    const ratingColumn = screen.getAllByRole("columnheader").findIndex((header) => header.textContent?.includes("Rating"));
    expect(within(full).getAllByRole("cell")[ratingColumn]).toHaveTextContent("8/10");
    const created = full.querySelector('time[datetime="2026-11-10T08:00:00.000Z"]') as HTMLElement;
    expect(created).toHaveTextContent("7 days ago");
    expect(created.getAttribute("title")).toContain("2026-11-10");
    expect(full.querySelector('time[datetime="2026-11-15T17:30:00.000Z"]')).not.toBeNull(); // finished
    // an item without any of it: dashes, not blanks and not "undefined"
    const plain = row("Plain item");
    expect(plain.textContent).not.toMatch(/undefined|null|Invalid/);
    expect(within(plain).getAllByRole("cell")[ratingColumn]).toBeEmptyDOMElement();
    expect(within(plain).getAllByText("–").length).toBeGreaterThanOrEqual(6);
    // a container has no review rounds
    expect(within(row("The epic")).queryByText("0")).not.toBeInTheDocument();
  });
});

describe("the Title", () => {
  it("cannot be hidden: its checkbox is disabled, with a reason that can be read", async () => {
    await backlog();
    await open();
    expect(box("Title")).toBeDisabled();
    expect(box("Title")).toBeChecked();
    const reason = within(menu()).getByText(/always shown/i);
    expect(reason).toBeVisible();
    expect(box("Title").getAttribute("aria-describedby")).toBe(reason.id);
    await userEvent.click(box("Title"));
    expect(headers()).toContain("Title");
  });

  it("is the one column that is always there: hide all the others", async () => {
    await backlog();
    await open();
    for (const label of DEFAULTS.filter((l) => l !== "Title")) await userEvent.click(box(label));
    expect(headers()).toEqual(["Title"]);
    expect(within(menu()).getByText("Columns 1 of 23")).toBeInTheDocument();
    // the tree still works: indentation, expand and collapse
    expect(row("The epic")).toBeDefined();
    await userEvent.click(screen.getByRole("button", { name: "Collapse T-1" }));
    expect(within(screen.getByRole("treegrid")).getAllByRole("row").filter((r) => r.getAttribute("aria-level"))).toHaveLength(1);
  });
});

describe("Reset to default", () => {
  it("brings back the ten columns and forgets the choice", async () => {
    await backlog();
    await open();
    await userEvent.click(box("Branch"));
    await userEvent.click(box("Kind"));
    expect(localStorage.getItem(STORAGE_KEY)).not.toBeNull();
    await userEvent.click(within(menu()).getByRole("button", { name: "Reset to default" }));
    expect(headers()).toEqual(DEFAULTS);
    expect(within(menu()).getByText("Columns 10 of 23")).toBeInTheDocument();
    expect(localStorage.getItem(STORAGE_KEY)).toBeNull();
  });
});

describe("the menu", () => {
  it("closes with Escape and gives the focus back to the button", async () => {
    await backlog();
    await open();
    act(() => box("Branch").focus());
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("group", { name: /^Columns/ })).not.toBeInTheDocument();
    expect(button()).toHaveAttribute("aria-expanded", "false");
    expect(button()).toHaveFocus();
  });

  it("is a sheet fixed inside the screen on a phone, so no checkbox can be off the edge (measured in a real browser at 390 px)", async () => {
    await backlog();
    await open();
    // below 768 px: fixed to the viewport with a margin on both sides, above the bottom bar; from 768 px: under the button
    for (const cls of ["max-md:fixed", "max-md:inset-x-4", "max-md:bottom-16", "max-md:w-auto", "md:absolute", "md:right-0"]) expect(menu().className, cls).toContain(cls);
    expect(menu().className).toMatch(/max-md:max-h-\[/);
  });

  it("closes with a click outside, and stays open for a click inside", async () => {
    await backlog();
    await open();
    await userEvent.click(box("Branch"));
    expect(menu()).toBeInTheDocument();
    await userEvent.click(within(menu()).getByText("Columns 11 of 23"));
    expect(menu()).toBeInTheDocument();
    fireEvent.pointerDown(document.body);
    expect(screen.queryByRole("group", { name: /^Columns/ })).not.toBeInTheDocument();
  });

  it("closes when the button is pressed again", async () => {
    await backlog();
    await open();
    await open();
    expect(screen.queryByRole("group", { name: /^Columns/ })).not.toBeInTheDocument();
  });

  it("is operable from the keyboard: open with Enter, Tab to a checkbox, toggle with Space", async () => {
    await backlog();
    act(() => button().focus());
    await userEvent.keyboard("{Enter}");
    expect(menu()).toBeInTheDocument();
    await userEvent.tab(); // into the menu
    expect(menu().contains(document.activeElement)).toBe(true);
    const first = document.activeElement as HTMLInputElement;
    expect(first.type).toBe("checkbox");
    await userEvent.keyboard(" ");
    expect(first.checked).toBe(false); // the first column, ID, was shown
    expect(headers()).not.toContain("ID");
  });

  it("is labelled: the button names what it opens, the group has the count as its name", async () => {
    await backlog();
    await open();
    const id = button().getAttribute("aria-controls")!;
    expect(document.getElementById(id)).toBe(menu().closest("[id]"));
  });
});

describe("hidden columns are not there for the keyboard or a screen reader", () => {
  it("a hidden column has no cells at all, so no tab stop and nothing to read", async () => {
    await backlog();
    await open();
    await userEvent.click(box("ID"));
    expect(within(row("The epic")).queryAllByRole("link")).toHaveLength(0); // the id link was the row's only link
    expect(screen.getByRole("treegrid").querySelectorAll("td").length).toBe(3 * 9);
    expect(within(screen.getByRole("treegrid")).queryByRole("columnheader", { name: "ID" })).not.toBeInTheDocument();
  });
});

describe("remembered per browser", () => {
  it("survives a reload: the same columns are shown the next time", async () => {
    const first = await backlog();
    await open();
    await userEvent.click(box("Branch"));
    await userEvent.click(box("Priority"));
    expect(JSON.parse(localStorage.getItem(STORAGE_KEY)!).visible).toContain("branch");
    first.unmount();
    await backlog();
    expect(headers()).toEqual(["ID", "Kind", "Title", "Status", "Points", "Role", "Agent", "Holder", "Tags", "Branch"]);
  });

  it.each([
    ["not JSON", "{oops"],
    ["the wrong shape", '{"visible":"id"}'],
    ["ids nobody knows", '{"visible":["x","y"]}'],
    ["an empty list", '{"visible":[]}'],
  ])("corrupt or unknown stored data (%s) falls back to the defaults", async (_name, stored) => {
    localStorage.setItem(STORAGE_KEY, stored);
    await backlog();
    expect(headers()).toEqual(DEFAULTS);
  });

  it("ids it does not know are ignored, the known ones are kept", async () => {
    localStorage.setItem(STORAGE_KEY, JSON.stringify({ visible: ["id", "title", "from-the-future", "branch"] }));
    await backlog();
    expect(headers()).toEqual(["ID", "Title", "Branch"]);
  });

  it("with storage that throws, the table works with the defaults, and the choice lasts until the page is left", async () => {
    vi.spyOn(Storage.prototype, "getItem").mockImplementation(() => {
      throw new DOMException("blocked", "SecurityError");
    });
    vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
      throw new DOMException("full", "QuotaExceededError");
    });
    await backlog();
    expect(headers()).toEqual(DEFAULTS);
    await open();
    await userEvent.click(box("Branch"));
    expect(headers()).toEqual([...DEFAULTS, "Branch"]); // it still works
  });

  it("is a view preference, not a filter: not in the URL, and Clear filters leaves it alone", async () => {
    await backlog("/backlog?kind=task");
    await open();
    await userEvent.click(box("Branch"));
    expect(screen.getByTestId("location").textContent).toBe("/backlog?kind=task");
    await userEvent.click(screen.getByRole("button", { name: "Clear filters" }));
    expect(screen.getByTestId("location").textContent).toBe("/backlog");
    expect(headers()).toContain("Branch");
  });
});

describe("with the other features of the table", () => {
  it("paging still works with any combination of columns", async () => {
    const many = [
      task("T-1", { kind: "epic", title: "E" }),
      ...Array.from({ length: 60 }, (_, i) => task(`T-${i + 2}`, { parent: "T-1", title: `Item ${i + 1}` })),
    ];
    await backlog("/backlog", many);
    await open();
    for (const label of DEFAULTS.filter((l) => l !== "Title")) await userEvent.click(box(label));
    await userEvent.click(box("Created"));
    expect(screen.getByTestId("row-count")).toHaveTextContent("Rows 1 to 50 of 61");
    await userEvent.click(screen.getByRole("button", { name: "Next page" }));
    expect(screen.getByTestId("row-count")).toHaveTextContent("Rows 51 to 61 of 61");
    expect(headers()).toEqual(["Project", "Title", "Created"]);
  });

  it("the row link and the drawer still work with the ID column shown", async () => {
    await backlog();
    await userEvent.click(within(row("Reviewed item")).getByRole("link", { name: "T-2" }));
    expect(screen.getByTestId("location").textContent).toContain("task=T-2");
  });
});

void waitFor;
