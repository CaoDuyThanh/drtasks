import { describe, expect, it } from "vitest";
import { task } from "@/test/fixtures";
import { EMPTY_FILTERS, filtersToParams, hasFilters, matchesFilters, parseFilters, type Filters } from "./filters";

const roundTrip = (f: Filters): Filters => parseFilters(new URLSearchParams(filtersToParams(f).toString()));

describe("the URL query string", () => {
  it("an empty query is no filter, and no filter is an empty query", () => {
    expect(parseFilters(new URLSearchParams(""))).toEqual(EMPTY_FILTERS);
    expect(filtersToParams(EMPTY_FILTERS).toString()).toBe("");
    expect(hasFilters(EMPTY_FILTERS)).toBe(false);
  });

  it.each([
    ["project", { project: "drtasks" }, "project=drtasks"],
    ["status", { status: ["in_review"] }, "status=in_review"],
    ["kind", { kind: ["bug"] }, "kind=bug"],
    ["role", { role: ["dev"] }, "role=dev"],
    ["agent", { agent: ["dev-2"] }, "agent=dev-2"],
    ["several values per field", { status: ["todo", "done"], kind: ["bug", "task"], role: ["dev", "reviewer"], agent: ["dev-1", "dev-2"] }, "status=todo&status=done&kind=bug&kind=task&role=dev&role=reviewer&agent=dev-1&agent=dev-2"],
    ["tag (several)", { tags: ["ui", "a11y"] }, "tag=ui&tag=a11y"],
    ["text search", { q: "sign in" }, "q=sign+in"],
  ] as [string, Partial<Filters>, string][])("round trips %s", (_name, part, query) => {
    const f: Filters = { ...EMPTY_FILTERS, ...part };
    expect(filtersToParams(f).toString()).toBe(query);
    expect(parseFilters(new URLSearchParams(query))).toEqual(f);
    expect(roundTrip(f)).toEqual(f);
    expect(hasFilters(f)).toBe(true);
  });

  it("round trips all filters together, including characters that need escaping", () => {
    const f: Filters = {
      cancelled: false,
      issue: "",
      project: "my project/é",
      status: ["in_review", "done"],
      kind: ["task", "bug"],
      role: ["dev", "reviewer"],
      agent: ["dev-1", "dev-2"],
      tags: ["a:b", "x.y", "ui"],
      q: 'a&b=c "quoted" #1 ü',
      range: "all",
      rangeFrom: "",
      rangeTo: "",
    };
    expect(roundTrip(f)).toEqual(f);
  });

  it("ignores empty values, duplicate tags and unknown parameters", () => {
    const f = parseFilters(new URLSearchParams("status=&status=done&status=done&tag=&tag=ui&tag=ui&other=1&q="));
    expect(f).toEqual({ ...EMPTY_FILTERS, status: ["done"], tags: ["ui"] });
  });

  it("keeps old single-value links as one selected choice", () => {
    expect(parseFilters(new URLSearchParams("status=todo"))).toEqual({ ...EMPTY_FILTERS, status: ["todo"] });
  });

  it("round trips the date range without colliding with the Gantt from/to range", () => {
    const f = { ...EMPTY_FILTERS, range: "custom" as const, rangeFrom: "2026-03-01", rangeTo: "2026-03-08" };
    expect(filtersToParams(f).toString()).toBe("range=custom&range_from=2026-03-01&range_to=2026-03-08");
    expect(parseFilters(new URLSearchParams(filtersToParams(f))).rangeTo).toBe("2026-03-08");
  });
});

