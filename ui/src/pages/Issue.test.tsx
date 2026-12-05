// The issue of an item: a link to the problem it tracks in an outside tracker. The label comes
// from the server; the link is rendered only for http and https, as plain anchor text, never markdown.
import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { Route, Routes } from "react-router-dom";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Backlog } from "./Backlog";
import { Gantt } from "./Gantt";
import { Kanban } from "./Kanban";
import { TaskDetail } from "@/components/TaskDetail";
import type { Task } from "@/lib/api";
import { EMPTY_FILTERS, matchesFilters, parseFilters } from "@/lib/filters";
import { isWebLink } from "@/lib/issue";
import { FIELD_LABELS } from "@/lib/search";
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

const GH = "https://github.com/acme/widgets/issues/123";
const JIRA = "https://acme.atlassian.net/browse/PROJ-7";

function items(): Task[] {
  return [
    task("T-1", { title: "Has a GitHub issue", status: "in_progress", issue: GH, issue_label: "acme/widgets#123", created_at: "2026-11-05T08:00:00.000Z" }),
    task("T-2", { title: "Has a Jira ticket", status: "todo", issue: JIRA, issue_label: "PROJ-7", created_at: "2026-11-06T08:00:00.000Z" }),
    task("T-3", { title: "Has none", status: "todo", created_at: "2026-11-07T08:00:00.000Z" }),
  ];
}

const url = () => screen.getByTestId("location").textContent!;

describe("which links are links", () => {
  it.each([
    ["https://github.com/acme/widgets/issues/1", true],
    ["http://tracker.local/x", true],
    ["HTTPS://Example.COM/x", true],
    ["javascript:alert(1)", false],
    ["JavaScript:alert(1)", false],
    ["data:text/html,<script>alert(1)</script>", false],
    ["file:///etc/passwd", false],
    ["ftp://example.com/x", false],
    ["//example.com/x", false],
    ["example.com/x", false],
    ["https://user:pw@example.com/x", false], // credentials: never a link, even if a server let one through
    ["", false],
    ["not a url", false],
  ])("%j is a link: %s", (value, expected) => {
    expect(isWebLink(value)).toBe(expected);
  });
});

describe("the detail", () => {
  function page(t: Task) {
    mockBackend({ tasks: [t], details: { [t.id]: detail(t, [event("created")]) } });
    return renderWithApp(
      <Routes>
        <Route path="/task/:id" element={<TaskDetail id={t.id} />} />
      </Routes>,
      `/task/${t.id}`,
    );
  }

  it("shows the issue as a link with the label, in a new tab, with the full URL in the title", async () => {
    page(items()[0]);
    await screen.findByTestId("detail-header");
    const link = screen.getByRole("link", { name: "acme/widgets#123" });
    expect(link).toHaveAttribute("href", GH);
    expect(link).toHaveAttribute("target", "_blank");
    expect(link).toHaveAttribute("rel", "noopener noreferrer");
    expect(link).toHaveAttribute("title", GH);
  });

  it("shows nothing for an item without an issue", async () => {
    page(items()[2]);
    await screen.findByTestId("detail-header");
    expect(screen.queryByTestId("issue")).not.toBeInTheDocument();
  });

  it.each(["javascript:alert(1)", "data:text/html,x", "file:///etc/passwd", "ftp://example.com/x", "https://user:pw@example.com/x"])("%s is shown as plain text, not a link", async (value) => {
    const { container } = page(task("T-9", { title: "Hostile", issue: value, issue_label: "<b>label</b>" }));
    await screen.findByTestId("detail-header");
    expect(container.querySelector("a[href*='javascript']")).toBeNull();
    expect(screen.queryByRole("link", { name: /label/ })).not.toBeInTheDocument();
    expect(within(screen.getByTestId("issue")).getByText("<b>label</b>")).toBeInTheDocument(); // the label is text: no markup, no markdown
    expect(container.querySelector("[data-testid=issue] b")).toBeNull();
  });

  it("the label is never markdown", async () => {
    const { container } = page(task("T-9", { title: "T", issue: GH, issue_label: "**bold** [x](https://evil.example)" }));
    await screen.findByTestId("detail-header");
    expect(container.querySelector("[data-testid=issue] strong")).toBeNull();
    expect(screen.getByRole("link", { name: "**bold** [x](https://evil.example)" })).toHaveAttribute("href", GH);
  });

  it("an older server that sends no label: the link is shown as it is", async () => {
    page(task("T-9", { title: "T", issue: GH }));
    await screen.findByTestId("detail-header");
    expect(screen.getByRole("link", { name: GH })).toBeInTheDocument();
  });

  it("the history says what changed", async () => {
    const t = items()[0];
    mockBackend({ tasks: [t], details: { "T-1": detail(t, [event("created"), event("issue", { text: `none -> ${GH}` })]) } });
    renderWithApp(<Routes><Route path="/task/:id" element={<TaskDetail id="T-1" />} /></Routes>, "/task/T-1");
    const list = await screen.findByRole("list", { name: "Timeline" });
    expect(list).toHaveTextContent("Issue changed");
    expect(list).toHaveTextContent(`none -> ${GH}`);
  });
});

