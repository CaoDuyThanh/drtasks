import { act, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Backlog } from "./Backlog";
import { Kanban } from "./Kanban";
import { FakeEventSource } from "@/test/fakeEventSource";
import { boardTasks, task } from "@/test/fixtures";
import { mockBackend } from "@/test/mockApi";
import { renderWithApp } from "@/test/render";

beforeEach(() => {
  FakeEventSource.reset();
  vi.stubGlobal("EventSource", FakeEventSource);
  localStorage.clear();
});

const url = () => screen.getByTestId("location").textContent;
const headerKeys = () => screen.getAllByTestId(/^column-header-/).map((h) => h.dataset.testid!.replace("column-header-", ""));
const header = (key: string) => screen.getByTestId(`column-header-${key}`);
/** The ids of the cards in a column (all lanes). */
const cards = (key: string) =>
  [...document.querySelectorAll(`[data-column="${key}"]`)].flatMap((list) => within(list as HTMLElement).queryAllByTestId("card-id").map((e) => e.textContent));
const card = (id: string) => screen.getAllByTestId("card-id").find((e) => e.textContent === id)!.closest("article") as HTMLElement;
async function toggleFilter(label: string, value: string) {
  const control = screen.getByRole("combobox", { name: label });
  if (control.getAttribute("aria-expanded") !== "true") await userEvent.click(control);
  await userEvent.click(within(screen.getByRole("listbox", { name: label })).getByRole("option", { name: value }));
}

async function board(url = "/", tasks = boardTasks(), pings: Record<string, string> = {}) {
  const backend = mockBackend({ tasks, pings });
  renderWithApp(<Kanban />, url);
  await screen.findAllByTestId("card-id");
  return backend;
}

describe("Kanban states", () => {
  it("shows a skeleton while loading", () => {
    mockBackend({ tasks: "pending" });
    renderWithApp(<Kanban />);
    expect(screen.getByTestId("board-skeleton")).toHaveAttribute("aria-busy", "true");
  });

  it("says when there is nothing to show", async () => {
    mockBackend({ tasks: [] });
    renderWithApp(<Kanban />);
    expect(await screen.findByText(/No items yet/)).toBeInTheDocument();
  });

  it("says so when the filters hide everything", async () => {
    mockBackend({ tasks: boardTasks() });
    renderWithApp(<Kanban />, "/?q=nothing-like-this");
    expect(await screen.findByText(/No items match these filters/)).toBeInTheDocument();
  });

  it("shows an error with a Retry button", async () => {
    const backend = mockBackend({ tasks: "error" });
    renderWithApp(<Kanban />);
    expect(await screen.findByRole("alert")).toHaveTextContent(/cannot load/i);
    backend.tasks = boardTasks();
    await userEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findAllByTestId("card-id")).not.toHaveLength(0);
  });

  it("a board without work items (only containers) is empty", async () => {
    mockBackend({ tasks: boardTasks().filter((t) => t.kind === "epic") });
    renderWithApp(<Kanban />);
    expect(await screen.findByText(/No work items yet/)).toBeInTheDocument();
  });
});

