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
    ["status", { status: "in_review" }, "status=in_review"],
    ["kind", { kind: "bug" }, "kind=bug"],
    ["role", { role: "dev" }, "role=dev"],
    ["agent", { agent: "dev-2" }, "agent=dev-2"],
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
      status: "in_review",
      kind: "task",
      role: "dev",
      agent: "dev-1",
      tags: ["a:b", "x.y", "ui"],
      q: 'a&b=c "quoted" #1 ü',
    };
    expect(roundTrip(f)).toEqual(f);
  });

  it("ignores empty values, duplicate tags and unknown parameters", () => {
    const f = parseFilters(new URLSearchParams("status=&tag=&tag=ui&tag=ui&other=1&q="));
    expect(f).toEqual({ ...EMPTY_FILTERS, tags: ["ui"] });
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
    expect(matchesFilters(t, { ...EMPTY_FILTERS, status: "in_progress" })).toBe(true);
    expect(matchesFilters(t, { ...EMPTY_FILTERS, status: "done" })).toBe(false);
    expect(matchesFilters(t, { ...EMPTY_FILTERS, kind: "bug" })).toBe(true);
    expect(matchesFilters(t, { ...EMPTY_FILTERS, kind: "task" })).toBe(false);
    expect(matchesFilters(t, { ...EMPTY_FILTERS, role: "dev" })).toBe(true);
    expect(matchesFilters(t, { ...EMPTY_FILTERS, role: "reviewer" })).toBe(false);
    expect(matchesFilters(t, { ...EMPTY_FILTERS, agent: "dev-2" })).toBe(true);
    expect(matchesFilters(t, { ...EMPTY_FILTERS, agent: "dev-1" })).toBe(false);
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
    expect(matchesFilters(t, { ...EMPTY_FILTERS, kind: "bug", status: "done" })).toBe(false);
  });
});
