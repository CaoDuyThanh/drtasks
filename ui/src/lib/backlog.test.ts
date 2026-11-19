import { describe, expect, it } from "vitest";
import { buildColumns, COLUMNS, columnKeyOf } from "@/lib/board";
import { STATUSES, statusInfo } from "@/lib/status";
import { task } from "@/test/fixtures";

describe("the backlog status", () => {
  it("is a status the UI knows, labelled Backlog", () => {
    expect(STATUSES.some((s) => s.key === "backlog")).toBe(true);
    expect(statusInfo("backlog").label).toBe("Backlog");
  });

  it("has its own board column, right before To do, that holds the backlog items", () => {
    const keys = COLUMNS.map((c) => c.key);
    expect(keys[keys.indexOf("todo") - 1]).toBe("backlog");
    expect(columnKeyOf("backlog")).toBe("backlog");
    const cols = buildColumns([task("T-1", { status: "backlog" }), task("T-2", { status: "todo" })]);
    expect(cols.find((c) => c.def.key === "backlog")?.cards.map((c) => c.id)).toEqual(["T-1"]);
    expect(cols.find((c) => c.def.key === "todo")?.cards.map((c) => c.id)).toEqual(["T-2"]);
  });
});