describe("Kanban columns", () => {
  it("are in the specified order with the specified labels", async () => {
    await board();
    expect(headerKeys()).toEqual(["blocked", "todo", "in_progress", "stalled", "in_review", "done", "other"]);
    expect(screen.queryByText("Waiting for confirmation")).not.toBeInTheDocument(); // a picked item is in progress at once
    expect(within(header("in_progress")).getByRole("heading")).toHaveTextContent("In progress");
    expect(within(header("in_review")).getByRole("heading")).toHaveTextContent("In review");
    expect(within(header("other")).getByRole("heading")).toHaveTextContent("Other");
  });

  it("put every item in the column of its status; the review states share In review; unknown goes to Other", async () => {
    await board();
    expect(cards("blocked")).toEqual(["T-6"]);
    expect(cards("todo")).toEqual(["T-4"]);
    expect(cards("in_progress")).toEqual(["T-5", "T-14"]); // an unconfirmed item is in progress, not in its own column
    expect(cards("stalled")).toEqual(["T-9"]);
    expect(cards("in_review")).toEqual(["T-8", "T-12", "T-13"]);
    expect(cards("done")).toEqual(["T-7"]);
    expect(cards("other")).toEqual(["T-15"]);
  });

  it("make containers invisible: epics, features and stories are not cards", async () => {
    await board();
    for (const title of ["Platform", "Login", "Form", "Server", "API"]) expect(screen.queryByText(title)).not.toBeInTheDocument();
    expect(screen.getAllByTestId("card-id")).toHaveLength(10);
  });

  it("show the item count and the points of each column", async () => {
    await board();
    expect(header("in_review")).toHaveTextContent("3 items · 6 pts");
    expect(header("todo")).toHaveTextContent("1 item · 2 pts");
    expect(header("done")).toHaveTextContent("1 item · 0 pts");
  });

  it("hide an empty blocked, stalled and Other column until asked", async () => {
    await board("/", boardTasks().filter((t) => !["T-6", "T-9", "T-15"].includes(t.id)));
    expect(headerKeys()).toEqual(["todo", "in_progress", "in_review", "done"]);
    const toggle = screen.getByRole("checkbox", { name: "Show empty columns" });
    expect(toggle).not.toBeChecked();
    await userEvent.click(toggle);
    expect(url()).toBe("/?empty=1");
    expect(headerKeys()).toEqual(["blocked", "backlog", "todo", "in_progress", "stalled", "in_review", "done", "cancelled", "other"]);
    expect(within(screen.getByRole("list", { name: "Blocked" })).getByText("No items")).toBeInTheDocument();
    await userEvent.click(toggle);
    expect(url()).toBe("/");
  });

  it("start with empty columns shown when the URL says so", async () => {
    await board("/?empty=1", [task("T-4")]);
    expect(headerKeys()).toHaveLength(9);
    expect(screen.getByRole("checkbox", { name: "Show empty columns" })).toBeChecked();
  });
});

