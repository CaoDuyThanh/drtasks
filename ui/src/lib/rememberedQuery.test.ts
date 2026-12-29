import { describe, expect, it } from "vitest";
import { queryGroupsForPath, rememberGroups, restoreRememberedGroups, type QueryGroup, type StorageLike } from "./rememberedQuery";

const groups: QueryGroup[] = [
  { storageKey: "drtasks-filters", keys: ["status", "tag", "q"] },
  { storageKey: "drtasks-range", keys: ["range", "range_from", "range_to"] },
];

function memory(seed: Record<string, string> = {}): StorageLike {
  const values = new Map(Object.entries(seed));
  return { getItem: (key) => values.get(key) ?? null, setItem: (key, value) => { values.set(key, value); } };
}

describe("restoreRememberedGroups", () => {
  it("uses any URL key as precedence for the whole group and remembers it", () => {
    const storage = memory({ "drtasks-filters": JSON.stringify({ status: ["todo"], tag: ["old"], q: [] }) });
    const url = restoreRememberedGroups(new URLSearchParams("status=done"), groups, storage);
    expect([...url]).toEqual([["status", "done"]]);
    expect(JSON.parse(storage.getItem("drtasks-filters")!)).toEqual({ status: ["done"], tag: [], q: [] });
  });

  it("restores remembered groups independently when the URL has none of their keys", () => {
    const storage = memory({
      "drtasks-filters": JSON.stringify({ status: ["todo"], tag: ["ui"], q: [] }),
      "drtasks-range": JSON.stringify({ range: ["month"], range_from: [], range_to: [] }),
    });
    expect([...restoreRememberedGroups(new URLSearchParams("lane=role"), groups, storage)]).toEqual([
      ["lane", "role"], ["status", "todo"], ["tag", "ui"], ["range", "month"],
    ]);
  });

  it("treats removing the last value as an empty remembered group", () => {
    const storage = memory({ "drtasks-filters": JSON.stringify({ status: ["todo"], tag: ["ui"], q: [] }) });
    rememberGroups(new URLSearchParams(), [groups[0]], storage);
    restoreRememberedGroups(new URLSearchParams(), [groups[0]], storage);
    expect(JSON.parse(storage.getItem("drtasks-filters")!)).toEqual({ status: [], tag: [], q: [] });
  });

  it("stores an empty group when the final value is removed", () => {
    const storage = memory({ "drtasks-filters": JSON.stringify({ status: ["done"] }) });
    rememberGroups(new URLSearchParams(), [groups[0]], storage);
    expect([...restoreRememberedGroups(new URLSearchParams(), [groups[0]], storage)]).toEqual([]);
  });

  it("assigns each preference group to its intended pages", () => {
    expect(queryGroupsForPath("/backlog").map((group) => group.storageKey)).toEqual([
      "drtasks-range", "drtasks-filters", "drtasks-view-backlog",
    ]);
    expect(queryGroupsForPath("/sessions").map((group) => group.storageKey)).toEqual([
      "drtasks-range", "drtasks-filters-sessions",
    ]);
    expect(queryGroupsForPath("/").map((group) => group.storageKey)).toEqual([
      "drtasks-range", "drtasks-view-dashboard",
    ]);
    const keys = (path: string, storageKey: string) => queryGroupsForPath(path).find((group) => group.storageKey === storageKey)?.keys;
    expect(keys("/backlog", "drtasks-view-backlog")).toEqual(["sort", "dir", "flat", "size"]);
    expect(keys("/kanban", "drtasks-view-kanban")).toEqual(["lane", "empty"]);
    expect(keys("/gantt", "drtasks-view-gantt")).toEqual(["zoom", "from", "to"]);
    expect(keys("/", "drtasks-view-dashboard")).toEqual(["days"]);
    expect(keys("/sessions", "drtasks-filters-sessions")).toEqual([
      "session_q", "session_role", "session_state", "session_provider", "session_account",
    ]);
  });

  it("does not apply remembered page queries outside the five view routes", () => {
    expect(queryGroupsForPath("/task/T-1")).toEqual([]);
  });

  it("ignores malformed storage and blocked reads or writes", () => {
    const junk = memory({ "drtasks-filters": "{not json" });
    expect([...restoreRememberedGroups(new URLSearchParams(), [groups[0]], junk)]).toEqual([]);
    const blocked: StorageLike = { getItem: () => { throw Error("blocked"); }, setItem: () => { throw Error("blocked"); } };
    expect([...restoreRememberedGroups(new URLSearchParams("q=hello"), [groups[0]], blocked)]).toEqual([["q", "hello"]]);
  });
});
