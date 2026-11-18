import { fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { GanttOverview } from "./GanttOverview";
import { barFor, describeRange, flattenRows } from "@/lib/gantt";
import {
  allRange,
  centerWindow,
  DAY_MS,
  jumpTo,
  moveFraction,
  moveWindow,
  overviewWindow,
  resizeEdge,
  resizeFraction,
  xAtTime,
  zoomAround,
  type Range,
} from "@/lib/ganttRange";
import { buildTree } from "@/lib/tree";
import { NOW, timelineTasks } from "@/test/fixtures";

const S = 500; // the width of the strip
const CHART = 1000; // the width of the chart (its zoom limits)
const tasks = timelineTasks();
const rows = flattenRows(buildTree(tasks), () => true);
const extent = allRange(tasks, NOW);
const start: Range = { from: Date.parse("2026-11-08T00:00:00.000Z"), to: Date.parse("2026-11-12T00:00:00.000Z") };

beforeEach(() => {
  vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(S);
});
afterEach(() => vi.restoreAllMocks());

/** The component is controlled: this keeps the range and records what it was asked for. */
function setup(initial: Range = start, shownRows = rows) {
  const calls: { range: Range; final: boolean }[] = [];
  function Harness() {
    const [range, setRange] = useState(initial);
    return (
      <GanttOverview
        rows={shownRows}
        range={range}
        extent={extent}
        now={NOW}
        chartWidth={CHART}
        onChange={(r, final) => {
          calls.push({ range: r, final });
          setRange(r);
        }}
      />
    );
  }
  render(<Harness />);
  return { calls, last: () => calls[calls.length - 1] };
}

const windowEl = () => screen.getByTestId("overview-window");
const handle = (edge: "from" | "to") => screen.getByTestId(`overview-handle-${edge}`);
const px = (el: HTMLElement, prop: "left" | "width" | "height") => parseFloat(el.style[prop]);
const down = (el: Element, x: number, id = 1) => fireEvent.pointerDown(el, { clientX: x, pointerId: id, button: 0, isPrimary: true, pointerType: "mouse" });
const move = (el: Element, x: number, id = 1) => fireEvent.pointerMove(el, { clientX: x, pointerId: id, pointerType: "mouse" });
const up = (el: Element, x: number, id = 1) => fireEvent.pointerUp(el, { clientX: x, pointerId: id, pointerType: "mouse" });
const closeTo = (a: Range, b: Range) => {
  expect(a.from).toBeCloseTo(b.from, -1);
  expect(a.to).toBeCloseTo(b.to, -1);
};

describe("GanttOverview: what it draws", () => {
  it("is a labelled region with the visible range as text", () => {
    setup();
    const region = screen.getByRole("region", { name: "Overview of the time range" });
    expect(within(region).getByTestId("range-text")).toHaveTextContent(describeRange(start));
    expect(describeRange(start)).toBe("2026-11-08 00:00 to 2026-11-12 00:00 (4 d)");
  });

  it("draws every visible row in miniature across the whole extent", () => {
    setup();
    for (const row of rows) expect(screen.getByTestId(`overview-bar-${row.id}`)).toBeInTheDocument();
    const t4 = screen.getByTestId("overview-bar-T-4").querySelector('[data-part="run"]')!;
    const bar = barFor(tasks.find((t) => t.id === "T-4")!, NOW, extent, S);
    expect(parseFloat(t4.getAttribute("x")!)).toBeCloseTo(bar.run!.x, 4);
    expect(parseFloat(t4.getAttribute("width")!)).toBeCloseTo(bar.run!.width, 4);
    // the queue segment and the marker of an item that was never started
    expect(screen.getByTestId("overview-bar-T-4").querySelector('[data-part="queue"]')).not.toBeNull();
    const t7 = screen.getByTestId("overview-bar-T-7").querySelector('[data-part="marker"]')!;
    expect(parseFloat(t7.getAttribute("x")!)).toBeGreaterThan(xAtTime(Date.parse("2026-11-12T10:00:00.000Z"), extent, S) - 4);
  });

  it("draws only the rows it is given (collapsed and filtered rows are not there)", () => {
    const some = flattenRows(buildTree(tasks), (id) => id !== "T-2");
    setup(start, some);
    expect(screen.queryByTestId("overview-bar-T-4")).not.toBeInTheDocument();
    expect(screen.getByTestId("overview-bar-T-2")).toBeInTheDocument();
  });

  it("keeps its height small however many rows there are", () => {
    setup();
    expect(px(screen.getByTestId("overview-track"), "height")).toBeLessThanOrEqual(72);
    expect(px(screen.getByTestId("overview-track"), "height")).toBeGreaterThanOrEqual(24);
  });

  it("places a window over the visible range", () => {
    setup();
    const w = overviewWindow(start, extent, S);
    expect(px(windowEl(), "left")).toBeCloseTo(w.x, 4);
    expect(px(windowEl(), "width")).toBeCloseTo(w.width, 4);
  });

  it("never makes the window thinner than the handles need", () => {
    setup({ from: start.from, to: start.from + 3 * 3_600_000 });
    expect(px(windowEl(), "width")).toBeGreaterThanOrEqual(12);
  });

  it("does not let a touch scroll the page while the strip is dragged", () => {
    setup();
    expect(screen.getByTestId("overview-track").className).toMatch(/touch-none/);
  });
});

describe("GanttOverview: the mouse", () => {
  it("dragging the window pans: the range moves by the same share of the extent", () => {
    const { calls, last } = setup();
    down(windowEl(), 100);
    move(windowEl(), 140);
    expect(last().final).toBe(false);
    closeTo(last().range, moveWindow(start, 40, extent, S));
    move(windowEl(), 160);
    up(windowEl(), 160);
    closeTo(last().range, moveWindow(start, 60, extent, S)); // from where the drag began, not step by step
    expect(last().final).toBe(true);
    expect(calls.filter((c) => c.final)).toHaveLength(1);
    expect(last().range.to - last().range.from).toBeCloseTo(start.to - start.from, 0);
  });

  it("dragging the left edge changes the start and keeps the end", () => {
    const { last } = setup();
    down(handle("from"), 100);
    move(handle("from"), 80);
    up(handle("from"), 80);
    expect(last().range.to).toBe(start.to);
    closeTo(last().range, resizeEdge(start, "from", -20, extent, S, CHART));
    expect(last().range.from).toBeLessThan(start.from);
  });

  it("dragging the right edge changes the end and keeps the start (this is how the range is expanded)", () => {
    const { last } = setup();
    down(handle("to"), 150);
    move(handle("to"), 200);
    up(handle("to"), 200);
    expect(last().range.from).toBe(start.from);
    closeTo(last().range, resizeEdge(start, "to", 50, extent, S, CHART));
    expect(last().range.to).toBeGreaterThan(start.to);
  });

  it("an edge stops at the shortest range the chart allows instead of crossing the other edge", () => {
    const { last } = setup();
    down(handle("from"), 100);
    move(handle("from"), 100 + 5000);
    up(handle("from"), 100 + 5000);
    expect(last().range.to).toBe(start.to);
    expect(last().range.to - last().range.from).toBeCloseTo((CHART / 9600) * DAY_MS, -1);
  });

  it("a click outside the window centres it there; a click on the window does nothing", () => {
    const { calls, last } = setup();
    const track = screen.getByTestId("overview-track");
    fireEvent.click(windowEl(), { clientX: 120 });
    expect(calls).toHaveLength(0);
    fireEvent.click(track, { clientX: 400 });
    closeTo(last().range, centerWindow(start, 400, extent, S));
    expect(last().final).toBe(true);
  });

  it("a drag that began on the window does not also count as a click on the track", () => {
    const { calls } = setup();
    down(windowEl(), 100);
    move(windowEl(), 140);
    up(windowEl(), 140);
    const before = calls.length;
    fireEvent.click(screen.getByTestId("overview-track"), { clientX: 140 });
    expect(calls).toHaveLength(before);
  });

  it("works with a finger the same way (pointer events)", () => {
    const { last } = setup();
    fireEvent.pointerDown(windowEl(), { clientX: 100, pointerId: 7, pointerType: "touch", isPrimary: true, button: 0 });
    fireEvent.pointerMove(windowEl(), { clientX: 130, pointerId: 7, pointerType: "touch" });
    fireEvent.pointerUp(windowEl(), { clientX: 130, pointerId: 7, pointerType: "touch" });
    closeTo(last().range, moveWindow(start, 30, extent, S));
  });

  it("ignores a move of a pointer that is not down", () => {
    const { calls } = setup();
    move(windowEl(), 300);
    expect(calls).toHaveLength(0);
  });
});

describe("GanttOverview: the keyboard", () => {
  it("has three tab stops: the start handle, the window and the end handle", () => {
    setup();
    for (const el of [handle("from"), windowEl(), handle("to")]) expect(el).toHaveAttribute("tabindex", "0");
    expect(screen.getAllByRole("slider")).toHaveLength(3);
  });

  it("arrows move the window by 10% of its length", async () => {
    const { last } = setup();
    windowEl().focus();
    await userEvent.keyboard("{ArrowRight}");
    closeTo(last().range, moveFraction(start, 0.1));
    expect(last().final).toBe(true);
    await userEvent.keyboard("{ArrowLeft}{ArrowLeft}");
    closeTo(last().range, moveFraction(moveFraction(moveFraction(start, 0.1), -0.1), -0.1));
  });

  it("Shift+arrows resize it: Shift+Right makes it longer at the end, Shift+Left shorter", async () => {
    const { last } = setup();
    windowEl().focus();
    await userEvent.keyboard("{Shift>}{ArrowRight}{/Shift}");
    closeTo(last().range, resizeFraction(start, "to", 0.1, CHART));
    expect(last().range.from).toBe(start.from);
    await userEvent.keyboard("{Shift>}{ArrowLeft}{ArrowLeft}{/Shift}");
    expect(last().range.to - last().range.from).toBeLessThan(start.to - start.from);
  });

  it("Home and End jump to the start and the end of the whole span", async () => {
    const { last } = setup();
    windowEl().focus();
    await userEvent.keyboard("{Home}");
    closeTo(last().range, jumpTo(start, extent, "start"));
    await userEvent.keyboard("{End}");
    closeTo(last().range, jumpTo(start, extent, "end"));
  });

  it("+ and - zoom the window around its middle", async () => {
    const { last } = setup();
    windowEl().focus();
    await userEvent.keyboard("+");
    closeTo(last().range, zoomAround(start, 1.25, 0.5, CHART));
    await userEvent.keyboard("-");
    closeTo(last().range, start);
    await userEvent.keyboard("{=}"); // + without Shift on most keyboards
    expect(last().range.to - last().range.from).toBeLessThan(start.to - start.from);
  });

  it("the handles move their own edge by 10% of the window with the arrow keys", async () => {
    const { last } = setup();
    handle("from").focus();
    await userEvent.keyboard("{ArrowLeft}");
    closeTo(last().range, resizeFraction(start, "from", -0.1, CHART));
    expect(last().range.to).toBe(start.to);
    handle("to").focus();
    await userEvent.keyboard("{ArrowRight}");
    expect(last().range.to).toBeGreaterThan(start.to);
  });

  it("does nothing for keys it does not know", async () => {
    const { calls } = setup();
    windowEl().focus();
    await userEvent.keyboard("a{Enter}{Tab}");
    expect(calls).toHaveLength(0);
  });
});

describe("GanttOverview: assistive technology", () => {
  it("is a labelled slider that says the range in words", () => {
    setup();
    expect(windowEl()).toHaveAttribute("role", "slider");
    expect(windowEl()).toHaveAttribute("aria-label", "Visible time range");
    expect(windowEl()).toHaveAttribute("aria-valuetext", `Showing ${describeRange(start)}`);
    expect(windowEl()).toHaveAttribute("aria-orientation", "horizontal");
    const now = Number(windowEl().getAttribute("aria-valuenow"));
    expect(now).toBeGreaterThanOrEqual(0);
    expect(now).toBeLessThanOrEqual(100);
    expect(handle("from")).toHaveAttribute("aria-label", "Start of the visible range");
    expect(handle("to")).toHaveAttribute("aria-label", "End of the visible range");
    expect(handle("from")).toHaveAttribute("aria-valuetext", "2026-11-08 00:00");
    expect(handle("to")).toHaveAttribute("aria-valuetext", "2026-11-12 00:00");
  });

  it("announces the new range as text after a keyboard step", async () => {
    const { last } = setup();
    expect(screen.getByTestId("overview-announce")).toHaveAttribute("aria-live", "polite");
    expect(screen.getByTestId("overview-announce")).toHaveTextContent("");
    windowEl().focus();
    await userEvent.keyboard("{ArrowRight}");
    expect(screen.getByTestId("overview-announce")).toHaveTextContent(`Showing ${describeRange(last().range)}`);
    expect(windowEl()).toHaveAttribute("aria-valuetext", `Showing ${describeRange(last().range)}`);
  });

  it("does not announce every frame of a mouse drag", () => {
    setup();
    down(windowEl(), 100);
    move(windowEl(), 120);
    move(windowEl(), 140);
    expect(screen.getByTestId("overview-announce")).toHaveTextContent("");
  });

  it("has visible focus on all three controls (a ring class)", () => {
    setup();
    for (const el of [handle("from"), windowEl(), handle("to")]) expect(el.className).toMatch(/focus-visible:ring/);
  });
});