describe("matchesFilters", () => {
  const t = task("T-5", {
    kind: "bug",
    title: "Form loses FOCUS",
    status: "in_progress",
    project: "drtasks",
    assignee_role: "dev",
    agent: "dev-2",
    tags: ["ui", "a11y"],
  });

  it("matches everything without filters", () => {
    expect(matchesFilters(t, EMPTY_FILTERS)).toBe(true);
  });

  it("checks each field", () => {
    expect(matchesFilters(t, { ...EMPTY_FILTERS, project: "drtasks" })).toBe(true);
    expect(matchesFilters(t, { ...EMPTY_FILTERS, project: "other" })).toBe(false);
    expect(matchesFilters(t, { ...EMPTY_FILTERS, status: ["in_progress"] })).toBe(true);
    expect(matchesFilters(t, { ...EMPTY_FILTERS, status: ["done"] })).toBe(false);
    expect(matchesFilters(t, { ...EMPTY_FILTERS, kind: ["bug"] })).toBe(true);
    expect(matchesFilters(t, { ...EMPTY_FILTERS, kind: ["task"] })).toBe(false);
    expect(matchesFilters(t, { ...EMPTY_FILTERS, role: ["dev"] })).toBe(true);
    expect(matchesFilters(t, { ...EMPTY_FILTERS, role: ["reviewer"] })).toBe(false);
    expect(matchesFilters(t, { ...EMPTY_FILTERS, agent: ["dev-2"] })).toBe(true);
    expect(matchesFilters(t, { ...EMPTY_FILTERS, agent: ["dev-1"] })).toBe(false);
  });

  it("matches any selected value within a field, while fields combine with AND", () => {
    expect(matchesFilters(t, { ...EMPTY_FILTERS, status: ["todo", "in_progress"] })).toBe(true);
    expect(matchesFilters(t, { ...EMPTY_FILTERS, kind: ["task", "bug"], status: ["done", "in_progress"], role: ["reviewer", "dev"], agent: ["dev-1", "dev-2"] })).toBe(true);
    expect(matchesFilters(t, { ...EMPTY_FILTERS, kind: ["task", "bug"], status: ["done"] })).toBe(false);
    expect(matchesFilters(t, { ...EMPTY_FILTERS, status: [] })).toBe(true);
  });

  it("needs ALL the tags", () => {
    expect(matchesFilters(t, { ...EMPTY_FILTERS, tags: ["ui"] })).toBe(true);
    expect(matchesFilters(t, { ...EMPTY_FILTERS, tags: ["ui", "a11y"] })).toBe(true);
    expect(matchesFilters(t, { ...EMPTY_FILTERS, tags: ["ui", "backend"] })).toBe(false);
  });

  it("searches the title, ignoring case and surrounding spaces", () => {
    expect(matchesFilters(t, { ...EMPTY_FILTERS, q: "loses focus" })).toBe(true);
    expect(matchesFilters(t, { ...EMPTY_FILTERS, q: "  FORM " })).toBe(true);
    expect(matchesFilters(t, { ...EMPTY_FILTERS, q: "sign out" })).toBe(false);
    expect(matchesFilters(t, { ...EMPTY_FILTERS, q: "T-5" })).toBe(false); // title only
  });

  it("all filters have to match together", () => {
    expect(matchesFilters(t, { ...EMPTY_FILTERS, kind: ["bug"], status: ["done"] })).toBe(false);
  });

  it("matches done and cancelled work by finish day, and open work by creation day", () => {
    const range = { valid: true, preset: "custom" as const, fromDate: "2026-03-08", toDate: "2026-03-08", from: "2026-03-08T00:00:00.000Z", toExclusive: "2026-03-09T00:00:00.000Z", label: "Mar 8, 2026" };
    const noon = new Date(2026, 2, 8, 12).toISOString();
    const done = task("T-6", { status: "done", created_at: "2026-01-01T00:00:00.000Z", finished_at: noon });
    const cancelled = task("T-7", { status: "cancelled", created_at: "2026-01-01T00:00:00.000Z", cancelled_at: noon });
    const open = task("T-8", { status: "in_progress", created_at: noon });
    expect(matchesFilters(done, EMPTY_FILTERS, { dateRange: range })).toBe(true);
    expect(matchesFilters(cancelled, EMPTY_FILTERS, { dateRange: range })).toBe(true);
    expect(matchesFilters(open, EMPTY_FILTERS, { dateRange: range })).toBe(true);
  });

  it("leaves work outside a valid range out and shows nothing for an invalid range", () => {
    const open = task("T-9", { status: "in_progress", created_at: "2026-03-09T12:00:00.000Z" });
    const range = { valid: true, preset: "custom" as const, fromDate: "2026-03-08", toDate: "2026-03-08", from: "2026-03-08T00:00:00.000Z", toExclusive: "2026-03-09T00:00:00.000Z", label: "Mar 8, 2026" };
    expect(matchesFilters(open, EMPTY_FILTERS, { dateRange: range })).toBe(false);
    expect(matchesFilters(open, EMPTY_FILTERS, { dateRange: { ...range, valid: false } })).toBe(false);
  });
});