describe("the backlog column", () => {
  async function backlog(path = "/backlog", tasks = items()) {
    mockBackend({ tasks });
    const view = renderWithApp(<Backlog />, path);
    await screen.findByRole("treegrid");
    return view;
  }
  const headers = () => within(screen.getByRole("treegrid")).getAllByRole("columnheader").map((h) => h.textContent);
  const row = (title: string) => within(screen.getByRole("treegrid")).getAllByRole("row").find((r) => r.textContent?.includes(title))!;
  async function showIssueColumn() {
    await userEvent.click(screen.getByRole("button", { name: /^Columns/ }));
    await userEvent.click(within(screen.getByRole("group", { name: /^Columns \d+ of 23$/ })).getByRole("checkbox", { name: "Issue" }));
  }

  it("is off by default and offered by the chooser", async () => {
    await backlog();
    expect(headers()).not.toContain("Issue");
    await userEvent.click(screen.getByRole("button", { name: /^Columns/ }));
    const box = within(screen.getByRole("group", { name: "Columns 11 of 23" })).getByRole("checkbox", { name: "Issue" });
    expect(box).not.toBeChecked();
  });

  it("shows the label as a link, a dash for none, and the link does not open the drawer", async () => {
    await backlog();
    await showIssueColumn();
    expect(headers()).toContain("Issue");
    const link = within(row("Has a GitHub issue")).getByRole("link", { name: "acme/widgets#123" });
    expect(link).toHaveAttribute("href", GH);
    expect(link).toHaveAttribute("target", "_blank");
    expect(link).toHaveAttribute("rel", "noopener noreferrer");
    expect(link).toHaveAttribute("title", GH);
    expect(within(row("Has none")).queryByRole("link", { name: /#|PROJ/ })).not.toBeInTheDocument();
    await userEvent.click(link);
    expect(url()).not.toContain("task="); // the click opens the issue, not the drawer
    // the id link still opens it
    await userEvent.click(within(row("Has a GitHub issue")).getByRole("link", { name: "T-1" }));
    expect(url()).toContain("task=T-1");
  });

  it("the link is in the tab order, and Enter on it does not open the drawer", async () => {
    await backlog();
    await showIssueColumn();
    const link = within(row("Has a Jira ticket")).getByRole("link", { name: "PROJ-7" });
    expect(link).not.toHaveAttribute("tabindex", "-1");
    act(() => link.focus());
    expect(link).toHaveFocus();
    await userEvent.keyboard("{Enter}");
    expect(url()).not.toContain("task=");
  });

  it("a hostile value is plain text", async () => {
    const { container } = await backlog("/backlog", [task("T-1", { title: "Hostile", issue: "javascript:alert(1)", issue_label: "javascript:alert(1)" })]);
    await showIssueColumn();
    expect(container.querySelector("a[href^='javascript']")).toBeNull();
    expect(within(row("Hostile")).getByText("javascript:alert(1)")).toBeInTheDocument();
  });

  it("is sortable by the label, empty last in both directions", async () => {
    await backlog();
    await showIssueColumn();
    const order = () => within(screen.getByRole("treegrid")).getAllByRole("row").filter((r) => r.getAttribute("aria-level")).map((r) => r.querySelector("td")!.textContent);
    await userEvent.click(within(screen.getByRole("columnheader", { name: "Issue" })).getByRole("button"));
    expect(url()).toBe("/backlog?sort=issue");
    expect(order()).toEqual(["T-1", "T-2", "T-3"]); // "acme/widgets#123" before "PROJ-7" (case-insensitive), none last
    await userEvent.click(within(screen.getByRole("columnheader", { name: "Issue" })).getByRole("button"));
    expect(order()).toEqual(["T-2", "T-1", "T-3"]); // descending: PROJ-7 first, acme/widgets#123 second, the empty one still last
  });
});

describe("the Issue filter", () => {
  it("is a select next to the other filters: has an issue, has none, kept in the URL", async () => {
    mockBackend({ tasks: items() });
    renderWithApp(<Backlog />, "/backlog");
    await screen.findByRole("treegrid");
    const select = screen.getByLabelText("Issue") as HTMLSelectElement;
    expect([...select.options].map((o) => o.textContent)).toEqual(["All", "Has an issue", "Has none"]);
    const titles = () => within(screen.getByRole("treegrid")).getAllByRole("row").filter((r) => r.getAttribute("aria-level")).map((r) => r.querySelector('td[data-label="Title:"]')?.textContent);
    await userEvent.selectOptions(select, "Has an issue");
    expect(url()).toBe("/backlog?issue=has");
    expect(titles()).toEqual(["Has a GitHub issue", "Has a Jira ticket"]);
    await userEvent.selectOptions(select, "Has none");
    expect(url()).toBe("/backlog?issue=none");
    expect(titles()).toEqual(["Has none"]);
    await userEvent.selectOptions(select, "All");
    expect(url()).toBe("/backlog");
    expect(titles()).toHaveLength(3);
  });

  it("is read from the URL (an unknown value is ignored) and cleared by Clear filters", async () => {
    mockBackend({ tasks: items() });
    renderWithApp(<Backlog />, "/backlog?issue=has");
    await screen.findByRole("treegrid");
    expect((screen.getByLabelText("Issue") as HTMLSelectElement).value).toBe("has");
    await userEvent.click(screen.getByRole("button", { name: "Clear filters" }));
    expect(url()).toBe("/backlog");
    expect(parseFilters(new URLSearchParams("issue=banana")).issue).toBe("");
  });

  it("works in the pure matcher", () => {
    const [a, , c] = items();
    expect(matchesFilters(a, { ...EMPTY_FILTERS, issue: "has" })).toBe(true);
    expect(matchesFilters(c, { ...EMPTY_FILTERS, issue: "has" })).toBe(false);
    expect(matchesFilters(a, { ...EMPTY_FILTERS, issue: "none" })).toBe(false);
    expect(matchesFilters(c, { ...EMPTY_FILTERS, issue: "none" })).toBe(true);
  });

  it("filters the board and the Gantt chart too", async () => {
    mockBackend({ tasks: items() });
    const board = renderWithApp(<Kanban />, "/kanban?issue=none");
    await screen.findAllByTestId("card-id");
    expect(screen.getAllByTestId("card-id").map((e) => e.textContent)).toEqual(["T-3"]);
    board.unmount();
    mockBackend({ tasks: items() });
    renderWithApp(<Gantt />, "/gantt?issue=has");
    await screen.findByRole("treegrid", { name: "Timeline" });
    expect(screen.queryAllByTestId(/^row-T-/).map((r) => r.dataset.testid)).toEqual(["row-T-1", "row-T-2"]);
  });
});

describe("the kanban card", () => {
  const card = (id: string) => screen.getAllByTestId("card-id").find((e) => e.textContent === id)!.closest("article") as HTMLElement;

  it("shows the label small, as a link, only when there is one", async () => {
    mockBackend({ tasks: items() });
    renderWithApp(<Kanban />, "/kanban");
    await screen.findAllByTestId("card-id");
    const link = within(card("T-1")).getByRole("link", { name: "acme/widgets#123" });
    expect(link).toHaveAttribute("href", GH);
    expect(link).toHaveAttribute("target", "_blank");
    expect(link).toHaveAttribute("rel", "noopener noreferrer");
    expect(link).toHaveAttribute("title", GH);
    expect(link.className).toMatch(/text-xs/);
    expect(within(card("T-3")).queryByTestId("issue")).not.toBeInTheDocument();
  });

  it("a click on the link opens the issue and not the drawer, though the whole card opens the task", async () => {
    mockBackend({ tasks: items() });
    renderWithApp(<Kanban />, "/kanban");
    await screen.findAllByTestId("card-id");
    await userEvent.click(within(card("T-1")).getByRole("link", { name: "acme/widgets#123" }));
    expect(url()).not.toContain("task=");
    await userEvent.click(within(card("T-1")).getByText("Has a GitHub issue"));
    expect(url()).toContain("task=T-1");
  });

  it("the link is in the tab order", async () => {
    mockBackend({ tasks: items() });
    renderWithApp(<Kanban />, "/kanban");
    await screen.findAllByTestId("card-id");
    const link = within(card("T-2")).getByRole("link", { name: "PROJ-7" });
    expect(link).not.toHaveAttribute("tabindex", "-1");
    act(() => link.focus());
    expect(link).toHaveFocus();
  });

  it("a hostile value is plain text", async () => {
    mockBackend({ tasks: [task("T-1", { title: "Hostile", issue: "javascript:alert(1)", issue_label: "javascript:alert(1)" })] });
    const { container } = renderWithApp(<Kanban />, "/kanban");
    await screen.findAllByTestId("card-id");
    expect(container.querySelector("a[href^='javascript']")).toBeNull();
    expect(screen.getByText("javascript:alert(1)")).toBeInTheDocument();
  });
});

describe("the Gantt chart", () => {
  it("says the issue as text in the tooltip and the description (a tooltip cannot hold a link)", async () => {
    mockBackend({ tasks: items() });
    renderWithApp(<Gantt />, "/gantt");
    await screen.findByRole("treegrid", { name: "Timeline" });
    const link = within(screen.getByTestId("row-T-1")).getByRole("link");
    const text = document.getElementById(link.getAttribute("aria-describedby")!)!.textContent!;
    expect(text).toContain("Issue: acme/widgets#123");
    await userEvent.hover(link);
    const tip = screen.getByTestId("gantt-tooltip");
    expect(tip).toHaveTextContent("Issue: acme/widgets#123");
    expect(within(tip).queryByRole("link")).not.toBeInTheDocument();
  });
});

describe("the search", () => {
  it("names the field: the issue link", () => {
    expect(FIELD_LABELS.issue).toBe("issue link");
  });
});

void waitFor;
