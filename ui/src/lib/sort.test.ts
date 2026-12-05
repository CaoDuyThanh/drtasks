import { describe, expect, it } from "vitest";
import { COLUMN_OPTIONS } from "@/lib/columns";
import { announceSort, compareItems, flattenTree, nextSort, parseSort, sortParams, sortTree, SORTABLE } from "@/lib/sort";
import { buildTree, type TreeNode } from "@/lib/tree";
import { task } from "@/test/fixtures";

const ids = (tasks: ReturnType<typeof task>[], column: string, dir: "asc" | "desc") => [...tasks].sort(compareItems(column, dir)).map((t) => t.id);

describe("which columns can be sorted", () => {
  it("every column the chooser offers", () => {
    expect([...SORTABLE]).toEqual(COLUMN_OPTIONS.map((c) => c.id));
  });
});

describe("the order of each column", () => {
  it("ID is by the number: T-9 before T-10", () => {
    const t = [task("T-10"), task("T-9"), task("T-100"), task("T-2")];
    expect(ids(t, "id", "asc")).toEqual(["T-2", "T-9", "T-10", "T-100"]);
    expect(ids(t, "id", "desc")).toEqual(["T-100", "T-10", "T-9", "T-2"]);
  });

  it("Kind is by hierarchy: epic, feature, story, task, bug", () => {
    const t = [task("T-1", { kind: "bug" }), task("T-2", { kind: "story" }), task("T-3", { kind: "epic" }), task("T-4", { kind: "task" }), task("T-5", { kind: "feature" })];
    expect(ids(t, "kind", "asc")).toEqual(["T-3", "T-5", "T-2", "T-4", "T-1"]);
    expect(ids(t, "kind", "desc")).toEqual(["T-1", "T-4", "T-2", "T-5", "T-3"]);
  });

  it("Title is alphabetical, case-insensitive and locale aware", () => {
    const t = [task("T-1", { title: "banana" }), task("T-2", { title: "Apple" }), task("T-3", { title: "cherry" }), task("T-4", { title: "Éclair" }), task("T-5", { title: "apple pie" })];
    expect(ids(t, "title", "asc")).toEqual(["T-2", "T-5", "T-1", "T-3", "T-4"]);
    expect(ids(t, "title", "desc")).toEqual(["T-4", "T-3", "T-1", "T-5", "T-2"]);
    // upper and lower case are the same letter: the tie is broken by the id
    expect(ids([task("T-7", { title: "same" }), task("T-6", { title: "SAME" })], "title", "asc")).toEqual(["T-6", "T-7"]);
  });

  it("Project is alphabetical and case-insensitive", () => {
    const t = [
      task("T-1", { project: "website" }),
      task("T-2", { project: "drtasks" }),
      task("T-3", { project: "Funny Sims" }),
    ];
    expect(ids(t, "project", "asc")).toEqual(["T-2", "T-3", "T-1"]);
    expect(ids(t, "project", "desc")).toEqual(["T-1", "T-3", "T-2"]);
  });

  it("Status is by the workflow", () => {
    const order = ["todo", "blocked", "in_progress", "stalled", "in_review", "reviewing", "done", "cancelled"];
    const t = [...order].reverse().map((status, i) => task(`T-${i + 1}`, { status }));
    expect(ids(t, "status", "asc").map((id) => t.find((x) => x.id === id)!.status)).toEqual(order);
    expect(ids(t, "status", "desc").map((id) => t.find((x) => x.id === id)!.status)).toEqual([...order].reverse());
    // a status this UI does not know goes after the ones it knows, but is not "empty"
    expect(ids([task("T-1", { status: "from_the_future" }), task("T-2", { status: "done" })], "status", "asc")).toEqual(["T-2", "T-1"]);
  });

  it("Points are numeric (a container counts the points below it); no points sorts last in both directions", () => {
    const t = [
      task("T-1", { points: 10 }),
      task("T-2", { points: 2 }),
      task("T-3", { points: null }),
      task("T-4", { points: 0.5 }),
      task("T-5", { kind: "epic", points: null, progress: { done_points: 1, total_points: 5, unpointed: 0 } }),
    ];
    expect(ids(t, "points", "asc")).toEqual(["T-4", "T-2", "T-5", "T-1", "T-3"]);
    expect(ids(t, "points", "desc")).toEqual(["T-1", "T-5", "T-2", "T-4", "T-3"]);
  });

  it("Rating sorts numerically, with unrated tasks last in either direction", () => {
    const rated = [task("T-1", { rating: 9 }), task("T-2", { rating: 8.5 }), task("T-3", { rating: null })];
    expect(ids(rated, "rating", "asc")).toEqual(["T-2", "T-1", "T-3"]);
    expect(ids(rated, "rating", "desc")).toEqual(["T-1", "T-2", "T-3"]);
  });

  it("Priority is numeric, negative included; a container has none and goes last", () => {
    const t = [task("T-1", { priority: 5 }), task("T-2", { priority: -1 }), task("T-3", { priority: 0 }), task("T-4", { kind: "epic" })];
    expect(ids(t, "priority", "asc")).toEqual(["T-2", "T-3", "T-1", "T-4"]);
    expect(ids(t, "priority", "desc")).toEqual(["T-1", "T-3", "T-2", "T-4"]);
  });

  it.each([
    ["role", "assignee_role"],
    ["agent", "agent"],
    ["holder", "holder"],
    ["branch", "branch"],
  ] as const)("%s is alphabetical, case-insensitive, and empty last in both directions", (column, field) => {
    const t = [
      task("T-1", { [field]: "beta" }),
      task("T-2", { [field]: null }),
      task("T-3", { [field]: "Alpha" }),
      task("T-4", { [field]: "" }),
      task("T-5", { [field]: "gamma" }),
    ];
    expect(ids(t, column, "asc")).toEqual(["T-3", "T-1", "T-5", "T-2", "T-4"]);
    expect(ids(t, column, "desc")).toEqual(["T-5", "T-1", "T-3", "T-2", "T-4"]);
  });

  it("Reviewer is by who reviews it, as the column shows it", () => {
    const t = [
      task("T-1", { reviewer: "rev-2" }),
      task("T-2", { reviewer: null, reviewer_agent: "rev-1" }),
      task("T-3", { reviewer: null, reviewer_agent: null, reviewer_role: "reviewer" }),
      task("T-4", {}),
    ];
    expect(ids(t, "reviewer", "asc")).toEqual(["T-2", "T-1", "T-3", "T-4"]);
  });

  it("Tags are by how many, then alphabetical; no tags last", () => {
    const t = [
      task("T-1", { tags: ["ui", "a11y"] }),
      task("T-2", { tags: ["backend"] }),
      task("T-3", { tags: [] }),
      task("T-4", { tags: ["api"] }),
      task("T-5", { tags: ["a", "b", "c"] }),
    ];
    expect(ids(t, "tags", "asc")).toEqual(["T-4", "T-2", "T-1", "T-5", "T-3"]);
    expect(ids(t, "tags", "desc")).toEqual(["T-5", "T-1", "T-2", "T-4", "T-3"]);
  });

  it("Dependencies are by count; none last", () => {
    const t = [task("T-1", { depends_on: ["T-8", "T-9"] }), task("T-2", { depends_on: [] }), task("T-3", { depends_on: ["T-8"] })];
    expect(ids(t, "dependencies", "asc")).toEqual(["T-3", "T-1", "T-2"]);
    expect(ids(t, "dependencies", "desc")).toEqual(["T-1", "T-3", "T-2"]);
  });

  it("Review rounds are numeric (0 is a number, a container has none)", () => {
    const t = [task("T-1", { review_rounds: 3 }), task("T-2", { review_rounds: 0 }), task("T-3", { kind: "story" }), task("T-4", { review_rounds: 1 })];
    expect(ids(t, "review_rounds", "asc")).toEqual(["T-2", "T-4", "T-1", "T-3"]);
    expect(ids(t, "review_rounds", "desc")).toEqual(["T-1", "T-4", "T-2", "T-3"]);
  });

  it.each([
    ["created", "created_at"],
    ["updated", "updated_at"],
    ["first_started", "first_started_at"],
    ["finished", "finished_at"],
  ] as const)("%s is chronological, missing last in both directions", (column, field) => {
    const t = [
      task("T-1", { [field]: "2026-11-10T09:00:00.000Z" }),
      task("T-2", { [field]: null }),
      task("T-3", { [field]: "2026-10-01T00:00:00.000Z" }),
      task("T-4", { [field]: "2026-11-10T10:00:00+02:00" }), // 08:00 UTC: before T-1
    ];
    expect(ids(t, column, "asc")).toEqual(["T-3", "T-4", "T-1", "T-2"]);
    expect(ids(t, column, "desc")).toEqual(["T-1", "T-4", "T-3", "T-2"]);
  });

  it("ties are broken by the id, also when descending, so the order is stable", () => {
    const t = [task("T-5", { points: 3 }), task("T-2", { points: 3 }), task("T-9", { points: 3 }), task("T-3", { points: null }), task("T-1", { points: null })];
    expect(ids(t, "points", "asc")).toEqual(["T-2", "T-5", "T-9", "T-1", "T-3"]);
    expect(ids(t, "points", "desc")).toEqual(["T-2", "T-5", "T-9", "T-1", "T-3"]);
  });

  it("an unknown column keeps the id order", () => {
    expect(ids([task("T-3"), task("T-1")], "nonsense", "asc")).toEqual(["T-1", "T-3"]);
  });
});

