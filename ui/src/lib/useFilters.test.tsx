import { act, render, screen } from "@testing-library/react";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { MemoryRouter, useLocation } from "react-router-dom";
import { describe, expect, it } from "vitest";
import { EMPTY_FILTERS, withFilters } from "./filters";
import { useFilters } from "./useFilters";

let api: ReturnType<typeof useFilters>;
function Probe() {
  api = useFilters();
  const { search } = useLocation();
  return <output data-testid="search">{search}</output>;
}

function setup(url: string) {
  render(
    <MemoryRouter initialEntries={[url]}>
      <Probe />
    </MemoryRouter>,
  );
}
const search = () => screen.getByTestId("search").textContent;

describe("useFilters", () => {
  it("reads the filters from the URL", () => {
    setup("/backlog?status=done&tag=a&tag=b&q=x");
    expect(api.filters).toEqual({ ...EMPTY_FILTERS, status: ["done"], tags: ["a", "b"], q: "x" });
  });

  it("writes the filters and keeps the parameters that are not filters (the board's lane and columns)", () => {
    setup("/backlog?lane=role&empty=1&status=done");
    act(() => api.setFilters({ ...api.filters, kind: ["bug"], status: [] }));
    expect(search()).toBe("?lane=role&empty=1&kind=bug");
    act(() => api.setFilters(EMPTY_FILTERS));
    expect(search()).toBe("?lane=role&empty=1");
  });

  it("changes several other parameters in one navigation, and removes the ones set to null", () => {
    setup("/backlog?status=done&from=a&to=b&zoom=week");
    act(() => api.setParams({ from: "c", to: "d", zoom: null }));
    expect(search()).toBe("?status=done&from=c&to=d");
    act(() => api.setParams({ lane: "role", from: null, to: "" }));
    expect(search()).toBe("?status=done&lane=role");
  });

  it("replaces instead of pushing when asked (so a drag does not fill the history)", () => {
    setup("/backlog?x=1");
    act(() => api.setParams({ a: "1" }, true));
    act(() => api.setParams({ a: "2" }, true));
    expect(search()).toBe("?x=1&a=2");
  });

  it("changes one other parameter without touching the filters", () => {
    setup("/backlog?status=done&tag=ui");
    act(() => api.setParam("lane", "epic"));
    expect(search()).toBe("?status=done&tag=ui&lane=epic");
    act(() => api.setParam("lane", null));
    expect(search()).toBe("?status=done&tag=ui");
  });
});

describe("withFilters", () => {
  it("replaces only the filter parameters", () => {
    const base = new URLSearchParams("lane=role&status=done&tag=x&tag=y&q=old&keep=1");
    expect(withFilters(base, { ...EMPTY_FILTERS, project: "p", tags: ["z"] }).toString()).toBe("lane=role&keep=1&project=p&tag=z");
  });
});

describe("one filter module for both views", () => {
  const source = (file: string) => readFileSync(resolve(process.cwd(), "src", file), "utf8");

  it("the tree view, the board and the Gantt chart all use the same hook and filter bar, and neither has its own URL code", () => {
    for (const file of ["pages/Backlog.tsx", "pages/Kanban.tsx", "pages/Gantt.tsx"]) {
      const text = source(file);
      expect(text, file).toContain('from "@/lib/useFilters"');
      expect(text, file).toContain('from "@/components/FilterBar"');
      expect(text, file).toContain("matchesFilters");
      expect(text, file).not.toMatch(/parseFilters|filtersToParams|new URLSearchParams/);
    }
  });
});
