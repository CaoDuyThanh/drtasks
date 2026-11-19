import { describe, expect, it } from "vitest";
import { boardTasks, task } from "@/test/fixtures";
import { buildColumns, buildLanes, columnKeyOf, COLUMNS, isWorkItem, visibleColumns } from "./board";

const ids = (items: { id: string }[]) => items.map((t) => t.id);

describe("columns", () => {
  it("are in this order, with these labels", () => {
    expect(COLUMNS.map((c) => [c.key, c.label])).toEqual([
      ["blocked", "Blocked"],
      ["backlog", "Backlog"],
      ["todo", "To do"],
      ["in_progress", "In progress"],
      ["stalled", "Stalled"],
      ["in_review", "In review"],
      ["done", "Done"],
      ["cancelled", "Cancelled"],
    ]);
  });

  it.each([
    ["blocked", "blocked"],
    ["todo", "todo"],
    ["in_progress", "in_progress"],
    ["stalled", "stalled"],
    ["in_review", "in_review"],
    ["reviewing", "in_review"],
    ["done", "done"],
    ["cancelled", "cancelled"],
    ["waiting_for_legal", "other"],
    ["", "other"],
  ])("puts status %j into column %s", (status, column) => {
    expect(columnKeyOf(status)).toBe(column);
  });

  it("only work items (task, bug) become cards", () => {
    expect(["epic", "feature", "story", "task", "bug"].map((k) => isWorkItem(task("T-1", { kind: k })))).toEqual([
      false,
      false,
      false,
      true,
      true,
    ]);
    const columns = buildColumns(boardTasks().filter(isWorkItem));
    expect(columns.flatMap((c) => ids(c.cards)).sort()).toEqual(
      ["T-4", "T-5", "T-6", "T-7", "T-8", "T-9", "T-12", "T-13", "T-14", "T-15"].sort(),
    );
    // even when containers are passed in, they are left out
    expect(buildColumns(boardTasks()).flatMap((c) => ids(c.cards))).not.toContain("T-1");
  });

  it("puts every status into its column, review states together, an unknown status into Other", () => {
    const by = Object.fromEntries(buildColumns(boardTasks()).map((c) => [c.def.key, ids(c.cards)]));
    expect(by).toEqual({
      backlog: [],
      blocked: ["T-6"],
      todo: ["T-4"],
      in_progress: ["T-5", "T-14"], // priority first
      stalled: ["T-9"],
      in_review: ["T-8", "T-12", "T-13"],
      done: ["T-7"],
      cancelled: [],
      other: ["T-15"],
    });
  });

  it("sorts cards by priority (high first), then by creation order", () => {
    const items = [
      task("T-10", { priority: 0 }),
      task("T-2", { priority: 0 }),
      task("T-30", { priority: 7 }),
      task("T-4", { priority: -1 }),
      task("T-3", { priority: 7 }),
    ];
    expect(ids(buildColumns(items)[2].cards)).toEqual(["T-3", "T-30", "T-2", "T-10", "T-4"]);
  });

  it("totals the items and the points of each column; no points count as zero", () => {
    const totals = Object.fromEntries(buildColumns(boardTasks()).map((c) => [c.def.key, [c.count, c.points]]));
    expect(totals).toEqual({
      backlog: [0, 0],
      blocked: [1, 1],
      todo: [1, 2],
      in_progress: [2, 4],
      stalled: [1, 4],
      in_review: [3, 6], // 1 + 2 + 3
      done: [1, 0], // no points
      cancelled: [0, 0],
      other: [1, 1],
    });
    expect(buildColumns([]).every((c) => c.count === 0 && c.points === 0)).toBe(true);
    expect(buildColumns([task("T-1", { points: 0.5 }), task("T-2", { points: 0.25 })])[2].points).toBe(0.75);
  });

  describe("which columns are shown", () => {
    const keys = (cols: ReturnType<typeof visibleColumns>) => cols.map((c) => c.def.key);

    it("hides an empty blocked, stalled and Other column by default, and keeps the others even when empty", () => {
      const cols = buildColumns([task("T-1", { status: "todo" })]);
      expect(keys(visibleColumns(cols, false))).toEqual(["todo", "in_progress", "in_review", "done"]);
    });

    it("shows blocked, stalled and Other as soon as they have a card", () => {
      expect(keys(visibleColumns(buildColumns(boardTasks()), false))).toEqual([
        "blocked",
        "todo",
        "in_progress",
        "stalled",
        "in_review",
        "done",
        "other",
      ]);
    });

    it("shows every column, empty ones too, when asked", () => {
      expect(keys(visibleColumns(buildColumns([]), true))).toEqual([
        "blocked",
        "backlog",
        "todo",
        "in_progress",
        "stalled",
        "in_review",
        "done",
        "cancelled",
        "other",
      ]);
    });
  });
});