describe("sorting the tree", () => {
  const items = [
    task("T-1", { kind: "epic", title: "Zeta epic" }),
    task("T-2", { kind: "feature", parent: "T-1", title: "Beta feature" }),
    task("T-3", { kind: "feature", parent: "T-1", title: "Alpha feature" }),
    task("T-4", { parent: "T-2", title: "second", points: 1 }),
    task("T-5", { parent: "T-2", title: "first", points: 9 }),
    task("T-6", { kind: "epic", title: "Alpha epic" }),
  ];
  const shape = (nodes: TreeNode[]): unknown[] => nodes.map((n) => (n.children.length ? [n.item.id, shape(n.children)] : n.item.id));

  it("orders the siblings under each parent and keeps every item under its own parent", () => {
    const sorted = sortTree(buildTree(items), "title", "asc");
    expect(shape(sorted)).toEqual(["T-6", ["T-1", ["T-3", ["T-2", ["T-5", "T-4"]]]]]);
    expect(shape(sortTree(buildTree(items), "points", "desc"))).toEqual([["T-1", [["T-2", ["T-5", "T-4"]], "T-3"]], "T-6"]);
  });

  it("does not change what it was given", () => {
    const tree = buildTree(items);
    const before = JSON.stringify(shape(tree));
    sortTree(tree, "title", "desc");
    expect(JSON.stringify(shape(tree))).toBe(before);
  });

  it("flattening drops the hierarchy: every item is a row of its own", () => {
    const flat = flattenTree(buildTree(items));
    expect(flat.map((n) => n.item.id).sort()).toEqual(["T-1", "T-2", "T-3", "T-4", "T-5", "T-6"]);
    expect(flat.every((n) => n.children.length === 0)).toBe(true);
    expect(sortTree(flat, "points", "desc").map((n) => n.item.id).slice(0, 2)).toEqual(["T-5", "T-4"]);
  });
});