describe("Kanban cards", () => {
  it("show id, kind, title, points, tags, pinned agent, holder and priority", async () => {
    await board();
    const bug = within(card("T-5"));
    expect(bug.getByTestId("card-id")).toHaveTextContent("T-5");
    expect(bug.getByText("Bug")).toBeInTheDocument();
    expect(bug.getByText("Form loses focus")).toBeInTheDocument();
    expect(bug.getByText("3 pts")).toBeInTheDocument();
    expect(bug.getAllByText("dev-2")).toHaveLength(2); // pinned agent and holder
    expect(bug.getByText("Pinned to")).toBeInTheDocument();
    expect(bug.getByText("Held by")).toBeInTheDocument();
    expect(bug.getByText("P5")).toBeInTheDocument();
    expect(within(card("T-4")).queryByText(/^P\d/)).not.toBeInTheDocument(); // default priority is not shown
    expect(within(card("T-4")).getByText("2 pts")).toBeInTheDocument();
    expect(within(card("T-7")).getByText("no points")).toBeInTheDocument();
  });

  it("say '1 pt' for one point", async () => {
    await board();
    expect(within(card("T-6")).getByText("1 pt")).toBeInTheDocument();
    expect(header("blocked")).toHaveTextContent("1 item · 1 pt");
  });

  it("show 3 tags and '+n' for the rest, with the hidden ones in the tooltip", async () => {
    await board();
    const bug = within(card("T-5"));
    expect(["a11y", "backend", "docs"].every((t) => bug.getByText(t))).toBe(true);
    expect(bug.queryByText("security")).not.toBeInTheDocument();
    const more = bug.getByText("+2");
    expect(more).toHaveAttribute("title", "security, ui");
  });

  it("title is clamped to two lines (CSS) and stays plain text", async () => {
    mockBackend({ tasks: [task("T-1", { title: '<img src=x onerror="alert(1)"> and a very long title '.repeat(5) })] });
    const { container } = renderWithApp(<Kanban />);
    const el = await screen.findByText(/<img src=x/);
    expect(el.className).toMatch(/line-clamp-2/);
    expect(container.querySelector("img")).toBeNull();
  });

  it("show the review round count only above zero", async () => {
    await board("/", boardTasks().map((t) => (t.id === "T-13" ? { ...t, review_rounds: 2 } : t)));
    expect(within(card("T-13")).getByText("Sent back 2×")).toBeInTheDocument();
    expect(screen.getAllByText(/Sent back/)).toHaveLength(1);
  });

  it("name the review state of the cards in the In review column", async () => {
    await board();
    expect(within(card("T-8")).getByText("Reviewing")).toBeInTheDocument();
    expect(within(card("T-12")).queryByTestId("sublabel")).not.toBeInTheDocument();
    expect(within(card("T-13")).queryByTestId("sublabel")).not.toBeInTheDocument();
    expect(within(card("T-15")).getByText("waiting_for_legal")).toBeInTheDocument(); // Other: the raw status
  });

  describe("status v2 markers", () => {
    beforeEach(() => {
      vi.useFakeTimers({ toFake: ["Date"] });
      vi.setSystemTime(new Date("2026-11-17T12:00:00.000Z"));
    });
    afterEach(() => vi.useRealTimers());

    it("mark a working item that the person has not confirmed, calmly, and no other card", async () => {
      await board();
      const marker = within(card("T-14")).getByTestId("unconfirmed");
      expect(marker).toHaveTextContent("Queued in the thread, not received yet");
      expect(marker.querySelector("svg")).toHaveAttribute("aria-hidden", "true"); // icon and text
      // Three in-progress items plus the stalled held item all show delivery state.
      expect(screen.getAllByTestId("unconfirmed")).toHaveLength(4);
      expect(within(card("T-5")).getByTestId("unconfirmed")).toHaveTextContent("Started");
    });

    it("show the latest progress note as one line with its age", async () => {
      await board();
      const line = within(card("T-5")).getByTestId("progress-line");
      expect(line).toHaveTextContent("Writing the focus test");
      expect(within(line).getByText("10 minutes ago")).toBeInTheDocument();
      expect(line.querySelector("[class*=truncate]")).not.toBeNull(); // one line, cut by CSS
      expect(within(card("T-4")).queryByTestId("progress-line")).not.toBeInTheDocument();
    });

    it("show a hostile progress note as plain text, never as markup", async () => {
      const hostile = '<img src=x onerror="alert(1)"> **bold** <script>alert(2)</script> [x](javascript:alert(3))';
      const item = task("T-1", { status: "in_progress", title: "Quiet", last_progress: { note: hostile, at: "2026-11-17T11:00:00.000Z" } });
      mockBackend({ tasks: [item] });
      const { container } = renderWithApp(<Kanban />);
      const line = await screen.findByTestId("progress-line");
      expect(line.textContent).toContain(hostile);
      expect(container.querySelector("img, script, strong, a[href^='javascript']")).toBeNull();
      expect(container.querySelector("[onerror]")).toBeNull();
    });

    it("say 'no answer to the server's ping' on a stalled card, with the time since the ping", async () => {
      await board("/", boardTasks(), { "T-9": "2026-11-17T11:48:00.000Z" });
      const note = within(card("T-9")).getByTestId("stalled-note");
      expect(note).toHaveTextContent("No answer to the server's ping");
      expect(within(note).getByText(/sent 12 minutes ago/)).toBeInTheDocument();
      expect(screen.getAllByTestId("stalled-note")).toHaveLength(1);
    });

    it("say it without a time when the server does not tell when it pinged", async () => {
      await board();
      const note = within(card("T-9")).getByTestId("stalled-note");
      expect(note).toHaveTextContent("No answer to the server's ping");
      expect(note.textContent).not.toMatch(/sent/);
    });
  });

  it("flag a running item whose dependency is not done", async () => {
    await board();
    const flag = within(card("T-5")).getByTestId("blocked-flag");
    expect(flag).toHaveTextContent("Blocked by T-4");
    expect(within(card("T-6")).queryByTestId("blocked-flag")).not.toBeInTheDocument(); // it is in the Blocked column already
  });

  it("are links to the detail page (a plain click or Enter opens the drawer on top of the board)", async () => {
    await board();
    const link = within(card("T-5")).getByRole("link", { name: "Form loses focus" });
    expect(link).toHaveAttribute("href", "/task/T-5");
    link.focus(); // a link is in the tab order and Enter follows it
    expect(link).toHaveFocus();
    await userEvent.keyboard("{Enter}");
    expect(url()).toBe("/?task=T-5");
  });

  it("cannot be dragged or edited", async () => {
    await board();
    expect(document.querySelector("[draggable]")).toBeNull();
    expect(document.querySelector("[contenteditable]")).toBeNull();
    expect(screen.queryByRole("textbox", { name: /title|description/i })).not.toBeInTheDocument();
  });
});