describe("swimlanes", () => {
  const all = boardTasks();
  const items = all.filter(isWorkItem);
  const lanes = (by: Parameters<typeof buildLanes>[1], source = items) =>
    buildLanes(source, by, all).map((l) => [l.label, ids(l.items)]);

  it("none: one lane with everything", () => {
    const result = buildLanes(items, "none", all);
    expect(result).toHaveLength(1);
    expect(ids(result[0].items)).toEqual(ids(items));
  });

  it("epic: by the epic above the item at any depth, the rest in 'No epic'", () => {
    expect(lanes("epic")).toEqual([
      ["Platform", ["T-4", "T-5", "T-6", "T-8", "T-12", "T-13", "T-14"]],
      ["Server", ["T-7"]],
      ["No epic", ["T-9", "T-15"]],
    ]);
  });

  it("feature: by the feature above the item", () => {
    expect(lanes("feature")).toEqual([
      ["Login", ["T-4", "T-5", "T-6", "T-8", "T-12", "T-13", "T-14"]],
      ["API", ["T-7"]],
      ["No feature", ["T-9", "T-15"]],
    ]);
  });

  it("story: by the story above the item; an item directly under a feature has none", () => {
    expect(lanes("story")).toEqual([
      ["Form", ["T-4", "T-5", "T-6", "T-8", "T-12", "T-13", "T-14"]],
      ["No story", ["T-7", "T-9", "T-15"]],
    ]);
  });

  it("role: by assignee role, alphabetical, items without one last", () => {
    expect(lanes("role", [...items, task("T-40", { assignee_role: "" })])).toEqual([
      ["dev", ["T-4", "T-5", "T-6", "T-8", "T-9", "T-12", "T-13", "T-14", "T-15"]],
      ["reviewer", ["T-7"]],
      ["No role", ["T-40"]],
    ]);
  });

  it("agent: by the pinned session, items that are not pinned last", () => {
    expect(lanes("agent")).toEqual([
      ["dev-2", ["T-5"]],
      ["Not pinned", ["T-4", "T-6", "T-7", "T-8", "T-9", "T-12", "T-13", "T-14", "T-15"]],
    ]);
  });

  it("holder: by the session that holds the item, items nobody holds last", () => {
    expect(lanes("holder")).toEqual([
      ["dev-1", ["T-9"]],
      ["dev-2", ["T-5"]],
      ["No holder", ["T-4", "T-6", "T-7", "T-8", "T-12", "T-13", "T-14", "T-15"]],
    ]);
  });

  it("a lane is only made for items that are shown, but its epic is found in the full list", () => {
    const shown = items.filter((t) => t.id === "T-7" || t.id === "T-9");
    expect(lanes("epic", shown)).toEqual([
      ["Server", ["T-7"]],
      ["No epic", ["T-9"]],
    ]);
    expect(buildLanes([], "epic", all)).toEqual([]);
  });

  it("orders epic lanes by creation order, not alphabetically, and counts items and points per lane", () => {
    const tree = [task("T-2", { kind: "epic", title: "Alpha" }), task("T-9", { kind: "epic", title: "Beta" }), task("T-10", { kind: "epic", title: "Aardvark" })];
    const cards = [
      task("T-20", { parent: "T-10", points: 2 }),
      task("T-21", { parent: "T-2", points: 3 }),
      task("T-22", { parent: "T-9", points: null }),
      task("T-23", { parent: "T-9", points: 1.5 }),
    ];
    const result = buildLanes(cards, "epic", [...tree, ...cards]);
    expect(result.map((l) => [l.label, l.count, l.points])).toEqual([
      ["Alpha", 1, 3],
      ["Beta", 2, 1.5],
      ["Aardvark", 1, 2],
    ]);
    expect(result.map((l) => l.id)).toEqual(["T-2", "T-9", "T-10"]);
  });

  it("survives a parent cycle", () => {
    const loop = [task("T-1", { kind: "story", parent: "T-2" }), task("T-2", { kind: "story", parent: "T-1" }), task("T-3", { parent: "T-1" })];
    expect(buildLanes([loop[2]], "epic", loop).map((l) => l.label)).toEqual(["No epic"]);
  });
});
