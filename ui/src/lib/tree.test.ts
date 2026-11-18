import { describe, expect, it } from "vitest";
import { demoTasks, task } from "@/test/fixtures";
import { buildTree, idNumber, percent, visibleRowCount, type TreeNode } from "./tree";

const ids = (nodes: TreeNode[]): string[] => nodes.map((n) => n.item.id);
const shape = (nodes: TreeNode[]): unknown[] =>
  nodes.map((n) => (n.children.length ? [n.item.id, shape(n.children)] : n.item.id));

describe("buildTree", () => {
  it("nests items under their parent at any depth, in creation order", () => {
    expect(shape(buildTree(demoTasks()))).toEqual([
      ["T-1", [["T-2", [["T-3", ["T-4", "T-5"]], ["T-6", ["T-7"]]]]]],
      "T-8",
      "T-9",
    ]);
  });

  it("orders by the number in the id, not alphabetically", () => {
    const items = [task("T-10"), task("T-9"), task("T-2"), task("T-100"), task("T-1")];
    expect(ids(buildTree(items))).toEqual(["T-1", "T-2", "T-9", "T-10", "T-100"]);
    const kids = [task("T-1", { kind: "story" }), task("T-12", { parent: "T-1" }), task("T-3", { parent: "T-1" })];
    expect(ids(buildTree(kids)[0].children)).toEqual(["T-3", "T-12"]);
  });

  it("puts an item whose parent is unknown at the top level (an orphan)", () => {
    const tree = buildTree([task("T-5", { parent: "T-404" }), task("T-6")]);
    expect(ids(tree)).toEqual(["T-5", "T-6"]);
  });

  it("an item is never its own parent and does not appear twice", () => {
    const tree = buildTree([task("T-1", { parent: "T-1" })]);
    expect(shape(tree)).toEqual(["T-1"]);
  });

  it("survives a parent cycle by showing the items at the top level", () => {
    const tree = buildTree([task("T-1", { parent: "T-2" }), task("T-2", { parent: "T-1" }), task("T-3", { parent: "T-2" })]);
    const seen: string[] = [];
    const walk = (nodes: TreeNode[]) => nodes.forEach((n) => (seen.push(n.item.id), walk(n.children)));
    walk(tree);
    expect(seen.sort()).toEqual(["T-1", "T-2", "T-3"]);
  });

  describe("with a filter", () => {
    it("keeps matching children under a matching parent", () => {
      const tree = buildTree(demoTasks(), (t) => t.id !== "T-7" && t.id !== "T-8");
      expect(shape(tree)).toEqual([["T-1", [["T-2", [["T-3", ["T-4", "T-5"]], "T-6"]]]], "T-9"]);
    });

    it("shows the matching children of a hidden parent at the top level", () => {
      const tree = buildTree(demoTasks(), (t) => t.kind === "task" || t.kind === "bug");
      expect(shape(tree)).toEqual(["T-4", "T-5", "T-7", "T-9"]);
    });

    it("a hidden middle level does not hide its children, and they are not nested under the grandparent", () => {
      const tree = buildTree(demoTasks(), (t) => t.kind !== "feature");
      // T-2 (feature) is hidden: story T-3 and T-6 go to the top level with their own children
      expect(shape(tree)).toEqual([
        "T-1",
        ["T-3", ["T-4", "T-5"]],
        ["T-6", ["T-7"]],
        "T-8",
        "T-9",
      ]);
    });

    it("returns nothing when nothing matches", () => {
      expect(buildTree(demoTasks(), () => false)).toEqual([]);
    });
  });
});

describe("idNumber", () => {
  it("reads the number of a T-<n> id and sorts anything else last", () => {
    expect(idNumber("T-12")).toBe(12);
    expect(idNumber("weird")).toBe(Number.POSITIVE_INFINITY);
  });
});

describe("percent", () => {
  it("is done over total, rounded to a whole percent, and 0 when there are no points", () => {
    expect(percent({ done_points: 3, total_points: 10, unpointed: 0 })).toBe(30);
    expect(percent({ done_points: 1, total_points: 3, unpointed: 0 })).toBe(33);
    expect(percent({ done_points: 2, total_points: 3, unpointed: 0 })).toBe(67);
    expect(percent({ done_points: 5, total_points: 5, unpointed: 0 })).toBe(100);
    expect(percent({ done_points: 0, total_points: 0, unpointed: 2 })).toBe(0);
  });
});

describe("visibleRowCount", () => {
  const roots = buildTree(demoTasks()); // T-1 > T-2 > (T-3 > T-4, T-5), (T-6 > T-7); T-8; T-9: 9 rows when open
  const open = Object.fromEntries(["T-1", "T-2", "T-3", "T-6"].map((id) => [id, true]));

  it("counts every row when everything is open", () => {
    expect(visibleRowCount(roots, open)).toBe(9);
  });

  it("leaves out the children of a closed parent, at any depth", () => {
    expect(visibleRowCount(roots, { ...open, "T-3": false })).toBe(7);
    expect(visibleRowCount(roots, { ...open, "T-2": false })).toBe(4); // T-1, T-2, T-8, T-9
    expect(visibleRowCount(roots, {})).toBe(3); // only the roots
  });

  it("a parent that is missing from the map counts as closed", () => {
    expect(visibleRowCount(roots, { "T-1": true })).toBe(4);
  });
});
