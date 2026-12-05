import { afterEach, describe, expect, it, vi } from "vitest";
import { COLUMN_OPTIONS, DEFAULT_COLUMNS, forgetProjectColumnChoice, loadColumns, loadProjectColumnChoice, LOCKED_COLUMNS, parseColumns, PROJECT_COLUMN_STORAGE_KEY, resolveVisibleColumns, saveColumns, saveProjectColumnChoice, STORAGE_KEY, visibleCount } from "@/lib/columns";

afterEach(() => {
  vi.restoreAllMocks();
  localStorage.clear();
});

const ids = (set: ReadonlySet<string>) => [...set].sort();

describe("the columns", () => {
  it("lists Project after ID, followed by the existing columns in their previous order", () => {
    expect(COLUMN_OPTIONS.map((c) => c.id)).toEqual([
      "id", "project", "kind", "title", "status", "points", "rating", "role", "agent", "holder", "priority", "tags",
      "branch", "reviewer", "owner", "dependencies", "review_rounds", "created", "updated", "first_started", "finished", "issue", "tokens",
    ]);
    expect(COLUMN_OPTIONS.map((c) => c.label)).toEqual([
      "ID", "Project", "Kind", "Title", "Status", "Points", "Rating", "Role", "Agent", "Holder", "Priority", "Tags",
      "Branch", "Reviewer", "Owner", "Dependencies", "Review rounds", "Created", "Updated", "First started", "Finished", "Issue", "Tokens",
    ]);
  });

  it("show exactly what is shown today by default", () => {
    expect([...DEFAULT_COLUMNS]).toEqual(["id", "kind", "title", "status", "points", "role", "agent", "holder", "priority", "tags"]);
    expect(visibleCount(DEFAULT_COLUMNS)).toBe(10);
    expect(DEFAULT_COLUMNS.has("rating")).toBe(false);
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

describe("the Project column default", () => {
  it("shows by default for All projects, not one selected project", () => {
    expect(resolveVisibleColumns(DEFAULT_COLUMNS, true, null).has("project")).toBe(true);
    expect(resolveVisibleColumns(DEFAULT_COLUMNS, false, null).has("project")).toBe(false);
  });

  it("uses a saved Project choice in either project context without changing the saved columns", () => {
    const saved = new Set(["title", "branch"]);
    expect([...resolveVisibleColumns(saved, true, false)].sort()).toEqual(["branch", "title"]);
    expect([...resolveVisibleColumns(saved, false, true)].sort()).toEqual(["branch", "project", "title"]);
    expect([...saved].sort()).toEqual(["branch", "title"]);
  });

  it("remembers the explicit choice and Reset forgets it so the contextual default returns", () => {
    expect(saveProjectColumnChoice(false)).toBe(true);
    expect(loadProjectColumnChoice()).toBe(false);
    forgetProjectColumnChoice();
    expect(localStorage.getItem(PROJECT_COLUMN_STORAGE_KEY)).toBeNull();
    expect(loadProjectColumnChoice()).toBeNull();
    expect(resolveVisibleColumns(DEFAULT_COLUMNS, true, loadProjectColumnChoice()).has("project")).toBe(true);
  });
});