describe("the URL", () => {
  it.each([
    [{ sort: "points", dir: "desc", flat: "1" }, { column: "points", dir: "desc", flat: true }],
    [{ sort: "points", dir: "asc", flat: null }, { column: "points", dir: "asc", flat: false }],
    [{ sort: "points", dir: null, flat: null }, { column: "points", dir: "asc", flat: false }],
    [{ sort: "first_started", dir: "desc", flat: null }, { column: "first_started", dir: "desc", flat: false }],
    [{ sort: "title", dir: "desc", flat: "0" }, { column: "title", dir: "desc", flat: false }],
  ])("reads %j", (raw, state) => {
    expect(parseSort(raw.sort, raw.dir, raw.flat)).toEqual(state);
  });

  it.each([
    ["no sort", { sort: null, dir: null, flat: null }],
    ["an unknown column", { sort: "banana", dir: "asc", flat: null }],
    ["an empty column", { sort: "", dir: "asc", flat: null }],
    ["an invalid direction", { sort: "points", dir: "sideways", flat: null }],
    ["flat without a sort", { sort: null, dir: null, flat: "1" }],
    ["a direction without a sort", { sort: null, dir: "desc", flat: null }],
    ["a column of another case", { sort: "Points", dir: null, flat: null }],
  ])("falls back to the default order for %s", (_name, raw) => {
    expect(parseSort(raw.sort, raw.dir, raw.flat)).toBeNull();
  });

  it("writes nothing for the default order, and only what differs from it otherwise", () => {
    expect(sortParams(null)).toEqual({ sort: null, dir: null, flat: null });
    expect(sortParams({ column: "points", dir: "asc", flat: false })).toEqual({ sort: "points", dir: null, flat: null });
    expect(sortParams({ column: "points", dir: "desc", flat: false })).toEqual({ sort: "points", dir: "desc", flat: null });
    expect(sortParams({ column: "title", dir: "asc", flat: true })).toEqual({ sort: "title", dir: null, flat: "1" });
  });
});

describe("clicking a header", () => {
  it("is ascending, descending, then back to the default order", () => {
    const a = nextSort(null, "points");
    expect(a).toEqual({ column: "points", dir: "asc", flat: false });
    const d = nextSort(a, "points");
    expect(d).toEqual({ column: "points", dir: "desc", flat: false });
    expect(nextSort(d, "points")).toBeNull();
  });

  it("another column starts ascending, and the flat list stays", () => {
    expect(nextSort({ column: "points", dir: "desc", flat: true }, "title")).toEqual({ column: "title", dir: "asc", flat: true });
  });
});

describe("what a screen reader is told", () => {
  it("names the column and the direction, or says the sort was cleared", () => {
    expect(announceSort({ column: "points", dir: "desc", flat: false }, "Points")).toBe("Sorted by Points, descending");
    expect(announceSort({ column: "title", dir: "asc", flat: false }, "Title")).toBe("Sorted by Title, ascending");
    expect(announceSort(null, "Points")).toBe("Sort cleared");
  });
});
