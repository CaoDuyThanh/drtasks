import { useCallback, useMemo } from "react";
import { useSearchParams } from "react-router-dom";
import { EMPTY_FILTERS, parseFilters, withFilters, type Filters } from "@/lib/filters";

function hasSharedFilterValues(filters: Filters): boolean {
  return filters.status.length > 0 || filters.kind.length > 0 || filters.role.length > 0 || filters.agent.length > 0 ||
    filters.issue !== "" || filters.tags.length > 0 || filters.q.trim() !== "" || filters.cancelled;
}

/**
 * The filters of the current page, kept in the URL query string. The backlog and the board both
 * use this hook (and `FilterBar`), so a filtered view can be shared and opened in either one.
 * Parameters that are not filters (the board's `lane` and `empty`) are left alone.
 */
export function useFilters() {
  const [params, setSearchParams] = useSearchParams();
  const filters = useMemo(() => parseFilters(params), [params]);

  /** `replace`: do not add a history entry (typing in the search box). */
  const setFilters = useCallback(
    (next: Filters, replace = false) => setSearchParams((prev) => withFilters(prev, next), { replace: replace || (hasSharedFilterValues(filters) && !hasSharedFilterValues(next)) }),
    [filters, setSearchParams],
  );

  /** Clear every filter and the backlog's sort (`sort`, `dir`, `flat`) in one step; the other parameters stay. */
  const clearFilters = useCallback(
    (replace = true) =>
      setSearchParams(
        (prev) => {
          const next = withFilters(prev, EMPTY_FILTERS);
          for (const key of ["sort", "dir", "flat"]) next.delete(key);
          return next;
        },
        { replace },
      ),
    [setSearchParams],
  );

  /** Set (or, with null or "", remove) one parameter that is not a filter. */
  const setParam = useCallback(
    (key: string, value: string | null, replace = false) =>
      setSearchParams(
        (prev) => {
          const next = new URLSearchParams(prev);
          if (value === null || value === "") next.delete(key);
          else next.set(key, value);
          return next;
        },
        { replace },
      ),
    [setSearchParams],
  );

  /** Set (a string) or remove (null or "") several parameters that are not filters, in one navigation. */
  const setParams = useCallback(
    (updates: Record<string, string | null>, replace = false) =>
      setSearchParams(
        (prev) => {
          const next = new URLSearchParams(prev);
          for (const [key, value] of Object.entries(updates)) {
            if (value === null || value === "") next.delete(key);
            else next.set(key, value);
          }
          return next;
        },
        { replace },
      ),
    [setSearchParams],
  );

  return { filters, params, setFilters, clearFilters, setParam, setParams };
}