describe("Kanban swimlanes", () => {
  it("default to none: one set of columns, no lane headers", async () => {
    await board();
    expect(screen.getByLabelText("Group by")).toHaveValue("none");
    expect(screen.queryAllByTestId(/^lane-header/)).toHaveLength(0);
    expect(document.querySelectorAll('[data-column="todo"]')).toHaveLength(1);
  });

  it.each([
    ["epic", ["Platform", "Server", "No epic"]],
    ["feature", ["Login", "API", "No feature"]],
    ["story", ["Form", "No story"]],
    ["role", ["dev", "reviewer"]],
    ["agent", ["dev-2", "Not pinned"]],
    ["holder", ["dev-1", "dev-2", "No holder"]],
  ])("group by %s writes lane=%s to the URL and makes a lane per group", async (by, labels) => {
    await board();
    await userEvent.selectOptions(screen.getByLabelText("Group by"), by);
    expect(url()).toBe(`/?lane=${by}`);
    expect(screen.getAllByTestId("lane-header").map((h) => within(h).getByRole("heading").textContent)).toEqual(labels);
  });

  it("put each card in the lane and column it belongs to, and total each lane", async () => {
    await board("/?lane=epic");
    const server = screen.getByRole("region", { name: "Lane: Server" });
    expect(within(server).getAllByTestId("card-id").map((e) => e.textContent)).toEqual(["T-7"]);
    expect(within(server).getByTestId("lane-header")).toHaveTextContent("1 item · 0 pts");
    const platform = screen.getByRole("region", { name: "Lane: Platform" });
    expect(within(platform).getAllByTestId("card-id")).toHaveLength(7);
    expect(within(platform).getByTestId("lane-header")).toHaveTextContent("7 items · 13 pts");
    // the column header still totals the whole column
    expect(header("in_review")).toHaveTextContent("3 items · 6 pts");
    const cell = platform.querySelector('[data-column="in_review"]') as HTMLElement;
    expect(within(cell).getAllByTestId("card-id").map((e) => e.textContent)).toEqual(["T-8", "T-12", "T-13"]);
  });

  it("keep the lanes of the full tree when a filter narrows the cards", async () => {
    await board("/?lane=epic&role=reviewer");
    expect(screen.getAllByTestId("lane-header").map((h) => within(h).getByRole("heading").textContent)).toEqual(["Server"]);
  });

  it("go back to one set of columns with 'none'", async () => {
    await board("/?lane=role");
    await userEvent.selectOptions(screen.getByLabelText("Group by"), "none");
    expect(url()).toBe("/");
  });

  it("ignore a lane value it does not know", async () => {
    await board("/?lane=sprint");
    expect(screen.getByLabelText("Group by")).toHaveValue("none");
  });
});

