import { afterEach, describe, expect, it, vi } from "vitest";
import { COLUMN_OPTIONS, DEFAULT_COLUMNS, loadColumns, LOCKED_COLUMNS, parseColumns, saveColumns, STORAGE_KEY, visibleCount } from "@/lib/columns";

afterEach(() => {
  vi.restoreAllMocks();
  localStorage.clear();
});

const ids = (set: ReadonlySet<string>) => [...set].sort();

describe("the columns", () => {
  it("are the ten that exist today, then the ones that are off by default, in table order", () => {
    expect(COLUMN_OPTIONS.map((c) => c.id)).toEqual([
      "id", "kind", "title", "status", "points", "role", "agent", "holder", "priority", "tags",
      "branch", "reviewer", "owner", "dependencies", "review_rounds", "created", "updated", "first_started", "finished", "issue", "tokens",
    ]);
    expect(COLUMN_OPTIONS.map((c) => c.label)).toEqual([
      "ID", "Kind", "Title", "Status", "Points", "Role", "Agent", "Holder", "Priority", "Tags",
      "Branch", "Reviewer", "Owner", "Dependencies", "Review rounds", "Created", "Updated", "First started", "Finished", "Issue", "Tokens",
    ]);
  });

  it("show exactly what is shown today by default", () => {
    expect([...DEFAULT_COLUMNS]).toEqual(["id", "kind", "title", "status", "points", "role", "agent", "holder", "priority", "tags"]);
    expect(visibleCount(DEFAULT_COLUMNS)).toBe(10);
  });

  it("cannot lose the Title", () => {
    expect([...LOCKED_COLUMNS]).toEqual(["title"]);
  });
});

describe("reading what was stored", () => {
  it("takes a list of column ids and always keeps the Title", () => {
    expect(ids(parseColumns(JSON.stringify({ visible: ["id", "title", "branch"] }))!)).toEqual(["branch", "id", "title"]);
    expect(ids(parseColumns(JSON.stringify({ visible: ["id", "branch"] }))!)).toEqual(["branch", "id", "title"]);
  });

  it("drops ids it does not know and repeats", () => {
    expect(ids(parseColumns(JSON.stringify({ visible: ["id", "from-the-future", "id", "created", 7, null] }))!)).toEqual(["created", "id", "title"]);
  });

  it.each([
    ["nothing", null],
    ["empty", ""],
    ["not JSON", "{oops"],
    ["a string", '"id"'],
    ["a number", "7"],
    ["a bare array", '["id","title"]'],
    ["the wrong shape", '{"visible":"id"}'],
    ["no known id at all", '{"visible":["x","y"]}'],
    ["an empty list", '{"visible":[]}'],
    ["an object of flags", '{"visible":{"id":true}}'],
  ])("falls back to the defaults (null) for %s", (_name, raw) => {
    expect(parseColumns(raw)).toBeNull();
  });
});

describe("the browser's storage", () => {
  it("round trips", () => {
    expect(saveColumns(new Set(["title", "branch", "created"]))).toBe(true);
    expect(JSON.parse(localStorage.getItem(STORAGE_KEY)!)).toEqual({ visible: ["title", "branch", "created"] });
    expect(ids(loadColumns())).toEqual(["branch", "created", "title"]);
  });

  it("gives the defaults when nothing was stored, or what is stored is corrupt", () => {
    expect(ids(loadColumns())).toEqual(ids(DEFAULT_COLUMNS));
    localStorage.setItem(STORAGE_KEY, "{not json");
    expect(ids(loadColumns())).toEqual(ids(DEFAULT_COLUMNS));
    localStorage.setItem(STORAGE_KEY, JSON.stringify({ visible: ["nope"] }));
    expect(ids(loadColumns())).toEqual(ids(DEFAULT_COLUMNS));
  });

  it("works when reading throws (storage blocked)", () => {
    vi.spyOn(Storage.prototype, "getItem").mockImplementation(() => {
      throw new DOMException("blocked", "SecurityError");
    });
    expect(ids(loadColumns())).toEqual(ids(DEFAULT_COLUMNS));
  });

  it("says so when writing throws (storage full), and does not throw", () => {
    vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
      throw new DOMException("full", "QuotaExceededError");
    });
    expect(saveColumns(new Set(["title"]))).toBe(false);
  });

  it("works when the storage object itself throws on access", () => {
    vi.spyOn(window, "localStorage", "get").mockImplementation(() => {
      throw new DOMException("blocked", "SecurityError");
    });
    expect(ids(loadColumns())).toEqual(ids(DEFAULT_COLUMNS));
    expect(saveColumns(new Set(["title"]))).toBe(false);
  });
});
