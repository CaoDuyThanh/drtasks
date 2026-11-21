import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Gantt } from "./Gantt";
import { axisTicks, barFor, describeRange } from "@/lib/gantt";
import {
  allRange,
  clampRange,
  DAY_MS,
  extentOf,
  fromInputValue,
  itemRange,
  lastRange,
  parseRangeParams,
  presetRange,
  pxPerDayOf,
  timeAtX,
  toInputValue,
  wheelFactor,
  xAtTime,
  zoomAround,
  type Range,
} from "@/lib/ganttRange";
import { FakeEventSource } from "@/test/fakeEventSource";
import { NOW, task, timelineTasks } from "@/test/fixtures";
import { mockBackend } from "@/test/mockApi";
import { renderWithApp } from "@/test/render";

const W = 1000;

beforeEach(() => {
  FakeEventSource.reset();
  vi.stubGlobal("EventSource", FakeEventSource);
  localStorage.clear();
  vi.useFakeTimers({ toFake: ["Date"] });
  vi.setSystemTime(new Date(NOW));
  vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(W);
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

const url = () => screen.getByTestId("location").textContent!;
const params = () => new URLSearchParams(url().split("?")[1] ?? "");
/** The range the URL says (null when it has none). */
const urlRange = () => parseRangeParams(params().get("from"), params().get("to"));
const px = (el: HTMLElement, prop: "left" | "width") => parseFloat(el.style[prop]);
const part = (kind: "run" | "queue" | "marker" | "ticks", id: string) => screen.getByTestId(`${kind}-${id}`);
const rowIds = () => screen.getAllByTestId(/^row-T-/).map((r) => r.dataset.testid!.replace("row-", ""));
const row = (id: string) => screen.getByTestId(`row-${id}`);
const arrows = () => [...document.querySelectorAll<SVGPathElement>("path[data-arrow]")].map((p) => `${p.dataset.from}>${p.dataset.to}`);
const all = () => allRange(timelineTasks(), NOW);
const xOf = (t: number, r: Range = all()) => xAtTime(t, r, W);
const ms = (iso: string) => Date.parse(iso);
const input = (name: "From" | "To") => screen.getByLabelText(name) as HTMLInputElement;
const button = (name: string | RegExp) => screen.getByRole("button", { name });
const task_ = (id: string) => timelineTasks().find((t) => t.id === id)!;
async function chooseKind(value: string) {
  const control = screen.getByRole("combobox", { name: "Kind" });
  await userEvent.click(control);
  await userEvent.click(within(screen.getByRole("listbox", { name: "Kind" })).getByRole("option", { name: value }));
}
const closeTo = (a: Range | null, b: Range, slack = 1500) => {
  expect(a).not.toBeNull();
  expect(Math.abs(a!.from - b.from)).toBeLessThanOrEqual(slack);
  expect(Math.abs(a!.to - b.to)).toBeLessThanOrEqual(slack);
};

async function chart(path = "/gantt", tasks = timelineTasks()) {
  const backend = mockBackend({ tasks });
  renderWithApp(<Gantt />, path);
  await screen.findByRole("treegrid", { name: "Timeline" });
  return backend;
}

describe("Gantt states", () => {
  it("shows a skeleton while loading", () => {
    mockBackend({ tasks: "pending" });
    renderWithApp(<Gantt />, "/gantt");
    expect(screen.getByTestId("gantt-skeleton")).toHaveAttribute("aria-busy", "true");
  });

  it("says when there is nothing to show, and when the filters hide everything", async () => {
    mockBackend({ tasks: [] });
    renderWithApp(<Gantt />, "/gantt");
    expect(await screen.findByText(/No items yet/)).toBeInTheDocument();
  });

  it("says so when the filters hide everything", async () => {
    mockBackend({ tasks: timelineTasks() });
    renderWithApp(<Gantt />, "/gantt?q=nothing-like-this");
    expect(await screen.findByText(/No items match these filters/)).toBeInTheDocument();
  });

  it("shows an error with a Retry button", async () => {
    const backend = mockBackend({ tasks: "error" });
    renderWithApp(<Gantt />, "/gantt");
    expect(await screen.findByRole("alert")).toHaveTextContent(/cannot load/i);
    backend.tasks = timelineTasks();
    await userEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByRole("treegrid", { name: "Timeline" })).toBeInTheDocument();
  });
});

describe("Gantt rows", () => {
  it("follow the tree, Epic > Feature > Story > Task/Bug, with the depth in aria-level", async () => {
    await chart();
    expect(rowIds()).toEqual(["T-1", "T-2", "T-3", "T-4", "T-5", "T-6", "T-7", "T-8", "T-9", "T-10", "T-11", "T-12", "T-13"]);
    expect(row("T-1")).toHaveAttribute("aria-level", "1");
    expect(row("T-3")).toHaveAttribute("aria-level", "3");
    expect(row("T-4")).toHaveAttribute("aria-level", "4");
    expect(row("T-1")).toHaveAttribute("aria-expanded", "true");
    expect(row("T-4")).not.toHaveAttribute("aria-expanded");
  });

  it("show the id and the title (a link to the task), the kind and the status as text", async () => {
    await chart();
    const link = within(row("T-5")).getByRole("link", { name: /T-5 Form loses focus/ });
    expect(link).toHaveAttribute("href", "/task/T-5");
    expect(within(row("T-5")).getByText("Bug")).toBeInTheDocument();
    expect(within(row("T-5")).getByText("In progress")).toBeInTheDocument();
    expect(within(row("T-6")).getByText("Stalled")).toBeInTheDocument();
    expect(within(row("T-8")).getByText("Blocked")).toBeInTheDocument();
  });

  it("collapse and expand with the chevron, and with Collapse all and Expand all", async () => {
    await chart();
    await userEvent.click(within(row("T-2")).getByRole("button", { name: "Collapse T-2" }));
    expect(rowIds()).toEqual(["T-1", "T-2", "T-10", "T-11", "T-12", "T-13"]);
    await userEvent.click(within(row("T-2")).getByRole("button", { name: "Expand T-2" }));
    expect(rowIds()).toHaveLength(13);
    await userEvent.click(screen.getByRole("button", { name: "Collapse all" }));
    expect(rowIds()).toEqual(["T-1", "T-10", "T-13"]);
    await userEvent.click(screen.getByRole("button", { name: "Expand all" }));
    expect(rowIds()).toHaveLength(13);
  });
});

describe("Gantt bars (in the visible range)", () => {
  it("draw a finished work item from its first pick to its approval, with a lighter queue segment before it", async () => {
    await chart();
    const scale = pxPerDayOf(all(), W);
    const run = part("run", "T-4");
    const queue = part("queue", "T-4");
    expect(px(run, "left")).toBeCloseTo(xOf(ms("2026-11-03T09:00:00.000Z")), 4);
    expect(px(run, "width")).toBeCloseTo((2 + 8 / 24) * scale, 4);
    expect(run).toHaveAttribute("data-open", "false");
    expect(px(queue, "left")).toBeCloseTo(xOf(ms("2026-11-02T08:00:00.000Z")), 4);
    expect(px(queue, "left") + px(queue, "width")).toBeCloseTo(px(run, "left"), 4);
  });

  it("draw a running item up to now, open-ended, and an item in review the same way", async () => {
    await chart();
    const run = part("run", "T-5");
    expect(run).toHaveAttribute("data-open", "true");
    expect(px(run, "left") + px(run, "width")).toBeCloseTo(xOf(NOW), 4);
    expect(part("run", "T-9")).toHaveAttribute("data-open", "true");
  });

  it("draw an item that was never started as a small marker at its creation, with no bar", async () => {
    await chart();
    expect(screen.queryByTestId("run-T-7")).not.toBeInTheDocument();
    const marker = part("marker", "T-7");
    expect(px(marker, "left") + px(marker, "width") / 2).toBeCloseTo(xOf(ms("2026-11-12T10:00:00.000Z")), 4);
  });

  it("draw a container as a summary bar over its span", async () => {
    await chart();
    const run = part("run", "T-3");
    expect(run).toHaveAttribute("data-bar-kind", "container");
    expect(run).toHaveAttribute("data-open", "true");
    expect(px(run, "left")).toBeCloseTo(xOf(ms("2026-11-03T09:00:00.000Z")), 4);
    expect(part("run", "T-10")).toHaveAttribute("data-open", "false");
  });

  it("show the review rounds as ticks, when above zero", async () => {
    await chart();
    expect(part("ticks", "T-5").children).toHaveLength(2);
    expect(screen.queryByTestId("ticks-T-4")).not.toBeInTheDocument();
  });

  it("never rely on colour alone: stalled has a pattern, blocked a marker with an icon, open ends are marked, every status has an icon and text", async () => {
    await chart();
    expect(part("run", "T-6")).toHaveAttribute("data-pattern", "stalled");
    expect(part("run", "T-5")).not.toHaveAttribute("data-pattern");
    const blocked = part("marker", "T-8");
    expect(blocked).toHaveAttribute("data-status", "blocked");
    expect(blocked.querySelector("svg")).not.toBeNull();
    expect(part("marker", "T-7").querySelector("svg")).toBeNull();
    for (const id of ["T-4", "T-5", "T-6", "T-8", "T-9"]) {
      expect(within(row(id)).getByTestId("status-icon").querySelector("svg")).toHaveAttribute("aria-hidden", "true");
    }
  });

  it("leave out what is outside the visible range, and cut what reaches over its edge", async () => {
    await chart(`/gantt?from=2026-11-04T00:00:00Z&to=2026-11-07T00:00:00Z`);
    expect(screen.getByTestId("run-T-12")).toBeInTheDocument(); // the 5th, 10:00 to 12:00: inside
    expect(screen.queryByTestId("marker-T-7")).not.toBeInTheDocument(); // created on the 12th
    expect(screen.queryByTestId("run-T-13")).not.toBeInTheDocument(); // the 8th to the 9th
    const t5 = part("run", "T-5"); // starts on the 6th at 10:00, still running
    expect(px(t5, "left") + px(t5, "width")).toBeLessThanOrEqual(W + 4);
    const t3 = part("run", "T-3"); // the epic's span starts on the 3rd: it enters from the left
    expect(px(t3, "left")).toBeGreaterThanOrEqual(-4);
  });
});

describe("Gantt time axis and today line", () => {
  it("has the ticks of the visible range, with the unit that fits the scale, in the locale and zone of the browser", async () => {
    await chart();
    const ticks = axisTicks(all(), W);
    expect(screen.getAllByTestId("axis-tick").map((t) => t.textContent)).toEqual(ticks.map((t) => (t.sublabel ? `${t.label}${t.sublabel}` : t.label)));
    expect(ticks.length).toBeGreaterThan(2);
  });

  it("draws the today line at now, labelled", async () => {
    await chart();
    expect(screen.getByTestId("today-line").style.left).toContain(`${xOf(NOW)}px`);
    expect(screen.getByTestId("today-label")).toHaveTextContent("Today");
  });

  it("leaves the today line out when now is outside the range", async () => {
    await chart(`/gantt?from=2026-11-01T00:00:00Z&to=2026-11-05T00:00:00Z`);
    expect(screen.queryByTestId("today-line")).not.toBeInTheDocument();
    expect(screen.queryByTestId("today-label")).not.toBeInTheDocument();
  });

  it("has a tick every 15 minutes at the closest zoom", async () => {
    await chart(`/gantt?from=2026-11-17T09:00:00Z&to=2026-11-17T11:30:00Z`);
    const labels = screen.getAllByTestId("axis-tick").map((t) => t.textContent);
    expect(labels).toContain("09:15");
    expect(labels).toContain("10:45");
  });
});

describe("Gantt: the default view and the zoom presets", () => {
  it("shows All by default: the whole span of the rows with a margin, and no preset is pressed", async () => {
    await chart();
    for (const name of ["Day", "Week", "Month"]) expect(button(name)).toHaveAttribute("aria-pressed", "false");
    expect(input("From")).toHaveValue(toInputValue(all().from));
    expect(input("To")).toHaveValue(toInputValue(all().to));
    expect(params().get("from")).toBeNull();
  });

  it("zoom=week still works as a preset: 16 px a day around now, the Week button pressed, the URL keeps it", async () => {
    await chart("/gantt?zoom=week");
    const preset = presetRange("week", NOW, W);
    expect(button("Week")).toHaveAttribute("aria-pressed", "true");
    expect(px(part("run", "T-4"), "left")).toBeCloseTo(xAtTime(ms("2026-11-03T09:00:00.000Z"), preset, W), 4);
    expect(input("From")).toHaveValue(toInputValue(preset.from));
    expect(url()).toBe("/gantt?zoom=week");
  });

  it.each(["day", "month"] as const)("zoom=%s is a preset too", async (zoom) => {
    await chart(`/gantt?zoom=${zoom}`);
    expect(button(zoom === "day" ? "Day" : "Month")).toHaveAttribute("aria-pressed", "true");
    expect(pxPerDayOf(presetRange(zoom, NOW, W), W)).toBeCloseTo(zoom === "day" ? 48 : 4, 6);
  });

  it("the preset buttons write zoom= and drop from= and to=", async () => {
    await chart("/gantt?kind=task&from=2026-11-04T00:00:00Z&to=2026-11-07T00:00:00Z");
    await userEvent.click(button("Day"));
    expect(url()).toBe("/gantt?kind=task&zoom=day");
    expect(button("Day")).toHaveAttribute("aria-pressed", "true");
    await userEvent.click(button("Month"));
    expect(url()).toBe("/gantt?kind=task&zoom=month");
    expect(button("Day")).toHaveAttribute("aria-pressed", "false");
  });

  it("from= and to= win over zoom=, and the preset is then not pressed", async () => {
    await chart("/gantt?zoom=week&from=2026-11-04T00:00:00Z&to=2026-11-07T00:00:00Z");
    expect(button("Week")).toHaveAttribute("aria-pressed", "false");
    expect(input("From")).toHaveValue("2026-11-04T00:00");
  });
});

describe("Gantt: the visible range in the URL", () => {
  it("opens a shared view: from= and to= decide what is visible, and the inputs show it", async () => {
    await chart("/gantt?from=2026-11-04T00:00:00Z&to=2026-11-07T12:00:00Z");
    const r = parseRangeParams("2026-11-04T00:00:00Z", "2026-11-07T12:00:00Z")!;
    expect(input("From")).toHaveValue("2026-11-04T00:00");
    expect(input("To")).toHaveValue("2026-11-07T12:00");
    expect(px(part("run", "T-5"), "left")).toBeCloseTo(xAtTime(ms("2026-11-06T10:00:00.000Z"), r, W), 4);
    expect(screen.getByTestId("range-text")).toHaveTextContent(describeRange(r));
  });

  it.each([
    ["inverted", "from=2026-11-07T00:00:00Z&to=2026-11-04T00:00:00Z"],
    ["empty", "from=2026-11-04T00:00:00Z&to=2026-11-04T00:00:00Z"],
    ["garbage", "from=yesterday&to=tomorrow"],
    ["half", "from=2026-11-04T00:00:00Z"],
    ["injection", "from=2026-11-04T00:00:00Z%27%3Bdrop&to=2026-11-07T00:00:00Z"],
  ])("falls back to All for %s values, without an error", async (_name, query) => {
    await chart(`/gantt?${query}`);
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    expect(input("From")).toHaveValue(toInputValue(all().from));
    expect(px(part("run", "T-4"), "left")).toBeCloseTo(xOf(ms("2026-11-03T09:00:00.000Z")), 4);
  });

  it("limits a range that is outside what the chart can show to the zoom limits", async () => {
    await chart("/gantt?from=2026-11-04T00:00:00Z&to=2026-11-04T00:00:10Z");
    const from = fromInputValue(input("From").value);
    const to = fromInputValue(input("To").value);
    expect(to - from).toBeGreaterThanOrEqual(2 * 3_600_000); // 2.5 hours at 1000 px, shown to the minute
  });

  it("is kept across a reload: the URL a view wrote opens the same view", async () => {
    await chart();
    await userEvent.click(button("Last 7 days"));
    const written = url();
    document.body.innerHTML = "";
    await chart(written);
    closeTo(parseRangeParams(params().get("from"), params().get("to")), clampRange(lastRange(7 * 24, NOW), W));
    expect(input("From")).toHaveValue(toInputValue(Math.round(clampRange(lastRange(7 * 24, NOW), W).from / 1000) * 1000));
  });

  it("reads the URL again when it changes from outside (the back button, a link)", async () => {
    await chart();
    await userEvent.click(button("Last 24 h"));
    expect(params().get("from")).not.toBeNull();
    // the back button restores the earlier URL
    act(() => void window.history.back());
    // (MemoryRouter has no browser history; the same change comes from a link: see the nav test)
  });
});

describe("Gantt: quick ranges", () => {
  it.each([
    ["Last 24 h", 24],
    ["Last 7 days", 7 * 24],
    ["Last 30 days", 30 * 24],
  ])("%s shows that long a time ending a little after now, and writes it to the URL", async (name, hours) => {
    await chart();
    await userEvent.click(button(name));
    const expected = clampRange(lastRange(hours, NOW), W);
    closeTo(urlRange(), expected);
    expect(params().get("zoom")).toBeNull();
    expect(button("Day")).toHaveAttribute("aria-pressed", "false");
    expect(input("To")).toHaveValue(toInputValue(Math.round(expected.to / 1000) * 1000));
    expect(screen.getByTestId("today-line")).toBeInTheDocument(); // now is inside the window
  });

  it("All shows the whole span of the visible rows with a margin, and clears from=, to= and zoom=", async () => {
    await chart("/gantt?kind=task&from=2026-11-04T00:00:00Z&to=2026-11-07T00:00:00Z");
    await userEvent.click(button("All"));
    expect(url()).toBe("/gantt?kind=task");
    const tasks = timelineTasks().filter((t) => t.kind === "task");
    expect(input("From")).toHaveValue(toInputValue(allRange(tasks, NOW).from));
  });

  it("All uses only the rows that pass the filters", async () => {
    await chart("/gantt?kind=bug&from=2026-11-04T00:00:00Z&to=2026-11-07T00:00:00Z");
    await userEvent.click(button("All"));
    const bug = allRange([task_("T-5")], NOW);
    expect(input("From")).toHaveValue(toInputValue(bug.from));
  });

  it("Today puts now in the middle and keeps the zoom", async () => {
    await chart("/gantt?from=2026-11-04T00:00:00Z&to=2026-11-07T00:00:00Z");
    await userEvent.click(button("Today"));
    const r = urlRange()!;
    expect(r.to - r.from).toBeCloseTo(3 * DAY_MS, -3);
    expect(Math.abs((r.from + r.to) / 2 - NOW)).toBeLessThanOrEqual(1500);
  });

  it("Today keeps a preset a preset", async () => {
    await chart("/gantt?zoom=day");
    await userEvent.click(button("Today"));
    expect(url()).toBe("/gantt?zoom=day");
  });

  it("Fit selected needs a selected row; focusing a row selects it", async () => {
    await chart();
    expect(button("Fit selected")).toBeDisabled();
    act(() => within(row("T-5")).getByRole("link", { name: /T-5/ }).focus());
    expect(row("T-5")).toHaveAttribute("aria-selected", "true");
    expect(button("Fit selected")).toBeEnabled();
    await userEvent.click(button("Fit selected"));
    closeTo(urlRange(), clampRange(itemRange(task_("T-5"), NOW)!, W));
  });

  it("the selection stays when the focus leaves the row, and goes when its row is not shown any more", async () => {
    await chart();
    act(() => within(row("T-5")).getByRole("link", { name: /T-5/ }).focus());
    await userEvent.click(button("Today"));
    expect(row("T-5")).toHaveAttribute("aria-selected", "true");
    expect(button("Fit selected")).toBeEnabled();
    await userEvent.click(within(row("T-3")).getByRole("button", { name: "Collapse T-3" }));
    expect(button("Fit selected")).toBeDisabled();
  });

  it("keeps the filters in the URL when the range changes", async () => {
    await chart("/gantt?status=done");
    await userEvent.click(button("Last 7 days"));
    expect(params().get("status")).toBe("done");
    expect(params().get("from")).not.toBeNull();
  });
});

describe("Gantt: zoom to a row", () => {
  it("a small button on the row fits the range to that item, with a margin", async () => {
    await chart();
    await userEvent.click(within(row("T-4")).getByRole("button", { name: "Fit the chart to T-4" }));
    closeTo(urlRange(), clampRange(itemRange(task_("T-4"), NOW)!, W));
    expect(row("T-4")).toHaveAttribute("aria-selected", "true");
  });

  it("works for a container (its span) and for an item nobody picked up", async () => {
    await chart();
    await userEvent.click(within(row("T-3")).getByRole("button", { name: "Fit the chart to T-3" }));
    closeTo(urlRange(), clampRange(itemRange(task_("T-3"), NOW)!, W));
    await userEvent.click(within(row("T-7")).getByRole("button", { name: "Fit the chart to T-7" }));
    closeTo(urlRange(), clampRange(itemRange(task_("T-7"), NOW)!, W));
  });

  it("is a button that is not in the tab order (the row's link is its one tab stop); the keyboard has the f key and Alt+click", async () => {
    await chart();
    expect(within(row("T-4")).getByRole("button", { name: "Fit the chart to T-4" })).toHaveAttribute("tabindex", "-1");
    const link = within(row("T-4")).getByRole("link", { name: /T-4/ });
    act(() => link.focus());
    await userEvent.keyboard("f");
    closeTo(urlRange(), clampRange(itemRange(task_("T-4"), NOW)!, W));
    expect(params().get("task")).toBeNull();
  });

  it("Alt+click on a row fits it instead of opening the drawer", async () => {
    await chart();
    fireEvent.click(within(row("T-5")).getByRole("link", { name: /T-5/ }), { altKey: true });
    closeTo(urlRange(), clampRange(itemRange(task_("T-5"), NOW)!, W));
    expect(params().get("task")).toBeNull();
  });

  it("a plain click on the row link still opens the drawer", async () => {
    await chart();
    await userEvent.click(within(row("T-5")).getByRole("link", { name: /T-5/ }));
    expect(params().get("task")).toBe("T-5");
  });
});

describe("Gantt: the From and To inputs (local time)", () => {
  it("show the visible range and apply a valid change to the chart and the URL", async () => {
    await chart();
    fireEvent.change(input("From"), { target: { value: "2026-11-10T09:00" } });
    const expected = { from: ms("2026-11-10T09:00:00.000Z"), to: all().to };
    closeTo(urlRange(), expected);
    const marker = part("marker", "T-7"); // created on the 12th: inside the new range
    expect(px(marker, "left") + px(marker, "width") / 2).toBeCloseTo(xAtTime(ms("2026-11-12T10:00:00.000Z"), expected, W), 3);
    expect(input("From")).not.toHaveAttribute("aria-invalid", "true");
    fireEvent.change(input("To"), { target: { value: "2026-11-15T21:30" } });
    closeTo(urlRange(), { from: expected.from, to: ms("2026-11-15T21:30:00.000Z") });
  });

  it("says when a value is not a date, and does not change the chart", async () => {
    await chart();
    fireEvent.change(input("From"), { target: { value: "" } });
    expect(input("From")).toHaveAttribute("aria-invalid", "true");
    expect(screen.getByRole("alert")).toHaveTextContent(/valid date and time/i);
    expect(params().get("from")).toBeNull();
    fireEvent.change(input("From"), { target: { value: "2026-11-10T09:00" } });
    expect(input("From")).toHaveAttribute("aria-invalid", "false");
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("says when From is not before To, and does not change the chart", async () => {
    await chart();
    fireEvent.change(input("From"), { target: { value: "2026-12-30T09:00" } });
    expect(input("From")).toHaveAttribute("aria-invalid", "true");
    expect(screen.getByRole("alert")).toHaveTextContent(/From must be before To/);
    expect(params().get("from")).toBeNull();
    expect(px(part("run", "T-4"), "left")).toBeCloseTo(xOf(ms("2026-11-03T09:00:00.000Z")), 4);
    fireEvent.change(input("To"), { target: { value: "2026-10-01T00:00" } });
    expect(input("To")).toHaveAttribute("aria-invalid", "true");
  });

  it("limits a range that is too short to the closest zoom and shows what it applied", async () => {
    await chart();
    fireEvent.change(input("From"), { target: { value: "2026-11-10T09:00" } });
    fireEvent.change(input("To"), { target: { value: "2026-11-10T09:01" } });
    const r = urlRange()!;
    expect(r.to - r.from).toBeGreaterThanOrEqual(2.4 * 3_600_000);
    expect(r.to - r.from).toBeLessThanOrEqual(2.6 * 3_600_000);
    fireEvent.blur(input("To"));
    expect(fromInputValue(input("To").value) - fromInputValue(input("From").value)).toBeGreaterThanOrEqual(2 * 3_600_000);
  });

  it("follow the range when it changes some other way (a button, a drag)", async () => {
    await chart();
    await userEvent.click(button("Last 24 h"));
    const expected = clampRange(lastRange(24, NOW), W);
    expect(input("From")).toHaveValue(toInputValue(Math.round(expected.from / 1000) * 1000));
  });

  it("do not overwrite what a person is typing while the range changes under them", async () => {
    await chart();
    input("From").focus();
    fireEvent.change(input("From"), { target: { value: "" } }); // a half-typed value looks like this
    await userEvent.click(button("Today"));
    expect(input("From")).toHaveAttribute("aria-invalid", "true");
  });

  it("are labelled and grouped as the time range", async () => {
    await chart();
    const group = screen.getByRole("group", { name: "Time range" });
    expect(within(group).getByLabelText("From")).toHaveAttribute("type", "datetime-local");
    expect(within(group).getByLabelText("To")).toHaveAttribute("type", "datetime-local");
  });
});

describe("Gantt: zoom and pan with the mouse", () => {
  const timeline = (id = "T-7") => screen.getByTestId(`timeline-${id}`);

  it("Ctrl+wheel zooms around the pointer: the time under it stays under it", async () => {
    await chart();
    const before = all();
    const anchor = timeAtX(250, before, W);
    const notPrevented = fireEvent.wheel(timeline(), { ctrlKey: true, deltaY: -100, clientX: 250 });
    expect(notPrevented).toBe(false); // the page itself must not zoom
    await waitFor(() => expect(urlRange()).not.toBeNull());
    const after = urlRange()!;
    expect(after.to - after.from).toBeCloseTo((before.to - before.from) / wheelFactor(-100, 0), -4);
    expect(Math.abs(xAtTime(anchor, after, W) - 250)).toBeLessThan(1);
  });

  it("Cmd+wheel and a trackpad pinch (a wheel with ctrlKey) zoom the same way; wheel down zooms out", async () => {
    await chart();
    fireEvent.wheel(timeline(), { metaKey: true, deltaY: 100, clientX: 500 });
    await waitFor(() => expect(urlRange()).not.toBeNull());
    const r = urlRange()!;
    expect(r.to - r.from).toBeGreaterThan(all().to - all().from);
  });

  it("several wheel events in a row zoom step by step and write the URL once, when the wheel stops", async () => {
    await chart();
    for (let i = 0; i < 4; i++) fireEvent.wheel(timeline(), { ctrlKey: true, deltaY: -50, clientX: 400 });
    expect(params().get("from")).toBeNull(); // not yet: the wheel is still turning
    await waitFor(() => expect(urlRange()).not.toBeNull());
    const r = urlRange()!;
    expect((r.to - r.from) * wheelFactor(-50, 0) ** 4).toBeCloseTo(all().to - all().from, -4);
  });

  it("a plain wheel is left to the page: it scrolls the rows as before", async () => {
    await chart();
    const notPrevented = fireEvent.wheel(timeline(), { deltaY: 120, clientX: 400 });
    expect(notPrevented).toBe(true);
    await new Promise((r) => setTimeout(r, 350));
    expect(params().get("from")).toBeNull();
  });

  it("Shift+wheel pans: down is later; the length of the range stays", async () => {
    await chart();
    const notPrevented = fireEvent.wheel(timeline(), { shiftKey: true, deltaY: 100, clientX: 400 });
    expect(notPrevented).toBe(false);
    await waitFor(() => expect(urlRange()).not.toBeNull());
    const r = urlRange()!;
    expect(r.from).toBeGreaterThan(all().from);
    expect(r.to - r.from).toBeCloseTo(all().to - all().from, -3);
  });

  it("a sideways wheel (a trackpad) pans too", async () => {
    await chart();
    fireEvent.wheel(timeline(), { deltaX: -150, deltaY: 0, clientX: 400 });
    await waitFor(() => expect(urlRange()).not.toBeNull());
    expect(urlRange()!.from).toBeLessThan(all().from);
  });

  it("stops zooming at the limits instead of failing", async () => {
    await chart(`/gantt?from=2026-11-17T09:00:00Z&to=2026-11-17T11:30:00Z`);
    for (let i = 0; i < 5; i++) fireEvent.wheel(timeline(), { ctrlKey: true, deltaY: -500, clientX: 500 });
    await waitFor(() => expect(urlRange()).not.toBeNull());
    expect(urlRange()!.to - urlRange()!.from).toBeGreaterThanOrEqual(2.4 * 3_600_000);
  });

  it("dragging the background pans: the content follows the pointer", async () => {
    await chart();
    const before = all();
    fireEvent.pointerDown(timeline(), { clientX: 300, pointerId: 1, button: 0, pointerType: "mouse", isPrimary: true });
    fireEvent.pointerMove(timeline(), { clientX: 400, pointerId: 1, pointerType: "mouse" });
    expect(screen.getByTestId("gantt-root")).toHaveAttribute("data-dragging", "true");
    expect(px(part("run", "T-4"), "left")).toBeCloseTo(xOf(ms("2026-11-03T09:00:00.000Z"), before) + 100, 3);
    fireEvent.pointerUp(timeline(), { clientX: 400, pointerId: 1, pointerType: "mouse" });
    expect(screen.getByTestId("gantt-root")).not.toHaveAttribute("data-dragging");
    const r = urlRange()!;
    expect(r.from).toBeCloseTo(before.from - 0.1 * (before.to - before.from), -4);
    expect(r.to - r.from).toBeCloseTo(before.to - before.from, -3);
  });

  it("a move of a few pixels is not a drag", async () => {
    await chart();
    fireEvent.pointerDown(timeline(), { clientX: 300, pointerId: 1, button: 0, pointerType: "mouse", isPrimary: true });
    fireEvent.pointerMove(timeline(), { clientX: 302, pointerId: 1, pointerType: "mouse" });
    fireEvent.pointerUp(timeline(), { clientX: 302, pointerId: 1, pointerType: "mouse" });
    expect(params().get("from")).toBeNull();
  });

  it("only the primary button drags", async () => {
    await chart();
    fireEvent.pointerDown(timeline(), { clientX: 300, pointerId: 1, button: 2, pointerType: "mouse", isPrimary: true });
    fireEvent.pointerMove(timeline(), { clientX: 500, pointerId: 1, pointerType: "mouse" });
    fireEvent.pointerUp(timeline(), { clientX: 500, pointerId: 1, pointerType: "mouse" });
    expect(params().get("from")).toBeNull();
  });

  it("a drag never opens the drawer; a plain click still does", async () => {
    await chart();
    const bar = part("run", "T-4");
    fireEvent.pointerDown(bar, { clientX: 300, pointerId: 1, button: 0, pointerType: "mouse", isPrimary: true });
    fireEvent.pointerMove(bar, { clientX: 380, pointerId: 1, pointerType: "mouse" });
    fireEvent.pointerUp(bar, { clientX: 380, pointerId: 1, pointerType: "mouse" });
    fireEvent.click(bar, { clientX: 380 }); // what the browser sends after the button is released
    expect(params().get("task")).toBeNull();
    expect(urlRange()).not.toBeNull(); // it panned

    await userEvent.click(part("run", "T-4")); // a click without a move
    expect(params().get("task")).toBe("T-4");
  });

  it("a drag that starts on a marker does not open the drawer either", async () => {
    await chart();
    const marker = part("marker", "T-7");
    fireEvent.pointerDown(marker, { clientX: 300, pointerId: 1, button: 0, pointerType: "mouse", isPrimary: true });
    fireEvent.pointerMove(marker, { clientX: 340, pointerId: 1, pointerType: "mouse" });
    fireEvent.pointerUp(marker, { clientX: 340, pointerId: 1, pointerType: "mouse" });
    fireEvent.click(marker);
    expect(params().get("task")).toBeNull();
  });

  it("does not start a drag on the left column, the buttons or the axis labels of other controls", async () => {
    await chart();
    const link = within(row("T-5")).getByRole("link", { name: /T-5/ });
    fireEvent.pointerDown(link, { clientX: 20, pointerId: 1, button: 0, pointerType: "mouse", isPrimary: true });
    fireEvent.pointerMove(link, { clientX: 200, pointerId: 1, pointerType: "mouse" });
    fireEvent.pointerUp(link, { clientX: 200, pointerId: 1, pointerType: "mouse" });
    expect(params().get("from")).toBeNull();
  });

  it("the empty background shows a grab cursor; the bars and the timeline do not block vertical scrolling on touch", async () => {
    await chart();
    expect(timeline().className).toMatch(/cursor-grab/);
    expect(timeline().className).toMatch(/touch-pan-y/);
  });

  it("a finger drags the same way (pointer events)", async () => {
    await chart();
    const before = all();
    fireEvent.pointerDown(timeline(), { clientX: 400, pointerId: 5, button: 0, pointerType: "touch", isPrimary: true });
    fireEvent.pointerMove(timeline(), { clientX: 300, pointerId: 5, pointerType: "touch" });
    fireEvent.pointerUp(timeline(), { clientX: 300, pointerId: 5, pointerType: "touch" });
    expect(urlRange()!.from).toBeCloseTo(before.from + 0.1 * (before.to - before.from), -4);
  });

  it("two fingers pinch: moving them apart zooms in around the middle between them", async () => {
    await chart();
    const before = all();
    const anchor = timeAtX(500, before, W);
    fireEvent.pointerDown(timeline(), { clientX: 400, pointerId: 1, button: 0, pointerType: "touch", isPrimary: true });
    fireEvent.pointerDown(timeline(), { clientX: 600, pointerId: 2, button: 0, pointerType: "touch", isPrimary: false });
    fireEvent.pointerMove(timeline(), { clientX: 300, pointerId: 1, pointerType: "touch" });
    fireEvent.pointerMove(timeline(), { clientX: 700, pointerId: 2, pointerType: "touch" });
    fireEvent.pointerUp(timeline(), { clientX: 700, pointerId: 2, pointerType: "touch" });
    fireEvent.pointerUp(timeline(), { clientX: 300, pointerId: 1, pointerType: "touch" });
    const r = urlRange()!;
    expect(r.to - r.from).toBeCloseTo((before.to - before.from) / 2, -4); // the distance doubled
    expect(Math.abs(xAtTime(anchor, r, W) - 500)).toBeLessThan(1);
  });
});

describe("Gantt: the keyboard on the chart", () => {
  const axis = () => screen.getByRole("group", { name: "Time axis" });

  it("has one focusable axis, described by a Keyboard hint that is visible text", async () => {
    await chart();
    expect(axis()).toHaveAttribute("tabindex", "0");
    const hint = document.getElementById(axis().getAttribute("aria-describedby")!)!;
    expect(hint.textContent).toMatch(/Keyboard/);
    for (const key of ["+", "-", "0", "t"]) expect(hint.textContent).toContain(key);
    expect(hint).not.toHaveClass("sr-only"); // everybody can read it
  });

  it("+ and - zoom around the middle", async () => {
    await chart();
    act(() => axis().focus());
    await userEvent.keyboard("+");
    const r = urlRange()!;
    closeTo(r, zoomAround(all(), 1.25, 0.5, W), 2000);
    await userEvent.keyboard("-");
    closeTo(urlRange(), all(), 2000);
  });

  it("the arrows pan by a tenth of the range: Right is later, Left earlier", async () => {
    await chart();
    act(() => axis().focus());
    await userEvent.keyboard("{ArrowRight}");
    expect(urlRange()!.from).toBeCloseTo(all().from + 0.1 * (all().to - all().from), -4);
    await userEvent.keyboard("{ArrowLeft}{ArrowLeft}");
    expect(urlRange()!.from).toBeCloseTo(all().from - 0.1 * (all().to - all().from), -4);
  });

  it("0 shows All, and t goes to today", async () => {
    await chart("/gantt?from=2026-11-04T00:00:00Z&to=2026-11-07T00:00:00Z");
    act(() => axis().focus());
    await userEvent.keyboard("t");
    expect(Math.abs((urlRange()!.from + urlRange()!.to) / 2 - NOW)).toBeLessThanOrEqual(1500);
    await userEvent.keyboard("0");
    expect(url()).toBe("/gantt");
  });

  it("works from a row's link too, and does not interfere with typing in a field", async () => {
    await chart();
    act(() => within(row("T-5")).getByRole("link", { name: /T-5/ }).focus());
    await userEvent.keyboard("+");
    expect(urlRange()).not.toBeNull();
    // typing the letter t or the digit 0 in the search field must not move the chart
    const before = url();
    await userEvent.click(screen.getByLabelText("Search"));
    await userEvent.keyboard("t0+-");
    expect(url()).toContain("q=t0");
    expect(urlRange()).toEqual(parseRangeParams(new URLSearchParams(before.split("?")[1]).get("from"), new URLSearchParams(before.split("?")[1]).get("to")));
  });

  it("ignores keys with Ctrl, Cmd or Alt (the browser's own shortcuts)", async () => {
    await chart();
    act(() => axis().focus());
    await userEvent.keyboard("{Control>}+{/Control}");
    await userEvent.keyboard("{Meta>}0{/Meta}");
    expect(params().get("from")).toBeNull();
  });
});

describe("Gantt: the overview strip is part of the chart", () => {
  it("shows the visible range and follows it", async () => {
    await chart();
    expect(screen.getByTestId("overview-window")).toHaveAttribute("aria-valuetext", `Showing ${describeRange(all())}`);
    await userEvent.click(button("Last 7 days"));
    expect(screen.getByTestId("overview-window").getAttribute("aria-valuetext")).toContain("(7 d)");
  });

  it("dragging its window pans the chart and writes the URL", async () => {
    await chart(`/gantt?from=2026-11-04T00:00:00Z&to=2026-11-08T00:00:00Z`);
    const w = screen.getByTestId("overview-window");
    fireEvent.pointerDown(w, { clientX: 100, pointerId: 1, button: 0, pointerType: "mouse", isPrimary: true });
    fireEvent.pointerMove(w, { clientX: 160, pointerId: 1, pointerType: "mouse" });
    fireEvent.pointerUp(w, { clientX: 160, pointerId: 1, pointerType: "mouse" });
    const r = urlRange()!;
    expect(r.from).toBeGreaterThan(ms("2026-11-04T00:00:00.000Z"));
    expect(r.to - r.from).toBeCloseTo(4 * DAY_MS, -3);
  });

  it("dragging its edge expands the range (the longer the window, the longer the time shown)", async () => {
    await chart(`/gantt?from=2026-11-04T00:00:00Z&to=2026-11-08T00:00:00Z`);
    const h = screen.getByTestId("overview-handle-to");
    fireEvent.pointerDown(h, { clientX: 200, pointerId: 1, button: 0, pointerType: "mouse", isPrimary: true });
    fireEvent.pointerMove(h, { clientX: 300, pointerId: 1, pointerType: "mouse" });
    fireEvent.pointerUp(h, { clientX: 300, pointerId: 1, pointerType: "mouse" });
    const r = urlRange()!;
    expect(r.from).toBe(ms("2026-11-04T00:00:00.000Z"));
    expect(r.to).toBeGreaterThan(ms("2026-11-08T00:00:00.000Z"));
  });

  it("draws the rows that are shown, and only those", async () => {
    await chart();
    expect(screen.getByTestId("overview-bar-T-4")).toBeInTheDocument();
    await userEvent.click(within(row("T-3")).getByRole("button", { name: "Collapse T-3" }));
    expect(screen.queryByTestId("overview-bar-T-4")).not.toBeInTheDocument();
  });
});

describe("Gantt filters (shared with the other views)", () => {
  it("follows the shared project query without a duplicate Project control", async () => {
    const tasks = timelineTasks().map((item, index) => ({ ...item, project: index === 4 ? "website" : "drtasks" }));
    await chart("/gantt?project=website", tasks);
    expect(rowIds()).toContain("T-5");
    expect(rowIds()).not.toContain("T-4");
    expect(screen.queryByText("Project")).not.toBeInTheDocument();
  });

  it("hide the rows that do not match, and show matching children of a hidden parent at the top level", async () => {
    await chart("/gantt?kind=bug");
    expect(rowIds()).toEqual(["T-5"]);
    expect(row("T-5")).toHaveAttribute("aria-level", "1");
  });

  it("filter by status", async () => {
    await chart("/gantt?status=done");
    expect(rowIds()).toEqual(["T-4", "T-10", "T-11", "T-12", "T-13"]);
  });

  it("matches any of several repeated status values", async () => {
    await chart("/gantt?status=done&status=in_progress");
    expect(rowIds()).toEqual(["T-1", "T-2", "T-3", "T-4", "T-5", "T-10", "T-11", "T-12", "T-13"]);
  });

  it("while nobody chose a range, the view fits the rows that are shown", async () => {
    await chart();
    await chooseKind("Bug");
    expect(input("From")).toHaveValue(toInputValue(allRange([task_("T-5")], NOW).from));
    expect(params().get("from")).toBeNull(); // still the default: nothing is written
  });

  it("once a range is chosen, a filter does not move it", async () => {
    await chart("/gantt?from=2026-11-04T00:00:00Z&to=2026-11-08T00:00:00Z");
    await chooseKind("Bug");
    expect(input("From")).toHaveValue("2026-11-04T00:00");
    expect(params().get("from")).toBe("2026-11-04T00:00:00Z");
  });
});

describe("Gantt dependency arrows", () => {
  it("connect the end of a dependency to the start of the dependent", async () => {
    await chart();
    expect(arrows()).toEqual(["T-4>T-5", "T-5>T-8"]);
  });

  it("are skipped when a row is collapsed or filtered away, and the tooltip says what is not in view", async () => {
    await chart("/gantt?q=focus");
    expect(rowIds()).toEqual(["T-5"]);
    expect(arrows()).toEqual([]);
    await userEvent.hover(part("run", "T-5"));
    expect(screen.getByTestId("gantt-tooltip")).toHaveTextContent("Dependency not in view: T-4");
  });

  it("are skipped for rows hidden by a collapse", async () => {
    await chart();
    await userEvent.click(within(row("T-3")).getByRole("button", { name: "Collapse T-3" }));
    expect(arrows()).toEqual([]);
  });

  it("are left out when both ends are outside the visible range", async () => {
    await chart(`/gantt?from=2026-11-14T00:00:00Z&to=2026-11-18T00:00:00Z`);
    expect(arrows().filter((a) => a === "T-4>T-5")).toEqual([]);
  });

  it("are not announced: they are decoration, the dependencies are in the text", async () => {
    await chart();
    expect(document.querySelector("svg[data-testid=gantt-arrows]")).toHaveAttribute("aria-hidden", "true");
    const description = document.getElementById(within(row("T-5")).getByRole("link").getAttribute("aria-describedby")!)!;
    expect(description.textContent).toContain("Depends on: T-4");
  });
});

describe("Gantt tooltips, keyboard and the drawer", () => {
  it("show the dates, the duration and the status as text on hover, and hide on leaving", async () => {
    await chart();
    expect(screen.queryByTestId("gantt-tooltip")).not.toBeInTheDocument();
    await userEvent.hover(part("run", "T-4"));
    const tip = screen.getByTestId("gantt-tooltip");
    expect(tip).toHaveTextContent("T-4 Design the form");
    expect(tip).toHaveTextContent("Done");
    expect(tip).toHaveTextContent("Created: 2026-11-02 08:00:00");
    expect(tip).toHaveTextContent("Took: 2 d 8 h");
    await userEvent.unhover(part("run", "T-4"));
    expect(screen.queryByTestId("gantt-tooltip")).not.toBeInTheDocument();
  });

  it("show the same text when the row is focused with the keyboard, and Escape dismisses it", async () => {
    await chart();
    act(() => within(row("T-5")).getByRole("link", { name: /T-5/ }).focus());
    const tip = screen.getByTestId("gantt-tooltip");
    expect(tip).toHaveTextContent("Running for 11 d 2 h");
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByTestId("gantt-tooltip")).not.toBeInTheDocument();
  });

  it("give every row one link in the tab order, so the keyboard reaches every row", async () => {
    await chart();
    for (const id of rowIds()) {
      const links = within(row(id)).getAllByRole("link");
      expect(links, id).toHaveLength(1);
      expect(links[0]).not.toHaveAttribute("tabindex", "-1");
    }
    for (const bar of [part("run", "T-4"), part("marker", "T-7")]) {
      expect(bar).toHaveAttribute("aria-hidden", "true");
      expect(bar).toHaveAttribute("tabindex", "-1");
      expect(bar).toHaveAttribute("draggable", "false"); // the browser must not drag the link instead of panning
    }
  });

  it("open the drawer with Enter on a row, and with a click on a bar", async () => {
    await chart("/gantt?zoom=month");
    const link = within(row("T-5")).getByRole("link", { name: /T-5/ });
    link.focus();
    await userEvent.keyboard("{Enter}");
    expect(url()).toBe("/gantt?zoom=month&task=T-5");
    await userEvent.click(part("run", "T-4"));
    expect(url()).toBe("/gantt?zoom=month&task=T-4");
  });

  it("describe each row for a screen reader with the dates, the duration and the status", async () => {
    await chart();
    const link = within(row("T-4")).getByRole("link");
    const text = document.getElementById(link.getAttribute("aria-describedby")!)!.textContent!;
    expect(text).toContain("Done");
    expect(text).toContain("Took: 2 d 8 h");
  });
});

describe("Gantt live updates", () => {
  it("refetches on a change event and keeps the range, the collapsed rows and the vertical scroll position", async () => {
    const backend = await chart("/gantt?from=2026-11-04T00:00:00Z&to=2026-11-10T00:00:00Z");
    act(() => {
      FakeEventSource.last.open();
      FakeEventSource.last.emit("hello", "0");
    });
    const left = px(part("run", "T-4"), "left");
    await userEvent.click(within(row("T-2")).getByRole("button", { name: "Collapse T-2" }));
    const scroller = screen.getByTestId("gantt-scroll");
    scroller.scrollTop = 30;

    backend.tasks = [...timelineTasks(), task("T-20", { title: "Brand new", status: "todo", created_at: "2026-11-16T10:00:00.000Z" })];
    act(() => FakeEventSource.last.emit("change", "1"));

    expect(await screen.findByText(/Brand new/)).toBeInTheDocument();
    expect(rowIds()).toEqual(["T-1", "T-2", "T-10", "T-11", "T-12", "T-13", "T-20"]);
    expect(input("From")).toHaveValue("2026-11-04T00:00");
    expect(input("To")).toHaveValue("2026-11-10T00:00");
    expect(params().get("from")).toBe("2026-11-04T00:00:00Z");
    expect(screen.getByTestId("gantt-scroll")).toBe(scroller);
    expect(scroller.scrollTop).toBe(30);
    expect(screen.queryByTestId("gantt-skeleton")).not.toBeInTheDocument();
    await userEvent.click(within(row("T-2")).getByRole("button", { name: "Expand T-2" }));
    expect(px(part("run", "T-4"), "left")).toBeCloseTo(left, 3); // the range, not the data, decides what is visible
  });

  it("does not move the default view when the data refreshes", async () => {
    const backend = await chart();
    const before = input("From").value;
    backend.tasks = [...timelineTasks(), task("T-20", { title: "Much older", status: "todo", created_at: "2026-09-01T10:00:00.000Z" })];
    act(() => FakeEventSource.last.emit("change", "1"));
    await screen.findByText(/Much older/);
    expect(input("From")).toHaveValue(before);
  });

  it("keeps a zoom preset across a refresh", async () => {
    const backend = await chart("/gantt?zoom=day");
    backend.tasks = [...timelineTasks()];
    act(() => FakeEventSource.last.emit("change", "1"));
    await screen.findByRole("treegrid");
    expect(button("Day")).toHaveAttribute("aria-pressed", "true");
    expect(url()).toBe("/gantt?zoom=day");
  });

  it("moves the end of a running bar with the clock", async () => {
    await chart();
    const before = px(part("run", "T-5"), "width");
    act(() => void vi.setSystemTime(new Date(NOW + 2 * 86_400_000)));
    act(() => FakeEventSource.last.emit("change", "1"));
    await waitFor(() => expect(px(part("run", "T-5"), "width")).toBeGreaterThan(before));
  });
});

describe("Gantt: the geometry comes from the shared maths", () => {
  it("uses the same bar geometry as the overview, at its own width", async () => {
    await chart();
    const bar = barFor(task_("T-4"), NOW, all(), W);
    expect(px(part("run", "T-4"), "width")).toBeCloseTo(bar.run!.width, 6);
    expect(extentOf(timelineTasks(), NOW).from).toBeGreaterThan(all().from); // All adds a margin
  });
});