describe("Kanban filters", () => {
  it("follows the shared project query without a duplicate Project control", async () => {
    await board("/?project=website", [task("T-1", { project: "drtasks" }), task("T-2", { project: "website" })]);
    expect(screen.getAllByTestId("card-id").map((e) => e.textContent)).toEqual(["T-2"]);
    expect(screen.queryByText("Project")).not.toBeInTheDocument();
  });

  it("All projects shows cards from every project", async () => {
    await board("/", [task("T-1", { project: "drtasks" }), task("T-2", { project: "website" })]);
    expect(screen.getAllByTestId("card-id").map((e) => e.textContent)).toEqual(["T-1", "T-2"]);
  });

  it("use the same toolbar and URL filters as the tree view", async () => {
    await board("/?role=reviewer");
    expect(screen.getByRole("combobox", { name: "Role" })).toHaveTextContent("reviewer");
    expect(screen.getAllByTestId("card-id").map((e) => e.textContent)).toEqual(["T-7"]);
    await toggleFilter("Role", "reviewer");
    expect(screen.getAllByTestId("card-id")).toHaveLength(10);
    await userEvent.click(within(screen.getByRole("group", { name: "Tags" })).getByRole("button", { name: "a11y" }));
    expect(url()).toBe("/?tag=a11y");
    expect(screen.getAllByTestId("card-id").map((e) => e.textContent)).toEqual(["T-5"]);
  });

  it("keep the lane and the empty-columns setting when a filter changes", async () => {
    await board("/?lane=role&empty=1");
    await toggleFilter("Status", "Done");
    expect(url()).toBe("/?lane=role&empty=1&status=done");
  });

  it("find the same items as the tree view for the same URL", async () => {
    const query = "/?status=in_progress&status=done&kind=bug&kind=task";
    await board(query);
    const onBoard = screen.getAllByTestId("card-id").map((e) => e.textContent);
    document.body.innerHTML = "";
    renderWithApp(<Backlog />, query);
    await screen.findByRole("treegrid");
    const inTree = screen.getAllByRole("row").slice(1).map((r) => within(r).getAllByRole("link")[0].textContent);
    expect([...onBoard].sort()).toEqual(["T-14", "T-5", "T-7"]);
    expect([...inTree].sort()).toEqual([...onBoard].sort());
  });
});

describe("Kanban live updates", () => {
  it("refetches on a change event without remounting the board, so scroll positions stay", async () => {
    const backend = await board();
    act(() => {
      FakeEventSource.last.open();
      FakeEventSource.last.emit("hello", "0");
    });
    const list = screen.getByRole("list", { name: "To do" });
    const scroller = screen.getByTestId("board-scroll");
    list.scrollTop = 25;
    scroller.scrollLeft = 40;

    backend.tasks = [...boardTasks().map((t) => (t.id === "T-4" ? { ...t, status: "in_progress" } : t)), task("T-20", { title: "Brand new", status: "todo", parent: "T-3", review_rounds: 1 })];
    act(() => FakeEventSource.last.emit("change", "1"));

    expect(await screen.findByText("Brand new")).toBeInTheDocument();
    expect(cards("in_progress")).toEqual(["T-5", "T-4", "T-14"]); // priority first, then creation order
    expect(cards("todo")).toEqual(["T-20"]);
    expect(within(card("T-20")).getByText("Sent back 1×")).toBeInTheDocument();
    expect(screen.getByRole("list", { name: "To do" })).toBe(list); // same element: not rebuilt
    expect(screen.getByTestId("board-scroll")).toBe(scroller);
    expect(list.scrollTop).toBe(25);
    expect(scroller.scrollLeft).toBe(40);
    expect(screen.queryByTestId("board-skeleton")).not.toBeInTheDocument();
  });

  it("takes the review rounds from the tasks: no request for a separate list, and none shown when the server does not send them", async () => {
    const backend = mockBackend({ tasks: boardTasks().map((t) => ({ ...t, review_rounds: undefined })) });
    renderWithApp(<Kanban />);
    expect(await screen.findAllByTestId("card-id")).toHaveLength(10);
    expect(screen.queryByText(/Sent back/)).not.toBeInTheDocument();
    expect(backend.calls.filter((c) => c.includes("review-rounds"))).toEqual([]);
  });

});
